"""Codex CLI LLM provider adapter."""

from __future__ import annotations

import json
import os
import subprocess
import tempfile
import threading
import time
import tomllib
from pathlib import Path
from typing import Any

from .base import ModelInfo, ProviderAdapter, ProviderStatus, StreamCallbacks, resolve_cli, subprocess_env


class CodexAdapter(ProviderAdapter):
    kind = "codex"

    def _codex_home(self) -> Path:
        return Path(os.environ.get("CODEX_HOME", os.path.expanduser("~/.codex")))

    def _default_model(self) -> str:
        cfg_file = self._codex_home() / "config.toml"
        if cfg_file.exists():
            try:
                data = tomllib.loads(cfg_file.read_text(encoding="utf-8"))
                if data.get("model"):
                    return str(data["model"])
            except Exception:
                pass
        return "gpt-5.6-terra"

    def probe(self, config: dict[str, Any]) -> ProviderStatus:
        cli = resolve_cli("codex")
        auth_file = self._codex_home() / "auth.json"
        default_model = config.get("default_model") or self._default_model()

        if not cli:
            return ProviderStatus(
                provider_id=config["id"],
                kind=self.kind,
                display_name=config.get("display_name", "Codex"),
                available=False,
                connected=False,
                reason="codex binary not found",
                default_model=default_model,
            )

        has_auth = auth_file.exists() or bool(os.environ.get("OPENAI_API_KEY"))
        return ProviderStatus(
            provider_id=config["id"],
            kind=self.kind,
            display_name=config.get("display_name", "Codex"),
            available=True,
            connected=has_auth,
            reason="Authenticated via ~/.codex/auth.json" if has_auth else "Run `codex login` to authenticate",
            binary_path=cli,
            default_model=default_model,
            detected_source="codex-auth" if has_auth else "cli",
        )

    def list_models(self, config: dict[str, Any], force_refresh: bool = False) -> list[ModelInfo]:
        default_m = self._default_model()
        cache_file = self._codex_home() / "models_cache.json"
        models: list[ModelInfo] = []
        if cache_file.exists():
            try:
                data = json.loads(cache_file.read_text(encoding="utf-8"))
                for m in data.get("models") or []:
                    slug = m.get("slug") or m.get("id")
                    if not slug:
                        continue
                    modalities = m.get("input_modalities") or ["text", "image"]
                    models.append(
                        ModelInfo(
                            model_id=slug,
                            display_name=m.get("display_name") or slug,
                            group_name="Codex",
                            supports_vision="image" in modalities,
                            is_recent=(slug == default_m),
                            meta={"description": m.get("description", "")},
                        )
                    )
            except Exception:
                pass

        if not models:
            models = [
                ModelInfo(model_id="gpt-5.6-terra", display_name="GPT-5.6 Terra", group_name="Codex", is_recent=True),
                ModelInfo(model_id="gpt-6.1-sol", display_name="GPT-6.1 Sol", group_name="Codex"),
                ModelInfo(model_id="gpt-6-astra", display_name="GPT-6 Astra", group_name="Codex"),
            ]
        models.sort(key=lambda m: (not m.is_recent, not m.supports_vision, m.display_name.lower()))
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
        cli = resolve_cli("codex")
        if not cli:
            callbacks.on_error("Codex CLI is not installed.")
            return

        t0 = time.monotonic()
        chosen_model = model_id or config.get("default_model") or self._default_model()
        callbacks.on_status(f"Codex: {chosen_model}")

        with tempfile.NamedTemporaryFile(prefix="aishot-codex-", suffix=".txt", delete=False) as tf:
            out_file = tf.name

        try:
            # Build a temp file for the prompt so we avoid ARG_MAX limits and stdin race conditions.
            with tempfile.NamedTemporaryFile(
                prefix="aishot-codex-prompt-", suffix=".txt", mode="w", encoding="utf-8", delete=False
            ) as pf:
                prompt_file = pf.name
                pf.write(prompt)
        except Exception:
            prompt_file = None

        # Your ~/.codex/config.toml may set reasoning to "xhigh" and load MCP servers/plugins; for an
        # on-screen answer that costs 15+ s. Fast mode skips the user config and asks for low effort.
        speed_args: list[str] = []
        if config.get("_fast"):
            speed_args = ["--ignore-user-config", "-c", 'model_reasoning_effort="low"']

        try:
            if provider_session_id:
                cmd = [
                    cli,
                    "exec",
                    "resume",
                    *speed_args,
                    "--skip-git-repo-check",
                    "-m",
                    chosen_model,
                    "--json",
                    "-o",
                    out_file,
                ]
                for img in images:
                    if img and os.path.exists(img):
                        cmd.extend(["-i", img])
                cmd.extend(["--", provider_session_id])
                # Pass prompt via stdin to avoid ARG_MAX; use a writer thread.
                use_stdin = True
            else:
                cmd = [
                    cli,
                    "exec",
                    *speed_args,
                    "-m",
                    chosen_model,
                    "--skip-git-repo-check",
                    "-s",
                    "read-only",
                    "--json",
                    "-o",
                    out_file,
                ]
                for img in images:
                    if img and os.path.exists(img):
                        cmd.extend(["-i", img])
                # Pass `-` to tell codex to read from stdin
                cmd.extend(["--", "-"])
                use_stdin = True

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
                proc.stdin.write(prompt)
                proc.stdin.flush()
                proc.stdin.close()
            except Exception:
                pass

            thread_id = provider_session_id
            streamed_chunks: list[str] = []
            last_text = ""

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
                    continue

                ev_type = ev.get("type", "")
                if ev_type == "thread.started" and ev.get("thread_id"):
                    thread_id = ev["thread_id"]
                elif ev_type == "item.agent_message.delta" or ev_type == "response.output_text.delta":
                    delta = ev.get("delta") or ""
                    if delta:
                        streamed_chunks.append(delta)
                        callbacks.on_delta(delta)
                elif ev_type == "item.completed":
                    item = ev.get("item") or {}
                    if item.get("type") == "agent_message":
                        txt = item.get("text") or ""
                        if txt:
                            last_text = txt
                            if not streamed_chunks:
                                callbacks.on_delta(txt)
                elif ev_type == "error":
                    err_msg = ev.get("message") or json.dumps(ev)
                    callbacks.on_error(err_msg)
                    proc.wait(timeout=2)
                    return

            rc = proc.wait()
            file_text = ""
            if os.path.exists(out_file):
                file_text = Path(out_file).read_text(encoding="utf-8", errors="ignore").strip()

            final_text = file_text or "".join(streamed_chunks).strip() or last_text
            if final_text and not streamed_chunks and final_text != last_text:
                callbacks.on_delta(final_text)

            if rc != 0 and not final_text:
                stderr_txt = proc.stderr.read().strip() if proc.stderr else ""
                callbacks.on_error(stderr_txt or f"Codex exited with code {rc}")
                return

            callbacks.on_done(final_text, thread_id, int((time.monotonic() - t0) * 1000))
        except Exception as exc:
            callbacks.on_error(str(exc))
        finally:
            try:
                os.remove(out_file)
            except OSError:
                pass
