"""Smoke tests instantiating GTK4/Libadwaita windows and widgets without presenting them."""

import os
import sys
import tempfile
import unittest
from pathlib import Path

from PIL import Image

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "daemon"))

import gi

gi.require_version("Gtk", "4.0")
gi.require_version("Adw", "1")
from gi.repository import Adw, Gtk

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
        Image.new("RGB", (64, 64), (20, 30, 40)).save(full)
        Image.new("RGB", (32, 32), (80, 90, 100)).save(crop)

        sid, msg_id, _imgs, _prompt = self.engine.create_capture_session(
            str(full),
            str(crop),
            {"mode": "area", "is_single_click": True, "x": 10, "y": 10, "w": 32, "h": 32, "stage_w": 64, "stage_h": 64},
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
        html_file = popup._save_conversation_html()
        self.assertTrue(html_file.exists())
        self.assertIn("<svg", html_file.read_text(encoding="utf-8"))
        popup._populate_model_popover(popup._model_popover)
        popup.destroy()

        hist = HistoryWindow(self.app, self.engine)
        hist.destroy()

        cfg = SettingsWindow(self.app, self.engine)
        cfg.destroy()


if __name__ == "__main__":
    unittest.main()
