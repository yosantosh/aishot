"""One-click provider auto-detection, fast cached model discovery, and streaming session orchestrator."""

from __future__ import annotations

import concurrent.futures
import time
import uuid
from pathlib import Path
from typing import Any, Callable
import threading

from db import Database, get_captures_dir
from prompt_builder import build_initial_prompt, prepare_llm_images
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


class AIShotEngine:
    """Core orchestration engine coordinating provider auto-detection, model caches, and LLM turns."""

    def __init__(self, db: Database) -> None:
        self.db = db
        self._cancel_events: dict[str, threading.Event] = {}
        self._refresh_inflight: set[str] = set()
        self._lock = threading.Lock()
        self._seed_defaults()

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
        pid = provider_id or self.get_active_provider_id()
        mid = model_id or self.get_active_model_id(pid)

        sid = uuid.uuid4().hex
        work_dir = get_captures_dir() / sid
        llm_full, llm_crop, annotated_path = prepare_llm_images(
            full_image_path, crop_image_path, selection, work_dir
        )

        prompt = build_initial_prompt(
            selection,
            preset=preset,
            custom_instruction=custom_instruction or self.db.get_kv("custom_system_prompt", ""),
        )

        self.db.create_session(
            provider_id=pid,
            model_id=mid,
            full_image_path=full_image_path,
            crop_image_path=crop_image_path,
            annotated_image_path=annotated_path,
            selection=selection,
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

        llm_images = [p for p in (llm_full, llm_crop) if p]
        return sid, assistant_msg_id, llm_images, prompt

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

        # Prior messages excluding the current streaming assistant placeholder
        history = [
            m for m in session.get("messages", [])
            if m["id"] != assistant_msg_id and m.get("status") == "done"
        ]

        accumulated: list[str] = []

        def _cb_delta(chunk: str) -> None:
            accumulated.append(chunk)
            on_delta(chunk)

        def _cb_done(full_text: str, provider_sid: str, latency_ms: int) -> None:
            final = full_text or "".join(accumulated).strip()
            self.db.update_message(
                assistant_msg_id,
                content=final,
                status="done",
                latency_ms=latency_ms,
            )
            title = session.get("title") or ""
            if not title or title == "Analyzing selection...":
                first_line = next((ln.strip("#* `") for ln in final.splitlines() if ln.strip()), "AIShot Capture")
                title = first_line[:68] + ("…" if len(first_line) > 68 else "")
            self.db.update_session(
                session_id,
                provider_id=pid,
                model_id=mid,
                provider_session_id=provider_sid or session.get("provider_session_id", ""),
                title=title,
            )
            self.db.mark_model_recent(pid, mid)
            on_done(final, latency_ms)

        def _cb_error(err_msg: str) -> None:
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

    def queue_followup(self, session_id: str, user_prompt: str, *, provider_id: str = "", model_id: str = "") -> tuple[int, list[str]]:
        session = self.db.get_session(session_id)
        if not session:
            raise ValueError("Session not found")

        self.db.add_message(session_id, role="user", content=user_prompt, status="done")
        assistant_msg_id = self.db.add_message(session_id, role="assistant", content="", status="streaming")

        imgs = []
        if session.get("full_image_path"):
            imgs.append(session["full_image_path"])
        crop = session.get("annotated_image_path") or session.get("crop_image_path")
        if crop:
            imgs.append(crop)

        if provider_id or model_id:
            self.db.update_session(
                session_id,
                provider_id=provider_id or session["provider_id"],
                model_id=model_id or session["model_id"],
            )
        return assistant_msg_id, imgs
