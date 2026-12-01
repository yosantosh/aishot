"""Tests for email-store lookup (Mailspring SQLite, Thunderbird mbox, Maildir) and the context pipeline order."""

import os
import sqlite3
import sys
import tempfile
import time
import unittest
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "daemon"))

from db import Database, get_captures_dir
from engine import AIShotEngine
from mail_context import MailContextFinder, html_to_text, mail_app_for

BODY = (
    "<p>Dear Learner,</p><p>We have released the Week 9 Contents and Graded Assignment. Please Check.</p>"
    "<p>The deadline for the Week 9 Graded Assignment is 06/12/2026 23:59 Hrs.</p><p>Warm Regards,<br>IITM BS Team</p>"
)


def _make_mailspring(home: Path) -> None:
    db_path = home / "snap/mailspring/common/edgehill.db"
    db_path.parent.mkdir(parents=True)
    conn = sqlite3.connect(db_path)
    conn.executescript(
        """
        CREATE TABLE Message (id TEXT, threadId TEXT, subject TEXT, date INTEGER, data TEXT);
        CREATE TABLE MessageBody (id TEXT, value TEXT);
        CREATE TABLE Thread (id TEXT, lastMessageTimestamp INTEGER);
        CREATE VIRTUAL TABLE ThreadSearch USING fts5(tokenize = 'porter unicode61', content_id UNINDEXED, subject, to_, from_, categories, body);
        """
    )
    conn.execute(
        "INSERT INTO Message VALUES ('m1','t:1','Week 9 Content Released',1795700000,?)",
        ('{"from":[{"email":"donot_reply@study.iitm.ac.in","name":"IITM"}],"to":[{"email":"me@x.com"}]}',),
    )
    conn.execute("INSERT INTO MessageBody VALUES ('m1', ?)", (BODY,))
    conn.execute("INSERT INTO Thread VALUES ('t:1', 1795700000)")
    # Older look-alike reminder that shares the same words; the newest exact match must win
    conn.execute(
        "INSERT INTO ThreadSearch(content_id, subject, to_, from_, categories, body) VALUES "
        "('t:0','Week 9 Graded Assignment Deadline Reminder','me','IITM','', 'Reminder: Week 9 Graded Assignment deadline is near')"
    )
    conn.execute("INSERT INTO Thread VALUES ('t:0', 1795600000)")
    conn.execute(
        "INSERT INTO ThreadSearch(content_id, subject, to_, from_, categories, body) VALUES ('t:1','Week 9 Content Released','me','IITM','', ?)",
        (html_to_text(BODY),),
    )
    conn.commit()
    conn.close()


class TestMailContext(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.home = Path(self._tmp.name)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def test_mailspring_lookup_returns_full_email(self) -> None:
        _make_mailspring(self.home)
        f = MailContextFinder(self.home)
        t0 = time.monotonic()
        hit = f.find("deadline for the Week 9 Graded Assignment", "mailspring")
        self.assertLess(time.monotonic() - t0, 0.4)
        self.assertEqual(hit["subject"], "Week 9 Content Released")
        self.assertIn("IITM BS Team", hit["body"])
        self.assertIn("donot_reply@study.iitm.ac.in", hit["from"])

    def test_open_email_found_from_window_title(self) -> None:
        _make_mailspring(self.home)
        hit = MailContextFinder(self.home).find_by_subject("Mailspring · Week 9 Content Released", "mailspring")
        self.assertEqual(hit["subject"], "Week 9 Content Released")
        self.assertIn("IITM BS Team", hit["body"])
        self.assertIsNone(MailContextFinder(self.home).find_by_subject("Mailspring · Inbox", "mailspring"))

    def test_thunderbird_mbox_lookup(self) -> None:
        box = self.home / ".thunderbird/abc.default/Mail/Local Folders/Inbox"
        box.parent.mkdir(parents=True)
        box.write_text(
            "From - Mon Nov 23 10:00:00 2026\nSubject: Old\nFrom: a@b.c\n\nolder message body\n\n"
            "From - Tue Nov 24 10:00:00 2026\nSubject: Lab report feedback\nFrom: Prof <prof@uni.edu>\n"
            "Content-Type: text/plain\n\nYour lab report on osmosis was excellent.\nPlease fix figure 2 labels.\n",
            encoding="utf-8",
        )
        hit = MailContextFinder(self.home).find("report on osmosis was excellent", "thunderbird")
        self.assertEqual(hit["subject"], "Lab report feedback")
        self.assertIn("figure 2 labels", hit["body"])
        self.assertNotIn("older message body", hit["body"])

    def test_maildir_lookup(self) -> None:
        cur = self.home / "Maildir/INBOX/cur"
        cur.mkdir(parents=True)
        (cur / "1.eml").write_text(
            "Subject: Trip plan\nFrom: friend@x.com\nContent-Type: text/plain\n\nMeet at the station at 9.\nBring snacks.\n",
            encoding="utf-8",
        )
        hit = MailContextFinder(self.home).find("Meet at the station", "evolution")
        self.assertEqual(hit["subject"], "Trip plan")
        self.assertIn("Bring snacks", hit["body"])

    def test_mail_app_detection(self) -> None:
        self.assertEqual(mail_app_for({"wm_class": "Mailspring"}), "mailspring")
        self.assertEqual(mail_app_for({"gtk_app_id": "org.gnome.Evolution"}), "evolution")
        self.assertEqual(mail_app_for({"wm_class": "google-chrome"}), "")


class TestSelectionPipeline(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        os.environ["AISHOT_DATA_DIR"] = self._tmp.name
        self.db = Database(Path(self._tmp.name) / "history.db")
        self.engine = AIShotEngine(self.db)
        self.home = Path(self._tmp.name) / "home"
        _make_mailspring(self.home)
        self.engine.mail_finder = MailContextFinder(self.home)
        self.meta = {"x": 1, "y": 1, "window": {"pid": 0, "wm_class": "Mailspring", "title": "Inbox"}}

    def tearDown(self) -> None:
        self.db.close()
        os.environ.pop("AISHOT_DATA_DIR", None)
        self._tmp.cleanup()

    def test_email_storage_allowed_by_default(self) -> None:
        self.assertTrue(self.engine.is_email_storage_allowed())
        ctx, images = self.engine.gather_selection_context("Graded Assignment is 06/12/2026", self.meta)
        self.assertEqual(images, [])
        self.assertIn("Subject: Week 9 Content Released", ctx["text"])
        self.assertIn("IITM BS Team", ctx["text"])

    def test_email_storage_off_uses_window_snapshot(self) -> None:
        self.db.set_kv("allow_email_storage", "0")
        snap_dir = get_captures_dir() / "sel-x"
        snap_dir.mkdir(parents=True)
        Image.new("RGB", (800, 600), (250, 250, 250)).save(snap_dir / "window.png")
        meta = dict(self.meta, window_image=str(snap_dir / "window.png"))
        ctx, images = self.engine.gather_selection_context("Graded Assignment is 06/12/2026", meta)
        self.assertEqual(len(images), 1)
        self.assertTrue(images[0].endswith("window.jpg"))
        self.assertTrue(ctx.get("has_window_image"))
        self.assertNotIn("IITM BS Team", ctx.get("text", ""))

    def test_snapshot_outside_captures_dir_is_rejected(self) -> None:
        self.db.set_kv("allow_email_storage", "0")
        outside = Path(self._tmp.name) / "evil.png"
        Image.new("RGB", (10, 10)).save(outside)
        _ctx, images = self.engine.gather_selection_context("x y z", dict(self.meta, window_image=str(outside)))
        self.assertEqual(images, [])


if __name__ == "__main__":
    unittest.main()
