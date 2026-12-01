"""OpenCode LLM provider adapter (HTTP local service + CLI fallback)."""

from __future__ import annotations

import base64
import json
import os
import re
import subprocess
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

from .base import ModelInfo, ProviderAdapter, ProviderStatus, StreamCallbacks, image_mime, resolve_cli, subprocess_env


class OpenCodeAdapter(ProviderAdapter):
    kind = "opencode"

    def __init__(self) -> None:
        self._prewarm_lock = threading.Lock()
        self._prewarmed: tuple[float, str, str, str] | None = None

    def _service_info(self) -> dict[str, Any] | None:
        p = Path(
            os.environ.get("XDG_STATE_HOME", os.path.expanduser("~/.local/state"))
        ) / "opencode" / "service.json"
        if not p.exists():
            return None
        try:
            data = json.loads(p.read_text(encoding="utf-8"))
            if data.get("url") and data.get("password"):
                return data
        except Exception:
            pass
        return None

    def _model_state(self) -> dict[str, Any]:
        p = Path(
            os.environ.get("XDG_STATE_HOME", os.path.expanduser("~/.local/state"))
        ) / "opencode" / "model.json"
        if not p.exists():
            return {}
        try:
            return json.loads(p.read_text(encoding="utf-8"))
        except Exception:
            return {}

    def _default_model_from_config(self) -> str:
        cfg_path = Path(
            os.environ.get("XDG_CONFIG_HOME", os.path.expanduser("~/.config"))
        ) / "opencode" / "opencode.jsonc"
        if cfg_path.exists():
            try:
                txt = cfg_path.read_text(encoding="utf-8")
                m = re.search(r'"model"\s*:\s*"([^"]+)"', txt)
                if m:
                    return m.group(1)
            except Exception:
                pass
        st = self._model_state()
        recent = st.get("recent") or []
        if recent:
            r = recent[0]
            return f"{r['providerID']}/{r['modelID']}"
        return "opencode/deepseek-v4.1-flash-free"

    def _auth_header(self, svc: dict[str, Any]) -> str:
        raw = f"opencode:{svc['password']}".encode("utf-8")
        return "Basic " + base64.b64encode(raw).decode("ascii")

    def _http_json(
        self,
        svc: dict[str, Any],
        path: str,
        method: str = "GET",
        body: dict[str, Any] | None = None,
        timeout: float = 5.0,
    ) -> Any:
        url = svc["url"].rstrip("/") + path
        data = json.dumps(body).encode("utf-8") if body is not None else None
        headers = {
            "Authorization": self._auth_header(svc),
            "Accept": "application/json",
        }
        if data is not None:
            headers["Content-Type"] = "application/json"
        req = urllib.request.Request(url, data=data, headers=headers, method=method)
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8").strip()
            return json.loads(raw) if raw else {}

    def probe(self, config: dict[str, Any]) -> ProviderStatus:
        cli = resolve_cli("opencode")
        svc = self._service_info()
        default_model = config.get("default_model") or self._default_model_from_config()

        if svc:
            try:
                info = self._http_json(svc, "/api/info", timeout=1.2)
                return ProviderStatus(
                    provider_id=config["id"],
                    kind=self.kind,
                    display_name=config.get("display_name", "OpenCode"),
                    available=True,
                    connected=True,
                    reason=f"Live service ({svc['url']})",
                    binary_path=cli or "",
                    base_url=svc["url"],
                    default_model=default_model,
                    detected_source="opencode-service" if info else "opencode-service",
                )
            except Exception:
                pass

        if cli:
            return ProviderStatus(
                provider_id=config["id"],
                kind=self.kind,
                display_name=config.get("display_name", "OpenCode"),
                available=True,
                connected=True,
                reason="CLI detected (standalone/auto-start)",
                binary_path=cli,
                default_model=default_model,
                detected_source="cli",
            )

        return ProviderStatus(
            provider_id=config["id"],
            kind=self.kind,
            display_name=config.get("display_name", "OpenCode"),
            available=False,
            connected=False,
            reason="opencode binary not found",
            default_model=default_model,
        )

    def one_click_connect(self, config: dict[str, Any]) -> tuple[bool, str]:
        svc = self._service_info()
        if svc:
            try:
                self._http_json(svc, "/api/info", timeout=1.5)
                return True, f"Connected to OpenCode service at {svc['url']}"
            except Exception:
                pass
        cli = resolve_cli("opencode")
        if not cli:
            return False, "opencode CLI not found in PATH or ~/.opencode/bin"
        try:
            subprocess.run(
                [cli, "service", "start"],
                env=subprocess_env(),
                capture_output=True,
                text=True,
                timeout=8,
            )
        except Exception:
            pass
        svc = self._service_info()
        if svc:
            return True, f"Started OpenCode service at {svc['url']}"
        return True, f"Using OpenCode CLI ({cli})"

    def list_models(self, config: dict[str, Any], force_refresh: bool = False) -> list[ModelInfo]:
        state = self._model_state()
        recent_keys = {
            f"{item.get('providerID')}/{item.get('modelID')}"
            for item in (state.get("recent") or [])
            if item.get("providerID") and item.get("modelID")
        }

        svc = self._service_info()
        if svc:
            try:
                enabled_provs: set[str] = set()
                try:
                    pdata = self._http_json(svc, "/api/provider", timeout=2.0).get("data") or []
                    enabled_provs = {
                        p["id"] for p in pdata if p.get("id") and p.get("activation") == "enabled"
                    }
                except Exception:
                    pass

                payload = self._http_json(svc, "/api/model", timeout=4.0)
                items = payload.get("data") or []
                models: list[ModelInfo] = []
                seen_ids: set[str] = set()
                for item in items:
                    if item.get("enabled") is False:
                        continue
                    pid = item.get("providerID") or ""
                    mid = item.get("modelID") or item.get("id") or ""
                    if not pid or not mid:
                        continue
                    full_id = f"{pid}/{mid}"
                    if full_id in seen_ids:
                        continue
                    seen_ids.add(full_id)
                    caps = item.get("capabilities") or {}
                    inputs = caps.get("input") or ["text", "image"]
                    supports_vision = "image" in inputs
                    name = item.get("name") or mid
                    is_active_prov = (not enabled_provs) or (pid in enabled_provs)
                    models.append(
                        ModelInfo(
                            model_id=full_id,
                            display_name=f"{name} ({pid})" if is_active_prov else f"{name} ({pid} • unverified)",
                            group_name=pid,
                            supports_vision=supports_vision,
                            is_recent=full_id in recent_keys,
                            meta={
                                "providerID": pid,
                                "modelID": mid,
                                "family": item.get("family", ""),
                                "activation_enabled": is_active_prov,
                                "variants": list((item.get("variants") or {}).keys())
                                if isinstance(item.get("variants"), dict)
                                else [],
                            },
                        )
                    )
                if models:
                    models.sort(
                        key=lambda m: (
                            not m.is_recent,
                            not m.meta.get("activation_enabled", True),
                            not m.supports_vision,
                            m.group_name.lower(),
                            m.display_name.lower(),
                        )
                    )
                    return models
            except Exception:
                pass

        # Fallback: parse `opencode models --server` or `--standalone`
        cli = resolve_cli("opencode")
        if cli:
            cmd = [cli, "models"]
            env = subprocess_env()
            if svc:
                cmd.extend(["--server", svc["url"]])
                env["OPENCODE_PASSWORD"] = svc["password"]
            else:
                cmd.append("--standalone")
            try:
                proc = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=15)
                if proc.returncode == 0 and proc.stdout.strip():
                    models = []
                    seen_cli_ids: set[str] = set()
                    for line in proc.stdout.splitlines():
                        line = line.strip()
                        if not line or "/" not in line or line in seen_cli_ids:
                            continue
                        seen_cli_ids.add(line)
                        pid, mid = line.split("/", 1)
                        models.append(
                            ModelInfo(
                                model_id=line,
                                display_name=f"{mid} ({pid})",
                                group_name=pid,
                                supports_vision=True,
                                is_recent=line in recent_keys,
                            )
                        )
                    if models:
                        models.sort(key=lambda m: (not m.is_recent, m.group_name, m.display_name))
                        return models
            except Exception:
                pass

        # Instant offline fallback from recent models
        fallback = [
            ModelInfo(
                model_id=f"{r['providerID']}/{r['modelID']}",
                display_name=f"{r['modelID']} ({r['providerID']})",
                group_name=r["providerID"],
                supports_vision=True,
                is_recent=True,
            )
            for r in (state.get("recent") or [])
            if r.get("providerID") and r.get("modelID")
        ]
        if fallback:
            return fallback
        return [
            ModelInfo(
                model_id="opencode/deepseek-v4.1-flash-free",
                display_name="DeepSeek V4.1 Flash Free (opencode)",
                group_name="opencode",
                supports_vision=True,
                is_recent=True,
            )
        ]

    # ------------------------------------------------------------------
    # Session prewarm: create + configure a session while the user is still
    # selecting, saving two HTTP round-trips on the critical path.
    # ------------------------------------------------------------------

    _PREWARM_TTL_S = 120.0

    def _create_session(self, svc: dict[str, Any]) -> str:
        created = self._http_json(svc, "/api/session", method="POST", body={}, timeout=5.0)
        return (created.get("data") or {}).get("id") or ""

    def _set_session_model(self, svc: dict[str, Any], sid: str, model_id: str) -> None:
        self._http_json(
            svc,
            f"/api/session/{sid}/model",
            method="POST",
            body={"model": self._parse_model_ref(model_id)},
            timeout=5.0,
        )

    def _take_prewarmed_session(self, svc: dict[str, Any], model_id: str) -> str:
        with self._prewarm_lock:
            entry = self._prewarmed
            self._prewarmed = None
        if not entry:
            return ""
        ts, url, mid, sid = entry
        if url != svc["url"] or mid != model_id or time.monotonic() - ts > self._PREWARM_TTL_S:
            return ""
        return sid

    def prewarm(self, config: dict[str, Any], model_id: str) -> None:
        svc = self._service_info()
        if not svc:
            return
        chosen = model_id or config.get("default_model") or self._default_model_from_config()
        with self._prewarm_lock:
            entry = self._prewarmed
            if entry and entry[1] == svc["url"] and entry[2] == chosen and time.monotonic() - entry[0] < self._PREWARM_TTL_S:
                return
        try:
            sid = self._create_session(svc)
            if sid:
                self._set_session_model(svc, sid, chosen)
                with self._prewarm_lock:
                    self._prewarmed = (time.monotonic(), svc["url"], chosen, sid)
        except Exception:
            pass

    @staticmethod
    def _parse_model_ref(model_id: str) -> dict[str, str]:
        variant = ""
        base = model_id
        if "#" in base:
            base, variant = base.split("#", 1)
        if "/" in base:
            pid, mid = base.split("/", 1)
        else:
            pid, mid = "opencode", base
        ref = {"providerID": pid, "id": mid}
        if variant:
            ref["variant"] = variant
        return ref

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
        t0 = time.monotonic()
        chosen_model = model_id or config.get("default_model") or self._default_model_from_config()

        svc = self._service_info()
        if svc:
            try:
                ok = self._run_via_http(
                    svc,
                    chosen_model,
                    prompt,
                    images,
                    provider_session_id,
                    callbacks,
                    cancel_event,
                    t0,
                )
                if ok:
                    return
            except Exception:
                if cancel_event.is_set():
                    callbacks.on_error("Cancelled")
                    return
                # Fall through to CLI invocation

        self._run_via_cli(
            svc,
            chosen_model,
            prompt,
            images,
            provider_session_id,
            callbacks,
            cancel_event,
            t0,
        )

    def _run_via_http(
        self,
        svc: dict[str, Any],
        model_id: str,
        prompt: str,
        images: list[str],
        provider_session_id: str,
        callbacks: StreamCallbacks,
        cancel_event: threading.Event,
        t0: float,
    ) -> bool:
        callbacks.on_status(f"OpenCode: {model_id}")
        sid = provider_session_id
        model_already_set = False
        if not sid:
            sid = self._take_prewarmed_session(svc, model_id)
            model_already_set = bool(sid)
        if not sid:
            sid = self._create_session(svc)
            if not sid:
                return False

        if not model_already_set:
            self._set_session_model(svc, sid, model_id)

        # Open SSE stream BEFORE posting prompt so no early deltas are missed.
        sse_url = svc["url"].rstrip("/") + "/api/event"
        sse_req = urllib.request.Request(
            sse_url,
            headers={
                "Authorization": self._auth_header(svc),
                "Accept": "text/event-stream",
            },
        )
        sse_resp = urllib.request.urlopen(sse_req, timeout=180.0)

        done_event = threading.Event()
        stream_state: dict[str, Any] = {"parts": [], "error": ""}

        def _sse_reader() -> None:
            try:
                cur_event = ""
                for raw_line in sse_resp:
                    if cancel_event.is_set() or done_event.is_set():
                        break
                    line = raw_line.decode("utf-8", "ignore").rstrip("\r\n")
                    if line.startswith("event:"):
                        cur_event = line[6:].strip()
                        continue
                    if not line.startswith("data:"):
                        continue
                    payload_raw = line[5:].strip()
                    if not payload_raw:
                        continue
                    try:
                        ev = json.loads(payload_raw)
                    except Exception:
                        continue

                    ev_type = ev.get("type") or cur_event
                    props = ev.get("data") or ev.get("properties") or ev.get("payload") or ev
                    if not isinstance(props, dict):
                        props = ev
                    ev_sid = ev.get("sessionID") or props.get("sessionID")
                    if ev_sid and ev_sid != sid:
                        continue

                    if ev_type == "session.text.delta":
                        delta = props.get("delta") or props.get("text") or ""
                        if delta:
                            stream_state["parts"].append(delta)
                            callbacks.on_delta(delta)
                    elif ev_type == "session.text.ended":
                        text = props.get("text") or ""
                        if text and not stream_state["parts"]:
                            stream_state["parts"].append(text)
                            callbacks.on_delta(text)
                    elif ev_type == "session.execution.succeeded":
                        done_event.set()
                        break
                    elif ev_type in ("session.execution.failed", "session.execution.interrupted"):
                        err = props.get("error") or ev_type
                        if isinstance(err, dict):
                            err = err.get("message") or json.dumps(err)
                        stream_state["error"] = str(err)
                        done_event.set()
                        break
            except Exception as exc:
                if not done_event.is_set() and not cancel_event.is_set():
                    stream_state["error"] = str(exc)
                done_event.set()
            finally:
                try:
                    sse_resp.close()
                except Exception:
                    pass

        reader_thread = threading.Thread(target=_sse_reader, daemon=True)
        reader_thread.start()

        files_payload = []
        for idx, img_path in enumerate(images):
            if not img_path or not os.path.exists(img_path):
                continue
            b64 = base64.b64encode(Path(img_path).read_bytes()).decode("ascii")
            name = "full_screen.png" if idx == 0 else f"selection_{idx}.png"
            files_payload.append(
                {
                    "uri": f"data:{image_mime(img_path)};base64,{b64}",
                    "source": {"type": "inline"},
                    "name": name,
                }
            )

        body: dict[str, Any] = {"text": prompt}
        if files_payload:
            body["files"] = files_payload

        try:
            self._http_json(svc, f"/api/session/{sid}/prompt", method="POST", body=body, timeout=15.0)
        except Exception:
            done_event.set()
            try:
                sse_resp.close()
            except Exception:
                pass
            raise

        # Wait for execution completion or cancellation
        while not done_event.wait(timeout=0.15):
            if cancel_event.is_set():
                try:
                    self._http_json(svc, f"/api/session/{sid}/interrupt", method="POST", body={}, timeout=2.0)
                except Exception:
                    pass
                try:
                    sse_resp.close()
                except Exception:
                    pass
                callbacks.on_error("Cancelled")
                return True

        latency_ms = int((time.monotonic() - t0) * 1000)
        if stream_state["error"]:
            callbacks.on_error(stream_state["error"])
            return True

        full_text = "".join(stream_state["parts"]).strip()
        if not full_text:
            # Fetch final assistant message directly in case SSE missed text deltas.
            try:
                msgs = self._http_json(svc, f"/api/session/{sid}/message", timeout=5.0).get("data") or []
                for m in reversed(msgs):
                    if m.get("type") == "assistant":
                        content = m.get("content")
                        if isinstance(content, str):
                            full_text = content
                        elif isinstance(content, list):
                            full_text = "".join(
                                p.get("text", "") for p in content if isinstance(p, dict) and p.get("type") == "text"
                            )
                        if full_text:
                            callbacks.on_delta(full_text)
                            break
            except Exception:
                pass

        if not full_text:
            return False

        callbacks.on_done(full_text, sid, latency_ms)
        return True

    def _run_via_cli(
        self,
        svc: dict[str, Any] | None,
        model_id: str,
        prompt: str,
        images: list[str],
        provider_session_id: str,
        callbacks: StreamCallbacks,
        cancel_event: threading.Event,
        t0: float,
    ) -> None:
        cli = resolve_cli("opencode")
        if not cli:
            callbacks.on_error("OpenCode CLI is not installed.")
            return

        callbacks.on_status(f"OpenCode CLI: {model_id}")
        env = subprocess_env()
        cmd = [cli, "run", "--model", model_id, "--format", "json"]
        if svc:
            cmd.extend(["--server", svc["url"]])
            env["OPENCODE_PASSWORD"] = svc["password"]
        else:
            cmd.append("--standalone")

        if provider_session_id:
            cmd.extend(["--session", provider_session_id])

        for img_path in images:
            if img_path and os.path.exists(img_path):
                cmd.extend(["--file", img_path])

        cmd.append(prompt)

        proc = subprocess.Popen(
            cmd,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            bufsize=1,
        )

        collected: list[str] = []
        new_sid = provider_session_id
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
                    collected.append(line + "\n")
                    callbacks.on_delta(line + "\n")
                    continue

                if ev.get("sessionID") and not new_sid:
                    new_sid = ev["sessionID"]
                ev_type = ev.get("type", "")
                part = ev.get("part") or {}
                if ev_type == "text":
                    txt = part.get("text") or ev.get("text") or ""
                    if txt:
                        collected.append(txt)
                        callbacks.on_delta(txt)
                elif ev_type == "error":
                    err = ev.get("error") or part.get("error") or "OpenCode error"
                    proc.wait(timeout=2)
                    callbacks.on_error(str(err))
                    return

            rc = proc.wait()
            stderr_txt = proc.stderr.read().strip() if proc.stderr else ""
            if rc != 0 and not collected:
                callbacks.on_error(stderr_txt or f"OpenCode exited with code {rc}")
                return
            callbacks.on_done("".join(collected).strip(), new_sid, int((time.monotonic() - t0) * 1000))
        except Exception as exc:
            try:
                proc.kill()
            except Exception:
                pass
            callbacks.on_error(str(exc))
