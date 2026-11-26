"""Tests for AIShotEngine auto-detection and OpenAI-compatible SSE streaming."""

import http.server
import json
import os
import sys
import tempfile
import threading
import unittest
from pathlib import Path

from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "daemon"))

from db import Database
from engine import AIShotEngine


class _MockOpenAIHandler(http.server.BaseHTTPRequestHandler):
    last_payload = None

    def log_message(self, format: str, *args) -> None:  # noqa: A002
        pass

    def do_GET(self) -> None:
        if self.path.endswith("/models"):
            body = json.dumps({"data": [{"id": "vision-fast"}, {"id": "vision-pro"}]}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
        else:
            self.send_response(404)
            self.end_headers()

    def do_POST(self) -> None:
        length = int(self.headers.get("Content-Length", "0"))
        raw = self.rfile.read(length)
        _MockOpenAIHandler.last_payload = json.loads(raw.decode("utf-8"))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for chunk in ("Hello ", "from ", "AIShot!"):
            ev = json.dumps({"choices": [{"delta": {"content": chunk}}]})
            self.wfile.write(f"data: {ev}\n\n".encode("utf-8"))
        self.wfile.write(b"data: [DONE]\n\n")
        self.wfile.flush()


class TestEngineAndProviders(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        os.environ["AISHOT_DATA_DIR"] = self._tmp.name
        self.db = Database(Path(self._tmp.name) / "history.db")
        self.engine = AIShotEngine(self.db)

    def tearDown(self) -> None:
        self.db.close()
        os.environ.pop("AISHOT_DATA_DIR", None)
        self._tmp.cleanup()

    def test_auto_detect_and_fast_cache(self) -> None:
        provs = self.engine.auto_detect_all(refresh_models=False)
        ids = {p["provider_id"] for p in provs}
        self.assertTrue({"opencode", "antigravity", "claude", "codex", "openai-default"}.issubset(ids))

    def test_openai_compat_one_click_and_streaming(self) -> None:
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _MockOpenAIHandler)
        port = server.server_address[1]
        t = threading.Thread(target=server.serve_forever, daemon=True)
        t.start()
        try:
            res = self.engine.add_openai_profile(
                profile_id="mock-local",
                display_name="Mock Local",
                base_url=f"http://127.0.0.1:{port}/v1",
                api_key="",
                default_model="vision-fast",
                preset="custom",
                requires_api_key=False,
            )
            self.assertTrue(res["connected"])
            self.assertEqual([m["model_id"] for m in res["models"]], ["vision-fast", "vision-pro"])

            full = Path(self._tmp.name) / "f.png"
            crop = Path(self._tmp.name) / "c.png"
            Image.new("RGB", (64, 64), (10, 20, 30)).save(full)
            Image.new("RGB", (32, 32), (40, 50, 60)).save(crop)

            sid, msg_id, llm_imgs, prompt = self.engine.create_capture_session(
                str(full),
                str(crop),
                {"mode": "area", "x": 10, "y": 10, "w": 32, "h": 32, "stage_w": 64, "stage_h": 64},
                provider_id="mock-local",
                model_id="vision-fast",
            )

            done_ev = threading.Event()
            deltas: list[str] = []
            errors: list[str] = []
            final_box: list[str] = []

            self.engine.run_session_turn_async(
                sid,
                msg_id,
                prompt,
                llm_imgs,
                on_delta=deltas.append,
                on_status=lambda _s: None,
                on_done=lambda txt, _ms: (final_box.append(txt), done_ev.set()),
                on_error=lambda err: (errors.append(err), done_ev.set()),
            )
            self.assertTrue(done_ev.wait(timeout=5.0))
            self.assertEqual(errors, [])
            self.assertEqual("".join(deltas), "Hello from AIShot!")
            self.assertEqual(final_box[0], "Hello from AIShot!")

            # Verify BOTH full and crop images were encoded in payload
            sent_parts = _MockOpenAIHandler.last_payload["messages"][0]["content"]
            image_parts = [p for p in sent_parts if p.get("type") == "image_url"]
            self.assertEqual(len(image_parts), 2)
        finally:
            server.shutdown()
            server.server_close()

    def test_cli_flag_quoting_for_agy_codex_claude(self) -> None:
        from unittest.mock import patch
        from providers.antigravity_provider import AntigravityAdapter
        from providers.codex_provider import CodexAdapter
        from providers.claude_provider import ClaudeAdapter
        from providers.base import StreamCallbacks

        img = Path(self._tmp.name) / "shot.png"
        Image.new("RGB", (32, 32), (10, 10, 10)).save(img)

        seen_cmds: list[list[str]] = []

        class _FakeProc:
            def __init__(self, stdout_lines: list[str]) -> None:
                import io
                self.stdin = io.StringIO()
                self.stdout = iter(stdout_lines)
                self.stderr = io.StringIO("")

            def wait(self, timeout=None) -> int:
                return 0

            def terminate(self) -> None:
                pass

        cb = StreamCallbacks(lambda _c: None, lambda _s: None, lambda _t, _s, _m: None, lambda _e: None)

        # Antigravity must attach --print= and --model= inline
        with patch("providers.antigravity_provider.resolve_cli", return_value="/usr/bin/agy"), patch(
            "subprocess.Popen",
            side_effect=lambda cmd, **_kw: (seen_cmds.append(cmd), _FakeProc(['{"event":"result","result":{"status":"SUCCESS","response":"ok"}}']))[1],
        ):
            AntigravityAdapter().run_turn({}, "gemini-3.8-flash-high", "explain", [str(img)], [], "", cb, threading.Event())
        self.assertTrue(any(arg.startswith("--print=") for arg in seen_cmds[-1]))
        self.assertIn("--model=gemini-3.8-flash-high", seen_cmds[-1])

        # Codex must end with `-- -` and write prompt to stdin (not after variadic -i)
        with patch("providers.codex_provider.resolve_cli", return_value="/usr/bin/codex"), patch(
            "subprocess.Popen",
            side_effect=lambda cmd, **_kw: (seen_cmds.append(cmd), _FakeProc(['{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}']))[1],
        ):
            CodexAdapter().run_turn({}, "gpt-5.6-terra", "explain", [str(img)], [], "", cb, threading.Event())
        self.assertEqual(seen_cmds[-1][-2:], ["--", "-"])

        # Claude read fallback must separate variadic --add-dir from prompt with `--`
        with patch("providers.claude_provider.resolve_cli", return_value="/usr/bin/claude"), patch(
            "subprocess.Popen",
            side_effect=lambda cmd, **_kw: (seen_cmds.append(cmd), _FakeProc(['{"type":"result","result":"ok"}']))[1],
        ):
            ClaudeAdapter()._run_read_tool_fallback("/usr/bin/claude", "haiku", "explain", [str(img)], "", cb, threading.Event(), 0.0)
        self.assertEqual(seen_cmds[-1][-2], "--")


if __name__ == "__main__":
    unittest.main()
