"""Quick-ask (Ctrl+Alt+I) context: where the user is in the open file, whole-book retrieval,
browser tab matching, media players, terminals, visual apps, and the first-send wait."""

import os
import sys
import tempfile
import threading
import time
import unittest
import zipfile
from pathlib import Path
from unittest.mock import patch

import cairo
from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "daemon"))

from db import Database, get_captures_dir
from engine import AIShotEngine
from media_context import format_now_playing
from selection_context import load_doc_units, locate_visible


def _pdf(path: Path, pages: list[str]) -> None:
    surf = cairo.PDFSurface(str(path), 595, 842)
    ctx = cairo.Context(surf)
    ctx.set_font_size(11)
    for body in pages:
        y = 60
        for line in body.split("\n"):
            ctx.move_to(40, y)
            ctx.show_text(line)
            y += 14
        ctx.show_page()
    surf.finish()


def _epub(path: Path, chapters: list[tuple[str, str]]) -> None:
    with zipfile.ZipFile(path, "w") as zf:
        zf.writestr("META-INF/container.xml", '<container><rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles></container>')
        items = "".join(f'<item id="c{i}" href="ch{i}.xhtml"/>' for i in range(len(chapters)))
        spine = "".join(f'<itemref idref="c{i}"/>' for i in range(len(chapters)))
        zf.writestr("OEBPS/content.opf", f"<package><manifest>{items}</manifest><spine>{spine}</spine></package>")
        for i, (title, body) in enumerate(chapters):
            zf.writestr(f"OEBPS/ch{i}.xhtml", f"<html><body><h1>{title}</h1><p>{body}</p></body></html>")


class TestQuickContext(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        os.environ["AISHOT_DATA_DIR"] = self._tmp.name
        self.dir = Path(self._tmp.name)
        self.db = Database(self.dir / "history.db")
        self.engine = AIShotEngine(self.db)
        self.win = {"pid": 4242, "wm_class": "org.gnome.Papers", "title": "book"}

    def tearDown(self) -> None:
        self.db.close()
        os.environ.pop("AISHOT_DATA_DIR", None)
        self._tmp.cleanup()

    def _patch_file(self, path: Path):
        return patch.object(self.engine.doc_context, "_get_files_for_window", return_value=[str(path)])

    def _big_book(self) -> Path:
        p = self.dir / "book.pdf"
        filler = "\n".join(f"line {k} general commentary about the history of statistics" for k in range(35))
        pages = [f"Chapter {i} heading{i}\n{filler}" for i in range(1, 31)]
        pages[16] = "Chapter 17 Gauss and least squares\nGauss derived the normal distribution from the mean\n" + filler
        pages[4] = "Chapter 5 Boscovich median\nBoscovich minimized the sum of absolute deviations\n" + filler
        _pdf(p, pages)
        return p

    def test_on_screen_text_beats_stale_viewer_page(self) -> None:
        book = self._big_book()
        visible = "Chapter 17 Gauss and least squares Gauss derived the normal distribution from the mean"
        with self._patch_file(book), patch("doc_context.get_pdf_info", return_value=(3, 30)), patch(
            "engine.read_visible_text", return_value=visible
        ):
            chips, ctx = self.engine.build_quick_suggestions({"window": self.win})
        self.assertEqual(ctx["location"], "page 17 of 30")
        self.assertIn("on-screen text", ctx["source"])
        self.assertIn("Gauss derived the normal distribution", ctx["text"])
        self.assertNotIn("heading3\n", ctx["text"])
        self.assertIn("Summarize page 17 of 30", [c["label"] for c in chips])

    def test_falls_back_to_viewer_page_without_accessibility(self) -> None:
        book = self._big_book()
        with self._patch_file(book), patch("doc_context.get_pdf_info", return_value=(5, 30)), patch(
            "engine.read_visible_text", return_value=""
        ):
            _chips, ctx = self.engine.build_quick_suggestions({"window": self.win})
        self.assertEqual(ctx["location"], "page 5 of 30")
        self.assertIn("viewer's saved page", ctx["source"])

    def test_whole_book_question_gets_matching_passages(self) -> None:
        book = self._big_book()
        with self._patch_file(book), patch("doc_context.get_pdf_info", return_value=(17, 30)), patch(
            "engine.read_visible_text", return_value=""
        ):
            _chips, ctx = self.engine.build_quick_suggestions({"window": self.win})
        sid = self.engine.create_quick_ask_session()
        self.engine.attach_quick_context(sid, ctx)
        for _ in range(80):
            if self.db.is_doc_indexed(str(book), os.stat(book).st_mtime_ns):
                break
            time.sleep(0.05)
        _mid, _imgs, prompt = self.engine.queue_followup(sid, "What did Boscovich minimize?")
        self.assertIn("Boscovich minimized the sum of absolute deviations", prompt)
        self.assertIn("whole book", prompt)
        self.assertIn("page 17 of 30", prompt)

    def test_followups_do_not_resend_full_context(self) -> None:
        book = self._big_book()
        with self._patch_file(book), patch("doc_context.get_pdf_info", return_value=(17, 30)), patch(
            "engine.read_visible_text", return_value=""
        ):
            _chips, ctx = self.engine.build_quick_suggestions({"window": self.win})
        sid = self.engine.create_quick_ask_session()
        self.engine.attach_quick_context(sid, ctx)
        msg_id, _imgs, first = self.engine.queue_followup(sid, "explain this page")
        self.assertIn("<recent_context>", first)
        self.db.update_message(msg_id, content="answer", status="done")
        _mid2, _imgs2, second = self.engine.queue_followup(sid, "and why?")
        self.assertNotIn("<recent_context>", second)
        self.assertIn("given in the first turn", second)

    def test_epub_book_is_read_by_chapter(self) -> None:
        p = self.dir / "novel.epub"
        _epub(p, [("Arrival", "The ship docked at dawn in the quiet harbor town. " * 30),
                  ("The Storm", "Lightning split the old oak beside the lighthouse keeper's home. " * 30)])
        doc = load_doc_units(str(p))
        self.assertEqual(len(doc.units), 2)
        self.assertTrue(doc.labels[1].startswith("Chapter 2: The Storm"))
        self.assertEqual(locate_visible(doc, "Lightning split the old oak beside the lighthouse keeper's home"), 1)

    def test_browser_context_only_from_the_front_tab(self) -> None:
        self.engine.web_context.push({"selected": "gradient descent", "context": "Gradient descent steps downhill.",
                                      "title": "Optimization notes", "url": "https://a.example/opt"})
        self.engine.web_context.push({"selected": "sourdough", "context": "Feed the starter daily.",
                                      "title": "Bread recipes", "url": "https://b.example/bread"})
        win = {"pid": 0, "wm_class": "Google-chrome", "title": "Optimization notes - Google Chrome - Work"}
        _chips, ctx = self.engine.build_quick_suggestions({"window": win})
        self.assertEqual(ctx.get("url"), "https://a.example/opt")
        self.assertIn("steps downhill", ctx["text"])
        other = {"pid": 0, "wm_class": "Google-chrome", "title": "Some unrelated tab - Google Chrome"}
        _chips, ctx2 = self.engine.build_quick_suggestions({"window": other})
        self.assertFalse(ctx2.get("text"))

    def test_media_player_now_playing(self) -> None:
        media = {"player": "spotify", "status": "Playing", "title": "Clair de Lune", "artist": "Claude Debussy",
                 "album": "Suite bergamasque", "url": "", "length_s": 300, "position_s": 75}
        win = {"pid": 777, "wm_class": "Spotify", "title": "Claude Debussy - Clair de Lune"}
        with patch("engine.now_playing", return_value=media), patch("engine.read_visible_text", return_value=""):
            chips, ctx = self.engine.build_quick_suggestions({"window": win})
        self.assertEqual(ctx["kind"], "media")
        self.assertIn("Title: Clair de Lune", ctx["text"])
        self.assertIn("Position: 1:15 of 5:00", ctx["text"])
        self.assertTrue(chips[0]["label"].startswith("About “Clair de Lune"))
        self.assertIn("Artist: Claude Debussy", format_now_playing(media))

    def test_terminal_title_only(self) -> None:
        win = {"pid": 0, "wm_class": "org.gnome.Ptyxis", "title": "pluto@box: ~/project"}
        with patch("engine.read_visible_text", return_value="SECRET_TOKEN=abc"):
            _chips, ctx = self.engine.build_quick_suggestions({"window": win})
        self.assertFalse(ctx.get("text"))
        self.assertEqual(ctx["window_title"], "pluto@box: ~/project")

    def test_visual_app_snapshot_is_sent_with_first_question(self) -> None:
        snap_dir = get_captures_dir() / "sel-vid"
        snap_dir.mkdir(parents=True)
        Image.new("RGB", (1280, 720), (20, 20, 20)).save(snap_dir / "window.png")
        win = {"pid": 0, "wm_class": "org.gnome.Showtime", "title": "Lecture 4 - Showtime"}
        _chips, ctx = self.engine.build_quick_suggestions({"window": win, "window_image": str(snap_dir / "window.png")})
        self.assertEqual(ctx["kind"], "visual")
        sid = self.engine.create_quick_ask_session()
        self.engine.attach_quick_context(sid, ctx)
        _mid, imgs, prompt = self.engine.queue_followup(sid, "what is this slide about?")
        self.assertEqual(len(imgs), 1)
        self.assertTrue(imgs[0].endswith("window.jpg"))
        self.assertIn("snapshot of that window", prompt)
        self.assertIn("Lecture 4 - Showtime", prompt)

    def test_continue_chip_only_in_the_same_app_or_file(self) -> None:
        self.db.add_short_memory(
            session_id="s1", app_name="org.gnome.Papers", doc_path="/x/book.pdf", doc_name="book.pdf",
            topic_tags="gauss", summary="Asked 'what did Gauss contribute?' -> least squares", ttl_ms=3_600_000,
        )
        mail = {"pid": 0, "wm_class": "Mailspring", "title": "Mailspring · RE: case"}
        chips, _ = self.engine.build_quick_suggestions({"window": mail})
        self.assertFalse(any(c["label"].startswith("Continue") for c in chips))

        book = self.dir / "book.pdf"
        _pdf(book, ["Gauss page"] * 3)
        with self._patch_file(book), patch("engine.read_visible_text", return_value=""):
            chips2, _ = self.engine.build_quick_suggestions({"window": self.win})
        self.assertTrue(any(c["label"].startswith("Continue: what did Gauss") for c in chips2))

    def test_selection_from_another_app_is_ignored(self) -> None:
        """Bug: a selection made in Chrome showed up as chips in every app's popup."""
        stale = "i bought a domain, shotai.tech"
        mail = {"pid": 31570, "wm_class": "Mailspring", "title": "Mailspring · RE:[CASE 1] Kiro plan hidden"}
        with patch("engine.read_visible_text", return_value="Hey Nishil, here is confirmation of the plan"), patch(
            "engine.read_selection_context", return_value=""
        ):
            chips, ctx = self.engine.build_quick_suggestions({"window": mail, "selection": stale})
        self.assertFalse(any("domain" in c["label"] for c in chips))
        self.assertNotIn("selected_text", ctx)
        self.assertTrue(chips[0]["label"].startswith("Summarize “Kiro plan"))
        # Same text verified by the extension as selected in this window is kept
        with patch("engine.read_visible_text", return_value=""):
            chips2, _ = self.engine.build_quick_suggestions({"window": mail, "selection": stale, "selection_verified": True})
        self.assertTrue(chips2[0]["label"].startswith("Explain “i bought"))

    def test_daemon_uses_focused_window_when_extension_sends_none(self) -> None:
        import aishot_daemon

        fake = {"pid": 31570, "title": "Mailspring · RE: case", "wm_class": "mailspring", "gtk_app_id": ""}
        captured: dict = {}
        app = aishot_daemon.AIShotApplication.__new__(aishot_daemon.AIShotApplication)
        app.engine = self.engine
        app._quick_sid = ""
        app._quick_by_owner = {}
        app._popups = {}

        class _Win:
            def get_visible(self): return False
            def is_active(self): return False
            def set_owner(self, w): pass
            def set_quick_context(self, c): pass
            def set_suggestions(self, c): pass
            def present(self): pass
            def focus_prompt(self): pass

        app._create_popup = lambda sid: _Win()
        with patch("aishot_daemon.focused_window", return_value=fake), patch.object(
            self.engine, "build_quick_suggestions", side_effect=lambda m: (captured.update(m), ([], {}))[1]
        ):
            app.open_quick_ask({})
            for _ in range(40):
                if captured:
                    break
                time.sleep(0.02)
            time.sleep(0.1)  # let the background thread finish writing before the DB closes
        self.assertEqual(captured["window"]["wm_class"], "mailspring")

    def _app_with_fake_popups(self):
        import aishot_daemon

        app = aishot_daemon.AIShotApplication.__new__(aishot_daemon.AIShotApplication)
        app.engine = self.engine
        # The test is about popup bookkeeping; skip the background context threads
        patcher = patch("aishot_daemon.threading.Thread")
        patcher.start()
        self.addCleanup(patcher.stop)
        app._quick_sid = ""
        app._quick_by_owner = {}
        app._popups = {}
        made = []

        class _Win:
            def __init__(self, sid):
                self.sid, self.active, self.closed, self.owner = sid, False, False, None
            def get_visible(self): return True
            def is_active(self): return self.active
            def set_quick_context(self, c): pass
            def set_suggestions(self, c): pass
            def set_owner(self, w): self.owner = w
            def present(self): pass
            def focus_prompt(self): pass
            def close(self):
                self.closed = True
                app._popups.pop(self.sid, None)
                for k, v in list(app._quick_by_owner.items()):
                    if v == self.sid:
                        app._quick_by_owner.pop(k)

        def _create(sid):
            w = _Win(sid)
            app._popups[sid] = w
            made.append(w)
            return w

        app._create_popup = _create
        return app, made

    def test_one_quick_popup_per_app_window(self) -> None:
        app, made = self._app_with_fake_popups()
        pdf = {"id": 101, "pid": 1, "wm_class": "papers", "title": "book.pdf"}
        mail = {"id": 202, "pid": 2, "wm_class": "mailspring", "title": "Mailspring · Hi"}
        with patch.object(self.engine, "build_quick_suggestions", return_value=([], {})), patch(
            "aishot_daemon.GLib.timeout_add", lambda *_a: 0
        ), patch("aishot_daemon.GLib.idle_add", lambda *_a: 0):
            app.open_quick_ask({"window": pdf})
            app.open_quick_ask({"window": mail})
            self.assertEqual(len(app._quick_by_owner), 2)
            first, second = app._quick_by_owner["id:101"], app._quick_by_owner["id:202"]
            self.assertNotEqual(first, second)
            self.assertEqual(app._popups[first].owner["title"], "book.pdf")
            # Same app window again: reuse its popup, no new one
            n = len(made)
            app.open_quick_ask({"window": pdf})
            self.assertEqual(len(made), n)
            # Shortcut while the mail popup is focused closes that popup only
            app._popups[second].active = True
            app.open_quick_ask({"window": {"title": "AIShot — abcd1234", "gtk_app_id": "io.github.aishot.Daemon"}})
            self.assertNotIn("id:202", app._quick_by_owner)
            self.assertIn("id:101", app._quick_by_owner)
            # A focused popup does not swallow the shortcut pressed on a different app window
            app._popups[first].active = True
            app.open_quick_ask({"window": mail})
            self.assertIn("id:101", app._quick_by_owner)
            self.assertIn("id:202", app._quick_by_owner)

    def test_quick_popup_limit_closes_oldest(self) -> None:
        import aishot_daemon

        app, _made = self._app_with_fake_popups()
        with patch.object(self.engine, "build_quick_suggestions", return_value=([], {})), patch(
            "aishot_daemon.GLib.timeout_add", lambda *_a: 0
        ), patch("aishot_daemon.GLib.idle_add", lambda *_a: 0):
            for i in range(aishot_daemon.MAX_QUICK_POPUPS + 2):
                app.open_quick_ask({"window": {"id": 1000 + i, "pid": i, "title": f"w{i}"}})
        self.assertEqual(len(app._quick_by_owner), aishot_daemon.MAX_QUICK_POPUPS)
        self.assertNotIn("id:1000", app._quick_by_owner)
        self.assertIn(f"id:{1000 + aishot_daemon.MAX_QUICK_POPUPS + 1}", app._quick_by_owner)

    def test_suggestion_provider_setting_and_llm_chips(self) -> None:
        import http.server
        import json as _json

        class _H(http.server.BaseHTTPRequestHandler):
            last = None

            def log_message(self, *_a): pass

            def do_GET(self):
                body = b'{"data":[{"id":"fast-1"}]}'
                self.send_response(200); self.send_header("Content-Length", str(len(body))); self.end_headers()
                self.wfile.write(body)

            def do_POST(self):
                _H.last = _json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                chips = '[{"label":"What is osmosis?","prompt":"Explain osmosis on page 12."},' \
                        '{"label":"Osmosis vs diffusion","prompt":"Compare osmosis and diffusion."}]'
                self.send_response(200); self.send_header("Content-Type", "text/event-stream"); self.end_headers()
                ev = _json.dumps({"choices": [{"delta": {"content": "Here:\n```json\n" + chips + "\n```"}}]})
                self.wfile.write(f"data: {ev}\n\ndata: [DONE]\n\n".encode())

        srv = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _H)
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        try:
            self.assertIsNone(self.engine.get_suggestion_provider())
            self.engine.add_openai_profile(
                profile_id="sugg", display_name="Sugg", base_url=f"http://127.0.0.1:{srv.server_address[1]}/v1",
                api_key="", default_model="fast-1", preset="custom", requires_api_key=False,
            )
            self.engine.set_suggestion_provider("sugg", "fast-1")
            self.assertEqual(self.engine.get_suggestion_provider(), ("sugg", "fast-1"))
            chips = self.engine.llm_quick_suggestions(
                {"app": "papers", "file_name": "bio.pdf", "location": "page 12", "text": "Osmosis moves water."},
                [{"label": "Summarize page 12", "prompt": "x"}],
            )
            self.assertEqual([c["label"] for c in chips], ["What is osmosis?", "Osmosis vs diffusion"])
            sent = _H.last["messages"][-1]["content"]
            sent = sent if isinstance(sent, str) else sent[-1]["text"]
            self.assertIn("Osmosis moves water.", sent)
            self.assertEqual(_H.last["model"], "fast-1")
            self.assertLessEqual(_H.last["max_tokens"], 300)
            self.engine.set_suggestion_provider("off")
            self.assertIsNone(self.engine.get_suggestion_provider())
        finally:
            srv.shutdown()
            srv.server_close()

    def test_fast_first_send_waits_for_context(self) -> None:
        sid = self.engine.create_quick_ask_session()
        self.engine.mark_quick_context_pending(sid)
        threading.Timer(0.15, lambda: self.engine.attach_quick_context(
            sid, {"text": "Mitochondria make ATP.", "window_title": "Bio notes", "scope_desc": "page"})).start()
        t0 = time.monotonic()
        self.engine.wait_quick_context(sid)
        waited = time.monotonic() - t0
        self.assertGreater(waited, 0.1)
        self.assertLess(waited, 0.45)
        _mid, _imgs, prompt = self.engine.queue_followup(sid, "summarize")
        self.assertIn("Mitochondria make ATP.", prompt)


if __name__ == "__main__":
    unittest.main()
