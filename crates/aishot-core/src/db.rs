//! SQLite store (WAL + FTS5). Schema is identical to the Linux daemon's `history.db`, so
//! history, settings, provider configs and the document index carry over between apps.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL,
    provider_id TEXT NOT NULL, model_id TEXT NOT NULL, provider_session_id TEXT DEFAULT '',
    full_image_path TEXT DEFAULT '', crop_image_path TEXT DEFAULT '', annotated_image_path TEXT DEFAULT '',
    selection_json TEXT DEFAULT '{}', title TEXT DEFAULT '', pinned INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_sessions_updated ON sessions(pinned DESC, updated_at DESC);
CREATE TABLE IF NOT EXISTS messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    role TEXT NOT NULL, content TEXT NOT NULL DEFAULT '', attachments_json TEXT NOT NULL DEFAULT '[]',
    status TEXT NOT NULL DEFAULT 'done', latency_ms INTEGER NOT NULL DEFAULT 0,
    error_text TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_session ON messages(session_id, id ASC);
CREATE VIRTUAL TABLE IF NOT EXISTS search_index USING fts5(session_id UNINDEXED, title, content, tokenize='unicode61');
CREATE TABLE IF NOT EXISTS provider_configs (
    id TEXT PRIMARY KEY, kind TEXT NOT NULL, display_name TEXT NOT NULL, base_url TEXT NOT NULL DEFAULT '',
    default_model TEXT NOT NULL DEFAULT '', extra_json TEXT NOT NULL DEFAULT '{}', enabled INTEGER NOT NULL DEFAULT 1,
    sort_order INTEGER NOT NULL DEFAULT 100, updated_at INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS models_cache (
    provider_id TEXT NOT NULL, model_id TEXT NOT NULL, display_name TEXT NOT NULL, group_name TEXT NOT NULL DEFAULT '',
    supports_vision INTEGER NOT NULL DEFAULT 1, is_recent INTEGER NOT NULL DEFAULT 0, meta_json TEXT NOT NULL DEFAULT '{}',
    updated_at INTEGER NOT NULL, PRIMARY KEY (provider_id, model_id)
);
CREATE INDEX IF NOT EXISTS idx_models_provider ON models_cache(provider_id, is_recent DESC, display_name ASC);
CREATE TABLE IF NOT EXISTS app_kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS doc_cache (file_path TEXT PRIMARY KEY, mtime_ns INTEGER NOT NULL, total_units INTEGER NOT NULL DEFAULT 0, indexed_at INTEGER NOT NULL);
CREATE VIRTUAL TABLE IF NOT EXISTS doc_chunks_fts USING fts5(file_path UNINDEXED, unit_label UNINDEXED, content, tokenize='unicode61');
CREATE TABLE IF NOT EXISTS short_memories (
    id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL, app_name TEXT NOT NULL DEFAULT '', doc_path TEXT NOT NULL DEFAULT '',
    doc_name TEXT NOT NULL DEFAULT '', topic_tags TEXT NOT NULL DEFAULT '', summary TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_short_memories_expires ON short_memories(expires_at DESC, id DESC);
CREATE TABLE IF NOT EXISTS long_memories (
    id INTEGER PRIMARY KEY AUTOINCREMENT, category TEXT NOT NULL DEFAULT 'topic', content TEXT NOT NULL,
    keywords TEXT NOT NULL DEFAULT '', importance REAL NOT NULL DEFAULT 1.0, access_count INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, last_accessed_at INTEGER NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS long_memories_fts USING fts5(memory_id UNINDEXED, category, content, keywords, tokenize='unicode61');
"#;

/// Schema version written to `PRAGMA user_version`. The Linux daemon never sets it (0), so a
/// database it created is upgraded in place by adding columns; nothing it reads is changed.
pub const SCHEMA_VERSION: i64 = 2;

/// Ordered, idempotent migrations: index i upgrades version i+1 -> i+2... `(to_version, sql)`.
const MIGRATIONS: &[(i64, &[&str])] = &[
    (
        1,
        &[
            // Which app the doubt came from, for History filters and protected-app rules.
            "ALTER TABLE sessions ADD COLUMN app_name TEXT NOT NULL DEFAULT ''",
            // Small JPEG shown in the History list.
            "ALTER TABLE sessions ADD COLUMN thumb_image_path TEXT NOT NULL DEFAULT ''",
        ],
    ),
    (
        2,
        &[
            // What was sent (sources, redaction kinds), for the "what was sent" view. No content.
            "ALTER TABLE sessions ADD COLUMN context_json TEXT NOT NULL DEFAULT '{}'",
            "CREATE INDEX IF NOT EXISTS idx_sessions_app ON sessions(app_name, updated_at DESC)",
        ],
    ),
];

fn has_column(conn: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    let mut st = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let names: Vec<String> = st
        .query_map([], |r| r.get::<_, String>(1))?
        .flatten()
        .collect();
    Ok(names.iter().any(|n| n == column))
}

/// Bring the database to `SCHEMA_VERSION` in one transaction. `ADD COLUMN` steps are skipped when
/// the column already exists, so a half-migrated or newer-daemon database still opens.
fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let current: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if current >= SCHEMA_VERSION {
        return Ok(());
    }
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let result = (|| -> rusqlite::Result<()> {
        for (to, steps) in MIGRATIONS.iter().filter(|(to, _)| *to > current) {
            for sql in *steps {
                if let Some(rest) = sql.strip_prefix("ALTER TABLE ") {
                    let mut parts = rest.split_whitespace();
                    let table = parts.next().unwrap_or("");
                    let column = parts.nth(2).unwrap_or("");
                    if has_column(conn, table, column)? {
                        continue;
                    }
                }
                conn.execute_batch(sql)?;
            }
            conn.pragma_update(None, "user_version", to)?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => conn.execute_batch("COMMIT"),
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Per-user data dir: %APPDATA%\AIShot on Windows, ~/Library/Application Support/AIShot on macOS,
/// ~/.local/share/aishot on Linux (shared with the GNOME daemon). `AISHOT_DATA_DIR` overrides it.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("AISHOT_DATA_DIR") {
        return PathBuf::from(d);
    }
    if cfg!(target_os = "linux") {
        dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("aishot")
    } else {
        dirs::data_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("AIShot")
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    pub id: i64,
    pub role: String,
    pub content: String,
    pub status: String,
    pub latency_ms: i64,
    pub error_text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub provider_id: String,
    pub model_id: String,
    pub updated_at: i64,
    pub pinned: bool,
    pub preview: String,
    pub app_name: String,
    /// Small JPEG for the History list; empty if the ask had no screenshot.
    pub thumb_path: String,
}

/// Screenshot files attached to a session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct SessionImages {
    pub full: String,
    pub crop: String,
    pub thumb: String,
}

/// History filters for the History window.
#[derive(Debug, Clone, Default)]
pub struct HistoryFilter {
    pub query: String,
    pub app_name: Option<String>,
    pub provider_id: Option<String>,
    /// Only sessions updated at or after this time (ms since epoch).
    pub since_ms: Option<i64>,
    pub pinned_only: bool,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Session {
    pub id: String,
    pub provider_id: String,
    pub model_id: String,
    pub provider_session_id: String,
    pub title: String,
    pub selection: serde_json::Value,
    pub messages: Vec<Message>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProviderConfig {
    pub id: String,
    pub kind: String,
    pub display_name: String,
    pub base_url: String,
    pub default_model: String,
    pub extra: serde_json::Value,
    pub enabled: bool,
    pub sort_order: i64,
}

pub struct Db {
    conn: Mutex<Connection>,
}

impl Db {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_millis(2000))?;
        conn.execute_batch(SCHEMA)?;
        migrate(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn schema_version(&self) -> i64 {
        self.c()
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap_or(0)
    }

    pub fn open_default() -> rusqlite::Result<Self> {
        let dir = data_dir();
        // History holds screen content: keep the folder readable only by this user.
        let _ = crate::security::fs::create_private_dir(&dir);
        Self::open(&dir.join("history.db"))
    }

    fn c(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    // ---- key/value settings -------------------------------------------------

    pub fn get_kv(&self, key: &str, default: &str) -> String {
        self.c()
            .query_row("SELECT value FROM app_kv WHERE key = ?", [key], |r| {
                r.get(0)
            })
            .optional()
            .ok()
            .flatten()
            .unwrap_or_else(|| default.to_string())
    }

    pub fn set_kv(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.c().execute("INSERT INTO app_kv(key, value) VALUES(?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, value])?;
        Ok(())
    }

    // ---- provider configs -----------------------------------------------------

    pub fn upsert_provider(&self, p: &ProviderConfig) -> rusqlite::Result<()> {
        self.c().execute(
            "INSERT INTO provider_configs(id, kind, display_name, base_url, default_model, extra_json, enabled, sort_order, updated_at)
             VALUES(?,?,?,?,?,?,?,?,?) ON CONFLICT(id) DO UPDATE SET kind=excluded.kind, display_name=excluded.display_name,
             base_url=excluded.base_url, default_model=excluded.default_model, extra_json=excluded.extra_json,
             enabled=excluded.enabled, sort_order=excluded.sort_order, updated_at=excluded.updated_at",
            params![p.id, p.kind, p.display_name, p.base_url, p.default_model, p.extra.to_string(), p.enabled as i64, p.sort_order, now_ms()],
        )?;
        Ok(())
    }

    pub fn providers(&self) -> Vec<ProviderConfig> {
        let c = self.c();
        let Ok(mut st) = c.prepare("SELECT id, kind, display_name, base_url, default_model, extra_json, enabled, sort_order FROM provider_configs ORDER BY sort_order, display_name") else {
            return vec![];
        };
        st.query_map([], |r| {
            Ok(ProviderConfig {
                id: r.get(0)?,
                kind: r.get(1)?,
                display_name: r.get(2)?,
                base_url: r.get(3)?,
                default_model: r.get(4)?,
                extra: serde_json::from_str(&r.get::<_, String>(5)?).unwrap_or_default(),
                enabled: r.get::<_, i64>(6)? != 0,
                sort_order: r.get(7)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn provider(&self, id: &str) -> Option<ProviderConfig> {
        self.providers().into_iter().find(|p| p.id == id)
    }

    pub fn set_default_model(&self, provider_id: &str, model_id: &str) -> rusqlite::Result<()> {
        self.c().execute(
            "UPDATE provider_configs SET default_model = ?, updated_at = ? WHERE id = ?",
            params![model_id, now_ms(), provider_id],
        )?;
        Ok(())
    }

    // ---- sessions & messages ------------------------------------------------------

    pub fn create_session(
        &self,
        id: &str,
        provider_id: &str,
        model_id: &str,
        selection: &serde_json::Value,
        title: &str,
    ) -> rusqlite::Result<()> {
        let now = now_ms();
        self.c().execute(
            "INSERT INTO sessions(id, created_at, updated_at, provider_id, model_id, selection_json, title, pinned) VALUES(?,?,?,?,?,?,?,0)",
            params![id, now, now, provider_id, model_id, selection.to_string(), title],
        )?;
        Ok(())
    }

    pub fn update_session(
        &self,
        id: &str,
        provider_session_id: Option<&str>,
        title: Option<&str>,
    ) -> rusqlite::Result<()> {
        let c = self.c();
        c.execute(
            "UPDATE sessions SET updated_at = ? WHERE id = ?",
            params![now_ms(), id],
        )?;
        if let Some(p) = provider_session_id {
            c.execute(
                "UPDATE sessions SET provider_session_id = ? WHERE id = ?",
                params![p, id],
            )?;
        }
        if let Some(t) = title {
            c.execute("UPDATE sessions SET title = ? WHERE id = ?", params![t, id])?;
        }
        Ok(())
    }

    pub fn set_selection(&self, id: &str, selection: &serde_json::Value) -> rusqlite::Result<()> {
        self.c().execute(
            "UPDATE sessions SET selection_json = ? WHERE id = ?",
            params![selection.to_string(), id],
        )?;
        Ok(())
    }

    pub fn add_message(
        &self,
        session_id: &str,
        role: &str,
        content: &str,
        status: &str,
    ) -> rusqlite::Result<i64> {
        let c = self.c();
        c.execute(
            "INSERT INTO messages(session_id, role, content, status, created_at) VALUES(?,?,?,?,?)",
            params![session_id, role, content, status, now_ms()],
        )?;
        Ok(c.last_insert_rowid())
    }

    pub fn finish_message(
        &self,
        id: i64,
        content: &str,
        status: &str,
        latency_ms: i64,
        error_text: &str,
    ) -> rusqlite::Result<()> {
        let c = self.c();
        c.execute(
            "UPDATE messages SET content = ?, status = ?, latency_ms = ?, error_text = ? WHERE id = ?",
            params![content, status, latency_ms, error_text, id],
        )?;
        let sid: Option<String> = c
            .query_row("SELECT session_id FROM messages WHERE id = ?", [id], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(sid) = sid {
            c.execute("DELETE FROM search_index WHERE session_id = ?", [&sid])?;
            c.execute(
                "INSERT INTO search_index(session_id, title, content)
                 SELECT s.id, s.title, COALESCE(group_concat(m.content, ' '), '') FROM sessions s LEFT JOIN messages m ON m.session_id = s.id WHERE s.id = ?",
                [&sid],
            )?;
        }
        Ok(())
    }

    pub fn session(&self, id: &str) -> Option<Session> {
        let c = self.c();
        let mut s = c
            .query_row("SELECT id, provider_id, model_id, provider_session_id, title, selection_json FROM sessions WHERE id = ?", [id], |r| {
                Ok(Session {
                    id: r.get(0)?,
                    provider_id: r.get(1)?,
                    model_id: r.get(2)?,
                    provider_session_id: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    title: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    selection: serde_json::from_str(&r.get::<_, Option<String>>(5)?.unwrap_or_default()).unwrap_or_default(),
                    messages: vec![],
                })
            })
            .optional()
            .ok()??;
        if let Ok(mut st) = c.prepare("SELECT id, role, content, status, latency_ms, error_text FROM messages WHERE session_id = ? ORDER BY id") {
            s.messages = st
                .query_map([id], |r| Ok(Message { id: r.get(0)?, role: r.get(1)?, content: r.get(2)?, status: r.get(3)?, latency_ms: r.get(4)?, error_text: r.get(5)? }))
                .map(|rows| rows.flatten().collect())
                .unwrap_or_default();
        }
        Some(s)
    }

    /// Recent sessions that have at least one message (empty pre-built chats are hidden).
    pub fn recent_sessions(&self, limit: usize) -> Vec<(String, String, i64)> {
        let c = self.c();
        let Ok(mut st) = c.prepare(
            "SELECT s.id, s.title, s.updated_at FROM sessions s WHERE EXISTS (SELECT 1 FROM messages m WHERE m.session_id = s.id)
             ORDER BY s.pinned DESC, s.updated_at DESC LIMIT ?",
        ) else {
            return vec![];
        };
        st.query_map([limit as i64], |r| {
            Ok((
                r.get(0)?,
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                r.get(2)?,
            ))
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    /// Rich session summaries (with provider, model, pin state, and assistant preview) for History UI.
    pub fn list_session_summaries(&self, query: &str, limit: usize) -> Vec<SessionSummary> {
        let c = self.c();
        let q_trim = query.trim();
        let fts_tokens: Vec<String> = q_trim
            .split_whitespace()
            .map(|t| t.replace(['"', '*'], ""))
            .filter(|t| !t.is_empty())
            .take(8)
            .map(|t| format!("\"{t}\"*"))
            .collect();
        let sql = if fts_tokens.is_empty() {
            "SELECT s.id, s.title, s.provider_id, s.model_id, s.updated_at, s.pinned,
                    COALESCE((SELECT m.content FROM messages m WHERE m.session_id = s.id AND m.role = 'assistant' ORDER BY m.id DESC LIMIT 1), '')
             FROM sessions s
             WHERE EXISTS (SELECT 1 FROM messages m WHERE m.session_id = s.id)
             ORDER BY s.pinned DESC, s.updated_at DESC LIMIT ?1"
        } else {
            "SELECT s.id, s.title, s.provider_id, s.model_id, s.updated_at, s.pinned,
                    COALESCE((SELECT m.content FROM messages m WHERE m.session_id = s.id AND m.role = 'assistant' ORDER BY m.id DESC LIMIT 1), '')
             FROM search_index idx
             JOIN sessions s ON s.id = idx.session_id
             WHERE search_index MATCH ?1
             ORDER BY s.pinned DESC, bm25(search_index) ASC, s.updated_at DESC LIMIT ?2"
        };
        let Ok(mut st) = c.prepare(sql) else {
            return vec![];
        };
        let mapper = |r: &rusqlite::Row<'_>| {
            let preview: String = r
                .get::<_, Option<String>>(6)?
                .unwrap_or_default()
                .chars()
                .take(160)
                .collect();
            Ok(SessionSummary {
                id: r.get(0)?,
                title: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                provider_id: r.get(2)?,
                model_id: r.get(3)?,
                updated_at: r.get(4)?,
                pinned: r.get::<_, i64>(5)? != 0,
                preview,
                app_name: String::new(),
                thumb_path: String::new(),
            })
        };
        if fts_tokens.is_empty() {
            st.query_map([limit as i64], mapper)
                .map(|rows| rows.flatten().collect())
                .unwrap_or_default()
        } else {
            let fts = fts_tokens.join(" AND ");
            st.query_map(params![fts, limit as i64], mapper)
                .map(|rows| rows.flatten().collect())
                .unwrap_or_default()
        }
    }

    pub fn set_pinned(&self, id: &str, pinned: bool) -> rusqlite::Result<()> {
        self.c().execute(
            "UPDATE sessions SET pinned = ? WHERE id = ?",
            params![pinned as i64, id],
        )?;
        Ok(())
    }

    /// Delete a session and its messages. Returns its screenshot paths so the caller can remove
    /// the files (the history store does this; see `history::HistoryStore::delete`).
    pub fn delete_session(&self, id: &str) -> rusqlite::Result<SessionImages> {
        let imgs = self.session_images(id).unwrap_or_default();
        let c = self.c();
        c.execute("DELETE FROM search_index WHERE session_id = ?", [id])?;
        c.execute("DELETE FROM sessions WHERE id = ?", [id])?;
        Ok(imgs)
    }

    // ---- screenshots and metadata --------------------------------------------------

    pub fn set_session_images(&self, id: &str, imgs: &SessionImages) -> rusqlite::Result<()> {
        self.c().execute(
            "UPDATE sessions SET full_image_path = ?, crop_image_path = ?, thumb_image_path = ? WHERE id = ?",
            params![imgs.full, imgs.crop, imgs.thumb, id],
        )?;
        Ok(())
    }

    pub fn session_images(&self, id: &str) -> Option<SessionImages> {
        self.c()
            .query_row(
                "SELECT COALESCE(full_image_path,''), COALESCE(annotated_image_path,''), COALESCE(crop_image_path,''), COALESCE(thumb_image_path,'') FROM sessions WHERE id = ?",
                [id],
                |r| {
                    let annotated: String = r.get(1)?;
                    let crop: String = r.get(2)?;
                    Ok(SessionImages {
                        full: r.get(0)?,
                        // The Linux daemon stores the ringed crop as `annotated_image_path`.
                        crop: if annotated.is_empty() { crop } else { annotated },
                        thumb: r.get(3)?,
                    })
                },
            )
            .optional()
            .ok()
            .flatten()
    }

    /// Every screenshot path referenced by any session (for the storage sweeper).
    pub fn all_image_paths(&self) -> Vec<String> {
        let c = self.c();
        let Ok(mut st) = c.prepare(
            "SELECT full_image_path, crop_image_path, annotated_image_path, thumb_image_path FROM sessions",
        ) else {
            return vec![];
        };
        st.query_map([], |r| {
            Ok([
                r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                r.get::<_, Option<String>>(3)?.unwrap_or_default(),
            ])
        })
        .map(|rows| rows.flatten().flatten().filter(|p| !p.is_empty()).collect())
        .unwrap_or_default()
    }

    /// Sessions with screenshots, oldest first, unpinned before pinned (storage cap order).
    pub fn sessions_with_images_oldest_first(&self) -> Vec<(String, SessionImages)> {
        let ids: Vec<String> = {
            let c = self.c();
            let Ok(mut st) = c.prepare(
                "SELECT id FROM sessions WHERE full_image_path <> '' OR crop_image_path <> '' OR thumb_image_path <> ''
                 ORDER BY pinned ASC, updated_at ASC",
            ) else {
                return vec![];
            };
            st.query_map([], |r| r.get(0))
                .map(|rows| rows.flatten().collect())
                .unwrap_or_default()
        };
        ids.into_iter()
            .filter_map(|id| self.session_images(&id).map(|i| (id, i)))
            .collect()
    }

    pub fn set_session_meta(
        &self,
        id: &str,
        app_name: &str,
        context: &serde_json::Value,
    ) -> rusqlite::Result<()> {
        self.c().execute(
            "UPDATE sessions SET app_name = ?, context_json = ? WHERE id = ?",
            params![app_name, context.to_string(), id],
        )?;
        Ok(())
    }

    /// Unpinned sessions last updated before `cutoff_ms` (retention).
    pub fn sessions_older_than(&self, cutoff_ms: i64) -> Vec<String> {
        let c = self.c();
        let Ok(mut st) = c.prepare("SELECT id FROM sessions WHERE pinned = 0 AND updated_at < ?")
        else {
            return vec![];
        };
        st.query_map([cutoff_ms], |r| r.get(0))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    /// Delete every session, message, and search row. Settings and providers are kept.
    pub fn delete_all_history(&self) -> rusqlite::Result<()> {
        let mut c = self.c();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM search_index", [])?;
        tx.execute("DELETE FROM messages", [])?;
        tx.execute("DELETE FROM sessions", [])?;
        tx.execute("DELETE FROM short_memories", [])?;
        tx.commit()?;
        // Reclaim the space so deleted text doesn't linger in free pages.
        c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM;")?;
        Ok(())
    }

    /// History list with filters (search, app, provider, date, pinned).
    pub fn history(&self, f: &HistoryFilter) -> Vec<SessionSummary> {
        let limit = if f.limit == 0 {
            100
        } else {
            f.limit.min(1_000)
        };
        let fts_tokens: Vec<String> = f
            .query
            .split_whitespace()
            .map(|t| t.replace(['"', '*'], ""))
            .filter(|t| !t.is_empty())
            .take(8)
            .map(|t| format!("\"{t}\"*"))
            .collect();
        let mut sql = String::from(
            "SELECT s.id, s.title, s.provider_id, s.model_id, s.updated_at, s.pinned,
                    COALESCE((SELECT m.content FROM messages m WHERE m.session_id = s.id AND m.role = 'assistant' ORDER BY m.id DESC LIMIT 1), ''),
                    COALESCE(s.app_name, ''), COALESCE(s.thumb_image_path, '')
             FROM sessions s",
        );
        let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if !fts_tokens.is_empty() {
            sql += " JOIN search_index idx ON idx.session_id = s.id AND search_index MATCH ?";
            args.push(Box::new(fts_tokens.join(" AND ")));
        }
        sql += " WHERE EXISTS (SELECT 1 FROM messages m WHERE m.session_id = s.id)";
        if let Some(app) = &f.app_name {
            sql += " AND s.app_name = ?";
            args.push(Box::new(app.clone()));
        }
        if let Some(p) = &f.provider_id {
            sql += " AND s.provider_id = ?";
            args.push(Box::new(p.clone()));
        }
        if let Some(since) = f.since_ms {
            sql += " AND s.updated_at >= ?";
            args.push(Box::new(since));
        }
        if f.pinned_only {
            sql += " AND s.pinned = 1";
        }
        sql += " ORDER BY s.pinned DESC, s.updated_at DESC LIMIT ?";
        args.push(Box::new(limit as i64));
        let c = self.c();
        let Ok(mut st) = c.prepare(&sql) else {
            return vec![];
        };
        let refs: Vec<&dyn rusqlite::ToSql> = args.iter().map(|a| a.as_ref()).collect();
        st.query_map(refs.as_slice(), |r| {
            Ok(SessionSummary {
                id: r.get(0)?,
                title: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                provider_id: r.get(2)?,
                model_id: r.get(3)?,
                updated_at: r.get(4)?,
                pinned: r.get::<_, i64>(5)? != 0,
                preview: r
                    .get::<_, Option<String>>(6)?
                    .unwrap_or_default()
                    .chars()
                    .take(160)
                    .collect(),
                app_name: r.get(7)?,
                thumb_path: r.get(8)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    /// Distinct app names in history, for the History filter menu.
    pub fn history_apps(&self) -> Vec<String> {
        let c = self.c();
        let Ok(mut st) = c.prepare(
            "SELECT DISTINCT app_name FROM sessions WHERE app_name <> '' ORDER BY app_name COLLATE NOCASE",
        ) else {
            return vec![];
        };
        st.query_map([], |r| r.get(0))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    // ---- document index (whole-book questions) ----------------------------------------

    pub fn is_doc_indexed(&self, path: &str, mtime_ns: i64) -> bool {
        self.c()
            .query_row(
                "SELECT 1 FROM doc_cache WHERE file_path = ? AND mtime_ns = ?",
                params![path, mtime_ns],
                |_| Ok(()),
            )
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    pub fn replace_doc_chunks(
        &self,
        path: &str,
        mtime_ns: i64,
        chunks: &[(String, String)],
    ) -> rusqlite::Result<()> {
        let mut c = self.c();
        let tx = c.transaction()?;
        tx.execute("DELETE FROM doc_chunks_fts WHERE file_path = ?", [path])?;
        for (label, content) in chunks {
            tx.execute(
                "INSERT INTO doc_chunks_fts(file_path, unit_label, content) VALUES(?,?,?)",
                params![path, label, content],
            )?;
        }
        tx.execute(
            "INSERT INTO doc_cache(file_path, mtime_ns, total_units, indexed_at) VALUES(?,?,?,?)
             ON CONFLICT(file_path) DO UPDATE SET mtime_ns=excluded.mtime_ns, total_units=excluded.total_units, indexed_at=excluded.indexed_at",
            params![path, mtime_ns, chunks.len() as i64, now_ms()],
        )?;
        tx.commit()
    }

    /// Top matching passages in the given files: (unit_label, content).
    pub fn search_doc_chunks(
        &self,
        query: &str,
        files: &[String],
        limit: usize,
    ) -> Vec<(String, String, String)> {
        let toks: Vec<String> = query
            .split_whitespace()
            .map(|t| t.replace(['"', '*'], ""))
            .filter(|t| t.chars().count() >= 2)
            .take(10)
            .map(|t| format!("\"{t}\"*"))
            .collect();
        if toks.is_empty() {
            return vec![];
        }
        let fts = toks.join(" OR ");
        let c = self.c();
        let mut sql = "SELECT file_path, unit_label, content FROM doc_chunks_fts WHERE doc_chunks_fts MATCH ?1".to_string();
        if !files.is_empty() {
            let ph: Vec<String> = (0..files.len()).map(|i| format!("?{}", i + 2)).collect();
            sql += &format!(" AND file_path IN ({})", ph.join(","));
        }
        sql += &format!(" ORDER BY bm25(doc_chunks_fts) ASC LIMIT {}", limit);
        let Ok(mut st) = c.prepare(&sql) else {
            return vec![];
        };
        let mut args: Vec<&dyn rusqlite::ToSql> = vec![&fts];
        for f in files {
            args.push(f);
        }
        st.query_map(args.as_slice(), |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_messages_kv_and_doc_search() {
        let d = tempfile::tempdir().unwrap();
        let db = Db::open(&d.path().join("h.db")).unwrap();
        db.set_kv("render_format", "html").unwrap();
        assert_eq!(db.get_kv("render_format", "auto"), "html");
        db.create_session(
            "s1",
            "opencode",
            "kiro/claude-haiku-5.5",
            &serde_json::json!({"mode":"quick"}),
            "Quick question",
        )
        .unwrap();
        let mid = db.add_message("s1", "assistant", "", "streaming").unwrap();
        db.finish_message(mid, "Osmosis is water diffusion", "done", 1200, "")
            .unwrap();
        let s = db.session("s1").unwrap();
        assert_eq!(s.messages[0].content, "Osmosis is water diffusion");
        assert_eq!(s.selection["mode"], "quick");
        assert_eq!(db.recent_sessions(10).len(), 1);
        assert_eq!(db.list_session_summaries("Osmosis", 10).len(), 1);
        db.set_pinned("s1", true).unwrap();
        assert!(db.list_session_summaries("", 10)[0].pinned);
        db.delete_session("s1").unwrap();
        assert!(db.list_session_summaries("", 10).is_empty());

        db.replace_doc_chunks(
            "/b.pdf",
            7,
            &[
                (
                    "Page 5".into(),
                    "Boscovich minimized absolute deviations".into(),
                ),
                ("Page 17".into(), "Gauss least squares".into()),
            ],
        )
        .unwrap();
        assert!(db.is_doc_indexed("/b.pdf", 7));
        let hits = db.search_doc_chunks("What did Boscovich minimize", &["/b.pdf".into()], 3);
        assert_eq!(hits[0].1, "Page 5");
    }

    /// A database exactly as the Linux daemon creates it (no new columns, user_version 0), with
    /// one saved session.
    fn linux_daemon_db(path: &Path) {
        let c = Connection::open(path).unwrap();
        c.execute_batch(SCHEMA).unwrap();
        c.execute(
            "INSERT INTO sessions(id, created_at, updated_at, provider_id, model_id, full_image_path, annotated_image_path, title)
             VALUES('old-1', 1, 2, 'claude', 'haiku', '/home/u/.local/share/aishot/f.png', '/home/u/.local/share/aishot/a.png', 'Old ask')",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO messages(session_id, role, content, status, created_at) VALUES('old-1','assistant','Mitochondria make ATP','done',3)",
            [],
        )
        .unwrap();
        c.execute(
            "INSERT INTO search_index(session_id, title, content) VALUES('old-1','Old ask','Mitochondria make ATP')",
            [],
        )
        .unwrap();
    }

    #[test]
    fn migrates_a_linux_daemon_database_without_losing_data() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history.db");
        linux_daemon_db(&p);
        let db = Db::open(&p).unwrap();
        assert_eq!(db.schema_version(), SCHEMA_VERSION);
        let s = db.session("old-1").unwrap();
        assert_eq!(s.title, "Old ask");
        assert_eq!(s.messages[0].content, "Mitochondria make ATP");
        let imgs = db.session_images("old-1").unwrap();
        assert!(
            imgs.crop.ends_with("a.png"),
            "annotated crop is used: {imgs:?}"
        );
        assert_eq!(db.list_session_summaries("mitochondria", 10).len(), 1);
        drop(db);
        // Opening again is a no-op, and the daemon's columns are untouched.
        let db = Db::open(&p).unwrap();
        assert_eq!(db.schema_version(), SCHEMA_VERSION);
        assert_eq!(db.session("old-1").unwrap().provider_id, "claude");
    }

    #[test]
    fn half_migrated_database_still_opens() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("history.db");
        linux_daemon_db(&p);
        // Simulate a crash after the first ALTER of migration 1.
        Connection::open(&p)
            .unwrap()
            .execute_batch("ALTER TABLE sessions ADD COLUMN app_name TEXT NOT NULL DEFAULT ''")
            .unwrap();
        let db = Db::open(&p).unwrap();
        assert_eq!(db.schema_version(), SCHEMA_VERSION);
    }

    #[test]
    fn history_filters_by_app_provider_date_and_pin() {
        let d = tempfile::tempdir().unwrap();
        let db = Db::open(&d.path().join("h.db")).unwrap();
        for (id, provider, app) in [
            ("a", "claude", "Word"),
            ("b", "codex", "Chrome"),
            ("c", "claude", "Chrome"),
        ] {
            db.create_session(id, provider, "m", &serde_json::json!({}), id)
                .unwrap();
            let m = db.add_message(id, "assistant", "", "streaming").unwrap();
            db.finish_message(m, &format!("answer {id} photosynthesis"), "done", 1, "")
                .unwrap();
            db.set_session_meta(id, app, &serde_json::json!({"sources":["selection"]}))
                .unwrap();
        }
        db.set_pinned("a", true).unwrap();
        let f = |app: Option<&str>, prov: Option<&str>| HistoryFilter {
            app_name: app.map(str::to_string),
            provider_id: prov.map(str::to_string),
            limit: 10,
            ..Default::default()
        };
        assert_eq!(db.history(&f(Some("Chrome"), None)).len(), 2);
        assert_eq!(db.history(&f(Some("Chrome"), Some("claude"))).len(), 1);
        assert_eq!(
            db.history(&HistoryFilter {
                pinned_only: true,
                limit: 10,
                ..Default::default()
            })
            .len(),
            1
        );
        assert_eq!(
            db.history(&HistoryFilter {
                since_ms: Some(now_ms() + 60_000),
                limit: 10,
                ..Default::default()
            })
            .len(),
            0
        );
        assert_eq!(
            db.history(&HistoryFilter {
                query: "photosynthesis".into(),
                limit: 10,
                ..Default::default()
            })
            .len(),
            3
        );
        assert_eq!(
            db.history_apps(),
            vec!["Chrome".to_string(), "Word".to_string()]
        );
        // A search term with FTS syntax characters must not error.
        let _ = db.history(&HistoryFilter {
            query: "\"a* OR".into(),
            limit: 10,
            ..Default::default()
        });
    }

    #[test]
    fn delete_all_history_keeps_settings_and_providers() {
        let d = tempfile::tempdir().unwrap();
        let db = Db::open(&d.path().join("h.db")).unwrap();
        db.set_kv("k", "v").unwrap();
        db.create_session("s", "p", "m", &serde_json::json!({}), "t")
            .unwrap();
        db.add_message("s", "user", "secret question", "done")
            .unwrap();
        db.delete_all_history().unwrap();
        assert!(db.session("s").is_none());
        assert!(db.list_session_summaries("secret", 10).is_empty());
        assert_eq!(db.get_kv("k", ""), "v");
    }

    #[test]
    fn opens_linux_daemon_database() {
        // The Linux daemon's DB has the same schema; opening it must not fail or alter data.
        let p = dirs::data_dir().unwrap().join("aishot/history.db");
        if p.is_file() {
            let copy = tempfile::tempdir().unwrap();
            let dst = copy.path().join("history.db");
            std::fs::copy(&p, &dst).unwrap();
            let db = Db::open(&dst).unwrap();
            let _ = db.recent_sessions(5);
            let _ = db.providers();
        }
    }
}
