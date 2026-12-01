"""Tests for /proc open-file resolution and Tier-1 / Tier-2 PDF, XLSX, DOCX, and code extraction."""

import os
import sys
import tempfile
import time
import unittest
import zipfile
from pathlib import Path

import cairo

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "daemon"))

from db import Database
from doc_context import DocumentContextManager, resolve_pid_open_files


def _make_multipage_pdf(path: Path, pages_text: list[str]) -> None:
    surf = cairo.PDFSurface(str(path), 595, 842)
    ctx = cairo.Context(surf)
    ctx.set_font_size(14)
    for txt in pages_text:
        ctx.move_to(50, 80)
        ctx.show_text(txt)
        ctx.show_page()
    surf.finish()


def _make_sample_xlsx(path: Path) -> None:
    with zipfile.ZipFile(path, "w") as zf:
        zf.writestr(
            "xl/workbook.xml",
            '<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
            '<sheets><sheet name="Revenue" sheetId="1"/><sheet name="Costs" sheetId="2"/></sheets></workbook>',
        )
        zf.writestr(
            "xl/sharedStrings.xml",
            '<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
            "<si><t>Quarter</t></si><si><t>Amount</t></si><si><t>Q1</t></si><si><t>Overhead</t></si></sst>",
        )
        zf.writestr(
            "xl/worksheets/sheet1.xml",
            '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>'
            '<row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c></row>'
            '<row r="2"><c r="A2" t="s"><v>2</v></c><c r="B2"><v>4200</v></c></row>'
            "</sheetData></worksheet>",
        )
        zf.writestr(
            "xl/worksheets/sheet2.xml",
            '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>'
            '<row r="1"><c r="A1" t="s"><v>3</v></c><c r="B1"><v>990</v></c></row>'
            "</sheetData></worksheet>",
        )


def _make_sample_docx(path: Path) -> None:
    with zipfile.ZipFile(path, "w") as zf:
        zf.writestr(
            "word/document.xml",
            '<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>'
            "<w:p><w:r><w:t>Architecture Specification</w:t></w:r></w:p>"
            "<w:p><w:r><w:t>Latency budget is 100ms for immediate captures.</w:t></w:r></w:p>"
            "</w:body></w:document>",
        )


class TestDocContext(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.db = Database(Path(self._tmp.name) / "doc_test.db")
        self.mgr = DocumentContextManager(self.db)

    def tearDown(self) -> None:
        self.db.close()
        self._tmp.cleanup()

    def test_proc_fd_resolution_and_multiformat_extraction(self) -> None:
        td = Path(self._tmp.name)
        pdf_p = td / "deep_learning.pdf"
        xlsx_p = td / "budget.xlsx"
        docx_p = td / "spec.docx"
        _make_multipage_pdf(
            pdf_p,
            [
                "Page one abstract about perceptrons",
                "Page two XOR crisis and linear separability",
                "Page three convex polytopes in ReLU networks",
                "Page four depth separation theorem proof",
                "Page five conclusion and references",
            ],
        )
        _make_sample_xlsx(xlsx_p)
        _make_sample_docx(docx_p)

        # Hold open FD to PDF in current process so /proc/<self>/fd finds it
        with open(pdf_p, "rb"):
            found = resolve_pid_open_files(os.getpid(), "deep_learning.pdf")
            self.assertIn(str(pdf_p.resolve()), found)

            windows = [
                {
                    "id": 1,
                    "pid": os.getpid(),
                    "title": "deep_learning.pdf",
                    "wm_class": "papers",
                    "focused": True,
                    "minimized": False,
                    "rect": {"x": 0, "y": 0, "w": 1000, "h": 800},
                }
            ]
            ctx = self.mgr.build_capture_context(
                {"click_x": 200, "click_y": 200, "target_pid": os.getpid(), "windows": windows},
                deadline_ms=250,
            )
            self.assertIsNotNone(ctx["primary_doc"])
            self.assertIn("perceptrons", ctx["primary_doc"]["slice_text"])

        # Index XLSX and DOCX + PDF into Tier-2 FTS5 and verify fast cross-document search
        self.mgr.index_files_async([str(pdf_p), str(xlsx_p), str(docx_p)])
        for _ in range(40):
            hits = self.mgr.query_deep_context("separation theorem", [str(pdf_p), str(xlsx_p), str(docx_p)])
            if hits:
                break
            time.sleep(0.05)

        self.assertTrue(len(hits) >= 1)
        self.assertEqual(hits[0]["unit_label"], "Page 4")

        # Files are indexed one after another on a background thread; wait for each one
        for _ in range(60):
            xlsx_hits = self.mgr.query_deep_context("Quarter 4200", [str(xlsx_p)])
            if xlsx_hits and self.mgr.query_deep_context("100ms budget", [str(docx_p)]):
                break
            time.sleep(0.05)
        self.assertTrue(len(xlsx_hits) >= 1)
        self.assertIn("Revenue", xlsx_hits[0]["unit_label"])

        docx_hits = self.mgr.query_deep_context("100ms budget", [str(docx_p)])
        self.assertTrue(len(docx_hits) >= 1)


if __name__ == "__main__":
    unittest.main()
