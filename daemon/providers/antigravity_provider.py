"""Antigravity (agy) CLI provider adapter."""

from __future__ import annotations

import json
import os
import re
import subprocess
import threading
import time
from pathlib import Path
from typing import Any

from .base import ModelInfo, ProviderAdapter, ProviderStatus, StreamCallbacks, resolve_cli, subprocess_env


_DEFAULT_AGY_MODELS = [
    ("gemini-3.8-flash-high", "Gemini 3.8 Flash (High)", True),
    ("gemini-3.8-flash-medium", "Gemini 3.8 Flash (Medium)", False),
    ("gemini-4-hydrogen-high", "Gemini 4 Hydrogen (High)", True),
    ("gemini-4-hydrogen-xhigh", "Gemini 4 Hydrogen (XHigh)", False),
    ("gemini-4-hydrogen-medium", "Gemini 4 Hydrogen (Medium)", False),
    ("claude-sonnet-4-6", "Claude Sonnet 4.6 (Thinking)", False),
    ("claude-opus-4-6-thinking", "Claude Opus 4.6 (Thinking)", False),
]


class AntigravityAdapter(ProviderAdapter):
    kind = "antigravity"

    def _default_model(self) -> str:
        settings_path = Path(os.path.expanduser("~/.gemini/antigravity-cli/settings.json"))
        if settings_path.exists():
            try:
                data = json.loads(settings_path.read_text(encoding="utf-8"))
                raw_m = str(data.get("model") or "").strip()
                if raw_m:
                    for mid, label, _ in _DEFAULT_AGY_MODELS:
                        if raw_m == mid or raw_m.lower() == label.lower():
                            return mid
                    if " " not in raw_m:
                        return raw_m
            except Exception:
                pass
        return "gemini-3.8-flash-high"

    def probe(self, config: dict[str, Any]) -> ProviderStatus:
        cli = resolve_cli("agy")
        default_model = config.get("default_model") or self._default_model()
        if not cli:
            return ProviderStatus(
                provider_id=config["id"],
                kind=self.kind,
                display_name=config.get("display_name", "Antigravity"),
                available=False,
                connected=False,
                reason="agy CLI not found",
                default_model=default_model,
            )

        state_exists = Path(os.path.expanduser("~/.gemini/antigravity-cli")).exists()
        return ProviderStatus(
            provider_id=config["id"],
            kind=self.kind,
            display_name=config.get("display_name", "Antigravity"),
            available=True,
            connected=True,
            reason="agy CLI ready" if state_exists else "agy CLI detected",
            binary_path=cli,
            default_model=default_model,
            detected_source="agy-cli",
        )

    def list_models(self, config: dict[str, Any], force_refresh: bool = False) -> list[ModelInfo]:
        cli = resolve_cli("agy")
        models: list[ModelInfo] = []
        if cli and force_refresh:
            try:
                proc = subprocess.run(
                    [cli, "models"],
                    env=subprocess_env(),
                    capture_output=True,
                    text=True,
                    timeout=18,
                )
                raw = (proc.stdout or "") + "\n" + (proc.stderr or "")
                # Strip ANSI escapes & spinner frames separated by \r
                raw = re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", raw)
                for chunk in re.split(r"[\r\n]+", raw):
                    line = chunk.strip().lstrip("⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏ ").strip()
                    if not line or line.lower().startswith("fetching available"):
                        continue
                    m = re.match(r"^([a-zA-Z0-9._:-]+)\s{2,}(.+)$", line)
                    if m:
                        mid, label = m.group(1).strip(), m.group(2).strip()
                        models.append(
                            ModelInfo(
                                model_id=mid,
                                display_name=label,
                                group_name="Antigravity",
                                supports_vision=True,
                                is_recent=mid in ("gemini-3.8-flash-high", "gemini-4-hydrogen-high"),
                            )
                        )
            except Exception:
                pass

        if not models:
            models = [
                ModelInfo(
                    model_id=mid,
                    display_name=label,
                    group_name="Antigravity",
                    supports_vision=True,
                    is_recent=recent,
                )
                for mid, label, recent in _DEFAULT_AGY_MODELS
            ]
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
        cli = resolve_cli("agy")
        if not cli:
            callbacks.on_error("Antigravity (agy) CLI is not installed.")
            return

        t0 = time.monotonic()
        chosen_model = model_id or config.get("default_model") or self._default_model()
        callbacks.on_status(f"Antigravity: {chosen_model}")

        valid_images = [p for p in images if p and os.path.exists(p)]

        # agy's stream-json input accepts only "text" content blocks, so images are passed as
        # file paths (inside an --add-dir workspace) that the agent opens with its file viewer.
        full_prompt = prompt
        if valid_images:
            img_lines = "\n".join(
                f"- Image {i + 1} ({'Full Screen' if i == 0 else 'Selected Area'}): {p}"
                for i, p in enumerate(valid_images)
            )
            full_prompt = (
                f"First view these image files with your file viewer tool:\n{img_lines}\n\n{prompt}"
            )

        stdin_payload = json.dumps(
            {"event": "user", "message": {"role": "user", "content": [{"type": "text", "text": full_prompt}]}}
        ) + "\n"

        cmd = [
            cli,
            f"--model={chosen_model}",
            "--input-format=stream-json",
            "--output-format=stream-json",
            "--dangerously-skip-permissions",
            "--disable-slash-commands",
        ]
        seen_dirs: set[str] = set()
        for img in valid_images:
            parent = str(Path(img).resolve().parent)
            if parent not in seen_dirs:
                seen_dirs.add(parent)
                cmd.append(f"--add-dir={parent}")

        if provider_session_id:
            cmd.append(f"--conversation={provider_session_id}")

        proc = subprocess.Popen(
            cmd,
            env=subprocess_env(),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        try:
            assert proc.stdin is not None
            proc.stdin.write(stdin_payload)
            proc.stdin.flush()
            proc.stdin.close()
        except Exception:
            pass

        conv_id = provider_session_id
        emitted_parts: list[str] = []
        final_result = ""

        try:
            assert proc.stdout is not None
            for raw_line in proc.stdout:
                if cancel_event.is_set():
                    proc.terminate()
                    callbacks.on_error("Cancelled")
                    return
                line = raw_line.strip()
                if not line:
                    continue
                try:
                    ev = json.loads(line)
                except Exception:
                    # Ignore non-JSON CLI warnings unless nothing else arrives
                    continue

                if ev.get("conversation_id") and not conv_id:
                    conv_id = str(ev["conversation_id"])
                elif ev.get("session_id") and not conv_id:
                    conv_id = str(ev["session_id"])

                ev_name = ev.get("event") or ev.get("type") or ""
                if ev_name == "step_update":
                    su = ev.get("step_update") or {}
                    if su.get("conversation_id") and not conv_id:
                        conv_id = str(su["conversation_id"])
                    if su.get("step_type") == "agent_response":
                        delta = su.get("text_delta") or ""
                        if delta:
                            emitted_parts.append(delta)
                            callbacks.on_delta(delta)
                elif ev_name == "result":
                    res_obj = ev.get("result")
                    if isinstance(res_obj, dict):
                        if res_obj.get("conversation_id") and not conv_id:
                            conv_id = str(res_obj["conversation_id"])
                        if res_obj.get("status") == "ERROR" or res_obj.get("error"):
                            callbacks.on_error(str(res_obj.get("error") or res_obj.get("response") or "Antigravity error"))
                            proc.wait(timeout=2)
                            return
                        resp_txt = res_obj.get("response") or ""
                        if isinstance(resp_txt, str) and resp_txt.strip():
                            final_result = resp_txt.strip()
                    elif isinstance(res_obj, str) and res_obj.strip():
                        final_result = res_obj.strip()
                elif ev_name == "content_block_delta":
                    delta = (ev.get("delta") or {}).get("text") or ""
                    if delta:
                        emitted_parts.append(delta)
                        callbacks.on_delta(delta)
                elif ev_name == "assistant":
                    msg = ev.get("message") or {}
                    txt = self._extract_text(msg.get("content"))
                    if txt:
                        already = "".join(emitted_parts)
                        if txt.startswith(already):
                            diff = txt[len(already) :]
                            if diff:
                                emitted_parts.append(diff)
                                callbacks.on_delta(diff)
                        else:
                            emitted_parts.append(txt)
                            callbacks.on_delta(txt)
                elif ev.get("error"):
                    err = ev.get("error")
                    if isinstance(err, dict):
                        err = err.get("message") or json.dumps(err)
                    callbacks.on_error(str(err))
                    proc.wait(timeout=2)
                    return

            rc = proc.wait()
            stderr_txt = proc.stderr.read().strip() if proc.stderr else ""
            text_out = "".join(emitted_parts).strip() or final_result
            if final_result and not emitted_parts:
                callbacks.on_delta(final_result)

            if rc != 0 and not text_out:
                callbacks.on_error(stderr_txt or f"agy exited with code {rc}")
                return

            callbacks.on_done(text_out, conv_id, int((time.monotonic() - t0) * 1000))
        except Exception as exc:
            try:
                proc.kill()
            except Exception:
                pass
            callbacks.on_error(str(exc))

    @staticmethod
    def _extract_text(content: Any) -> str:
        if isinstance(content, str):
            return content
        if isinstance(content, list):
            parts = []
            for block in content:
                if isinstance(block, dict) and block.get("type") == "text":
                    parts.append(block.get("text", ""))
            return "".join(parts)
        return ""
