"""OpenAI-compatible REST streaming provider adapter (OpenAI, OpenRouter, Groq, Gemini, Ollama, Custom)."""

from __future__ import annotations

import base64
import http.client
import json
import os
import socket
import ssl
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

from secrets import get_api_key
from .base import ModelInfo, ProviderAdapter, ProviderStatus, StreamCallbacks, image_mime


OPENAI_PRESETS: dict[str, dict[str, Any]] = {
    "openai": {
        "display_name": "OpenAI API",
        "base_url": "https://api.openai.com/v1",
        "default_model": "gpt-4o-mini",
        "requires_api_key": True,
        "models": ["gpt-4o", "gpt-4o-mini", "gpt-4.1", "gpt-4.1-mini", "o4-mini"],
    },
    "openrouter": {
        "display_name": "OpenRouter",
        "base_url": "https://openrouter.ai/api/v1",
        "default_model": "google/gemini-2.5-flash",
        "requires_api_key": True,
        "models": [
            "google/gemini-2.5-flash",
            "openai/gpt-4o-mini",
            "anthropic/claude-sonnet-4",
            "qwen/qwen2.5-vl-72b-instruct",
        ],
    },
    "groq": {
        "display_name": "Groq",
        "base_url": "https://api.groq.com/openai/v1",
        "default_model": "meta-llama/llama-4-scout-17b-16e-instruct",
        "requires_api_key": True,
        "models": [
            "meta-llama/llama-4-scout-17b-16e-instruct",
            "meta-llama/llama-4-maverick-17b-128e-instruct",
        ],
    },
    "gemini_openai": {
        "display_name": "Google Gemini API",
        "base_url": "https://generativelanguage.googleapis.com/v1beta/openai",
        "default_model": "gemini-2.5-flash",
        "requires_api_key": True,
        "models": ["gemini-2.5-flash", "gemini-2.5-pro", "gemini-2.5-flash-lite"],
    },
    "ollama": {
        "display_name": "Ollama (Local)",
        "base_url": "http://127.0.0.1:11434/v1",
        "default_model": "",
        "requires_api_key": False,
        "models": [],
    },
    "lmstudio": {
        "display_name": "LM Studio (Local)",
        "base_url": "http://127.0.0.1:1234/v1",
        "default_model": "",
        "requires_api_key": False,
        "models": [],
    },
}


def is_local_port_open(url: str, timeout: float = 0.2) -> bool:
    try:
        parsed = urllib.parse.urlparse(url)
        host = parsed.hostname or "127.0.0.1"
        port = parsed.port or (443 if parsed.scheme == "https" else 80)
        with socket.create_connection((host, port), timeout=timeout):
            return True
    except OSError:
        return False


class OpenAICompatAdapter(ProviderAdapter):
    kind = "openai_compat"

    def _headers(self, config: dict[str, Any]) -> dict[str, str]:
        headers = {
            "Content-Type": "application/json",
            "Accept": "application/json",
            "User-Agent": "AIShot/1.0",
        }
        key = get_api_key(config["id"])
        if not key and config.get("id") == "openai-default":
            key = os.environ.get("OPENAI_API_KEY", "")
        if key:
            headers["Authorization"] = f"Bearer {key}"
        return headers

    def probe(self, config: dict[str, Any]) -> ProviderStatus:
        base_url = (config.get("base_url") or "https://api.openai.com/v1").rstrip("/")
        requires_key = bool((config.get("extra") or {}).get("requires_api_key", True))
        key = get_api_key(config["id"])
        is_local = "127.0.0.1" in base_url or "localhost" in base_url

        if is_local:
            up = is_local_port_open(base_url, timeout=0.25)
            return ProviderStatus(
                provider_id=config["id"],
                kind=self.kind,
                display_name=config.get("display_name", "Local OpenAI API"),
                available=up,
                connected=up,
                reason=f"Listening on {base_url}" if up else "Local server not running",
                base_url=base_url,
                default_model=config.get("default_model", ""),
                requires_api_key=False,
                detected_source="localhost-probe" if up else "",
            )

        has_key = bool(key)
        return ProviderStatus(
            provider_id=config["id"],
            kind=self.kind,
            display_name=config.get("display_name", "OpenAI Compatible"),
            available=True,
            connected=(not requires_key or has_key),
            reason="API key configured" if has_key else "Add API key in Settings",
            base_url=base_url,
            default_model=config.get("default_model", ""),
            requires_api_key=requires_key,
            detected_source="keyring" if has_key else "config",
        )

    def one_click_connect(self, config: dict[str, Any]) -> tuple[bool, str]:
        base_url = (config.get("base_url") or "").rstrip("/")
        if not base_url:
            return False, "Missing Base URL"
        try:
            models = self.list_models(config, force_refresh=True)
            if models:
                return True, f"Connected ({len(models)} models detected)"
            return True, f"Endpoint reachable at {base_url}"
        except Exception as exc:
            return False, f"Connection failed: {exc}"

    def list_models(self, config: dict[str, Any], force_refresh: bool = False) -> list[ModelInfo]:
        base_url = (config.get("base_url") or "https://api.openai.com/v1").rstrip("/")
        extra = config.get("extra") or {}
        preset_key = extra.get("preset", "")
        key = get_api_key(config["id"])
        requires_key = bool(extra.get("requires_api_key", True))

        is_local = "127.0.0.1" in base_url or "localhost" in base_url
        can_query = (not requires_key or bool(key)) and (not is_local or is_local_port_open(base_url, 0.25))

        models: list[ModelInfo] = []
        if can_query:
            try:
                req = urllib.request.Request(
                    f"{base_url}/models",
                    headers=self._headers(config),
                    method="GET",
                )
                with urllib.request.urlopen(req, timeout=6.0) as resp:
                    data = json.loads(resp.read().decode("utf-8"))
                for item in data.get("data") or []:
                    mid = item.get("id")
                    if not mid:
                        continue
                    models.append(
                        ModelInfo(
                            model_id=mid,
                            display_name=item.get("name") or mid,
                            group_name=config.get("display_name", "API"),
                            supports_vision=True,
                            is_recent=(mid == config.get("default_model")),
                        )
                    )
            except Exception:
                pass

        if not models and preset_key in OPENAI_PRESETS:
            for mid in OPENAI_PRESETS[preset_key].get("models", []):
                models.append(
                    ModelInfo(
                        model_id=mid,
                        display_name=mid,
                        group_name=config.get("display_name", "API"),
                        supports_vision=True,
                        is_recent=(mid == config.get("default_model")),
                    )
                )

        if not models and config.get("default_model"):
            mid = config["default_model"]
            models.append(
                ModelInfo(
                    model_id=mid,
                    display_name=mid,
                    group_name=config.get("display_name", "API"),
                    supports_vision=True,
                    is_recent=True,
                )
            )

        models.sort(key=lambda m: (not m.is_recent, m.display_name.lower()))
        return models

    def run_turn(
        self,
        config: dict[str, Any],
        model_id: str,
        prompt: str,
        images: list[str],
        history_messages: list[dict[str, Any]],
        provider_session_id: str,
        callbacks: StreamCallbacks,
        cancel_event: threading.Event,
    ) -> None:
        base_url = (config.get("base_url") or "https://api.openai.com/v1").rstrip("/")
        chosen_model = model_id or config.get("default_model")
        if not chosen_model:
            callbacks.on_error("No model selected for this OpenAI-compatible provider.")
            return

        requires_key = bool((config.get("extra") or {}).get("requires_api_key", True))
        if requires_key and not get_api_key(config["id"]):
            callbacks.on_error(f"Missing API key for {config.get('display_name', config['id'])}. Configure it in Settings.")
            return

        t0 = time.monotonic()
        callbacks.on_status(f"{config.get('display_name', 'API')}: {chosen_model}")

        messages: list[dict[str, Any]] = []
        system_prompt = config.get("_system_prompt") or ""
        if system_prompt:
            messages.append({"role": "system", "content": system_prompt})
        # Replay prior conversation text + initial images cleanly for follow-ups.
        for idx, msg in enumerate(history_messages):
            role = msg.get("role")
            if role not in ("user", "assistant", "system"):
                continue
            text = msg.get("content") or ""
            if idx == 0 and role == "user" and images:
                messages.append({"role": "user", "content": self._build_user_content(text, images)})
            else:
                messages.append({"role": role, "content": text})

        if not history_messages:
            messages.append({"role": "user", "content": self._build_user_content(prompt, images)})
        else:
            messages.append({"role": "user", "content": prompt})

        body: dict[str, Any] = {
            "model": chosen_model,
            "messages": messages,
            "stream": True,
        }
        max_tokens = int(config.get("_max_tokens") or 0)
        if max_tokens > 0:
            body["max_tokens"] = max_tokens
        reasoning = (config.get("extra") or {}).get("reasoning_effort")
        if reasoning:
            body["reasoning_effort"] = reasoning
        payload = json.dumps(body).encode("utf-8")

        collected: list[str] = []
        conn: http.client.HTTPConnection | None = None
        try:
            conn, resp = self._post_stream(base_url, "/chat/completions", payload, self._headers(config))
            if resp.status >= 400:
                err_body = resp.read().decode("utf-8", "ignore")[:500]
                conn.close()
                conn = None
                callbacks.on_error(f"HTTP {resp.status}: {err_body or resp.reason}")
                return
            with resp:
                for raw_line in resp:
                    if cancel_event.is_set():
                        conn.close()
                        conn = None
                        callbacks.on_error("Cancelled")
                        return
                    line = raw_line.decode("utf-8", "ignore").strip()
                    if not line or not line.startswith("data:"):
                        continue
                    data_str = line[5:].strip()
                    if data_str == "[DONE]":
                        break
                    try:
                        chunk = json.loads(data_str)
                    except Exception:
                        continue

                    if chunk.get("error"):
                        err = chunk["error"]
                        msg = err.get("message") if isinstance(err, dict) else str(err)
                        conn.close()
                        conn = None
                        callbacks.on_error(msg or "API error")
                        return

                    choices = chunk.get("choices") or []
                    if not choices:
                        continue
                    delta = (choices[0].get("delta") or {}).get("content")
                    if delta:
                        collected.append(delta)
                        callbacks.on_delta(delta)

                # Drain the rest so the keep-alive connection can be reused
                try:
                    resp.read()
                except Exception:
                    conn.close()
                    conn = None
            if conn is not None:
                self._release_conn(base_url, conn)
                conn = None
            callbacks.on_done("".join(collected).strip(), provider_session_id, int((time.monotonic() - t0) * 1000))
        except Exception as exc:
            if conn is not None:
                conn.close()
            callbacks.on_error(str(exc))

    # ------------------------------------------------------------------
    # Keep-alive connection pool: saves the TCP + TLS handshake (~150-400 ms)
    # on every turn, and lets prewarm() open the connection before the user
    # finishes selecting.
    # ------------------------------------------------------------------

    _POOL_IDLE_S = 50.0

    def __init__(self) -> None:
        self._pool: dict[str, list[tuple[float, http.client.HTTPConnection]]] = {}
        self._pool_lock = threading.Lock()

    @staticmethod
    def _split_url(base_url: str) -> tuple[str, str, int, str]:
        parsed = urllib.parse.urlparse(base_url)
        scheme = parsed.scheme or "https"
        host = parsed.hostname or "127.0.0.1"
        port = parsed.port or (443 if scheme == "https" else 80)
        return scheme, host, port, parsed.path.rstrip("/")

    def _new_conn(self, base_url: str, timeout: float = 120.0) -> http.client.HTTPConnection:
        scheme, host, port, _ = self._split_url(base_url)
        if scheme == "https":
            return http.client.HTTPSConnection(host, port, timeout=timeout, context=ssl.create_default_context())
        return http.client.HTTPConnection(host, port, timeout=timeout)

    def _acquire_conn(self, base_url: str) -> tuple[http.client.HTTPConnection, bool]:
        now = time.monotonic()
        with self._pool_lock:
            idle = self._pool.get(base_url) or []
            while idle:
                ts, conn = idle.pop()
                if now - ts < self._POOL_IDLE_S:
                    return conn, True
                conn.close()
        return self._new_conn(base_url), False

    def _release_conn(self, base_url: str, conn: http.client.HTTPConnection) -> None:
        with self._pool_lock:
            idle = self._pool.setdefault(base_url, [])
            if len(idle) < 2:
                idle.append((time.monotonic(), conn))
                return
        conn.close()

    def _post_stream(
        self, base_url: str, path: str, payload: bytes, headers: dict[str, str]
    ) -> tuple[http.client.HTTPConnection, http.client.HTTPResponse]:
        _, _, _, prefix = self._split_url(base_url)
        hdrs = dict(headers)
        hdrs["Accept"] = "text/event-stream"
        for attempt in range(2):
            conn, reused = self._acquire_conn(base_url)
            try:
                conn.request("POST", prefix + path, body=payload, headers=hdrs)
                return conn, conn.getresponse()
            except (http.client.HTTPException, OSError):
                conn.close()
                # A pooled connection may have been closed by the server; retry once fresh
                if not reused or attempt == 1:
                    raise
        raise RuntimeError("unreachable")

    def prewarm(self, config: dict[str, Any], model_id: str) -> None:
        base_url = (config.get("base_url") or "").rstrip("/")
        if not base_url:
            return
        with self._pool_lock:
            now = time.monotonic()
            if any(now - ts < self._POOL_IDLE_S for ts, _ in self._pool.get(base_url) or []):
                return
        try:
            conn = self._new_conn(base_url, timeout=120.0)
            conn.connect()
            self._release_conn(base_url, conn)
        except Exception:
            pass

    @staticmethod
    def _build_user_content(prompt: str, images: list[str]) -> list[dict[str, Any]]:
        parts: list[dict[str, Any]] = []
        for idx, img_path in enumerate(images):
            if not img_path or not os.path.exists(img_path):
                continue
            label = "Image 1 (Full Screen):" if idx == 0 else "Image 2 (Selected Region):"
            parts.append({"type": "text", "text": label})
            b64 = base64.b64encode(Path(img_path).read_bytes()).decode("ascii")
            parts.append(
                {
                    "type": "image_url",
                    "image_url": {"url": f"data:{image_mime(img_path)};base64,{b64}"},
                }
            )
        parts.append({"type": "text", "text": prompt})
        return parts
