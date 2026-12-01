"""Two-Tier Hybrid Memory Engine: Short-Term TTL Working Buffer + Long-Term FTS5 & Decay."""

from __future__ import annotations

import json
import math
import re
import threading
import time
from pathlib import Path
from typing import Any

from db import Database
from providers.base import StreamCallbacks


_STOPWORDS = {
    "the", "and", "for", "that", "this", "with", "from", "what", "when", "where",
    "which", "about", "into", "explain", "show", "give", "using", "your", "have",
    "there", "their", "then", "also", "only", "make", "more", "some", "very",
    "please", "could", "would", "should", "here", "does", "mean", "visualize",
}


def extract_keywords(text: str, max_terms: int = 8) -> list[str]:
    words = re.findall(r"[A-Za-z][A-Za-z0-9_+-]{2,24}", text.lower())
    freq: dict[str, int] = {}
    for w in words:
        if w in _STOPWORDS:
            continue
        freq[w] = freq.get(w, 0) + 1
    ranked = sorted(freq.items(), key=lambda kv: (-kv[1], kv[0]))
    return [k for k, _ in ranked[:max_terms]]


def _strip_html_tags(raw: str) -> str:
    txt = re.sub(r"<style\b[^>]*>[\s\S]*?</style>", " ", raw, flags=re.IGNORECASE)
    txt = re.sub(r"<svg\b[^>]*>[\s\S]*?</svg>", " [SVG diagram] ", txt, flags=re.IGNORECASE)
    txt = re.sub(r"<[^>]+>", " ", txt)
    return re.sub(r"\s+", " ", txt).strip()


class MemoryManager:
    """Manages Short-Term TTL episodes and Long-Term FTS5 personalized user memories."""

    def __init__(self, db: Database) -> None:
        self.db = db
        self._lock = threading.Lock()
        self._consolidating = False

    def is_enabled(self) -> bool:
        return self.db.get_kv("memory_enabled", "1") == "1"

    def is_llm_distill_enabled(self) -> bool:
        return self.db.get_kv("memory_llm_distill", "1") == "1"

    def get_short_ttl_hours(self) -> int:
        try:
            return max(1, int(self.db.get_kv("short_memory_ttl_hours", "4")))
        except ValueError:
            return 4

    def get_short_max_items(self) -> int:
        try:
            return max(5, int(self.db.get_kv("short_memory_max", "20")))
        except ValueError:
            return 20

    # ------------------------------------------------------------------
    # <2ms Retrieval for Prompt Injection
    # ------------------------------------------------------------------

    def retrieve_context(
        self, *, query_hint: str = "", active_app: str = "", doc_name: str = ""
    ) -> dict[str, Any]:
        if not self.is_enabled():
            return {"short_term": [], "long_term": [], "formatted": ""}

        short_rows = self.db.list_short_memories(limit=4)

        search_q = " ".join(x for x in (query_hint, active_app, doc_name) if x).strip()
        candidates = self.db.search_long_memories(search_q, limit=16)
        now = time.time() * 1000.0

        scored: list[tuple[float, dict[str, Any]]] = []
        for idx, row in enumerate(candidates):
            # bm25 in SQLite FTS5 is negative (more negative = better match)
            bm25 = float(row.get("bm25_score") or 0.0)
            rel = min(1.0, max(0.0, -bm25 / 8.0)) if bm25 < 0 else max(0.1, 0.5 - idx * 0.05)
            age_days = max(0.0, (now - float(row.get("updated_at") or now)) / 86_400_000.0)
            recency = math.exp(-age_days / 30.0)
            importance = float(row.get("importance") or 1.0)
            freq_boost = min(1.0, math.log1p(int(row.get("access_count") or 1)) / 3.0)
            score = (0.50 * rel) + (0.28 * recency) + (0.22 * freq_boost * importance)
            scored.append((score, row))

        scored.sort(key=lambda item: -item[0])
        top_long = [row for _, row in scored[:4]]
        if top_long:
            self.db.touch_long_memories([int(r["id"]) for r in top_long])

        lines: list[str] = []
        if short_rows:
            lines.append("Short-term recent activity (auto-expiring):")
            for r in short_rows:
                age_min = max(1, int((now - r["created_at"]) / 60_000))
                where = r["doc_name"] or r["app_name"] or "screen"
                lines.append(f"- ({age_min}m ago in {where}): {r['summary']}")
        if top_long:
            lines.append("Long-term user memory:")
            for r in top_long:
                lines.append(f"- [{r['category']}] {r['content']}")

        return {
            "short_term": short_rows,
            "long_term": top_long,
            "formatted": "\n".join(lines),
        }

    # ------------------------------------------------------------------
    # Zero-Latency Episode Recording & Async Distillation
    # ------------------------------------------------------------------

    def record_episode_async(
        self,
        *,
        session_id: str,
        app_name: str,
        doc_path: str,
        doc_name: str,
        question: str,
        answer: str,
        consolidate_runner: Any = None,
    ) -> None:
        if not self.is_enabled():
            return

        def _worker() -> None:
            try:
                clean_ans = _strip_html_tags(answer)
                snippet = clean_ans[:180].strip()
                q_clean = question.strip()
                if q_clean in ("Click selection analysis", "Area selection analysis", ""):
                    summary = snippet or "Quick screen capture"
                else:
                    summary = f"Asked '{q_clean[:70]}' -> {snippet[:120]}"

                kw = ", ".join(extract_keywords(f"{doc_name} {q_clean} {clean_ans[:400]}", max_terms=6))
                ttl_ms = self.get_short_ttl_hours() * 3600 * 1000
                self.db.add_short_memory(
                    session_id=session_id,
                    app_name=app_name,
                    doc_path=doc_path,
                    doc_name=doc_name,
                    topic_tags=kw,
                    summary=summary,
                    ttl_ms=ttl_ms,
                    max_items=self.get_short_max_items(),
                )

                # Instant zero-API local frequency memory for recurring documents/topics
                if doc_name:
                    self.db.upsert_long_memory(
                        category="document",
                        content=f"Frequently inspects or studies file '{doc_name}' (in {app_name or 'desktop app'}).",
                        keywords=kw,
                        importance=0.9,
                    )

                pending = int(self.db.get_kv("memory_unconsolidated", "0") or "0") + 1
                self.db.set_kv("memory_unconsolidated", str(pending))
                if pending >= 5:
                    self._run_consolidation(consolidate_runner)
            except Exception:
                pass

        threading.Thread(target=_worker, daemon=True).start()

    def consolidate_now_async(self, consolidate_runner: Any = None, on_done: Any = None) -> None:
        def _worker() -> None:
            count = self._run_consolidation(consolidate_runner)
            if on_done:
                on_done(count)

        threading.Thread(target=_worker, daemon=True).start()

    def _run_consolidation(self, consolidate_runner: Any = None) -> int:
        with self._lock:
            if self._consolidating:
                return 0
            self._consolidating = True

        try:
            short_rows = self.db.list_short_memories(limit=15)
            if not short_rows:
                return 0

            existing_long = self.db.list_long_memories(limit=20)

            # Try lightweight async LLM distillation if enabled & runner available
            if self.is_llm_distill_enabled() and consolidate_runner is not None:
                try:
                    episodes_txt = "\n".join(
                        f"- app={r['app_name']}; doc={r['doc_name']}; tags={r['topic_tags']}; summary={r['summary']}"
                        for r in short_rows
                    )
                    existing_txt = "\n".join(f"- [{m['category']}] {m['content']}" for m in existing_long[:12]) or "(none)"
                    prompt = (
                        "Extract 1 to 3 concise, durable long-term user memories from these recent desktop/study interactions.\n"
                        "Only keep recurring topics, study domains, active projects, or user preferences. Ignore one-off trivia.\n"
                        "Return STRICT JSON array of objects: [{\"category\": \"topic|project|preference\", \"content\": \"...\", \"keywords\": \"k1, k2\", \"importance\": 1.0}]\n\n"
                        f"Existing memories:\n{existing_txt}\n\nRecent episodes:\n{episodes_txt}"
                    )
                    raw_json = consolidate_runner(prompt)
                    if raw_json:
                        m = re.search(r"\[[\s\S]*\]", raw_json)
                        if m:
                            items = json.loads(m.group(0))
                            added = 0
                            for item in items[:4]:
                                if isinstance(item, dict) and item.get("content"):
                                    self.db.upsert_long_memory(
                                        category=str(item.get("category") or "topic")[:24],
                                        content=str(item["content"])[:220],
                                        keywords=str(item.get("keywords") or "")[:120],
                                        importance=float(item.get("importance") or 1.0),
                                    )
                                    added += 1
                            if added > 0:
                                self.db.set_kv("memory_unconsolidated", "0")
                                return added
                except Exception:
                    pass

            # Deterministic local fallback consolidation (0 API calls)
            tag_counts: dict[str, int] = {}
            for r in short_rows:
                for t in (r.get("topic_tags") or "").split(","):
                    t = t.strip()
                    if len(t) >= 3:
                        tag_counts[t] = tag_counts.get(t, 0) + 1
            recurring = [k for k, v in sorted(tag_counts.items(), key=lambda kv: -kv[1]) if v >= 2][:6]
            if recurring:
                self.db.upsert_long_memory(
                    category="topic",
                    content=f"Recurring focus areas in recent captures: {', '.join(recurring)}.",
                    keywords=", ".join(recurring),
                    importance=1.0,
                )
            self.db.set_kv("memory_unconsolidated", "0")
            return 1 if recurring else 0
        finally:
            with self._lock:
                self._consolidating = False
