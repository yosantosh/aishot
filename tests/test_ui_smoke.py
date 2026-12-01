"""Smoke tests instantiating GTK4/Libadwaita windows and widgets without presenting them."""

import os
import sys
import tempfile
import time
import unittest
from pathlib import Path

from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "daemon"))

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, GLib, Gtk

from db import Database
from engine import AIShotEngine
from ui.history_window import HistoryWindow
from ui.markdown_renderer import MarkdownBox
from ui.popup_window import FloatingPopupWindow
from ui.settings_window import SettingsWindow
from ui.web_renderer import _HAS_WEBKIT6


class TestUISmoke(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls._has_display = Gtk.init_check()
        if cls._has_display:
            Adw.init()

    def setUp(self) -> None:
        if not self._has_display:
            self.skipTest("No graphical display available for GTK4 widget smoke test")
        self._tmp = tempfile.TemporaryDirectory()
        os.environ["AISHOT_DATA_DIR"] = self._tmp.name
        self.db = Database(Path(self._tmp.name) / "ui_test.db")
        self.engine = AIShotEngine(self.db)
        self.app = Adw.Application(application_id="io.github.aishot.TestSmoke")
        self.app.register(None)

    def tearDown(self) -> None:
        if hasattr(self, "db"):
            self.db.close()
        os.environ.pop("AISHOT_DATA_DIR", None)
        if hasattr(self, "_tmp"):
            self._tmp.cleanup()

    def test_markdown_and_windows_construct(self) -> None:
        mb = MarkdownBox()
        mb.set_markdown("# Hi\n\n**Bold** `code`\n\n```python\nprint(1)\n```\n\n```svg\n<svg width='10' height='10'><rect width='10' height='10'/></svg>\n```")
        self.assertIsNotNone(mb.get_first_child())

        full = Path(self._tmp.name) / "full.png"
        crop = Path(self._tmp.name) / "crop.png"
        Image.new("RGB", (1920, 1080), (20, 30, 40)).save(full)
        Image.new("RGB", (1200, 800), (80, 90, 100)).save(crop)

        sid, msg_id, _imgs, _prompt = self.engine.create_capture_session(
            str(full),
            str(crop),
            {
                "mode": "area",
                "is_single_click": True,
                "x": 10,
                "y": 10,
                "w": 837,
                "h": 514,
                "stage_w": 1920,
                "stage_h": 1080,
                "windows": [{"id": 1, "pid": os.getpid(), "title": "notes.md", "wm_class": "editor", "focused": True, "rect": {"x": 0, "y": 0, "w": 64, "h": 64}}],
            },
        )
        # Seed memory so SettingsWindow memory lists exercise real rows
        self.engine.db.add_short_memory(
            session_id=sid, app_name="papers", doc_path="", doc_name="dl.pdf",
            topic_tags="relu", summary="Studied convex polytopes", ttl_ms=3_600_000,
        )
        self.engine.db.upsert_long_memory(
            category="topic", content="Deep learning geometry", keywords="relu, polytopes"
        )
        self.engine.db.update_message(
            msg_id,
            content="<div class='card'><h3>Answer</h3><svg viewBox='0 0 20 20'><circle cx='10' cy='10' r='8'/></svg></div>",
            status="done",
            latency_ms=250,
        )

        popup = FloatingPopupWindow(self.app, self.engine, sid)
        self.assertTrue(_HAS_WEBKIT6)
        self.assertIsNotNone(popup._web_view._webview)

        # Top chrome and selection strip must be hidden by default, starting compact
        self.assertFalse(popup._top_chrome_box.get_visible())
        self.assertTrue(popup._top_grab_handle.get_visible())
        init_w, init_h = popup.get_default_size()
        self.assertEqual(init_w, FloatingPopupWindow.DEFAULT_POPUP_WIDTH)
        self.assertEqual(init_h, FloatingPopupWindow.INITIAL_POPUP_HEIGHT)
        self.assertLess(init_h, FloatingPopupWindow.DEFAULT_MAX_POPUP_HEIGHT)

        def _pump_glib(ms: int = 70) -> None:
            ctx = GLib.MainContext.default()
            deadline = time.monotonic() + (ms / 1000.0)
            while time.monotonic() < deadline:
                while ctx.pending():
                    ctx.iteration(False)
                time.sleep(0.005)
            while ctx.pending():
                ctx.iteration(False)

        # Adaptive height grows with LLM content and caps at DEFAULT_MAX_POPUP_HEIGHT (480)
        popup._on_web_content_height(150)
        _, mid_h = popup.get_default_size()
        self.assertGreater(mid_h, init_h)
        self.assertLess(mid_h, FloatingPopupWindow.DEFAULT_MAX_POPUP_HEIGHT)

        popup._on_web_content_height(2400)
        _pump_glib(70)
        _, max_h = popup.get_default_size()
        self.assertEqual(max_h, FloatingPopupWindow.DEFAULT_MAX_POPUP_HEIGHT)

        popup._on_web_content_height(60)
        _pump_glib(70)
        _, small_h = popup.get_default_size()
        self.assertLess(small_h, FloatingPopupWindow.DEFAULT_MAX_POPUP_HEIGHT)

        # Toggling top chrome reveals controls and keeps the thumbnail strip compact
        popup._toggle_chrome_btn.set_active(True)
        self.assertTrue(popup._top_chrome_box.get_visible())
        self.assertFalse(popup._top_grab_handle.get_visible())
        self.assertIsNotNone(popup._context_strip)
        _, strip_nat_h, _, _ = popup._context_strip.measure(Gtk.Orientation.VERTICAL, 520)
        self.assertLessEqual(strip_nat_h, 68)
        popup._toggle_chrome_btn.set_active(False)
        self.assertFalse(popup._top_chrome_box.get_visible())

        # Streaming state turns Send button into an interactive Stop button
        popup.begin_assistant_stream()
        self.assertTrue(popup._streaming)
        self.assertTrue(popup._send_btn.get_sensitive())
        self.assertEqual(popup._send_btn.get_icon_name(), "media-playback-stop-symbolic")
        popup.finish_stream("<div class='card'>Done</div>", 120)
        self.assertFalse(popup._streaming)
        self.assertEqual(popup._send_btn.get_icon_name(), "go-next-symbolic")

        html_file = popup._save_conversation_html()
        self.assertTrue(html_file.exists())
        self.assertIn("<svg", html_file.read_text(encoding="utf-8"))
        popup._populate_model_popover(popup._model_popover)
        popup._on_close_cleanup()
        popup.destroy()

        hist = HistoryWindow(self.app, self.engine)
        hist.destroy()

        cfg = SettingsWindow(self.app, self.engine)
        cfg.destroy()


if __name__ == "__main__":
    unittest.main()
