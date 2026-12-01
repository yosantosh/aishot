"""Claude Code CLI provider adapter with direct stream-json base64 image input."""

from __future__ import annotations

import base64
import json
import os
import subprocess
import threading
import time
from pathlib import Path
from typing import Any

from .base import ModelInfo, ProviderAdapter, ProviderStatus, StreamCallbacks, image_mime, resolve_cli, subprocess_env


_CLAUDE_MODELS = [
    ("sonnet", "Claude Sonnet (Latest Alias)", True),
    ("opus", "Claude Opus (Latest Alias)", True),
    ("haiku", "Claude Haiku (Fast Alias)", True),
]


class ClaudeAdapter(ProviderAdapter):
    kind = "claude"

    def _default_model(self) -> str:
        settings_path = Path(os.path.expanduser("~/.claude/settings.json"))
        if settings_path.exists():
            try:
                data = json.loads(settings_path.read_text(encoding="utf-8"))
                if data.get("model"):
                    return str(data["model"])
            except Exception:
                pass
        return "sonnet"

    def probe(self, config: dict[str, Any]) -> ProviderStatus:
        cli = resolve_cli("claude")
        default_model = config.get("default_model") or self._default_model()
        if not cli:
            return ProviderStatus(
                provider_id=config["id"],
                kind=self.kind,
                display_name=config.get("display_name", "Claude"),
                available=False,
                connected=False,
                reason="claude CLI not found",
                default_model=default_model,
            )

        claude_dir = Path(os.path.expanduser("~/.claude"))
        has_state = claude_dir.exists() or bool(os.environ.get("ANTHROPIC_API_KEY"))
        return ProviderStatus(
            provider_id=config["id"],
            kind=self.kind,
            display_name=config.get("display_name", "Claude"),
            available=True,
            connected=has_state,
            reason="Claude CLI ready" if has_state else "Run `claude` once to sign in",
            binary_path=cli,
            default_model=default_model,
            detected_source="claude-cli",
        )

    def list_models(self, config: dict[str, Any], force_refresh: bool = False) -> list[ModelInfo]:
        default_m = self._default_model()
        models = [
            ModelInfo(
                model_id=mid,
                display_name=label,
                group_name="Claude",
                supports_vision=True,
                is_recent=(mid == default_m or recent),
            )
            for mid, label, recent in _CLAUDE_MODELS
        ]
        if default_m and all(m.model_id != default_m for m in models):
            models.insert(
                0,
                ModelInfo(
                    model_id=default_m,
                    display_name=f"{default_m} (Configured)",
                    group_name="Claude",
                    supports_vision=True,
                    is_recent=True,
                ),
            )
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
        cli = resolve_cli("claude")
        if not cli:
            callbacks.on_error("Claude CLI is not installed.")
            return

        t0 = time.monotonic()
        chosen_model = model_id or config.get("default_model") or self._default_model()
        callbacks.on_status(f"Claude: {chosen_model}")

        ok = self._run_stream_json_images(
            cli,
            chosen_model,
            prompt,
            images,
            provider_session_id,
            callbacks,
            cancel_event,
            t0,
            fast=bool(config.get("_fast")),
        )
        if not ok and not cancel_event.is_set():
            self._run_read_tool_fallback(
                cli,
                chosen_model,
                prompt,
                images,
                provider_session_id,
                callbacks,
                cancel_event,
                t0,
            )

    def _run_stream_json_images(
        self,
        cli: str,
        model_id: str,
        prompt: str,
        images: list[str],
        provider_session_id: str,
        callbacks: StreamCallbacks,
        cancel_event: threading.Event,
        t0: float,
        fast: bool = False,
    ) -> bool:
        # Build the command. Use --print as a boolean flag (NOT as -p <arg>) so it doesn't
        # accidentally consume the next flag as the prompt text.
        # Prompt is delivered via stdin using --input-format stream-json.
        cmd = [
            cli,
            "--print",
            "--model",
            model_id,
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            # Stream token deltas instead of one message at the end
            "--include-partial-messages",
            # No tools/MCP: images arrive inline, so the agent toolset only adds prompt tokens and startup time
            "--tools",
            "",
            "--strict-mcp-config",
            "--system-prompt",
            "You are AIShot, a fast on-screen study assistant. Answer directly and concisely.",
        ]
        if fast:
            cmd.extend(["--effort", "low"])
        if provider_session_id:
            cmd.extend(["--resume", provider_session_id])

        content_blocks: list[dict[str, Any]] = []
        for idx, img_path in enumerate(images):
            if not img_path or not os.path.exists(img_path):
                continue
            label = "Image 1 (Full Screen):" if idx == 0 else "Image 2 (Selected Area):"
            content_blocks.append({"type": "text", "text": label})
            b64 = base64.b64encode(Path(img_path).read_bytes()).decode("ascii")
            content_blocks.append(
                {
                    "type": "image",
                    "source": {"type": "base64", "media_type": image_mime(img_path), "data": b64},
                }
            )
        content_blocks.append({"type": "text", "text": prompt})

        payload = json.dumps(
            {
                "type": "user",
                "message": {"role": "user", "content": content_blocks},
            }
        )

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
            proc.stdin.write(payload + "\n")
            proc.stdin.flush()
            proc.stdin.close()
        except Exception:
            pass

        return self._consume_stream_json(proc, provider_session_id, callbacks, cancel_event, t0, allow_fallback=True)

    def _run_read_tool_fallback(
        self,
        cli: str,
        model_id: str,
        prompt: str,
        images: list[str],
        provider_session_id: str,
        callbacks: StreamCallbacks,
        cancel_event: threading.Event,
        t0: float,
    ) -> None:
        # Use --print as a standalone boolean flag; prompt goes as positional arg after `--`.
        cmd = [
            cli,
            "--print",
            "--model",
            model_id,
            "--output-format",
            "stream-json",
            "--verbose",
            "--allowedTools",
            "Read",
        ]
        valid_images = [p for p in images if p and os.path.exists(p)]
        seen_dirs: set[str] = set()
        for img in valid_images:
            parent = str(Path(img).resolve().parent)
            if parent not in seen_dirs:
                seen_dirs.add(parent)
                cmd.extend(["--add-dir", parent])

        if provider_session_id:
            cmd.extend(["--resume", provider_session_id])

        full_prompt = prompt
        if valid_images:
            img_lines = "\n".join(
                f"- Image {i + 1} ({'Full Screen' if i == 0 else 'Selected Area'}): {p}"
                for i, p in enumerate(valid_images)
            )
            full_prompt = f"Read these PNG images first:\n{img_lines}\n\n{prompt}"

        # Always terminate variadic flags (--add-dir, --allowedTools) with `--` before prompt
        cmd.extend(["--", full_prompt])

        proc = subprocess.Popen(
            cmd,
            env=subprocess_env(),
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )
        self._consume_stream_json(proc, provider_session_id, callbacks, cancel_event, t0, allow_fallback=False)

    def _consume_stream_json(
        self,
        proc: subprocess.Popen[str],
        initial_sid: str,
        callbacks: StreamCallbacks,
        cancel_event: threading.Event,
        t0: float,
        *,
        allow_fallback: bool,
    ) -> bool:
        sid = initial_sid
        emitted: list[str] = []
        result_text = ""

        try:
            assert proc.stdout is not None
            for raw_line in proc.stdout:
                if cancel_event.is_set():
                    proc.terminate()
                    callbacks.on_error("Cancelled")
                    return True
                line = raw_line.strip()
                if not line:
                    continue
                try:
                    ev = json.loads(line)
                except Exception:
                    continue

                if ev.get("session_id") and not sid:
                    sid = str(ev["session_id"])

                ev_type = ev.get("type", "")
                if ev_type == "system" and ev.get("subtype") == "api_retry":
                    status_code = ev.get("error_status")
                    err_kind = ev.get("error") or "api_retry"
                    if status_code in (401, 403):
                        proc.terminate()
                        callbacks.on_error(f"Claude authentication failed (HTTP {status_code}: {err_kind}). Check ~/.claude/settings.json or run `claude auth`.")
                        return True
                    callbacks.on_status(f"Claude retrying ({err_kind})…")
                elif ev_type == "stream_event":
                    inner = ev.get("event") or {}
                    if inner.get("type") == "content_block_delta":
                        delta = (inner.get("delta") or {}).get("text") or ""
                        if delta:
                            emitted.append(delta)
                            callbacks.on_delta(delta)
                elif ev_type == "assistant":
                    msg = ev.get("message") or {}
                    blocks = msg.get("content") or []
                    txt = "".join(
                        b.get("text", "") for b in blocks if isinstance(b, dict) and b.get("type") == "text"
                    )
                    if txt:
                        already = "".join(emitted)
                        if txt.startswith(already):
                            diff = txt[len(already) :]
                            if diff:
                                emitted.append(diff)
                                callbacks.on_delta(diff)
                        elif not emitted:
                            emitted.append(txt)
                            callbacks.on_delta(txt)
                elif ev_type == "result":
                    if ev.get("is_error"):
                        if allow_fallback:
                            proc.wait(timeout=2)
                            return False
                        callbacks.on_error(str(ev.get("result") or "Claude error"))
                        proc.wait(timeout=2)
                        return True
                    res = ev.get("result") or ""
                    if isinstance(res, str) and res.strip():
                        result_text = res.strip()

            rc = proc.wait()
            stderr_txt = proc.stderr.read().strip() if proc.stderr else ""
            final_text = "".join(emitted).strip() or result_text
            if result_text and not emitted:
                callbacks.on_delta(result_text)

            if rc != 0 and not final_text:
                if allow_fallback:
                    return False
                callbacks.on_error(stderr_txt or f"Claude exited with code {rc}")
                return True

            if not final_text and allow_fallback:
                return False

            callbacks.on_done(final_text, sid, int((time.monotonic() - t0) * 1000))
            return True
        except Exception as exc:
            try:
                proc.kill()
            except Exception:
                pass
            if allow_fallback:
                return False
            callbacks.on_error(str(exc))
            return True
