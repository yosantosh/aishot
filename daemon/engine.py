"""One-click provider auto-detection, fast cached model discovery, and streaming session orchestrator."""

from __future__ import annotations

import concurrent.futures
import logging
import re
import time
import uuid
from pathlib import Path
from typing import Any, Callable
import threading

from db import Database, get_captures_dir
from doc_context import DocumentContextManager
from memory import MemoryManager
from prompt_builder import (
    build_followup_prompt,
    build_initial_prompt,
    build_selection_prompt,
    prepare_llm_images,
    CROP_MAX_SIDE,
    _save_llm_jpeg,
)
from selection_context import cap_selection
from web_context import WebContextStore, is_browser_window
from quick_suggest import (
    app_label_for,
    build_suggestions,
    clean_window_title,
    key_terms,
    recent_question_from_memory,
    section_from_page,
    source_kind,
)
from mail_context import MailContextFinder, build_mail_context, mail_app_for
from a11y_context import prewarm_visible, read_selection_context, read_visible_text
from media_context import format_now_playing, now_playing
from providers import (
    AntigravityAdapter,
    ClaudeAdapter,
    CodexAdapter,
    ModelInfo,
    OPENAI_PRESETS,
    OpenAICompatAdapter,
    OpenCodeAdapter,
    ProviderAdapter,
    ProviderStatus,
    StreamCallbacks,
)
from providers.openai_compat_provider import is_local_port_open
from secrets import delete_api_key, store_api_key


ADAPTERS: dict[str, ProviderAdapter] = {
    "opencode": OpenCodeAdapter(),
    "antigravity": AntigravityAdapter(),
    "claude": ClaudeAdapter(),
    "codex": CodexAdapter(),
    "openai_compat": OpenAICompatAdapter(),
}

DEFAULT_PROVIDERS = [
    ("opencode", "opencode", "OpenCode", "", "", {}, True, 10),
    ("antigravity", "antigravity", "Antigravity", "", "", {}, True, 20),
    ("claude", "claude", "Claude", "", "", {}, True, 30),
    ("codex", "codex", "Codex", "", "", {}, True, 40),
    (
        "openai-default",
        "openai_compat",
        "OpenAI API",
        "https://api.openai.com/v1",
        "gpt-4o-mini",
        {"preset": "openai", "requires_api_key": True},
        True,
        50,
    ),
]

CACHE_TTL_MS = 10 * 60 * 1000  # 10 minutes

# Preference order when the fast lane is on "auto" (lowest latency first)
FAST_LANE_ORDER = ["groq", "gemini_openai", "openrouter", "ollama", "lmstudio", "openai", "custom"]

# Output cap for the initial answer; follow-ups get more room
FAST_MAX_TOKENS = 700
FOLLOWUP_MAX_TOKENS = 1600
HTML_TOKEN_FACTOR = 2.5

# Quick-ask (Ctrl+Alt+I): context size kept on the session and the first-send wait for it
QUICK_CONTEXT_CHARS = 12000
QUICK_CONTEXT_WAIT_S = 0.45
# LLM-written quick-ask chips: excerpt size and how long to wait before keeping the instant ones
SUGGEST_CONTEXT_CHARS = 1800
SUGGEST_LLM_TIMEOUT_S = 8.0

_TERMINAL_HINTS = ("terminal", "console", "kgx", "ptyxis", "kitty", "alacritty", "wezterm", "tilix",
                   "foot", "xterm", "konsole", "ghostty", "terminator")


def is_terminal_window(win: dict[str, Any] | None) -> bool:
    hay = f"{(win or {}).get('wm_class', '')} {(win or {}).get('gtk_app_id', '')}".lower()
    return any(h in hay for h in _TERMINAL_HINTS)


def _parse_chip_json(text: str) -> list[dict[str, str]]:
    """Parse the suggestion model's JSON array leniently (fences, extra prose, trailing commas)."""
    import json as _json

    m = re.search(r"\[[\s\S]*\]", text or "")
    if not m:
        return []
    raw = re.sub(r",\s*([\]}])", r"\1", m.group(0))
    try:
        items = _json.loads(raw)
    except Exception:
        return []
    chips: list[dict[str, str]] = []
    for it in items if isinstance(items, list) else []:
        if not isinstance(it, dict):
            continue
        label = re.sub(r"\s+", " ", str(it.get("label") or "")).strip()
        prompt = re.sub(r"\s+", " ", str(it.get("prompt") or label)).strip()
        if 2 <= len(label) and prompt:
            chips.append({"label": label if len(label) <= 34 else label[:33] + "…", "prompt": prompt[:500]})
        if len(chips) >= 4:
            break
    return chips


def _focus_passage(body: str, words: list[str], limit: int = 1500) -> str:
    """The `limit`-char window of `body` around the first query-word hit (whole body if short)."""
    if len(body) <= limit:
        return body
    low = body.lower()
    hits = [low.find(w) for w in words if low.find(w) >= 0]
    center = min(hits) if hits else 0
    start = max(0, center - limit // 3)
    return ("… " if start else "") + body[start:start + limit] + " …"


def _longest_line(text: str) -> str:
    lines = [ln.strip() for ln in (text or "").splitlines() if len(ln.strip()) >= 25]
    return max(lines, key=len)[:160] if lines else ""

log = logging.getLogger("aishot.timing")


class AIShotEngine:
    """Core orchestration engine coordinating provider auto-detection, model caches, and LLM turns."""

    def __init__(self, db: Database) -> None:
        self.db = db
        self.doc_context = DocumentContextManager(db)
        self.memory = MemoryManager(db)
        self.web_context = WebContextStore()
        self.mail_finder = MailContextFinder()
        self._ctx_pool = concurrent.futures.ThreadPoolExecutor(max_workers=2, thread_name_prefix="aishot-ctx")
        self._cancel_events: dict[str, threading.Event] = {}
        self._refresh_inflight: set[str] = set()
        self._fast_ready_cache: dict[str, tuple[float, bool]] = {}
        self._active_turns = 0
        self._quick_ready: dict[str, threading.Event] = {}
        self._lock = threading.Lock()
        self._seed_defaults()

    def is_doc_context_enabled(self) -> bool:
        return self.db.get_kv("doc_context_enabled", "1") == "1"

    def prewarm_context(self, windows: list[dict[str, Any]]) -> None:
        if self.is_doc_context_enabled():
            self.doc_context.prewarm_from_windows(windows)

    def _seed_defaults(self) -> None:
        existing = {c["id"] for c in self.db.list_provider_configs()}
        for pid, kind, name, base_url, def_model, extra, enabled, order in DEFAULT_PROVIDERS:
            if pid not in existing:
                adapter = ADAPTERS[kind]
                if not def_model:
                    # Pick fast local default without blocking on remote calls.
                    try:
                        def_model = adapter.probe({"id": pid, "kind": kind, "display_name": name}).default_model
                    except Exception:
                        def_model = ""
                self.db.upsert_provider_config(
                    provider_id=pid,
                    kind=kind,
                    display_name=name,
                    base_url=base_url,
                    default_model=def_model,
                    extra=extra,
                    enabled=enabled,
                    sort_order=order,
                )

    def get_adapter(self, kind: str) -> ProviderAdapter:
        return ADAPTERS.get(kind) or ADAPTERS["openai_compat"]

    # ------------------------------------------------------------------
    # Auto-detection & fast model discovery
    # ------------------------------------------------------------------

    def auto_detect_all(self, *, refresh_models: bool = True) -> list[dict[str, Any]]:
        """Concurrently probe all configured providers + local Ollama/LM Studio servers."""
        # Auto-discover running local OpenAI-compatible servers (Ollama, LM Studio)
        existing_urls = {(c.get("base_url") or "").rstrip("/") for c in self.db.list_provider_configs()}
        for preset_key, order in (("ollama", 60), ("lmstudio", 65)):
            preset = OPENAI_PRESETS[preset_key]
            url = preset["base_url"].rstrip("/")
            if url not in existing_urls and is_local_port_open(url, timeout=0.2):
                self.db.upsert_provider_config(
                    provider_id=f"local-{preset_key}",
                    kind="openai_compat",
                    display_name=preset["display_name"],
                    base_url=url,
                    default_model="",
                    extra={"preset": preset_key, "requires_api_key": False},
                    enabled=True,
                    sort_order=order,
                )

        configs = self.db.list_provider_configs()
        results: list[dict[str, Any]] = []

        def _probe_one(cfg: dict[str, Any]) -> dict[str, Any]:
            adapter = self.get_adapter(cfg["kind"])
            status = adapter.probe(cfg)
            cached, updated_at = self.db.get_cached_models(cfg["id"])

            if status.available and (
                not cached or (refresh_models and time.time() * 1000 - updated_at > CACHE_TTL_MS)
            ):
                try:
                    fresh = adapter.list_models(cfg, force_refresh=refresh_models)
                    if fresh:
                        self.db.replace_models_cache(cfg["id"], [m.to_dict() for m in fresh])
                        cached = [m.to_dict() for m in fresh]
                except Exception:
                    pass

            if not cfg.get("default_model") and cached:
                first_id = cached[0]["model_id"]
                self.db.set_provider_default_model(cfg["id"], first_id)
                status.default_model = first_id

            status.model_count = len(cached)
            out = status.to_dict()
            out["enabled"] = cfg["enabled"]
            out["sort_order"] = cfg["sort_order"]
            out["extra"] = cfg["extra"]
            return out

        with concurrent.futures.ThreadPoolExecutor(max_workers=8) as pool:
            futs = [pool.submit(_probe_one, c) for c in configs]
            for fut in futs:
                try:
                    results.append(fut.result(timeout=18))
                except Exception:
                    pass

        results.sort(key=lambda r: (r.get("sort_order", 100), r.get("display_name", "")))
        return results

    def list_providers_fast(self) -> list[dict[str, Any]]:
        """Instant (~2ms) provider list using SQLite cache + lightweight probe, warming stale caches in background."""
        configs = self.db.list_provider_configs()
        active_provider = self.get_active_provider_id()
        out: list[dict[str, Any]] = []

        def _quick(cfg: dict[str, Any]) -> dict[str, Any]:
            adapter = self.get_adapter(cfg["kind"])
            status = adapter.probe(cfg)
            cached, updated_at = self.db.get_cached_models(cfg["id"])
            status.model_count = len(cached)
            d = status.to_dict()
            d["enabled"] = cfg["enabled"]
            d["is_active"] = cfg["id"] == active_provider
            d["sort_order"] = cfg["sort_order"]
            # Kick off silent background refresh if empty or stale
            if status.available and (not cached or time.time() * 1000 - updated_at > CACHE_TTL_MS):
                self._schedule_bg_model_refresh(cfg)
            return d

        with concurrent.futures.ThreadPoolExecutor(max_workers=6) as pool:
            for res in pool.map(_quick, configs):
                out.append(res)

        out.sort(key=lambda r: (r.get("sort_order", 100), r.get("display_name", "")))
        return out

    def _schedule_bg_model_refresh(self, cfg: dict[str, Any]) -> None:
        pid = cfg["id"]
        with self._lock:
            if pid in self._refresh_inflight:
                return
            self._refresh_inflight.add(pid)

        def _worker() -> None:
            try:
                adapter = self.get_adapter(cfg["kind"])
                fresh = adapter.list_models(cfg, force_refresh=True)
                if fresh:
                    self.db.replace_models_cache(pid, [m.to_dict() for m in fresh])
                    if not cfg.get("default_model"):
                        self.db.set_provider_default_model(pid, fresh[0].model_id)
            except Exception:
                pass
            finally:
                with self._lock:
                    self._refresh_inflight.discard(pid)

        threading.Thread(target=_worker, daemon=True).start()

    def get_models(self, provider_id: str, *, force_refresh: bool = False) -> list[dict[str, Any]]:
        """Return models immediately from SQLite cache, refreshing synchronously if forced or empty."""
        cfg = self.db.get_provider_config(provider_id)
        if not cfg:
            return []

        cached, updated_at = self.db.get_cached_models(provider_id)
        if cached and not force_refresh:
            if time.time() * 1000 - updated_at > CACHE_TTL_MS:
                self._schedule_bg_model_refresh(cfg)
            return cached

        adapter = self.get_adapter(cfg["kind"])
        fresh = adapter.list_models(cfg, force_refresh=force_refresh)
        if fresh:
            dicts = [m.to_dict() for m in fresh]
            self.db.replace_models_cache(provider_id, dicts)
            if not cfg.get("default_model"):
                self.db.set_provider_default_model(provider_id, dicts[0]["model_id"])
            return dicts
        return cached

    def one_click_connect(self, provider_id: str) -> tuple[bool, str, list[dict[str, Any]]]:
        """Connect/verify a provider and immediately populate its models cache."""
        cfg = self.db.get_provider_config(provider_id)
        if not cfg:
            return False, f"Unknown provider: {provider_id}", []
        adapter = self.get_adapter(cfg["kind"])
        ok, msg = adapter.one_click_connect(cfg)
        models = self.get_models(provider_id, force_refresh=True)
        if models and not cfg.get("default_model"):
            self.db.set_provider_default_model(provider_id, models[0]["model_id"])
        return ok, msg, models

    def add_openai_profile(
        self,
        *,
        profile_id: str | None = None,
        display_name: str,
        base_url: str,
        api_key: str,
        default_model: str = "",
        preset: str = "custom",
        requires_api_key: bool = True,
    ) -> dict[str, Any]:
        pid = profile_id or f"api-{uuid.uuid4().hex[:8]}"
        self.db.upsert_provider_config(
            provider_id=pid,
            kind="openai_compat",
            display_name=display_name.strip() or "Custom API",
            base_url=base_url.strip().rstrip("/"),
            default_model=default_model.strip(),
            extra={"preset": preset, "requires_api_key": requires_api_key},
            enabled=True,
            sort_order=70,
        )
        if api_key.strip():
            store_api_key(pid, api_key.strip())
        elif not requires_api_key:
            delete_api_key(pid)

        ok, msg, models = self.one_click_connect(pid)
        return {"provider_id": pid, "connected": ok, "message": msg, "models": models}

    def remove_provider(self, provider_id: str) -> None:
        delete_api_key(provider_id)
        self.db.delete_provider_config(provider_id)

    # ------------------------------------------------------------------
    # Active selection state
    # ------------------------------------------------------------------

    def get_active_provider_id(self) -> str:
        saved = self.db.get_kv("active_provider", "")
        if saved and self.db.get_provider_config(saved):
            return saved
        # Pick best available provider automatically
        for candidate in ("opencode", "antigravity", "claude", "codex", "openai-default"):
            cfg = self.db.get_provider_config(candidate)
            if cfg and cfg.get("enabled"):
                st = self.get_adapter(cfg["kind"]).probe(cfg)
                if st.connected:
                    self.db.set_kv("active_provider", candidate)
                    return candidate
        return "opencode"

    def get_active_model_id(self, provider_id: str | None = None) -> str:
        pid = provider_id or self.get_active_provider_id()
        cfg = self.db.get_provider_config(pid)
        if cfg and cfg.get("default_model"):
            return cfg["default_model"]
        models = self.get_models(pid, force_refresh=False)
        if models:
            mid = models[0]["model_id"]
            self.db.set_provider_default_model(pid, mid)
            return mid
        return ""

    # ------------------------------------------------------------------
    # Fast lane: direct streaming HTTP provider used for <=2 s answers
    # ------------------------------------------------------------------

    def answer_style(self) -> str:
        return self.db.get_kv("answer_style", "fast")

    def render_format(self) -> str:
        """"auto" lets the LLM pick Markdown or HTML per answer; "html" forces HTML; "markdown" forces Markdown."""
        fmt = self.db.get_kv("render_format", "auto")
        return fmt if fmt in ("auto", "html", "markdown") else "auto"

    def get_fast_lane(self, *, needs_vision: bool = False) -> tuple[str, str] | None:
        """Return (provider_id, model_id) for the fast lane, or None when nothing usable is configured.

        Uses the explicit Settings choice when set; otherwise the first ready provider in
        FAST_LANE_ORDER (Groq, Gemini, OpenRouter, local Ollama/LM Studio, other API profiles).
        """
        mode = self.db.get_kv("fast_lane_provider", "auto")
        if mode == "off":
            return None
        configs = [c for c in self.db.list_provider_configs() if c.get("enabled") and c["kind"] == "openai_compat"]
        if mode not in ("", "auto"):
            configs = [c for c in configs if c["id"] == mode]

        def _rank(cfg: dict[str, Any]) -> int:
            preset = (cfg.get("extra") or {}).get("preset", "custom")
            return FAST_LANE_ORDER.index(preset) if preset in FAST_LANE_ORDER else len(FAST_LANE_ORDER)

        now = time.monotonic()
        for cfg in sorted(configs, key=_rank):
            ready = self._fast_ready_cache.get(cfg["id"])
            if ready is None or now - ready[0] > 15.0:
                st = self.get_adapter(cfg["kind"]).probe(cfg)
                ready = (now, bool(st.connected))
                self._fast_ready_cache[cfg["id"]] = ready
            if not ready[1]:
                continue
            mid = self.db.get_kv(f"fast_lane_model:{cfg['id']}", "") or cfg.get("default_model") or ""
            if not mid:
                preset = (cfg.get("extra") or {}).get("preset", "")
                mid = OPENAI_PRESETS.get(preset, {}).get("default_model", "")
            if not mid:
                cached, _ = self.db.get_cached_models(cfg["id"])
                mid = cached[0]["model_id"] if cached else ""
            if not mid:
                continue
            if needs_vision:
                cached, _ = self.db.get_cached_models(cfg["id"])
                info = next((m for m in cached if m["model_id"] == mid), None)
                if info is not None and not info.get("supports_vision", True):
                    continue
            return cfg["id"], mid
        return None

    def set_fast_lane(self, provider_id: str, model_id: str = "") -> None:
        self.db.set_kv("fast_lane_provider", provider_id or "auto")
        if provider_id not in ("", "auto", "off") and model_id:
            self.db.set_kv(f"fast_lane_model:{provider_id}", model_id)

    def resolve_capture_provider(self, *, needs_vision: bool, explicit_pid: str = "", explicit_mid: str = "") -> tuple[str, str]:
        if explicit_pid:
            return explicit_pid, explicit_mid or self.get_active_model_id(explicit_pid)
        use_fast_for_shots = self.db.get_kv("fast_lane_for_screenshots", "1") == "1"
        if use_fast_for_shots or not needs_vision:
            fast = self.get_fast_lane(needs_vision=needs_vision)
            if fast:
                return fast
        pid = self.get_active_provider_id()
        return pid, self.get_active_model_id(pid)

    def measure_fast_lane_latency(self) -> str:
        """One tiny streaming request; reports time to first token and total."""
        fast = self.get_fast_lane()
        if not fast:
            pid = self.get_active_provider_id()
            fast = (pid, self.get_active_model_id(pid))
        pid, mid = fast
        cfg = self.db.get_provider_config(pid)
        if not cfg:
            return f"Provider {pid} not configured"
        cfg = dict(cfg)
        cfg["_max_tokens"] = 16
        cfg["_fast"] = True
        adapter = self.get_adapter(cfg["kind"])
        t0 = time.monotonic()
        first: list[float] = []
        box: dict[str, str] = {}
        done = threading.Event()
        cb = StreamCallbacks(
            on_delta=lambda _c: first or first.append(time.monotonic() - t0),
            on_status=lambda _s: None,
            on_done=lambda _t, _s, _ms: done.set(),
            on_error=lambda e: (box.__setitem__("err", e), done.set()),
        )
        threading.Thread(
            target=adapter.run_turn,
            args=(cfg, mid, "Reply with the single word: ready", [], [], "", cb, threading.Event()),
            daemon=True,
        ).start()
        if not done.wait(60.0):
            return f"{pid} • {mid}: no reply after 60 s"
        if box.get("err"):
            return f"{pid} • {mid}: {box['err'][:120]}"
        total = time.monotonic() - t0
        ft = f"{first[0]:.2f}s" if first else "n/a"
        return f"{pid} • {mid}: first token {ft}, total {total:.2f}s"

    def prewarm_provider(self, *, needs_vision: bool = True) -> None:
        """Open the provider connection/session while the user is still selecting."""

        def _worker() -> None:
            try:
                pid, mid = self.resolve_capture_provider(needs_vision=needs_vision)
                cfg = self.db.get_provider_config(pid)
                if cfg:
                    self.get_adapter(cfg["kind"]).prewarm(cfg, mid)
            except Exception:
                pass

        threading.Thread(target=_worker, daemon=True).start()

    def set_selection(self, provider_id: str, model_id: str = "") -> dict[str, str]:
        cfg = self.db.get_provider_config(provider_id)
        if not cfg:
            raise ValueError(f"Unknown provider: {provider_id}")
        self.db.set_kv("active_provider", provider_id)
        if model_id:
            self.db.set_provider_default_model(provider_id, model_id)
            self.db.mark_model_recent(provider_id, model_id)
        else:
            model_id = self.get_active_model_id(provider_id)
        return {"provider_id": provider_id, "model_id": model_id}

    # ------------------------------------------------------------------
    # Capture & follow-up turn execution
    # ------------------------------------------------------------------

    def create_capture_session(
        self,
        full_image_path: str,
        crop_image_path: str,
        selection: dict[str, Any],
        *,
        provider_id: str = "",
        model_id: str = "",
        preset: str = "auto",
        custom_instruction: str = "",
    ) -> tuple[str, int, list[str], str]:
        """Synchronous variant (used by tests): creates the session and prepares everything."""
        sid, msg_id = self.begin_capture_session(
            full_image_path, crop_image_path, selection,
            provider_id=provider_id, model_id=model_id, custom_instruction=custom_instruction,
        )
        images, prompt = self.prepare_capture_turn(
            sid, full_image_path, crop_image_path, selection, preset=preset, custom_instruction=custom_instruction
        )
        return sid, msg_id, images, prompt

    def begin_capture_session(
        self,
        full_image_path: str,
        crop_image_path: str,
        selection: dict[str, Any],
        *,
        provider_id: str = "",
        model_id: str = "",
        custom_instruction: str = "",
    ) -> tuple[str, int]:
        """Fast path (<5 ms): pick provider and create DB rows so the popup can open immediately."""
        pid, mid = self.resolve_capture_provider(
            needs_vision=True, explicit_pid=provider_id, explicit_mid=model_id
        )
        sid = uuid.uuid4().hex
        stored_sel = dict(selection)
        stored_sel.pop("windows", None)
        self.db.create_session(
            provider_id=pid,
            model_id=mid,
            full_image_path=full_image_path,
            crop_image_path=crop_image_path,
            annotated_image_path="",
            selection=stored_sel,
            title="Analyzing selection...",
            session_id=sid,
        )
        display_user_text = custom_instruction.strip() if custom_instruction.strip() else (
            "Click selection analysis" if selection.get("is_single_click") else "Area selection analysis"
        )
        self.db.add_message(
            sid,
            role="user",
            content=display_user_text,
            attachments=[
                {"kind": "full", "path": full_image_path},
                {"kind": "crop", "path": crop_image_path},
            ],
            status="done",
        )
        assistant_msg_id = self.db.add_message(sid, role="assistant", content="", status="streaming")
        return sid, assistant_msg_id

    def prepare_capture_turn(
        self,
        session_id: str,
        full_image_path: str,
        crop_image_path: str,
        selection: dict[str, Any],
        *,
        preset: str = "auto",
        custom_instruction: str = "",
    ) -> tuple[list[str], str]:
        """Slow path (run off the UI thread): JPEG images, workspace/doc context, memory, prompt."""
        t0 = time.monotonic()
        sid = session_id
        work_dir = get_captures_dir() / sid
        llm_full, llm_crop, annotated_path = prepare_llm_images(
            full_image_path, crop_image_path, selection, work_dir
        )
        t_img = time.monotonic()

        ws_ctx: dict[str, Any] | None = None
        if self.is_doc_context_enabled():
            ws_ctx = self.doc_context.build_capture_context(selection, deadline_ms=150)
        t_ctx = time.monotonic()

        pdoc = (ws_ctx or {}).get("primary_doc") or {}
        mem_ctx = self.memory.retrieve_context(
            query_hint=custom_instruction or pdoc.get("file_name", ""),
            active_app=(ws_ctx or {}).get("active_app", ""),
            doc_name=pdoc.get("file_name", ""),
        )

        # Save lightweight context metadata inside selection JSON (without large text blobs)
        stored_sel = dict(selection)
        stored_sel.pop("windows", None)
        if ws_ctx:
            stored_sel["doc_context"] = {
                "active_app": ws_ctx.get("active_app", ""),
                "active_window_title": ws_ctx.get("active_window_title", ""),
                "open_files": ws_ctx.get("open_files", []),
                "primary_doc": {
                    "file_path": pdoc.get("file_path", ""),
                    "file_name": pdoc.get("file_name", ""),
                    "unit_desc": pdoc.get("unit_desc", ""),
                    "cur_page": pdoc.get("cur_page", 1),
                }
                if pdoc
                else None,
            }

        prompt = build_initial_prompt(
            selection,
            preset=preset,
            custom_instruction=custom_instruction or self.db.get_kv("custom_system_prompt", ""),
            workspace_ctx=ws_ctx,
            memory_text=mem_ctx["formatted"],
            style=self.answer_style(),
            render_format=self.render_format(),
        )
        self.db.update_session_media(sid, annotated_image_path=annotated_path, selection=stored_sel)
        log.info(
            "capture %s prep: images=%dms context=%dms total=%dms",
            sid[:8], (t_img - t0) * 1000, (t_ctx - t_img) * 1000, (time.monotonic() - t0) * 1000,
        )

        llm_images = [p for p in (llm_full, llm_crop) if p]
        return llm_images, prompt

    def begin_text_selection_session(
        self, selected_text: str, meta: dict[str, Any]
    ) -> tuple[str, int, str, str]:
        """Create a session for highlighted text. Returns (sid, msg_id, provider_id, model_id)."""
        pid, mid = self.resolve_capture_provider(needs_vision=bool(self._valid_window_image(meta)))
        sid = uuid.uuid4().hex
        stored = {
            "mode": "text",
            "x": int(meta.get("x", 0)),
            "y": int(meta.get("y", 0)),
            "w": 1,
            "h": 1,
            "selected_text": cap_selection(selected_text),
            "doc_context": {
                "active_app": (meta.get("window") or {}).get("wm_class", ""),
                "active_window_title": (meta.get("window") or {}).get("title", ""),
                "open_files": [],
                "primary_doc": None,
            },
        }
        self.db.create_session(
            provider_id=pid,
            model_id=mid,
            selection=stored,
            title="Explaining selection...",
            session_id=sid,
        )
        preview = selected_text.strip()
        preview = preview if len(preview) <= 400 else preview[:400] + "…"
        self.db.add_message(sid, role="user", content=f"Selected text: “{preview}”", status="done")
        msg_id = self.db.add_message(sid, role="assistant", content="", status="streaming")
        return sid, msg_id, pid, mid

    def is_email_storage_allowed(self) -> bool:
        return self.db.get_kv("allow_email_storage", "1") == "1"

    def is_a11y_context_enabled(self) -> bool:
        return self.db.get_kv("a11y_context_enabled", "1") == "1"

    @staticmethod
    def _valid_window_image(meta: dict[str, Any]) -> str:
        path = str(meta.get("window_image") or "")
        if not path:
            return ""
        try:
            real = Path(path).resolve()
            captures = get_captures_dir().resolve()
        except OSError:
            return ""
        # Only accept snapshots the extension wrote into our own captures directory
        if captures in real.parents and real.is_file() and real.stat().st_size > 0:
            return str(real)
        return ""

    def gather_selection_context(self, selected_text: str, meta: dict[str, Any]) -> tuple[dict[str, Any], list[str]]:
        """Pick the best context source for highlighted text, fastest/most exact first:
        1. browser add-on page section, 2. open document file, 3. mail store (or window snapshot when
        mail access is off), 4. accessibility tree of the focused app. Returns (context, images)."""
        win = meta.get("window") or {}
        base: dict[str, Any] = {"app": win.get("wm_class", ""), "window_title": win.get("title", "")}
        if not self.is_doc_context_enabled():
            return base, []

        web = self.web_context.build_context(selected_text, win)
        if web:
            return web, []

        # Start the accessibility read in parallel (it costs ~100-250 ms of cross-process calls)
        # so it never adds to the file/mail lookup time when those come up empty.
        a11y_future: concurrent.futures.Future[str] | None = None
        if self.is_a11y_context_enabled() and win.get("pid") and not mail_app_for(win):
            a11y_future = self._ctx_pool.submit(
                read_selection_context, int(win["pid"]), selected_text, 0.3
            )

        def _a11y_hint() -> str:
            if a11y_future is None:
                return ""
            try:
                return a11y_future.result(timeout=0.35)
            except Exception:
                return ""

        ctx = self.doc_context.build_selection_context(
            selected_text, win, deadline_ms=350, hint_text=_a11y_hint
        )
        if ctx.get("text"):
            return ctx, []
        ctx = {**base, **{k: v for k, v in ctx.items() if v}}

        mail_app = mail_app_for(win)
        if mail_app:
            if self.is_email_storage_allowed():
                hit = self.mail_finder.find(selected_text, mail_app, deadline_s=0.4)
                if hit:
                    return build_mail_context(hit, win), []
            else:
                snap = self._valid_window_image(meta)
                if snap:
                    try:
                        from PIL import Image

                        with Image.open(snap) as im:
                            jpg = _save_llm_jpeg(im, CROP_MAX_SIDE, Path(snap).with_name("window.jpg"))
                        ctx["has_window_image"] = True
                        return ctx, [jpg]
                    except Exception:
                        pass

        if self.is_a11y_context_enabled() and win.get("pid"):
            text = _a11y_hint() if a11y_future is not None else read_selection_context(
                int(win["pid"]), selected_text, 0.3
            )
            if text:
                ctx.update(
                    text=text,
                    scope_desc="surrounding text read from the app's window",
                    location=ctx.get("location") or "",
                )
        return ctx, []

    def prepare_text_selection_turn(
        self, session_id: str, selected_text: str, meta: dict[str, Any]
    ) -> tuple[list[str], str]:
        t0 = time.monotonic()
        ctx, images = self.gather_selection_context(selected_text, meta)
        mem_ctx = self.memory.retrieve_context(
            query_hint=selected_text[:200],
            active_app=ctx.get("app", ""),
            doc_name=ctx.get("file_name", ""),
        )
        prompt = build_selection_prompt(
            cap_selection(selected_text),
            context=ctx,
            custom_instruction=self.db.get_kv("custom_system_prompt", ""),
            memory_text=mem_ctx["formatted"],
            style=self.answer_style(),
            render_format=self.render_format(),
        )
        session = self.db.get_session(session_id) or {}
        stored = dict(session.get("selection") or {})
        stored["doc_context"] = {
            "active_app": ctx.get("app", ""),
            "active_window_title": ctx.get("window_title", ""),
            "open_files": [ctx["file_path"]] if ctx.get("file_path") else [],
            "primary_doc": {
                "file_path": ctx.get("file_path", ""),
                "file_name": ctx.get("file_name", ""),
                "unit_desc": ctx.get("location", ""),
                "cur_page": 1,
            }
            if ctx.get("file_path")
            else None,
        }
        self.db.update_session_media(session_id, selection=stored)
        if ctx.get("file_path"):
            self.doc_context.index_files_async([ctx["file_path"]])
        log.info(
            "text-selection %s prep: context=%dms (%s, %d chars) images=%d prompt=%d chars",
            session_id[:8], (time.monotonic() - t0) * 1000, ctx.get("scope_desc") or "no context",
            len(ctx.get("text") or ""), len(images), len(prompt),
        )
        if images:
            self.db.update_session_full_image(session_id, images[0])
        return images, prompt

    def run_session_turn_async(
        self,
        session_id: str,
        assistant_msg_id: int,
        prompt: str,
        images: list[str],
        *,
        provider_id: str = "",
        model_id: str = "",
        on_delta: Callable[[str], None],
        on_status: Callable[[str], None],
        on_done: Callable[[str, int], None],
        on_error: Callable[[str], None],
    ) -> None:
        session = self.db.get_session(session_id)
        if not session:
            on_error("Session not found")
            return

        pid = provider_id or session["provider_id"]
        mid = model_id or session["model_id"]
        cfg = self.db.get_provider_config(pid)
        if not cfg:
            on_error(f"Provider '{pid}' is not configured")
            return

        adapter = self.get_adapter(cfg["kind"])
        cancel_ev = threading.Event()
        with self._lock:
            old = self._cancel_events.get(session_id)
            if old:
                old.set()
            self._cancel_events[session_id] = cancel_ev

        # Per-turn knobs passed to adapters via private config keys
        is_followup = any(m.get("role") == "assistant" and m.get("status") == "done" for m in session.get("messages", []))
        cfg = dict(cfg)
        if self.answer_style() == "fast":
            cap = FOLLOWUP_MAX_TOKENS if is_followup else FAST_MAX_TOKENS
            # HTML markup and SVG diagrams cost several times more tokens than the same Markdown answer
            if self.render_format() != "markdown":
                cap = int(cap * HTML_TOKEN_FACTOR)
            cfg["_max_tokens"] = cap
        cfg["_fast"] = self.answer_style() == "fast"
        t_start = time.monotonic()
        first_token_ms: list[int] = []
        with self._lock:
            self._active_turns += 1
        finished = threading.Event()

        def _end_turn() -> None:
            if not finished.is_set():
                finished.set()
                with self._lock:
                    self._active_turns = max(0, self._active_turns - 1)

        # Prior messages excluding the current streaming assistant placeholder
        history = [
            m for m in session.get("messages", [])
            if m["id"] != assistant_msg_id and m.get("status") == "done"
        ]
        # The newest user message is what `prompt` expands; replaying it too would send it twice
        if history and history[-1].get("role") == "user":
            history.pop()

        accumulated: list[str] = []

        def _cb_delta(chunk: str) -> None:
            if not first_token_ms:
                first_token_ms.append(int((time.monotonic() - t_start) * 1000))
                log.info("turn %s %s/%s first token after %dms", session_id[:8], pid, mid, first_token_ms[0])
            accumulated.append(chunk)
            on_delta(chunk)

        def _cb_done(full_text: str, provider_sid: str, latency_ms: int) -> None:
            _end_turn()
            final = full_text or "".join(accumulated).strip()
            log.info(
                "turn %s done: first_token=%sms total=%dms chars=%d",
                session_id[:8], first_token_ms[0] if first_token_ms else "-", latency_ms, len(final),
            )
            self.db.update_message(
                assistant_msg_id,
                content=final,
                status="done",
                latency_ms=latency_ms,
            )
            title = session.get("title") or ""
            if not title or title in ("Analyzing selection...", "Explaining selection...", "Quick question"):
                import re as _re

                stripped = _re.sub(r"<style\b[^>]*>[\s\S]*?</style>", " ", final, flags=_re.IGNORECASE)
                stripped = _re.sub(r"<svg\b[^>]*>[\s\S]*?</svg>", " ", stripped, flags=_re.IGNORECASE)
                stripped = _re.sub(r"<[^>]+>", " ", stripped)
                stripped = _re.sub(r"\s+", " ", stripped).strip("#* `")
                title = (stripped[:68] + "…") if len(stripped) > 68 else (stripped or "AIShot Capture")
            self.db.update_session(
                session_id,
                provider_id=pid,
                model_id=mid,
                provider_session_id=provider_sid or session.get("provider_session_id", ""),
                title=title,
            )
            self.db.mark_model_recent(pid, mid)

            # Record Short-Term memory episode & trigger async Long-Term consolidation if threshold reached
            sel_meta = session.get("selection") or {}
            dctx = sel_meta.get("doc_context") or {}
            pdoc = dctx.get("primary_doc") or {}
            qctx = sel_meta.get("quick_context") or {}
            if not dctx.get("active_app") and qctx.get("app"):
                dctx = {**dctx, "active_app": qctx["app"]}
            user_q = next(
                (m.get("content", "") for m in reversed(session.get("messages") or []) if m.get("role") == "user"),
                "",
            )
            self.memory.record_episode_async(
                session_id=session_id,
                app_name=dctx.get("active_app") or "",
                doc_path=pdoc.get("file_path") or "",
                doc_name=pdoc.get("file_name") or "",
                question=user_q,
                answer=final,
                consolidate_runner=self._make_bg_llm_runner(),
            )
            on_done(final, latency_ms)

        def _cb_error(err_msg: str) -> None:
            _end_turn()
            partial = "".join(accumulated).strip()
            self.db.update_message(
                assistant_msg_id,
                content=partial,
                status="error",
                error_text=err_msg,
            )
            on_error(err_msg)

        callbacks = StreamCallbacks(
            on_delta=_cb_delta,
            on_status=on_status,
            on_done=_cb_done,
            on_error=_cb_error,
        )

        def _worker() -> None:
            try:
                adapter.run_turn(
                    cfg,
                    mid,
                    prompt,
                    images,
                    history,
                    session.get("provider_session_id", ""),
                    callbacks,
                    cancel_ev,
                )
            except Exception as exc:
                _cb_error(str(exc))

        threading.Thread(target=_worker, daemon=True).start()

    def cancel_session(self, session_id: str) -> None:
        with self._lock:
            ev = self._cancel_events.get(session_id)
            if ev:
                ev.set()

    def build_quick_suggestions(self, meta: dict[str, Any]) -> tuple[list[dict[str, str]], dict[str, Any]]:
        """Quick-ask context + personalized starter chips from what the user was doing right before.

        Sources, fastest/most exact first (all bounded, ~5-250 ms total):
        - browser: page section the add-on pushed for the same tab (title match)
        - open file: position from the on-screen text (accessibility) matched against the cached
          file, else the viewer's saved page; whole file when small, current unit ±1 when large
        - mail: the open message via the local mail store (when allowed)
        - media players: MPRIS now-playing metadata
        - any other app: its visible text via accessibility
        - visual-only apps: the window snapshot the extension took (title + image)
        """
        t0 = time.monotonic()
        win = meta.get("window") or {}
        selection = cap_selection(str(meta.get("selection") or ""))[:1200]
        ctx: dict[str, Any] = {"app": win.get("wm_class", ""), "window_title": win.get("title", "")}
        facts: dict[str, Any] = {"selection": selection}
        pid = int(win.get("pid") or 0)
        kind_hint = ""

        # Visible text is read in parallel with file lookup; whichever path needs it waits briefly.
        vis_future: concurrent.futures.Future[str] | None = None
        if self.is_a11y_context_enabled() and pid and not is_browser_window(win):
            vis_future = self._ctx_pool.submit(read_visible_text, pid, 0.25)

        def _visible() -> str:
            if vis_future is None:
                return ""
            try:
                return vis_future.result(timeout=0.3)
            except Exception:
                return ""

        # The PRIMARY selection is system-wide. Newer extension builds say whether it was made in this
        # window; otherwise accept it only if this app reports it as selected / shows it on screen.
        if selection and not meta.get("selection_verified"):
            sel_probe = re.sub(r"\s+", " ", selection[:80]).strip().lower()[:40]

            def _contains(txt: str) -> bool:
                return bool(txt) and sel_probe in re.sub(r"\s+", " ", txt).lower()

            # Visible text is already being read; only ask the app for its selection if that misses
            if not _contains(_visible()) and not (pid and _contains(read_selection_context(pid, selection, 0.12))):
                selection = ""
                facts["selection"] = ""

        web = self.web_context.for_window(win, max_age_s=600) if is_browser_window(win) else None
        if web:
            kind_hint = "web"
            facts["heading"] = web.get("heading", "")
            ctx.update(
                text="\n\n".join(x for x in (web.get("heading", ""), web.get("context", "")) if x),
                scope_desc=f"page section from {web.get('url', '')[:200]}",
                url=web.get("url", ""),
                window_title=web.get("title") or ctx["window_title"],
                source="browser page",
            )
            if not selection and web.get("selected"):
                facts["selection"] = selection = web["selected"][:1200]
        elif is_browser_window(win):
            kind_hint = "web"

        media = None
        if not ctx.get("text") and self.is_doc_context_enabled() and pid:
            if selection:
                doc_ctx = self.doc_context.build_selection_context(selection, win, deadline_ms=150)
                if doc_ctx.get("text"):
                    ctx.update({k: v for k, v in doc_ctx.items() if v}, source="open file (selection)")
            else:
                qc = self.doc_context.build_quick_context(win, visible_text=_visible, deadline_ms=200)
                if qc.get("file_path"):
                    ctx.update({k: v for k, v in qc.items() if v and k != "section"})
                    ctx["source"] = f"open file ({qc.get('position_source') or 'start of file'})"
                    if qc.get("section"):
                        facts["section"] = section_from_page(qc["section"])

        if not ctx.get("text") and mail_app_for(win) and self.is_email_storage_allowed():
            vis = _visible()
            probe = selection or _longest_line(vis)
            hit = self.mail_finder.find(probe, mail_app_for(win), deadline_s=0.3) if probe else None
            if not hit:
                hit = self.mail_finder.find_by_subject(win.get("title", ""), mail_app_for(win))
            if hit:
                mctx = build_mail_context(hit, win)
                ctx.update(text=mctx["text"], location=mctx["location"], scope_desc=mctx["scope_desc"], source="mail store")

        if not ctx.get("text"):
            media = now_playing(pid) if pid else None
            if media:
                kind_hint = "media"
                ctx.update(text=format_now_playing(media), scope_desc="now playing", source="media player")
                facts["media"] = media

        if not ctx.get("text") and not is_terminal_window(win):
            vis = _visible()
            if vis:
                ctx.update(text=vis, scope_desc="text visible in the window", source="on-screen text")

        snap = self._valid_window_image(meta)
        if snap and not ctx.get("text"):
            try:
                from PIL import Image

                with Image.open(snap) as im:
                    ctx["window_image"] = _save_llm_jpeg(im, CROP_MAX_SIDE, Path(snap).with_name("window.jpg"))
                ctx["source"] = "window snapshot"
                kind_hint = kind_hint or "visual"
            except Exception:
                pass

        # "Continue: <last question>" only when it was asked in this same app/file
        recent = self.db.list_short_memories(limit=3)
        here_app = (win.get("wm_class") or "").lower()
        here_doc = ctx.get("file_name", "")
        if recent and time.time() * 1000 - recent[0]["created_at"] < 30 * 60 * 1000:
            r = recent[0]
            same_doc = bool(here_doc) and r.get("doc_name") == here_doc
            same_app = bool(here_app) and (r.get("app_name") or "").lower() == here_app
            if same_doc or (same_app and not r.get("doc_name")):
                facts["recent_question"] = recent_question_from_memory(r.get("summary", ""))

        kind = kind_hint if kind_hint in ("web", "media", "visual") else source_kind(win, ctx.get("file_name", ""))
        subject = ""
        if kind == "mail":
            m = re.search(r"^Subject: (.+)$", ctx.get("text", ""), flags=re.M)
            subject = (m.group(1) if m else "") or clean_window_title(win.get("title", ""))
            subject = re.sub(r"^(re|fw|fwd)\s*:\s*", "", subject, flags=re.I)
            subject = re.sub(r"^\[[^\]]{1,40}\]\s*", "", subject)
        elif kind != "media":
            subject = clean_window_title(ctx.get("window_title") or win.get("title", ""), app_label_for(win))
            if subject and ctx.get("file_name") and subject.lower() == ctx["file_name"].lower():
                subject = ""
        body_for_terms = ctx.get("text", "") if kind not in ("media", "terminal") else ""
        facts.update(
            kind=kind,
            location=ctx.get("location", ""),
            file_name=ctx.get("file_name", ""),
            subject=subject,
            terms=key_terms(body_for_terms) if body_for_terms else [],
            app_label=app_label_for(win),
        )
        chips = build_suggestions(facts)
        if selection:
            ctx["selected_text"] = selection
        ctx["kind"] = facts["kind"]
        log.info(
            "quick-ask context in %dms: kind=%s source=%s location=%s chars=%d chips=%d",
            (time.monotonic() - t0) * 1000, facts["kind"], ctx.get("source", "-"), ctx.get("location", "-"),
            len(ctx.get("text") or ""), len(chips),
        )
        return chips, ctx

    def attach_quick_context(self, session_id: str, ctx: dict[str, Any]) -> None:
        session = self.db.get_session(session_id) or {}
        stored = dict(session.get("selection") or {})
        stored["quick_context"] = {
            k: ctx.get(k, "")
            for k in (
                "app", "window_title", "file_name", "file_path", "location", "scope_desc", "url",
                "selected_text", "source", "kind", "window_image",
            )
        }
        stored["quick_context"]["text"] = (ctx.get("text") or "")[:QUICK_CONTEXT_CHARS]
        stored["quick_context_ready"] = True
        if ctx.get("file_path"):
            # Enables whole-file retrieval (FTS5) for every question in this chat
            stored["doc_context"] = {
                "active_app": ctx.get("app", ""),
                "active_window_title": ctx.get("window_title", ""),
                "open_files": [ctx["file_path"]],
                "primary_doc": {"file_path": ctx["file_path"], "file_name": ctx.get("file_name", ""),
                                "unit_desc": ctx.get("location", ""), "cur_page": 1},
            }
        self.db.update_session_media(session_id, selection=stored)
        with self._lock:
            ev = self._quick_ready.pop(session_id, None)
        if ev:
            ev.set()

    # ------------------------------------------------------------------
    # Default provider for quick-ask starter suggestions
    # ------------------------------------------------------------------

    def get_suggestion_provider(self) -> tuple[str, str] | None:
        """(provider_id, model_id) used to write quick-ask chips, or None for instant rule-based only."""
        pid = self.db.get_kv("suggest_provider", "")
        if not pid or pid == "off":
            return None
        cfg = self.db.get_provider_config(pid)
        if not cfg or not cfg.get("enabled"):
            return None
        mid = self.db.get_kv("suggest_model", "") or cfg.get("default_model") or self.get_active_model_id(pid)
        return (pid, mid) if mid else None

    def set_suggestion_provider(self, provider_id: str, model_id: str = "") -> None:
        self.db.set_kv("suggest_provider", provider_id or "off")
        self.db.set_kv("suggest_model", model_id if provider_id and provider_id != "off" else "")

    def llm_quick_suggestions(
        self, ctx: dict[str, Any], base_chips: list[dict[str, str]], *, timeout_s: float = SUGGEST_LLM_TIMEOUT_S
    ) -> list[dict[str, str]] | None:
        """Ask the chosen suggestion provider for 4 starter chips. Returns None on timeout/failure
        (the instant rule-based chips stay). Only short context is sent so it stays fast."""
        choice = self.get_suggestion_provider()
        if not choice:
            return None
        pid, mid = choice
        cfg = self.db.get_provider_config(pid)
        if not cfg:
            return None
        cfg = dict(cfg)
        cfg["_max_tokens"] = 220
        cfg["_fast"] = True
        adapter = self.get_adapter(cfg["kind"])

        where = ", ".join(
            x for x in (
                f"app: {ctx['app']}" if ctx.get("app") else "",
                f"window: {ctx['window_title']}" if ctx.get("window_title") else "",
                f"file: {ctx['file_name']}" if ctx.get("file_name") else "",
                ctx.get("location", ""),
            ) if x
        )
        sample = re.sub(r"\s+", " ", (ctx.get("text") or ""))[:SUGGEST_CONTEXT_CHARS]
        selected = (ctx.get("selected_text") or "")[:400]
        prompt = (
            "You write 4 short starter questions for a study/work assistant popup, based on what the user "
            "has open right now. Each must be specific to this content (name the actual topic, term, email "
            "subject, function, song...), useful, and answerable from it.\n"
            "Return ONLY a JSON array of 4 objects: {\"label\": \"<= 28 chars, chip text\", \"prompt\": "
            "\"full question to send\"}. No prose, no code fences.\n\n"
            f"Context: {where or 'unknown app'}\n"
            + (f"Selected text: {selected}\n" if selected else "")
            + (f"Visible content (excerpt): {sample}\n" if sample else "")
            + ("Fallback ideas (improve on them): " + "; ".join(c["label"] for c in base_chips[:4]) if base_chips else "")
        )

        done = threading.Event()
        box: dict[str, str] = {}
        cancel = threading.Event()
        cb = StreamCallbacks(
            on_delta=lambda _c: None,
            on_status=lambda _s: None,
            on_done=lambda txt, _sid, _ms: (box.__setitem__("txt", txt), done.set()),
            on_error=lambda e: (box.__setitem__("err", e), done.set()),
        )
        t0 = time.monotonic()
        threading.Thread(
            target=adapter.run_turn, args=(cfg, mid, prompt, [], [], "", cb, cancel), daemon=True
        ).start()
        if not done.wait(timeout_s):
            cancel.set()
            log.info("quick-ask LLM suggestions timed out after %.1fs (%s/%s)", timeout_s, pid, mid)
            return None
        chips = _parse_chip_json(box.get("txt", ""))
        log.info(
            "quick-ask LLM suggestions in %dms via %s/%s: %d chips%s",
            (time.monotonic() - t0) * 1000, pid, mid, len(chips), f" (error: {box['err'][:80]})" if box.get("err") else "",
        )
        return chips or None

    def clear_quick_context(self, session_id: str) -> None:
        session = self.db.get_session(session_id) or {}
        stored = dict(session.get("selection") or {})
        stored.pop("quick_context", None)
        stored.pop("doc_context", None)
        self.db.update_session_media(session_id, selection=stored)

    def mark_quick_context_pending(self, session_id: str) -> None:
        with self._lock:
            self._quick_ready[session_id] = threading.Event()

    def wait_quick_context(self, session_id: str, timeout: float = QUICK_CONTEXT_WAIT_S) -> None:
        """The first question waits (briefly) for the context so fast typists still get it."""
        with self._lock:
            ev = self._quick_ready.get(session_id)
        if ev is not None:
            ev.wait(timeout)

    def create_quick_ask_session(self) -> str:
        """Empty chat session for the Ctrl+Alt+I / top-bar popup. The first message is typed by the user."""
        pid, mid = self.resolve_capture_provider(needs_vision=False)
        sid = uuid.uuid4().hex
        self.db.create_session(
            provider_id=pid,
            model_id=mid,
            selection={"mode": "quick"},
            title="Quick question",
            session_id=sid,
        )
        return sid

    def queue_followup(
        self, session_id: str, user_prompt: str, *, provider_id: str = "", model_id: str = ""
    ) -> tuple[int, list[str], str]:
        session = self.db.get_session(session_id)
        if not session:
            raise ValueError("Session not found")

        self.db.add_message(session_id, role="user", content=user_prompt, status="done")
        assistant_msg_id = self.db.add_message(session_id, role="assistant", content="", status="streaming")

        # Prefer the small JPEGs prepared for the first turn over the raw PNG captures
        work_dir = get_captures_dir() / session_id
        imgs = []
        if session.get("full_image_path"):
            fast_full = work_dir / "llm_full.jpg"
            imgs.append(str(fast_full) if fast_full.exists() else session["full_image_path"])
        crop = session.get("annotated_image_path") or session.get("crop_image_path")
        if crop:
            fast_crop = work_dir / "llm_crop.jpg"
            imgs.append(str(fast_crop) if fast_crop.exists() else crop)

        if provider_id or model_id:
            self.db.update_session(
                session_id,
                provider_id=provider_id or session["provider_id"],
                model_id=model_id or session["model_id"],
            )

        sel_meta = session.get("selection") or {}
        dctx = sel_meta.get("doc_context") or {}
        open_files = dctx.get("open_files") or []
        pdoc = dctx.get("primary_doc") or {}

        deep_chunks: list[dict[str, str]] = []
        if self.is_doc_context_enabled() and open_files:
            deep_chunks = self.doc_context.query_deep_context(user_prompt, open_files=open_files, limit=6)
            # Skip passages already sent as the quick-ask page context, then keep the best 4,
            # each trimmed to the part around the matched words.
            sent = (sel_meta.get("quick_context") or {}).get("text", "")
            sent_norm = re.sub(r"\s+", " ", sent).lower()
            q_words = [w for w in re.findall(r"[a-z0-9]{4,}", user_prompt.lower())]
            trimmed: list[dict[str, str]] = []
            for ch in deep_chunks:
                body = ch.get("content", "")
                if body and re.sub(r"\s+", " ", body[:200]).lower().strip() in sent_norm:
                    continue
                trimmed.append({**ch, "content": _focus_passage(body, q_words)})
                if len(trimmed) >= 4:
                    break
            deep_chunks = trimmed

        mem_ctx = self.memory.retrieve_context(
            query_hint=user_prompt,
            active_app=dctx.get("active_app") or "",
            doc_name=pdoc.get("file_name") or "",
        )
        llm_prompt = build_followup_prompt(
            user_prompt,
            deep_chunks=deep_chunks,
            open_files=open_files,
            memory_text=mem_ctx["formatted"],
            style=self.answer_style(),
            render_format=self.render_format(),
        )
        selected = sel_meta.get("selected_text")
        if selected:
            llm_prompt = f"<originally_selected_text>\n{selected}\n</originally_selected_text>\n\n" + llm_prompt
        if sel_meta.get("mode") == "quick":
            qc = sel_meta.get("quick_context") or {}
            is_first = not any(
                m.get("role") == "assistant" and m.get("status") == "done" for m in session.get("messages", [])
            )
            ctx_lines: list[str] = []
            where = ", ".join(
                x for x in (
                    f"app {qc['app']}" if qc.get("app") else "",
                    f"window \"{qc['window_title']}\"" if qc.get("window_title") else "",
                    f"file \"{qc['file_name']}\"" if qc.get("file_name") else "",
                    qc.get("location", ""),
                    f"URL {qc['url']}" if qc.get("url") else "",
                ) if x
            )
            if where:
                ctx_lines.append(f"Right before opening AIShot, the user was in: {where}.")
            if qc.get("selected_text") and is_first:
                ctx_lines.append(f"<selected_text>\n{qc['selected_text']}\n</selected_text>")
            if qc.get("text") and is_first:
                ctx_lines.append(
                    f"What they were looking at ({qc.get('scope_desc') or 'surrounding content'}); questions like "
                    f"\"this book/page/song/email\" refer to it:\n<recent_context>\n{qc['text']}\n</recent_context>"
                )
            elif qc.get("text"):
                ctx_lines.append("(The content they were looking at was given in the first turn of this chat.)")
            if qc.get("window_image") and is_first and Path(qc["window_image"]).is_file():
                imgs = [qc["window_image"]]
                ctx_lines.append(
                    "The attached image is a snapshot of that window; use it for questions about what is on screen."
                )
            if deep_chunks:
                ctx_lines.append(
                    "Passages elsewhere in the same file that match the question are included below; "
                    "use them for questions about the whole book/document."
                )
            llm_prompt = (
                "You are AIShot, an instant study assistant in a small desktop popup. "
                "Answer the user's question directly.\n\n"
                + ("\n\n".join(ctx_lines) + "\n\n" if ctx_lines else "")
                + llm_prompt
            )
        return assistant_msg_id, imgs, llm_prompt

    def _make_bg_llm_runner(self) -> Callable[[str], str] | None:
        """Lightweight synchronous single-turn helper used only on background memory distillation threads."""
        pid = self.get_active_provider_id()
        mid = self.get_active_model_id(pid)
        cfg = self.db.get_provider_config(pid)
        if not cfg or not mid:
            return None
        adapter = self.get_adapter(cfg["kind"])

        def _run(prompt_text: str) -> str:
            # Never compete with a user-facing answer for provider rate limits / CPU
            waited = 0.0
            while self._active_turns > 0 and waited < 120.0:
                time.sleep(0.5)
                waited += 0.5
            done_ev = threading.Event()
            res_box: dict[str, str] = {"txt": ""}
            cancel_ev = threading.Event()

            def _worker() -> None:
                adapter.run_turn(
                    cfg,
                    mid,
                    prompt_text,
                    [],
                    [],
                    "",
                    StreamCallbacks(
                        on_delta=lambda _c: None,
                        on_status=lambda _s: None,
                        on_done=lambda txt, _sid, _ms: (res_box.__setitem__("txt", txt), done_ev.set()),
                        on_error=lambda _e: done_ev.set(),
                    ),
                    cancel_ev,
                )

            threading.Thread(target=_worker, daemon=True).start()
            if not done_ev.wait(timeout=20.0):
                cancel_ev.set()
            return res_box["txt"]

        return _run

    def consolidate_memories_async(self, on_done: Callable[[int], None] | None = None) -> None:
        self.memory.consolidate_now_async(self._make_bg_llm_runner(), on_done=on_done)
