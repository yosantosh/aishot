"""Tests for personalized quick-ask starter suggestions."""

import os
import sys
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "daemon"))

from db import Database
from engine import AIShotEngine
from quick_suggest import build_suggestions, clean_window_title, key_terms, recent_question_from_memory, section_from_page, source_kind


class TestQuickSuggest(unittest.TestCase):
    def test_pdf_reading_without_selection(self) -> None:
        chips = build_suggestions(
            {"kind": "doc", "location": "page 13 of 33", "section": "Stage 3: Legendre’s Least Squares (1805)"}
        )
        labels = [c["label"] for c in chips]
        self.assertTrue(labels[0].startswith("Explain “Stage 3"))
        self.assertIn("Summarize page 13 of 33", labels)
        self.assertIn("Quiz me on this", labels)
        self.assertLessEqual(len(chips), 4)
        self.assertTrue(all(len(c["label"]) <= 34 for c in chips))

    def test_selected_word_comes_first(self) -> None:
        chips = build_suggestions({"kind": "doc", "selection": "osmosis", "location": "page 2"})
        self.assertEqual(chips[0]["label"], "Define “osmosis”")
        self.assertIn("osmosis", chips[0]["prompt"])

    def test_web_code_sheet_and_recent_question(self) -> None:
        web = [c["label"] for c in build_suggestions({"kind": "web", "heading": "How Transformers Work"})]
        self.assertIn("Summarize this page", web)
        self.assertTrue(web[0].startswith("Explain “How Transformers"))
        code = [c["label"] for c in build_suggestions({"kind": "code", "file_name": "engine.py"})]
        self.assertIn("Explain engine.py", code)
        sheet = [c["label"] for c in build_suggestions({"kind": "sheet"})]
        self.assertIn("Spot trends & outliers", sheet)
        recent = build_suggestions({"kind": "other", "recent_question": "what is entropy?"})
        self.assertTrue(any(c["label"].startswith("Continue: what is entropy") for c in recent))
        # Unknown app with nothing readable still gets chips that name the app
        fallback = [c["label"] for c in build_suggestions({"kind": "other", "app_label": "Blender"})]
        self.assertIn("How do I use Blender?", fallback)

    def test_each_app_gets_its_own_chips(self) -> None:
        def labels(**facts):
            return [c["label"] for c in build_suggestions(facts)]

        mail = labels(kind="mail", subject="Kiro Pro Plus plan hidden", terms=["Pro Max"])
        self.assertTrue(mail[0].startswith("Summarize “Kiro Pro Plus"))
        self.assertIn("Draft a reply", mail)
        web = labels(kind="web", subject="Amazon Web Services Sign-In", terms=["IAM user"])
        self.assertTrue(web[0].startswith("Explain “Amazon Web Services"))
        files = labels(kind="files", subject="side_projetcs", app_label="Nautilus")
        self.assertIn("Organize these files", files)
        self.assertTrue(any("side_projetcs" in x for x in files))
        term = labels(kind="terminal", subject="~/project")
        self.assertIn("Explain a command", term)
        other = labels(kind="other", subject="Budget 2026", terms=["Quarterly forecast"], app_label="Obsidian")
        self.assertIn("Explain “Budget 2026”", other)
        self.assertIn("What is “Quarterly forecast”?", other)
        self.assertEqual(len({tuple(x) for x in (mail, web, files, term, other)}), 5)

    def test_title_cleanup_and_terms(self) -> None:
        self.assertEqual(clean_window_title("Amazon Web Services Sign-In - Google Chrome - Santosh (Work)"), "Amazon Web Services Sign-In")
        self.assertEqual(clean_window_title("Mailspring · RE:[CASE 1794] Kiro plan"), "Kiro plan")
        self.assertEqual(clean_window_title("● engine.py - aishot - Antigravity"), "engine.py")
        t = key_terms("Gauss and Legendre. Gauss used least squares. Legendre published least squares first. least squares")
        self.assertTrue(any("Gauss" in x for x in t))
        self.assertIn("squares", t)

    def test_helpers(self) -> None:
        self.assertEqual(source_kind({"wm_class": "org.gnome.Papers"}, "notes.pdf"), "doc")
        self.assertEqual(source_kind({"wm_class": "Google-chrome"}), "web")
        self.assertEqual(source_kind({"wm_class": "Mailspring"}), "mail")
        self.assertEqual(section_from_page("4\nStage 3: The Calculus Breakthrough\nbody text here."), "Stage 3: The Calculus Breakthrough")
        self.assertEqual(recent_question_from_memory("Asked 'what is entropy?' -> It is ..."), "what is entropy?")
        self.assertEqual(recent_question_from_memory("Asked 'Selected text: “x”' -> y"), "")


class TestQuickAskEngine(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        os.environ["AISHOT_DATA_DIR"] = self._tmp.name
        self.db = Database(Path(self._tmp.name) / "history.db")
        self.engine = AIShotEngine(self.db)

    def tearDown(self) -> None:
        self.db.close()
        os.environ.pop("AISHOT_DATA_DIR", None)
        self._tmp.cleanup()

    def test_web_page_suggestions_and_context_reach_the_prompt(self) -> None:
        self.engine.web_context.push(
            {"selected": "attention is all you need", "context": "Transformers replace recurrence with attention.",
             "heading": "How Transformers Work", "url": "https://example.com/t", "title": "Transformers"}
        )
        meta = {"window": {"pid": 0, "wm_class": "Google-chrome", "title": "Transformers - Google Chrome"}}
        t0 = time.monotonic()
        chips, ctx = self.engine.build_quick_suggestions(meta)
        self.assertLess(time.monotonic() - t0, 0.2)
        self.assertTrue(chips[0]["label"].startswith("Explain “attention is all"))
        sid = self.engine.create_quick_ask_session()
        self.engine.attach_quick_context(sid, ctx)
        _mid, _imgs, prompt = self.engine.queue_followup(sid, chips[0]["prompt"])
        self.assertIn("https://example.com/t", prompt)
        self.assertIn("replace recurrence with attention", prompt)
        self.assertIn("<selected_text>\nattention is all you need\n</selected_text>", prompt)

    def test_no_context_gives_generic_chips_only(self) -> None:
        chips, ctx = self.engine.build_quick_suggestions({})
        self.assertTrue(all("this app" in c["label"].lower() or "doing" in c["label"].lower() for c in chips))
        sid = self.engine.create_quick_ask_session()
        self.engine.attach_quick_context(sid, ctx)
        _mid, _imgs, prompt = self.engine.queue_followup(sid, "hi")
        self.assertNotIn("<recent_context>", prompt)


if __name__ == "__main__":
    unittest.main()
