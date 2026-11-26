"""OpenAI-compatible REST streaming provider adapter (OpenAI, OpenRouter, Groq, Gemini, Ollama, Custom)."""

from __future__ import annotations

import base64
import json
import os
import socket
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

from secrets import get_api_key
from .base import ModelInfo, ProviderAdapter, ProviderStatus, StreamCallbacks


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

        payload = json.dumps(
            {
                "model": chosen_model,
                "messages": messages,
                "stream": True,
            }
        ).encode("utf-8")

        req = urllib.request.Request(
            f"{base_url}/chat/completions",
            data=payload,
            headers=self._headers(config),
            method="POST",
        )

        collected: list[str] = []
        try:
            with urllib.request.urlopen(req, timeout=120.0) as resp:
                for raw_line in resp:
                    if cancel_event.is_set():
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
                        callbacks.on_error(msg or "API error")
                        return

                    choices = chunk.get("choices") or []
                    if not choices:
                        continue
                    delta = (choices[0].get("delta") or {}).get("content")
                    if delta:
                        collected.append(delta)
                        callbacks.on_delta(delta)

            callbacks.on_done("".join(collected).strip(), provider_session_id, int((time.monotonic() - t0) * 1000))
        except urllib.error.HTTPError as exc:
            err_body = ""
            try:
                err_body = exc.read().decode("utf-8", "ignore")[:500]
            except Exception:
                pass
            callbacks.on_error(f"HTTP {exc.code}: {err_body or exc.reason}")
        except Exception as exc:
            callbacks.on_error(str(exc))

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
                    "image_url": {"url": f"data:image/png;base64,{b64}"},
                }
            )
        parts.append({"type": "text", "text": prompt})
        return parts
