"""Tests for Markdown block parsing, Pango escaping, and inline SVG/image detection."""

import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "daemon"))

from ui.markdown_renderer import _inline_to_pango, _parse_blocks


SAMPLE_MD = """# Quick Answer

Here is **bold**, *italic*, and `x < y & z`.
See [Docs](https://example.com/a?x=1&y=2).

```python
def add(a, b):
    return a + b
```

```svg
<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40"><rect width="80" height="40" fill="blue"/></svg>
```

| Col1 | Col2 |
| --- | --- |
| A | B |

![Diagram](/tmp/test.png)
"""


class TestMarkdownRenderer(unittest.TestCase):
    def test_parse_blocks(self) -> None:
        blocks = _parse_blocks(SAMPLE_MD)
        types = [b["type"] for b in blocks]
        self.assertIn("heading", types)
        self.assertIn("paragraph", types)
        self.assertIn("code", types)
        self.assertIn("svg", types)
        self.assertIn("table", types)
        self.assertIn("image", types)

        code_blk = next(b for b in blocks if b["type"] == "code")
        self.assertEqual(code_blk["lang"], "python")
        self.assertIn("def add", code_blk["code"])

        tbl_blk = next(b for b in blocks if b["type"] == "table")
        self.assertEqual(tbl_blk["rows"], [["Col1", "Col2"], ["A", "B"]])

    def test_pango_escaping(self) -> None:
        out = _inline_to_pango("Use **a < b & c** with `x > 0` and [Link](https://a.test/x&y)")
        self.assertIn("<b>a &lt; b &amp; c</b>", out)
        self.assertIn("<tt><b>x &gt; 0</b></tt>", out)
        self.assertIn('<a href="https://a.test/x&amp;y">Link</a>', out)


if __name__ == "__main__":
    unittest.main()
