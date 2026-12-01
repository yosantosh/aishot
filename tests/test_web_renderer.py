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

        style_only = prepare_html_fragment("<style>.card { background: #111;", streaming=True)
        self.assertIn("Rendering…", style_only)
        self.assertNotIn("background: #111", style_only)

        head_partial = prepare_html_fragment("<!DOCTYPE html><html><head><meta charset='utf-8'>", streaming=True)
        self.assertIn("Rendering…", head_partial)

    def test_detects_which_format_the_model_chose(self) -> None:
        html_answer = '<div class="answer"><p>42</p></div>\n<svg viewBox="0 0 10 10"></svg>'
        self.assertIn('class="answer"', prepare_html_fragment(html_answer))

        # Markdown with an inline tag must still be rendered as Markdown
        md_answer = "**Osmosis** is water diffusion.\n\n- uses a <b>membrane</b>\n- passive"
        frag = prepare_html_fragment(md_answer)
        self.assertIn("<strong>Osmosis</strong>", frag)
        self.assertIn("<li>", frag)

        # Markdown answer with a requested SVG diagram keeps both
        md_svg = "Here is the flow:\n\n<svg viewBox='0 0 10 10'><rect width='5' height='5'/></svg>\n\n- step **one**"
        frag = prepare_html_fragment(md_svg)
        self.assertIn("<svg", frag)
        self.assertIn("<strong>one</strong>", frag)

    def test_empty_quick_ask_shows_hint(self) -> None:
        self.assertIn("Ask anything", build_turns_inner_html([]))

    def test_turns_and_standalone_html(self) -> None:
        turns = [
            {"role": "user", "content": "Area selection analysis", "status": "done"},
            {"role": "assistant", "content": "<div class='card'>Answer</div>", "status": "done"},
            {"role": "user", "content": "visualize it", "status": "done"},
            {"role": "assistant", "content": "", "status": "streaming"},
        ]
        empty_stream = build_turns_inner_html([{"role": "assistant", "content": "", "status": "streaming"}], is_streaming=True)
        self.assertIn("Generating…", empty_stream)

        inner = build_turns_inner_html(turns, streaming_text="```html\n<svg><circle r='5'/></svg>", is_streaming=True)
        self.assertNotIn("Area selection analysis", inner)
        self.assertIn("visualize it", inner)
        self.assertIn("<svg><circle", inner)

        doc = build_standalone_html_doc(inner, "Test Doc")
        self.assertIn("<!DOCTYPE html>", doc)
        self.assertIn("window.__aishotSetTurns", doc)
        self.assertIn("aishotResize", doc)
        self.assertIn("ResizeObserver", doc)


if __name__ == "__main__":
    unittest.main()
