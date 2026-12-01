"""Thread-safe SQLite WAL persistence for AIShot sessions, messages, providers, and model caches."""

from __future__ import annotations

import json
import os
import sqlite3
import threading
import time
import uuid
from pathlib import Path
from typing import Any


def get_data_dir() -> Path:
    env_dir = os.environ.get("AISHOT_DATA_DIR")
    if env_dir:
        base = Path(env_dir)
    else:
        xdg = os.environ.get("XDG_DATA_HOME", os.path.expanduser("~/.local/share"))
        base = Path(xdg) / "aishot"
    base.mkdir(parents=True, exist_ok=True)
    return base


def get_captures_dir() -> Path:
    d = get_data_dir() / "captures"
    d.mkdir(parents=True, exist_ok=True)
    return d


class Database:
    """Thread-safe SQLite store with WAL mode and FTS5 search."""

    def __init__(self, db_path: Path | str | None = None) -> None:
        self.db_path = Path(db_path) if db_path else (get_data_dir() / "history.db")
        self.db_path.parent.mkdir(parents=True, exist_ok=True)
        self._lock = threading.RLock()
        self._conn = sqlite3.connect(str(self.db_path), check_same_thread=False)
        self._conn.row_factory = sqlite3.Row
        self._init_schema()

    def _init_schema(self) -> None:
        with self._lock:
            cur = self._conn.cursor()
            cur.execute("PRAGMA journal_mode=WAL")
            cur.execute("PRAGMA synchronous=NORMAL")
            cur.execute("PRAGMA foreign_keys=ON")

            cur.executescript(
                """
                CREATE TABLE IF NOT EXISTS sessions (
                    id TEXT PRIMARY KEY,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL,
                    provider_id TEXT NOT NULL,
                    model_id TEXT NOT NULL,
                    provider_session_id TEXT DEFAULT '',
                    full_image_path TEXT DEFAULT '',
                    crop_image_path TEXT DEFAULT '',
                    annotated_image_path TEXT DEFAULT '',
                    selection_json TEXT DEFAULT '{}',
                    title TEXT DEFAULT '',
                    pinned INTEGER NOT NULL DEFAULT 0
                );

                CREATE INDEX IF NOT EXISTS idx_sessions_updated
                    ON sessions(pinned DESC, updated_at DESC);

                CREATE TABLE IF NOT EXISTS messages (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                    role TEXT NOT NULL,
                    content TEXT NOT NULL DEFAULT '',
                    attachments_json TEXT NOT NULL DEFAULT '[]',
                    status TEXT NOT NULL DEFAULT 'done',
                    latency_ms INTEGER NOT NULL DEFAULT 0,
                    error_text TEXT NOT NULL DEFAULT '',
                    created_at INTEGER NOT NULL
                );

                CREATE INDEX IF NOT EXISTS idx_messages_session
                    ON messages(session_id, id ASC);

                CREATE VIRTUAL TABLE IF NOT EXISTS search_index USING fts5(
                    session_id UNINDEXED,
                    title,
                    content,
                    tokenize='unicode61'
                );

                CREATE TABLE IF NOT EXISTS provider_configs (
                    id TEXT PRIMARY KEY,
                    kind TEXT NOT NULL,
                    display_name TEXT NOT NULL,
                    base_url TEXT NOT NULL DEFAULT '',
                    default_model TEXT NOT NULL DEFAULT '',
                    extra_json TEXT NOT NULL DEFAULT '{}',
                    enabled INTEGER NOT NULL DEFAULT 1,
                    sort_order INTEGER NOT NULL DEFAULT 100,
                    updated_at INTEGER NOT NULL DEFAULT 0
                );

                CREATE TABLE IF NOT EXISTS models_cache (
                    provider_id TEXT NOT NULL,
                    model_id TEXT NOT NULL,
                    display_name TEXT NOT NULL,
                    group_name TEXT NOT NULL DEFAULT '',
                    supports_vision INTEGER NOT NULL DEFAULT 1,
                    is_recent INTEGER NOT NULL DEFAULT 0,
                    meta_json TEXT NOT NULL DEFAULT '{}',
                    updated_at INTEGER NOT NULL,
                    PRIMARY KEY (provider_id, model_id)
                );

                CREATE INDEX IF NOT EXISTS idx_models_provider
                    ON models_cache(provider_id, is_recent DESC, display_name ASC);

                CREATE TABLE IF NOT EXISTS app_kv (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );

                CREATE TABLE IF NOT EXISTS doc_cache (
                    file_path TEXT PRIMARY KEY,
                    mtime_ns INTEGER NOT NULL,
                    total_units INTEGER NOT NULL DEFAULT 0,
                    indexed_at INTEGER NOT NULL
                );

                CREATE VIRTUAL TABLE IF NOT EXISTS doc_chunks_fts USING fts5(
                    file_path UNINDEXED,
                    unit_label UNINDEXED,
                    content,
                    tokenize='unicode61'
                );

                CREATE TABLE IF NOT EXISTS short_memories (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    session_id TEXT NOT NULL DEFAULT '',
                    created_at INTEGER NOT NULL,
                    expires_at INTEGER NOT NULL,
                    app_name TEXT NOT NULL DEFAULT '',
                    doc_path TEXT NOT NULL DEFAULT '',
                    doc_name TEXT NOT NULL DEFAULT '',
                    topic_tags TEXT NOT NULL DEFAULT '',
                    summary TEXT NOT NULL
                );

                CREATE INDEX IF NOT EXISTS idx_short_memories_expires
                    ON short_memories(expires_at DESC, id DESC);

                CREATE TABLE IF NOT EXISTS long_memories (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    category TEXT NOT NULL DEFAULT 'topic',
                    content TEXT NOT NULL,
                    keywords TEXT NOT NULL DEFAULT '',
                    importance REAL NOT NULL DEFAULT 1.0,
                    access_count INTEGER NOT NULL DEFAULT 1,
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL,
                    last_accessed_at INTEGER NOT NULL
                );

                CREATE VIRTUAL TABLE IF NOT EXISTS long_memories_fts USING fts5(
                    memory_id UNINDEXED,
                    category,
                    content,
                    keywords,
                    tokenize='unicode61'
                );
                """
            )
            self._conn.commit()

    def close(self) -> None:
        with self._lock:
            self._conn.close()

    # ------------------------------------------------------------------
    # Key-value helpers
    # ------------------------------------------------------------------

    def get_kv(self, key: str, default: str = "") -> str:
        with self._lock:
            row = self._conn.execute("SELECT value FROM app_kv WHERE key = ?", (key,)).fetchone()
            return row["value"] if row else default

    def set_kv(self, key: str, value: str) -> None:
        with self._lock:
            self._conn.execute(
                "INSERT INTO app_kv(key, value) VALUES(?, ?) "
                "ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                (key, value),
            )
            self._conn.commit()

    # ------------------------------------------------------------------
    # Provider configs & model cache
    # ------------------------------------------------------------------

    def upsert_provider_config(
        self,
        provider_id: str,
        kind: str,
        display_name: str,
        base_url: str = "",
        default_model: str = "",
        extra: dict[str, Any] | None = None,
        enabled: bool = True,
        sort_order: int = 100,
    ) -> None:
        now = int(time.time() * 1000)
        with self._lock:
            self._conn.execute(
                """
                INSERT INTO provider_configs(
                    id, kind, display_name, base_url, default_model,
                    extra_json, enabled, sort_order, updated_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                ON CONFLICT(id) DO UPDATE SET
                    kind = excluded.kind,
                    display_name = excluded.display_name,
                    base_url = excluded.base_url,
                    default_model = CASE
                        WHEN excluded.default_model != '' THEN excluded.default_model
                        ELSE provider_configs.default_model
                    END,
                    extra_json = excluded.extra_json,
                    enabled = excluded.enabled,
                    sort_order = excluded.sort_order,
                    updated_at = excluded.updated_at
                """,
                (
                    provider_id,
                    kind,
                    display_name,
                    base_url,
                    default_model,
                    json.dumps(extra or {}),
                    1 if enabled else 0,
                    sort_order,
                    now,
                ),
            )
            self._conn.commit()

    def set_provider_default_model(self, provider_id: str, model_id: str) -> None:
        now = int(time.time() * 1000)
        with self._lock:
            self._conn.execute(
                "UPDATE provider_configs SET default_model = ?, updated_at = ? WHERE id = ?",
                (model_id, now, provider_id),
            )
            self._conn.commit()

    def set_provider_enabled(self, provider_id: str, enabled: bool) -> None:
        with self._lock:
            self._conn.execute(
                "UPDATE provider_configs SET enabled = ? WHERE id = ?",
                (1 if enabled else 0, provider_id),
            )
            self._conn.commit()

    def delete_provider_config(self, provider_id: str) -> None:
        with self._lock:
            self._conn.execute("DELETE FROM provider_configs WHERE id = ?", (provider_id,))
            self._conn.execute("DELETE FROM models_cache WHERE provider_id = ?", (provider_id,))
            self._conn.commit()

    def list_provider_configs(self) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._conn.execute(
                "SELECT * FROM provider_configs ORDER BY sort_order ASC, display_name ASC"
            ).fetchall()
            out = []
            for r in rows:
                d = dict(r)
                d["extra"] = json.loads(d.pop("extra_json") or "{}")
                d["enabled"] = bool(d["enabled"])
                out.append(d)
            return out

    def get_provider_config(self, provider_id: str) -> dict[str, Any] | None:
        with self._lock:
            row = self._conn.execute(
                "SELECT * FROM provider_configs WHERE id = ?", (provider_id,)
            ).fetchone()
            if not row:
                return None
            d = dict(row)
            d["extra"] = json.loads(d.pop("extra_json") or "{}")
            d["enabled"] = bool(d["enabled"])
            return d

    def replace_models_cache(self, provider_id: str, models: list[dict[str, Any]]) -> None:
        now = int(time.time() * 1000)
        with self._lock:
            self._conn.execute("DELETE FROM models_cache WHERE provider_id = ?", (provider_id,))
            self._conn.executemany(
                """
                INSERT OR REPLACE INTO models_cache(
                    provider_id, model_id, display_name, group_name,
                    supports_vision, is_recent, meta_json, updated_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                """,
                [
                    (
                        provider_id,
                        m["model_id"],
                        m.get("display_name") or m["model_id"],
                        m.get("group_name") or "",
                        1 if m.get("supports_vision", True) else 0,
                        1 if m.get("is_recent", False) else 0,
                        json.dumps(m.get("meta") or {}),
                        now,
                    )
                    for m in models
                ],
            )
            self._conn.commit()

    def get_cached_models(self, provider_id: str) -> tuple[list[dict[str, Any]], int]:
        with self._lock:
            rows = self._conn.execute(
                """
                SELECT * FROM models_cache
                WHERE provider_id = ?
                ORDER BY is_recent DESC, group_name ASC, display_name ASC
                """,
                (provider_id,),
            ).fetchall()
            if not rows:
                return [], 0
            latest = max(r["updated_at"] for r in rows)
            out = []
            for r in rows:
                d = dict(r)
                d["supports_vision"] = bool(d["supports_vision"])
                d["is_recent"] = bool(d["is_recent"])
                d["meta"] = json.loads(d.pop("meta_json") or "{}")
                out.append(d)
            return out, latest

    def mark_model_recent(self, provider_id: str, model_id: str) -> None:
        with self._lock:
            self._conn.execute(
                "UPDATE models_cache SET is_recent = 1 WHERE provider_id = ? AND model_id = ?",
                (provider_id, model_id),
            )
            self._conn.commit()

    # ------------------------------------------------------------------
    # Sessions & messages
    # ------------------------------------------------------------------

    def create_session(
        self,
        provider_id: str,
        model_id: str,
        full_image_path: str = "",
        crop_image_path: str = "",
        annotated_image_path: str = "",
        selection: dict[str, Any] | None = None,
        title: str = "",
        session_id: str | None = None,
    ) -> str:
        sid = session_id or uuid.uuid4().hex
        now = int(time.time() * 1000)
        with self._lock:
            self._conn.execute(
                """
                INSERT INTO sessions(
                    id, created_at, updated_at, provider_id, model_id,
                    full_image_path, crop_image_path, annotated_image_path,
                    selection_json, title, pinned
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 0)
                """,
                (
                    sid,
                    now,
                    now,
                    provider_id,
                    model_id,
                    full_image_path,
                    crop_image_path,
                    annotated_image_path,
                    json.dumps(selection or {}),
                    title,
                ),
            )
            self._conn.commit()
        return sid

    def update_session(
        self,
        session_id: str,
        *,
        provider_id: str | None = None,
        model_id: str | None = None,
        provider_session_id: str | None = None,
        title: str | None = None,
        pinned: bool | None = None,
    ) -> None:
        fields: list[str] = ["updated_at = ?"]
        params: list[Any] = [int(time.time() * 1000)]
        if provider_id is not None:
            fields.append("provider_id = ?")
            params.append(provider_id)
        if model_id is not None:
            fields.append("model_id = ?")
            params.append(model_id)
        if provider_session_id is not None:
            fields.append("provider_session_id = ?")
            params.append(provider_session_id)
        if title is not None:
            fields.append("title = ?")
            params.append(title)
        if pinned is not None:
            fields.append("pinned = ?")
            params.append(1 if pinned else 0)
        params.append(session_id)
        with self._lock:
            self._conn.execute(f"UPDATE sessions SET {', '.join(fields)} WHERE id = ?", params)
            self._conn.commit()
            if title is not None:
                self._rebuild_search_for_session(session_id)

    def update_session_media(
        self,
        session_id: str,
        *,
        annotated_image_path: str | None = None,
        selection: dict[str, Any] | None = None,
    ) -> None:
        fields: list[str] = []
        params: list[Any] = []
        if annotated_image_path is not None:
            fields.append("annotated_image_path = ?")
            params.append(annotated_image_path)
        if selection is not None:
            fields.append("selection_json = ?")
            params.append(json.dumps(selection))
        if not fields:
            return
        params.append(session_id)
        with self._lock:
            self._conn.execute(f"UPDATE sessions SET {', '.join(fields)} WHERE id = ?", params)
            self._conn.commit()

    def update_session_full_image(self, session_id: str, full_image_path: str) -> None:
        with self._lock:
            self._conn.execute("UPDATE sessions SET full_image_path = ? WHERE id = ?", (full_image_path, session_id))
            self._conn.commit()

    def add_message(
        self,
        session_id: str,
        role: str,
        content: str = "",
        attachments: list[dict[str, Any]] | None = None,
        status: str = "done",
        latency_ms: int = 0,
        error_text: str = "",
    ) -> int:
        now = int(time.time() * 1000)
        with self._lock:
            cur = self._conn.execute(
                """
                INSERT INTO messages(
                    session_id, role, content, attachments_json,
                    status, latency_ms, error_text, created_at
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    session_id,
                    role,
                    content,
                    json.dumps(attachments or []),
                    status,
                    latency_ms,
                    error_text,
                    now,
                ),
            )
            msg_id = int(cur.lastrowid)
            self._conn.execute("UPDATE sessions SET updated_at = ? WHERE id = ?", (now, session_id))
            self._conn.commit()
            if status == "done" and content:
                self._rebuild_search_for_session(session_id)
            return msg_id

    def update_message(
        self,
        message_id: int,
        *,
        content: str | None = None,
        status: str | None = None,
        latency_ms: int | None = None,
        error_text: str | None = None,
        attachments: list[dict[str, Any]] | None = None,
    ) -> None:
        fields: list[str] = []
        params: list[Any] = []
        if content is not None:
            fields.append("content = ?")
            params.append(content)
        if status is not None:
            fields.append("status = ?")
            params.append(status)
        if latency_ms is not None:
            fields.append("latency_ms = ?")
            params.append(latency_ms)
        if error_text is not None:
            fields.append("error_text = ?")
            params.append(error_text)
        if attachments is not None:
            fields.append("attachments_json = ?")
            params.append(json.dumps(attachments))
        if not fields:
            return
        params.append(message_id)
        with self._lock:
            self._conn.execute(f"UPDATE messages SET {', '.join(fields)} WHERE id = ?", params)
            row = self._conn.execute(
                "SELECT session_id FROM messages WHERE id = ?", (message_id,)
            ).fetchone()
            if row:
                self._conn.execute(
                    "UPDATE sessions SET updated_at = ? WHERE id = ?",
                    (int(time.time() * 1000), row["session_id"]),
                )
            self._conn.commit()
            if row and status in ("done", "error"):
                self._rebuild_search_for_session(row["session_id"])

    def _rebuild_search_for_session(self, session_id: str) -> None:
        srow = self._conn.execute("SELECT title FROM sessions WHERE id = ?", (session_id,)).fetchone()
        if not srow:
            return
        mrows = self._conn.execute(
            "SELECT content FROM messages WHERE session_id = ? ORDER BY id ASC", (session_id,)
        ).fetchall()
        combined = "\n".join(r["content"] for r in mrows if r["content"])
        self._conn.execute("DELETE FROM search_index WHERE session_id = ?", (session_id,))
        self._conn.execute(
            "INSERT INTO search_index(session_id, title, content) VALUES (?, ?, ?)",
            (session_id, srow["title"] or "", combined),
        )
        self._conn.commit()

    def get_session(self, session_id: str) -> dict[str, Any] | None:
        with self._lock:
            row = self._conn.execute("SELECT * FROM sessions WHERE id = ?", (session_id,)).fetchone()
            if not row:
                return None
            s = dict(row)
            s["selection"] = json.loads(s.pop("selection_json") or "{}")
            s["pinned"] = bool(s["pinned"])
            msgs = self._conn.execute(
                "SELECT * FROM messages WHERE session_id = ? ORDER BY id ASC", (session_id,)
            ).fetchall()
            s["messages"] = []
            for m in msgs:
                md = dict(m)
                md["attachments"] = json.loads(md.pop("attachments_json") or "[]")
                s["messages"].append(md)
            return s

    def list_sessions(
        self,
        *,
        query: str = "",
        provider_id: str = "",
        pinned_only: bool = False,
        limit: int = 100,
    ) -> list[dict[str, Any]]:
        with self._lock:
            sql = """
                SELECT s.*, (
                    SELECT content FROM messages m
                    WHERE m.session_id = s.id AND m.role = 'assistant'
                    ORDER BY m.id DESC LIMIT 1
                ) AS last_answer
                FROM sessions s
            """
            # Hide empty sessions (e.g. a pre-built quick-ask popup nobody typed into yet)
            where: list[str] = ["EXISTS (SELECT 1 FROM messages m0 WHERE m0.session_id = s.id)"]
            params: list[Any] = []

            if query.strip():
                tokens = [t.strip().replace('"', "") for t in query.strip().split() if t.strip()]
                if tokens:
                    fts_query = " ".join(f'"{t}"*' for t in tokens)
                    where.append(
                        "(s.id IN (SELECT session_id FROM search_index WHERE search_index MATCH ?) "
                        "OR s.title LIKE ?)"
                    )
                    params.extend([fts_query, f"%{query.strip()}%"])

            if provider_id:
                where.append("s.provider_id = ?")
                params.append(provider_id)
            if pinned_only:
                where.append("s.pinned = 1")

            if where:
                sql += " WHERE " + " AND ".join(where)
            sql += " ORDER BY s.pinned DESC, s.updated_at DESC LIMIT ?"
            params.append(limit)

            rows = self._conn.execute(sql, params).fetchall()
            out = []
            for r in rows:
                d = dict(r)
                d["selection"] = json.loads(d.pop("selection_json") or "{}")
                d["pinned"] = bool(d["pinned"])
                out.append(d)
            return out

    def delete_session(self, session_id: str) -> None:
        with self._lock:
            row = self._conn.execute(
                "SELECT full_image_path, crop_image_path, annotated_image_path FROM sessions WHERE id = ?",
                (session_id,),
            ).fetchone()
            self._conn.execute("DELETE FROM search_index WHERE session_id = ?", (session_id,))
            self._conn.execute("DELETE FROM sessions WHERE id = ?", (session_id,))
            self._conn.commit()
            if row:
                for col in ("full_image_path", "crop_image_path", "annotated_image_path"):
                    p = row[col]
                    if p and os.path.exists(p):
                        try:
                            os.remove(p)
                        except OSError:
                            pass

    def prune_old_sessions(self, keep_days: int) -> int:
        if keep_days <= 0:
            return 0
        cutoff_ms = int((time.time() - keep_days * 86400) * 1000)
        with self._lock:
            rows = self._conn.execute(
                "SELECT id FROM sessions WHERE pinned = 0 AND updated_at < ?", (cutoff_ms,)
            ).fetchall()
            for r in rows:
                self.delete_session(r["id"])
            return len(rows)

    # ------------------------------------------------------------------
    # Document FTS5 indexing & deep search (Tier 2)
    # ------------------------------------------------------------------

    def is_doc_indexed(self, file_path: str, mtime_ns: int) -> bool:
        with self._lock:
            row = self._conn.execute(
                "SELECT mtime_ns FROM doc_cache WHERE file_path = ?", (file_path,)
            ).fetchone()
            return bool(row and row["mtime_ns"] == mtime_ns)

    def replace_doc_chunks(
        self, file_path: str, mtime_ns: int, chunks: list[tuple[str, str]]
    ) -> None:
        now = int(time.time() * 1000)
        with self._lock:
            self._conn.execute("DELETE FROM doc_chunks_fts WHERE file_path = ?", (file_path,))
            if chunks:
                self._conn.executemany(
                    "INSERT INTO doc_chunks_fts(file_path, unit_label, content) VALUES (?, ?, ?)",
                    [(file_path, lbl, text) for lbl, text in chunks if text.strip()],
                )
            self._conn.execute(
                """
                INSERT INTO doc_cache(file_path, mtime_ns, total_units, indexed_at)
                VALUES (?, ?, ?, ?)
                ON CONFLICT(file_path) DO UPDATE SET
                    mtime_ns = excluded.mtime_ns,
                    total_units = excluded.total_units,
                    indexed_at = excluded.indexed_at
                """,
                (file_path, mtime_ns, len(chunks), now),
            )
            self._conn.commit()

    def search_doc_chunks(
        self, query: str, file_paths: list[str] | None = None, limit: int = 5
    ) -> list[dict[str, str]]:
        tokens = [
            t.strip().replace('"', "").replace("*", "")
            for t in query.strip().split()
            if len(t.strip()) >= 2
        ]
        if not tokens:
            return []
        fts_query = " OR ".join(f'"{t}"*' for t in tokens[:10])
        with self._lock:
            sql = (
                "SELECT file_path, unit_label, content, bm25(doc_chunks_fts) AS score "
                "FROM doc_chunks_fts WHERE doc_chunks_fts MATCH ?"
            )
            params: list[Any] = [fts_query]
            if file_paths:
                placeholders = ",".join("?" for _ in file_paths)
                sql += f" AND file_path IN ({placeholders})"
                params.extend(file_paths)
            sql += " ORDER BY score ASC LIMIT ?"
            params.append(limit)
            rows = self._conn.execute(sql, params).fetchall()
            return [
                {
                    "file_path": r["file_path"],
                    "unit_label": r["unit_label"],
                    "content": r["content"],
                }
                for r in rows
            ]

    # ------------------------------------------------------------------
    # Two-Tier Memory (Short-Term TTL + Long-Term FTS5)
    # ------------------------------------------------------------------

    def add_short_memory(
        self,
        *,
        session_id: str,
        app_name: str,
        doc_path: str,
        doc_name: str,
        topic_tags: str,
        summary: str,
        ttl_ms: int,
        max_items: int = 20,
    ) -> int:
        now = int(time.time() * 1000)
        expires_at = now + max(60_000, ttl_ms)
        with self._lock:
            self._conn.execute("DELETE FROM short_memories WHERE expires_at <= ?", (now,))
            cur = self._conn.execute(
                """
                INSERT INTO short_memories(
                    session_id, created_at, expires_at, app_name, doc_path,
                    doc_name, topic_tags, summary
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (session_id, now, expires_at, app_name, doc_path, doc_name, topic_tags, summary),
            )
            mid = int(cur.lastrowid)
            if max_items > 0:
                self._conn.execute(
                    """
                    DELETE FROM short_memories WHERE id NOT IN (
                        SELECT id FROM short_memories ORDER BY id DESC LIMIT ?
                    )
                    """,
                    (max_items,),
                )
            self._conn.commit()
            return mid

    def list_short_memories(self, limit: int = 20) -> list[dict[str, Any]]:
        now = int(time.time() * 1000)
        with self._lock:
            self._conn.execute("DELETE FROM short_memories WHERE expires_at <= ?", (now,))
            self._conn.commit()
            rows = self._conn.execute(
                "SELECT * FROM short_memories ORDER BY id DESC LIMIT ?", (limit,)
            ).fetchall()
            return [dict(r) for r in rows]

    def clear_short_memories(self) -> None:
        with self._lock:
            self._conn.execute("DELETE FROM short_memories")
            self._conn.commit()

    def upsert_long_memory(
        self,
        *,
        category: str,
        content: str,
        keywords: str = "",
        importance: float = 1.0,
        memory_id: int | None = None,
    ) -> int:
        now = int(time.time() * 1000)
        with self._lock:
            if memory_id is not None:
                self._conn.execute(
                    """
                    UPDATE long_memories
                    SET category = ?, content = ?, keywords = ?, importance = ?, updated_at = ?
                    WHERE id = ?
                    """,
                    (category, content, keywords, importance, now, memory_id),
                )
                mid = memory_id
            else:
                # Deduplicate identical or near-identical content lines cleanly
                existing = self._conn.execute(
                    "SELECT id, access_count, importance FROM long_memories WHERE lower(content) = lower(?)",
                    (content.strip(),),
                ).fetchone()
                if existing:
                    mid = int(existing["id"])
                    self._conn.execute(
                        """
                        UPDATE long_memories
                        SET access_count = access_count + 1,
                            importance = MAX(importance, ?),
                            keywords = CASE WHEN ? != '' THEN ? ELSE keywords END,
                            updated_at = ?,
                            last_accessed_at = ?
                        WHERE id = ?
                        """,
                        (importance, keywords, keywords, now, now, mid),
                    )
                else:
                    cur = self._conn.execute(
                        """
                        INSERT INTO long_memories(
                            category, content, keywords, importance,
                            access_count, created_at, updated_at, last_accessed_at
                        ) VALUES (?, ?, ?, ?, 1, ?, ?, ?)
                        """,
                        (category, content.strip(), keywords, importance, now, now, now),
                    )
                    mid = int(cur.lastrowid)

            self._conn.execute("DELETE FROM long_memories_fts WHERE memory_id = ?", (str(mid),))
            self._conn.execute(
                "INSERT INTO long_memories_fts(memory_id, category, content, keywords) VALUES (?, ?, ?, ?)",
                (str(mid), category, content.strip(), keywords),
            )
            self._conn.commit()
            return mid

    def list_long_memories(self, limit: int = 100) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._conn.execute(
                "SELECT * FROM long_memories ORDER BY importance DESC, updated_at DESC LIMIT ?",
                (limit,),
            ).fetchall()
            return [dict(r) for r in rows]

    def search_long_memories(self, query: str, limit: int = 12) -> list[dict[str, Any]]:
        tokens = [
            t.strip().replace('"', "").replace("*", "")
            for t in query.strip().split()
            if len(t.strip()) >= 2
        ]
        with self._lock:
            if not tokens:
                return self.list_long_memories(limit=limit)
            fts_query = " OR ".join(f'"{t}"*' for t in tokens[:10])
            rows = self._conn.execute(
                """
                SELECT lm.*, bm25(long_memories_fts) AS bm25_score
                FROM long_memories_fts
                JOIN long_memories lm ON lm.id = CAST(long_memories_fts.memory_id AS INTEGER)
                WHERE long_memories_fts MATCH ?
                ORDER BY bm25_score ASC
                LIMIT ?
                """,
                (fts_query, limit),
            ).fetchall()
            return [dict(r) for r in rows]

    def touch_long_memories(self, memory_ids: list[int]) -> None:
        if not memory_ids:
            return
        now = int(time.time() * 1000)
        with self._lock:
            placeholders = ",".join("?" for _ in memory_ids)
            self._conn.execute(
                f"UPDATE long_memories SET access_count = access_count + 1, last_accessed_at = ? WHERE id IN ({placeholders})",
                [now, *memory_ids],
            )
            self._conn.commit()

    def delete_long_memory(self, memory_id: int) -> None:
        with self._lock:
            self._conn.execute("DELETE FROM long_memories_fts WHERE memory_id = ?", (str(memory_id),))
            self._conn.execute("DELETE FROM long_memories WHERE id = ?", (memory_id,))
            self._conn.commit()

    def clear_long_memories(self) -> None:
        with self._lock:
            self._conn.execute("DELETE FROM long_memories_fts")
            self._conn.execute("DELETE FROM long_memories")
            self._conn.commit()
