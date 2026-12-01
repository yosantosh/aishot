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

            # Verify BOTH full and crop images were encoded in payload, as JPEG, with an output cap
            payload = _MockOpenAIHandler.last_payload
            user_msg = next(m for m in payload["messages"] if m["role"] == "user")
            image_parts = [p for p in user_msg["content"] if p.get("type") == "image_url"]
            self.assertEqual(len(image_parts), 2)
            self.assertTrue(all(p["image_url"]["url"].startswith("data:image/jpeg;base64,") for p in image_parts))
            self.assertGreater(payload.get("max_tokens", 0), 0)
        finally:
            server.shutdown()
            server.server_close()

    def test_fast_lane_auto_pick_and_text_selection_turn(self) -> None:
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _MockOpenAIHandler)
        port = server.server_address[1]
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            # No fast provider configured yet -> falls back to None
            self.assertIsNone(self.engine.get_fast_lane())
            self.engine.add_openai_profile(
                profile_id="local-ollama",
                display_name="Ollama (Local)",
                base_url=f"http://127.0.0.1:{port}/v1",
                api_key="",
                default_model="vision-fast",
                preset="ollama",
                requires_api_key=False,
            )
            self.assertEqual(self.engine.get_fast_lane(), ("local-ollama", "vision-fast"))
            self.engine.set_fast_lane("off")
            self.assertIsNone(self.engine.get_fast_lane())
            self.engine.set_fast_lane("auto")

            meta = {"x": 100, "y": 200, "window": {"pid": 0, "title": "Notes — Papers", "wm_class": "org.gnome.Papers"}}
            sid, msg_id, pid, mid = self.engine.begin_text_selection_session("photosynthesis", meta)
            self.assertEqual((pid, mid), ("local-ollama", "vision-fast"))
            imgs, prompt = self.engine.prepare_text_selection_turn(sid, "photosynthesis", meta)
            self.assertEqual(imgs, [])
            self.assertIn("<selected_text>\nphotosynthesis\n</selected_text>", prompt)

            done_ev = threading.Event()
            out: list[str] = []
            self.engine.run_session_turn_async(
                sid, msg_id, prompt, [],
                on_delta=lambda _c: None,
                on_status=lambda _s: None,
                on_done=lambda txt, _ms: (out.append(txt), done_ev.set()),
                on_error=lambda err: (out.append("ERR " + err), done_ev.set()),
            )
            self.assertTrue(done_ev.wait(5.0))
            self.assertEqual(out, ["Hello from AIShot!"])
            msgs = _MockOpenAIHandler.last_payload["messages"]
            self.assertEqual(len(msgs), 1)
            sent = msgs[0]["content"]
            self.assertIn("photosynthesis", sent if isinstance(sent, str) else sent[-1]["text"])
            if isinstance(sent, list):
                self.assertFalse(any(p.get("type") == "image_url" for p in sent))
            session = self.db.get_session(sid)
            self.assertEqual(session["selection"]["mode"], "text")

        finally:
            server.shutdown()
            server.server_close()

    def test_quick_ask_session_first_question(self) -> None:
        sid = self.engine.create_quick_ask_session()
        session = self.db.get_session(sid)
        self.assertEqual(session["selection"]["mode"], "quick")
        self.assertEqual(session["messages"], [])
        _msg_id, imgs, prompt = self.engine.queue_followup(sid, "What is entropy?")
        self.assertEqual(imgs, [])
        self.assertTrue(prompt.startswith("You are AIShot"))
        self.assertIn("What is entropy?", prompt)

    def test_cli_flag_quoting_for_agy_codex_claude(self) -> None:
        from unittest.mock import patch
        from providers.antigravity_provider import AntigravityAdapter
        from providers.codex_provider import CodexAdapter
        from providers.claude_provider import ClaudeAdapter
        from providers.base import StreamCallbacks

        img = Path(self._tmp.name) / "shot.png"
        Image.new("RGB", (32, 32), (10, 10, 10)).save(img)

        seen_cmds: list[list[str]] = []

        stdin_payloads: list[str] = []

        class _FakeProc:
            def __init__(self, stdout_lines: list[str]) -> None:
                import io

                class _Stdin(io.StringIO):
                    def close(self_inner) -> None:
                        stdin_payloads.append(self_inner.getvalue())
                        super().close()

                self.stdin = _Stdin()
                self.stdout = iter(stdout_lines)
                self.stderr = io.StringIO("")

            def wait(self, timeout=None) -> int:
                return 0

            def terminate(self) -> None:
                pass

        cb = StreamCallbacks(lambda _c: None, lambda _s: None, lambda _t, _s, _m: None, lambda _e: None)

        # Antigravity sends prompt + images as stream-json on stdin, with --model= inline
        with patch("providers.antigravity_provider.resolve_cli", return_value="/usr/bin/agy"), patch(
            "subprocess.Popen",
            side_effect=lambda cmd, **_kw: (seen_cmds.append(cmd), _FakeProc(['{"event":"result","result":{"status":"SUCCESS","response":"ok"}}']))[1],
        ):
            AntigravityAdapter().run_turn({}, "gemini-3.8-flash-high", "explain", [str(img)], [], "", cb, threading.Event())
        self.assertIn("--input-format=stream-json", seen_cmds[-1])
        self.assertIn("--model=gemini-3.8-flash-high", seen_cmds[-1])
        self.assertFalse(any(arg.startswith("--print=") for arg in seen_cmds[-1]))
        # agy stream-json rejects "image" blocks: images must go as paths inside an --add-dir workspace
        self.assertIn(f"--add-dir={img.resolve().parent}", seen_cmds[-1])
        agy_msg = json.loads(stdin_payloads[-1])
        blocks = agy_msg["message"]["content"]
        self.assertTrue(all(b["type"] == "text" for b in blocks))
        self.assertIn(str(img), blocks[0]["text"])

        # Codex must end with `-- -` and write prompt to stdin (not after variadic -i)
        with patch("providers.codex_provider.resolve_cli", return_value="/usr/bin/codex"), patch(
            "subprocess.Popen",
            side_effect=lambda cmd, **_kw: (seen_cmds.append(cmd), _FakeProc(['{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}']))[1],
        ):
            CodexAdapter().run_turn({}, "gpt-5.6-terra", "explain", [str(img)], [], "", cb, threading.Event())
        self.assertEqual(seen_cmds[-1][-2:], ["--", "-"])
        self.assertNotIn("--ignore-user-config", seen_cmds[-1])

        # Codex fast mode skips the user config and lowers reasoning effort
        with patch("providers.codex_provider.resolve_cli", return_value="/usr/bin/codex"), patch(
            "subprocess.Popen",
            side_effect=lambda cmd, **_kw: (seen_cmds.append(cmd), _FakeProc(['{"type":"item.completed","item":{"type":"agent_message","text":"ok"}}']))[1],
        ):
            CodexAdapter().run_turn({"_fast": True}, "gpt-5.6-terra", "explain", [str(img)], [], "", cb, threading.Event())
        self.assertIn("--ignore-user-config", seen_cmds[-1])
        self.assertIn('model_reasoning_effort="low"', seen_cmds[-1])
        self.assertEqual(seen_cmds[-1][-2:], ["--", "-"])

        # Claude streams partial deltas and runs without agent tools
        with patch("providers.claude_provider.resolve_cli", return_value="/usr/bin/claude"), patch(
            "subprocess.Popen",
            side_effect=lambda cmd, **_kw: (seen_cmds.append(cmd), _FakeProc(['{"type":"result","result":"ok"}']))[1],
        ):
            ClaudeAdapter().run_turn({"_fast": True}, "haiku", "explain", [str(img)], [], "", cb, threading.Event())
        claude_cmd = next(c for c in reversed(seen_cmds) if "--input-format" in c)
        self.assertIn("--include-partial-messages", claude_cmd)
        self.assertEqual(claude_cmd[claude_cmd.index("--tools") + 1], "")

        # Claude read fallback must separate variadic --add-dir from prompt with `--`
        with patch("providers.claude_provider.resolve_cli", return_value="/usr/bin/claude"), patch(
            "subprocess.Popen",
            side_effect=lambda cmd, **_kw: (seen_cmds.append(cmd), _FakeProc(['{"type":"result","result":"ok"}']))[1],
        ):
            ClaudeAdapter()._run_read_tool_fallback("/usr/bin/claude", "haiku", "explain", [str(img)], "", cb, threading.Event(), 0.0)
        self.assertEqual(seen_cmds[-1][-2], "--")


if __name__ == "__main__":
    unittest.main()
