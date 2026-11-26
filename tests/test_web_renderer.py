"""Tests for HTML WebView renderer, fence stripping, sanitization, and Markdown fallback."""

import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "daemon"))

from ui.web_renderer import (
    build_standalone_html_doc,
    build_turns_inner_html,
    prepare_html_fragment,
    strip_code_fences,
)


class TestWebRenderer(unittest.TestCase):
    def test_strip_fences_and_sanitize(self) -> None:
        raw = "```html\n<div class='card'><h3>Title</h3><svg viewBox='0 0 10 10'><rect width='10' height='10'/></svg></div>\n<script>alert(1)</script>\n```"
        stripped = strip_code_fences(raw)
        self.assertTrue(stripped.startswith("<div"))
        frag = prepare_html_fragment(raw, streaming=False)
        self.assertIn("<svg", frag)
        self.assertNotIn("<script", frag)

    def test_streaming_unclosed_style_and_markdown_fallback(self) -> None:
        partial = "<div>Intro</div><style>.box { color: red;"
        frag = prepare_html_fragment(partial, streaming=True)
        self.assertIn("Intro", frag)
        self.assertNotIn("color: red", frag)

        md_frag = prepare_html_fragment("# Heading\n\n- item 1\n- **item 2**")
        self.assertIn("<h1>Heading</h1>", md_frag)
        self.assertIn("<strong>item 2</strong>", md_frag)

    def test_turns_and_standalone_html(self) -> None:
        turns = [
            {"role": "user", "content": "Area selection analysis", "status": "done"},
            {"role": "assistant", "content": "<div class='card'>Answer</div>", "status": "done"},
            {"role": "user", "content": "visualize it", "status": "done"},
            {"role": "assistant", "content": "", "status": "streaming"},
        ]
        inner = build_turns_inner_html(turns, streaming_text="```html\n<svg><circle r='5'/></svg>", is_streaming=True)
        self.assertNotIn("Area selection analysis", inner)
        self.assertIn("visualize it", inner)
        self.assertIn("<svg><circle", inner)

        doc = build_standalone_html_doc(inner, "Test Doc")
        self.assertIn("<!DOCTYPE html>", doc)
        self.assertIn("window.__aishotSetTurns", doc)


if __name__ == "__main__":
    unittest.main()
