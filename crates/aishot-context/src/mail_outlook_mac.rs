//! Outlook for Mac (classic profile cache): find the selected email and its conversation in
//! `~/Library/Group Containers/UBF8T346G9.Office/Outlook/Outlook 15 Profiles/<profile>/Data/
//! Outlook.sqlite`.
//!
//! The `Mail` table holds sender, recipients, subject, times, a body preview
//! (`Message_Preview`), and `Conversation_ConversationID`. Full bodies are in proprietary
//! `.olk15Message` files, so this reader matches the selection against previews and subjects
//! and returns the conversation. Column names follow the working queries of the open-source
//! `pyolk` reader (github.com/hshore29/pyolk). Times are Unix seconds.
//!
//! New Outlook for Mac keeps less on disk; when the index has no match, the caller falls back
//! to the reading pane via the accessibility reader. Reading the Group Container needs
//! AIShot to have Full Disk Access.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};

use crate::mail::{MailHit, ThreadMessage, THREAD_MAX_MESSAGES, THREAD_MESSAGE_CHARS};

const PROFILES: &str = "Library/Group Containers/UBF8T346G9.Office/Outlook/Outlook 15 Profiles";

/// `Outlook.sqlite` of every profile, newest first.
pub fn databases(home: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(home.join(PROFILES)) else {
        return Vec::new();
    };
    let mut dbs: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .map(|e| e.path().join("Data/Outlook.sqlite"))
        .filter_map(|p| {
            let t = p.metadata().ok()?.modified().ok()?;
            Some((t, p))
        })
        .collect();
    dbs.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
    dbs.into_iter().map(|(_, p)| p).collect()
}

/// Collapsed whitespace, ASCII lower case: the same folding as SQLite's `lower()`, so the
/// probe matches the `lower(...)` columns it is compared with in SQL.
fn norm(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn char_prefix(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn format_date(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = era * 400 + yoe + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        (rem % 3600) / 60
    )
}

#[derive(Debug, Clone)]
struct Row {
    id: i64,
    conversation: i64,
    date: i64,
    subject: String,
    sender: String,
    to: String,
    preview: String,
}

const ROW_SQL: &str = "SELECT Record_RecordID, COALESCE(Conversation_ConversationID, 0), \
     CAST(COALESCE(Message_TimeReceived, Message_TimeSent, 0) AS INTEGER), \
     COALESCE(Message_NormalizedSubject, Message_ThreadTopic, ''), \
     COALESCE(Message_SenderList, ''), COALESCE(Message_DisplayTo, ''), \
     COALESCE(Message_Preview, '') \
     FROM Mail WHERE COALESCE(Message_MarkedForDelete, 0) = 0";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get(0)?,
        conversation: r.get(1)?,
        date: r.get(2)?,
        subject: r.get(3)?,
        sender: r.get(4)?,
        to: r.get(5)?,
        preview: r.get(6)?,
    })
}

fn open(path: &Path) -> Option<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(200));
    Some(conn)
}

fn hit_with_thread(conn: &Connection, hit: Row) -> MailHit {
    let mut rows: Vec<Row> = Vec::new();
    if hit.conversation != 0 {
        if let Ok(mut st) = conn.prepare(&format!(
            "{ROW_SQL} AND Conversation_ConversationID = ?1 ORDER BY 3 LIMIT 100"
        )) {
            if let Ok(found) = st.query_map([hit.conversation], row) {
                rows = found.flatten().collect();
            }
        }
    }
    let pos = rows.iter().position(|r| r.id == hit.id);
    let thread = pos
        .map(|pos| {
            let mut keep: Vec<usize> = Vec::new();
            let (mut back, mut fwd) = (pos, pos + 1);
            while keep.len() < THREAD_MAX_MESSAGES && (back > 0 || fwd < rows.len()) {
                for _ in 0..2 {
                    if back > 0 && keep.len() < THREAD_MAX_MESSAGES {
                        back -= 1;
                        keep.push(back);
                    }
                }
                if fwd < rows.len() && keep.len() < THREAD_MAX_MESSAGES {
                    keep.push(fwd);
                    fwd += 1;
                }
            }
            keep.sort_unstable();
            keep.into_iter()
                .map(|i| ThreadMessage {
                    date: format_date(rows[i].date),
                    from: rows[i].sender.clone(),
                    subject: rows[i].subject.clone(),
                    body: char_prefix(rows[i].preview.trim(), THREAD_MESSAGE_CHARS),
                    later: i > pos,
                })
                .collect()
        })
        .unwrap_or_default();
    MailHit {
        subject: hit.subject,
        from: hit.sender,
        to: hit.to,
        date: format_date(hit.date),
        body: hit.preview,
        source: "Outlook".into(),
        thread,
    }
}

/// The newest message whose preview or subject contains the selection.
pub fn find(selected: &str, home: &Path) -> Option<MailHit> {
    let probe = char_prefix(&norm(selected), 60);
    if probe.chars().count() < 3 {
        return None;
    }
    for db in databases(home) {
        let Some(conn) = open(&db) else {
            continue;
        };
        let sql = format!(
            "{ROW_SQL} AND (instr(lower(Message_Preview), ?1) > 0 \
             OR instr(lower(Message_NormalizedSubject), ?1) > 0) ORDER BY 3 DESC LIMIT 1"
        );
        let hit = conn
            .prepare(&sql)
            .ok()
            .and_then(|mut st| st.query_map([&probe], row).ok()?.flatten().next());
        if let Some(hit) = hit {
            return Some(hit_with_thread(&conn, hit));
        }
    }
    None
}

/// The newest message with this subject (Outlook's window title is the subject).
pub fn find_by_subject(subject: &str, home: &Path) -> Option<MailHit> {
    let want = norm(subject);
    if want.chars().count() < 4 {
        return None;
    }
    for db in databases(home) {
        let Some(conn) = open(&db) else {
            continue;
        };
        let sql =
            format!("{ROW_SQL} AND lower(Message_NormalizedSubject) = ?1 ORDER BY 3 DESC LIMIT 1");
        let hit = conn
            .prepare(&sql)
            .ok()
            .and_then(|mut st| st.query_map([&want], row).ok()?.flatten().next());
        if let Some(hit) = hit {
            return Some(hit_with_thread(&conn, hit));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(home: &Path) {
        let data = home.join(PROFILES).join("Main Profile/Data");
        std::fs::create_dir_all(&data).unwrap();
        let conn = Connection::open(data.join("Outlook.sqlite")).unwrap();
        conn.execute_batch(
            "CREATE TABLE Mail (Record_RecordID INTEGER PRIMARY KEY, PathToDataFile TEXT,
                 Conversation_ConversationID INTEGER, Message_TimeReceived INTEGER,
                 Message_TimeSent INTEGER, Message_NormalizedSubject TEXT, Message_ThreadTopic TEXT,
                 Message_SenderList TEXT, Message_DisplayTo TEXT, Message_Preview TEXT,
                 Message_MarkedForDelete INTEGER);
             INSERT INTO Mail VALUES
               (1, 'a', 50, 1795700000, NULL, 'Budget Q3', NULL, 'Asha <asha@example.com>', 'Alex',
                'Can you review the travel line before Friday?', 0),
               (2, 'b', 50, 1795703600, NULL, 'Budget Q3', NULL, 'Alex <alex@example.com>', 'Asha',
                'Reviewed, travel is within limits.', 0),
               (3, 'c', 60, 1795710000, NULL, 'Offsite', NULL, 'HR <hr@example.com>', 'All',
                'Offsite moved to Monday.', 0),
               (4, 'd', 50, 1795709000, NULL, 'Budget Q3', NULL, 'Asha <asha@example.com>', 'Alex',
                'Deleted draft', 1);",
        )
        .unwrap();
    }

    #[test]
    fn finds_the_message_and_its_conversation() {
        let d = tempfile::tempdir().unwrap();
        fixture(d.path());
        let hit = find("review the travel line", d.path()).unwrap();
        assert_eq!(hit.subject, "Budget Q3");
        assert_eq!(hit.from, "Asha <asha@example.com>");
        assert_eq!(hit.source, "Outlook");
        // The reply is included; the deleted message and the other conversation are not.
        assert_eq!(hit.thread.len(), 1);
        assert!(hit.thread[0].later && hit.thread[0].body.contains("within limits"));
    }

    #[test]
    fn subject_lookup_and_no_profile() {
        let d = tempfile::tempdir().unwrap();
        fixture(d.path());
        assert_eq!(
            find_by_subject("offsite", d.path()).unwrap().body,
            "Offsite moved to Monday."
        );
        assert!(find("anything", tempfile::tempdir().unwrap().path()).is_none());
    }
}
