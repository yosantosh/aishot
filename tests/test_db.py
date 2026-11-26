"""Tests for SQLite WAL Database, FTS5 search, and model caches."""

import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "daemon"))

from db import Database


class TestDatabase(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.db = Database(Path(self._tmp.name) / "test.db")

    def tearDown(self) -> None:
        self.db.close()
        self._tmp.cleanup()

    def test_provider_config_and_models_cache(self) -> None:
        self.db.upsert_provider_config(
            "p1", "openai_compat", "Test API", base_url="https://example.com/v1", default_model="m1"
        )
        cfg = self.db.get_provider_config("p1")
        self.assertIsNotNone(cfg)
        self.assertEqual(cfg["display_name"], "Test API")
        self.assertTrue(cfg["enabled"])

        # Deduplicated/replaces cleanly even with repeated model_ids via INSERT OR REPLACE
        self.db.replace_models_cache(
            "p1",
            [
                {"model_id": "m1", "display_name": "Model One", "is_recent": True},
                {"model_id": "m2", "display_name": "Model Two", "is_recent": False},
                {"model_id": "m1", "display_name": "Model One Dup", "is_recent": True},
            ],
        )
        models, updated_at = self.db.get_cached_models("p1")
        self.assertGreater(updated_at, 0)
        self.assertEqual(len(models), 2)

    def test_sessions_messages_and_fts_search(self) -> None:
        sid = self.db.create_session(
            provider_id="opencode",
            model_id="opencode/deepseek-v4.1-flash-free",
            selection={"mode": "area", "x": 10, "y": 20, "w": 100, "h": 50},
            title="Eigenvalue equation in PDF",
        )
        self.db.add_message(sid, "user", "Explain this line")
        mid = self.db.add_message(sid, "assistant", "", status="streaming")
        self.db.update_message(mid, content="An eigenvalue satisfies Ax = lambda x.", status="done", latency_ms=420)

        found = self.db.list_sessions(query="eigenvalue")
        self.assertEqual(len(found), 1)
        self.assertEqual(found[0]["id"], sid)

        found2 = self.db.list_sessions(query="lambda")
        self.assertEqual(len(found2), 1)

        self.db.update_session(sid, pinned=True)
        pinned = self.db.list_sessions(pinned_only=True)
        self.assertEqual(len(pinned), 1)

        full = self.db.get_session(sid)
        self.assertIsNotNone(full)
        self.assertEqual(len(full["messages"]), 2)
        self.assertEqual(full["messages"][1]["latency_ms"], 420)

        self.db.delete_session(sid)
        self.assertIsNone(self.db.get_session(sid))
        self.assertEqual(len(self.db.list_sessions(query="eigenvalue")), 0)


if __name__ == "__main__":
    unittest.main()
