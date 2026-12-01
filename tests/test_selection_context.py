"""Tests for highlighted-text location and the per-format context budgets."""

import sys
import tempfile
import time
import unittest
import zipfile
from pathlib import Path

import cairo

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "daemon"))

from selection_context import (
    CHARS_PER_TOKEN,
    FULL_DOC_TOKENS,
    PAGE_TOKENS,
    build_window,
    est_tokens,
    load_doc_units,
    locate_selection,
)
from prompt_builder import build_selection_prompt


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


def _docx(path: Path, paras: list[tuple[str, str]]) -> None:
    ns = 'xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"'
    body = []
    for style, text in paras:
        ppr = f'<w:pPr><w:pStyle w:val="{style}"/></w:pPr>' if style else ""
        body.append(f"<w:p>{ppr}<w:r><w:t>{text}</w:t></w:r></w:p>")
    with zipfile.ZipFile(path, "w") as zf:
        zf.writestr("word/document.xml", f"<w:document {ns}><w:body>{''.join(body)}</w:body></w:document>")


def _xlsx(path: Path, rows: list[list[str]]) -> None:
    ns = 'xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"'
    xml_rows = []
    for r, row in enumerate(rows, start=1):
        cells = "".join(
            f'<c r="{chr(65 + c)}{r}" t="inlineStr"><is><t>{v}</t></is></c>' for c, v in enumerate(row)
        )
        xml_rows.append(f'<row r="{r}">{cells}</row>')
    with zipfile.ZipFile(path, "w") as zf:
        zf.writestr("xl/workbook.xml", f'<workbook {ns}><sheets><sheet name="Grades" sheetId="1"/></sheets></workbook>')
        zf.writestr("xl/worksheets/sheet1.xml", f"<worksheet {ns}><sheetData>{''.join(xml_rows)}</sheetData></worksheet>")


class TestSelectionContext(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.dir = Path(self._tmp.name)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def test_small_pdf_is_sent_whole(self) -> None:
        p = self.dir / "short.pdf"
        _pdf(p, [f"Page {i} talks about topic{i} in detail." for i in range(1, 5)])
        doc = load_doc_units(str(p))
        self.assertEqual(len(doc.units), 4)
        idx = locate_selection(doc, "topic3 in detail")
        self.assertEqual(idx, 2)
        text, scope, location = build_window(doc, idx)
        self.assertIn("entire file", scope)
        for i in range(1, 5):
            self.assertIn(f"topic{i}", text)
        self.assertEqual(location, "page 3 of 4")

    def test_long_pdf_sends_prev_current_next_page(self) -> None:
        p = self.dir / "long.pdf"
        filler = "\n".join(f"line {k} of general filler text about the chapter" for k in range(30))
        pages = [f"Chapter {i} marker{i}\n{filler}" for i in range(1, 21)]
        pages[11] = "Chapter 12 marker12\nThe mitochondria is the powerhouse of the cell.\n" + filler
        _pdf(p, pages)
        doc = load_doc_units(str(p))
        self.assertEqual(len(doc.units), 20)
        idx = locate_selection(doc, "mitochondria is the powerhouse")
        self.assertEqual(idx, 11)
        text, scope, location = build_window(doc, idx)
        self.assertEqual(scope, "pages 11-13 of 20")
        self.assertIn("marker11", text)
        self.assertIn("marker12", text)
        self.assertIn("marker13", text)
        self.assertNotIn("marker10\n", text)
        self.assertNotIn("marker14", text)
        self.assertIn("[Page 1 / title, excerpt]", text)
        self.assertIn("[Page 12 (selection is on this page)]", text)
        self.assertLessEqual(est_tokens(text), 3 * PAGE_TOKENS + 300)

    def test_pdf_hyphenated_selection_is_located(self) -> None:
        p = self.dir / "hyph.pdf"
        _pdf(p, ["intro"] * 11 + ["the photo-\nsynthesis reaction needs light"] + ["outro"] * 3)
        doc = load_doc_units(str(p))
        self.assertEqual(locate_selection(doc, "photosynthesis reaction"), 11)

    def test_docx_large_sends_paragraph_window_with_heading_path(self) -> None:
        p = self.dir / "notes.docx"
        paras = [("Heading1", "Biology"), ("Heading2", "Cells")]
        paras += [("", f"Filler paragraph {i} " + "word " * 120) for i in range(60)]
        paras += [("Heading2", "Energy"), ("", "ATP synthase spins like a turbine to make ATP.")]
        paras += [("", f"Tail paragraph {i} " + "word " * 120) for i in range(60)]
        _docx(p, paras)
        doc = load_doc_units(str(p))
        self.assertGreater(est_tokens("\n\n".join(doc.units)), FULL_DOC_TOKENS)
        idx = locate_selection(doc, "spins like a turbine")
        text, scope, location = build_window(doc, idx)
        self.assertTrue(text.startswith("Section: Biology > Energy"))
        self.assertIn("ATP synthase", text)
        self.assertNotIn("Filler paragraph 0 ", text)
        self.assertLessEqual(len(text), (2 * 1500 + 2000) * CHARS_PER_TOKEN + 400)
        self.assertIn("paragraph", location)

    def test_small_txt_sent_whole(self) -> None:
        p = self.dir / "todo.txt"
        p.write_text("Buy milk\n\nFinish the essay about entropy\n\nCall mom\n", encoding="utf-8")
        doc = load_doc_units(str(p))
        text, scope, _ = build_window(doc, locate_selection(doc, "entropy"))
        self.assertIn("entire file", scope)
        self.assertIn("Call mom", text)

    def test_code_file_sends_header_and_surrounding_lines(self) -> None:
        p = self.dir / "big.py"
        lines = ["import os", "import sys"] + [f"x_{i} = {i}  # filler line with some padding text" for i in range(1000)]
        lines[700] = "def target_function(arg):"
        p.write_text("\n".join(lines), encoding="utf-8")
        doc = load_doc_units(str(p))
        idx = locate_selection(doc, "def target_function(arg):")
        self.assertEqual(idx, 700)
        text, scope, location = build_window(doc, idx)
        self.assertIn("1: import os", text)
        self.assertIn("701: def target_function", text)
        self.assertIn("621: ", text)
        self.assertNotIn("600: ", text)
        self.assertEqual(location, "line 701")

    def test_xlsx_sends_header_and_neighbor_rows(self) -> None:
        p = self.dir / "grades.xlsx"
        rows = [["Student", "Score", "Notes"]] + [[f"S{i}", str(50 + i % 50), "regular note text " * 3] for i in range(1, 400)]
        rows[200] = ["Zelda", "99", "Outstanding lab report"]
        _xlsx(p, rows)
        doc = load_doc_units(str(p))
        idx = locate_selection(doc, "Outstanding lab report")
        text, scope, location = build_window(doc, idx)
        self.assertIn("header: Student | Score | Notes", text)
        self.assertIn("Zelda | 99", text)
        self.assertIn("S175 ", text)
        self.assertNotIn("S150 ", text)
        self.assertIn("Grades", scope)
        self.assertEqual(location, "Grades!R201")

    def test_unlocated_selection_falls_back_to_start(self) -> None:
        p = self.dir / "long.txt"
        p.write_text("\n\n".join(f"Paragraph {i} " + "lorem " * 200 for i in range(80)), encoding="utf-8")
        doc = load_doc_units(str(p))
        self.assertEqual(locate_selection(doc, "text that is not anywhere"), -1)
        text, scope, _ = build_window(doc, -1)
        self.assertIn("not located", scope)
        self.assertLessEqual(est_tokens(text), FULL_DOC_TOKENS + 5)

    def test_selection_prompt_has_selection_and_context(self) -> None:
        prompt = build_selection_prompt(
            "entropy",
            context={"file_name": "physics.pdf", "location": "page 3 of 40", "text": "ctx body", "scope_desc": "pages 2-4 of 40"},
        )
        self.assertIn("<selected_text>\nentropy\n</selected_text>", prompt)
        self.assertIn("physics.pdf", prompt)
        self.assertIn("<document_context>\nctx body\n</document_context>", prompt)
        self.assertIn("definition", prompt)

    def test_render_format_rules(self) -> None:
        auto = build_selection_prompt("entropy")
        self.assertIn("choose the ONE format", auto)
        self.assertIn("Use MARKDOWN", auto)
        self.assertIn('class="answer"', auto)

        forced = build_selection_prompt("entropy", render_format="html")
        self.assertIn("HTML only", forced)
        self.assertIn("Do not use Markdown", forced)
        self.assertNotIn("choose the ONE format", forced)

        md = build_selection_prompt("entropy", render_format="markdown")
        self.assertIn("Markdown only", md)
        self.assertNotIn("HTML toolkit", md)

    def test_prewarmed_lookup_is_fast(self) -> None:
        p = self.dir / "book.pdf"
        _pdf(p, [f"Page {i} unique{i} " + "body text " * 40 for i in range(1, 61)])
        doc = load_doc_units(str(p))
        t0 = time.monotonic()
        idx = locate_selection(doc, "unique45 body text")
        build_window(doc, idx)
        self.assertLess(time.monotonic() - t0, 0.05)
        self.assertEqual(idx, 44)


if __name__ == "__main__":
    unittest.main()
