"""Tests for the browser page-context store and native-messaging framing."""

import io
import json
import struct
import sys
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "daemon"))
sys.path.insert(0, str(ROOT / "browser"))

from prompt_builder import build_selection_prompt
from web_context import WebContextStore, is_browser_window

CAPTION = (
    "Sometimes, you don't realize how quickly someone can become part of your daily life. "
    "It starts with a follow, then a like, a reply, a few messages. "
    "Then, without warning, everything changes. Maybe some people enter our lives as lessons."
)


class TestWebContext(unittest.TestCase):
    def test_push_and_match_selection_with_page_section(self) -> None:
        store = WebContextStore()
        store.push(
            {
                "type": "aishot-selection",
                "selected": "Sometimes, you don't realize how quickly",
                "context": "harshit_chaudhary._ " + CAPTION,
                "title": "Instagram",
                "url": "https://www.instagram.com/p/abc/",
            }
        )
        win = {"wm_class": "google-chrome", "title": "Instagram - Google Chrome"}
        ctx = store.build_context("Sometimes,  you don't realize how quickly", win)
        self.assertIsNotNone(ctx)
        self.assertIn("Maybe some people enter our lives as lessons", ctx["text"])
        self.assertEqual(ctx["location"], "web page instagram.com")

        prompt = build_selection_prompt("Sometimes, you don't realize how quickly", context=ctx)
        self.assertIn("<document_context>", prompt)
        self.assertIn("without warning", prompt)
        self.assertIn("instagram.com", prompt)

    def test_no_match_or_stale_returns_none(self) -> None:
        store = WebContextStore()
        store.push({"selected": "alpha beta gamma", "context": "ctx"})
        self.assertIsNone(store.build_context("something else entirely", {"wm_class": "firefox"}))
        store._items[-1]["at"] = time.monotonic() - 1000
        self.assertIsNone(store.build_context("alpha beta gamma", {"wm_class": "org.gnome.Papers"}))

    def test_waits_briefly_for_late_push_from_browser(self) -> None:
        import threading

        store = WebContextStore()
        threading.Timer(0.1, lambda: store.push({"selected": "late text arriving", "context": "page body"})).start()
        t0 = time.monotonic()
        ctx = store.build_context("late text arriving", {"wm_class": "Google-chrome"})
        self.assertIsNotNone(ctx)
        self.assertLess(time.monotonic() - t0, 0.45)

    def test_browser_detection(self) -> None:
        self.assertTrue(is_browser_window({"wm_class": "Google-chrome"}))
        self.assertTrue(is_browser_window({"wm_class": "firefox_firefox"}))
        self.assertFalse(is_browser_window({"wm_class": "org.gnome.Papers"}))

    def test_native_host_framing(self) -> None:
        from native_host import _read_message

        payload = json.dumps({"type": "aishot-selection", "selected": "hi"}).encode()
        stream = io.BytesIO(struct.pack("<I", len(payload)) + payload)
        self.assertEqual(_read_message(stream)["selected"], "hi")
        self.assertIsNone(_read_message(stream))


if __name__ == "__main__":
    unittest.main()
