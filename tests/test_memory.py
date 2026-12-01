"""Tests for Two-Tier Hybrid Memory (Short-Term TTL + Long-Term FTS5 & Consolidation)."""

import sys
import tempfile
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "daemon"))

from db import Database
from memory import MemoryManager


class TestMemory(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.db = Database(Path(self._tmp.name) / "mem_test.db")
        self.mem = MemoryManager(self.db)

    def tearDown(self) -> None:
        self.db.close()
        self._tmp.cleanup()

    def test_short_term_ttl_expiry_and_eviction(self) -> None:
        now = int(time.time() * 1000)
        # Insert an already-expired entry directly
        self.db._conn.execute(
            "INSERT INTO short_memories(session_id, created_at, expires_at, app_name, doc_path, doc_name, topic_tags, summary) "
            "VALUES ('old', ?, ?, 'papers', '', 'old.pdf', 'old', 'Expired summary')",
            (now - 999999, now - 1000),
        )
        self.db._conn.commit()

        # Add 3 active items with max_items=2 -> expired pruned + oldest active evicted
        for i in range(3):
            self.db.add_short_memory(
                session_id=f"s{i}",
                app_name="papers",
                doc_path="",
                doc_name="paper.pdf",
                topic_tags="relu",
                summary=f"Summary {i}",
                ttl_ms=3_600_000,
                max_items=2,
            )

        rows = self.db.list_short_memories(limit=10)
        self.assertEqual(len(rows), 2)
        self.assertEqual([r["summary"] for r in rows], ["Summary 2", "Summary 1"])

    def test_long_term_ranking_and_consolidation(self) -> None:
        self.db.upsert_long_memory(
            category="topic",
            content="Studying convex polytopes and ReLU networks in deep learning.",
            keywords="convex, polytopes, relu, deep learning",
            importance=1.2,
        )
        self.db.upsert_long_memory(
            category="project",
            content="Building AIShot GNOME Shell 50 extension in GJS and Python.",
            keywords="gnome, gjs, python, aishot",
            importance=1.0,
        )

        ctx = self.mem.retrieve_context(query_hint="convex polytopes", active_app="papers", doc_name="dl.pdf")
        self.assertIn("convex polytopes", ctx["formatted"].lower())
        self.assertEqual(ctx["long_term"][0]["category"], "topic")

        # Record episode + mock LLM consolidation
        self.mem.db.add_short_memory(
            session_id="s10",
            app_name="papers",
            doc_path="",
            doc_name="dl.pdf",
            topic_tags="xor, perceptron",
            summary="Asked about XOR non-linearity",
            ttl_ms=3_600_000,
        )
        added = self.mem._run_consolidation(
            lambda _p: '[{"category": "preference", "content": "Prefers visual SVG geometry diagrams.", "keywords": "svg, geometry", "importance": 1.3}]'
        )
        self.assertEqual(added, 1)
        all_long = self.db.list_long_memories()
        self.assertTrue(any("visual SVG" in r["content"] for r in all_long))


if __name__ == "__main__":
    unittest.main()
