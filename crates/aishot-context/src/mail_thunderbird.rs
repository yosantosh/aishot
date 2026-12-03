//! Thunderbird / Betterbird: find the selected email and its whole thread in Thunderbird's own
//! search index, `global-messages-db.sqlite` ("gloda").
//!
//! Why the index and not the mbox files: message bodies in mbox are MIME-encoded
//! (quoted-printable, base64), so a selection never matches the raw bytes, and big folders are
//! tens of MB. Gloda already holds decoded plain-text bodies, authors, subjects, dates, and a
//! conversation id per message, so a lookup takes a few ms (measured 7 ms on 771 messages).
//!
//! The index is opened read-only (`mode=ro`) with a short busy timeout, so a running
//! Thunderbird is never blocked. The full-text table uses Thunderbird's own `mozporter`
//! tokenizer, which plain SQLite doesn't have, so matching uses the `_content` table directly.

use std::path::{Path, PathBuf};
use std::time::Duration;

use once_cell::sync::Lazy;
use regex::Regex;
use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::mail::{MailHit, ThreadMessage, THREAD_MAX_MESSAGES, THREAD_MESSAGE_CHARS};

const INDEX_FILE: &str = "global-messages-db.sqlite";

/// Ticket and case numbers in subjects (`[Case 900000000000001]`, `Ticket #48213`,
/// `[JIRA-1234]`) tie together messages that mail clients split into separate conversations.
/// A bare number is not a key: order numbers, dates, and phone numbers would join unrelated
/// mail. A number counts only next to a case/ticket word or a `#`.
static THREAD_KEY_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)\b(?:case|ticket|incident|request|issue|req|inc|sr)\s*(?:id|no\.?|number)?\s*[:#]?\s*(\d{4,})\b|#(\d{4,})\b|\[([A-Za-z]+-\d+)\]",
    )
    .unwrap()
});

/// Subject and case-number matches only count within this distance of the selected message,
/// so a generic subject ("Your invoice") doesn't pull in mail from other years.
const THREAD_WINDOW_MICROS: i64 = 120 * 86_400 * 1_000_000;

/// Only the newest messages are searched for the selection, which bounds the lookup on big
/// indexes (the scan is a full read of each candidate body).
const SEARCH_RECENT: usize = 20_000;
static REPLY_PREFIX_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)^\s*(?:(?:re|fw|fwd|aw|sv|wg)\s*(?:\[\d+\])?\s*:\s*)+").unwrap());
static WS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+").unwrap());

/// Gloda databases of every Thunderbird / Betterbird profile, newest first.
pub fn index_paths(profile_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for root in profile_roots {
        let Ok(profiles) = std::fs::read_dir(root) else {
            continue;
        };
        for p in profiles.flatten() {
            let db = p.path().join(INDEX_FILE);
            if let Ok(meta) = db.metadata() {
                if meta.is_file() && meta.len() > 0 {
                    found.push((meta.modified().unwrap_or(std::time::UNIX_EPOCH), db));
                }
            }
        }
    }
    found.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
    found.into_iter().map(|(_, p)| p).collect()
}

fn open_read_only(path: &Path) -> Option<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(200));
    Some(conn)
}

/// Whitespace-collapsed, lower-case text for matching.
fn norm(s: &str) -> String {
    WS_RE.replace_all(s.trim(), " ").to_lowercase()
}

fn char_prefix(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// Subject without `Re:` / `Fwd:` prefixes, for grouping replies with the original.
pub fn base_subject(subject: &str) -> String {
    norm(&REPLY_PREFIX_RE.replace(subject, ""))
}

/// Case and ticket numbers in a subject (the number or key itself, without the label).
pub fn thread_keys(subject: &str) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for c in THREAD_KEY_RE.captures_iter(subject) {
        let Some(m) = c.get(1).or_else(|| c.get(2)).or_else(|| c.get(3)) else {
            continue;
        };
        let k = m.as_str().to_string();
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys
}

/// Gloda dates are microseconds since the Unix epoch.
fn format_date(micros: i64) -> String {
    let secs = micros / 1_000_000;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        (rem % 3600) / 60
    )
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian (Howard Hinnant's method).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (era * 400 + yoe + i64::from(m <= 2), m, d)
}

#[derive(Debug, Clone)]
struct Row {
    id: i64,
    conversation: i64,
    date: i64,
    subject: String,
    author: String,
    recipients: String,
    body: String,
}

const ROW_SQL: &str = "SELECT m.id, m.conversationID, m.date, \
     COALESCE(t.c1subject, ''), COALESCE(t.c3author, ''), COALESCE(t.c4recipients, ''), \
     COALESCE(t.c0body, '') \
     FROM messagesText_content t JOIN messages m ON m.id = t.docid \
     WHERE m.deleted = 0";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        id: r.get(0)?,
        conversation: r.get::<_, Option<i64>>(1)?.unwrap_or(-1),
        date: r.get::<_, Option<i64>>(2)?.unwrap_or(0),
        subject: r.get(3)?,
        author: clean_address(&r.get::<_, String>(4)?),
        recipients: clean_address(&r.get::<_, String>(5)?),
        body: r.get(6)?,
    })
}

/// Gloda stores author and recipient lists with a JavaScript `undefined` where a display
/// name is missing ("AWS <no-reply@amazon.com> undefined"); drop those words.
fn clean_address(s: &str) -> String {
    s.split_whitespace()
        .filter(|w| *w != "undefined")
        .collect::<Vec<_>>()
        .join(" ")
}

/// Lower case with every whitespace character removed. Selections and stored bodies disagree
/// on whitespace: Thunderbird's window joins paragraphs with nothing between them
/// ("Hi Alex,Welcome to ..."), while the index keeps the line break, and wrapped lines may
/// gain or lose spaces. Comparing without whitespace matches all of these.
pub fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// SQL expression: column with spaces, tabs, CR, LF, and no-break spaces removed and ASCII
/// lower-cased, the same as `squash` (SQLite's `lower` folds ASCII only, so `squash` does too).
fn squashed_sql(col: &str) -> String {
    format!(
        "lower(replace(replace(replace(replace(replace({col}, ' ', ''), char(9), ''), char(10), ''), char(13), ''), char(160), ''))"
    )
}

/// The newest indexed message whose body or subject contains the selection.
fn find_selected(conn: &Connection, selected: &str) -> Option<Row> {
    // Long selections may wrap or differ in punctuation at the end; the first 60 non-space
    // characters are specific enough.
    let probe: String = squash(selected).chars().take(60).collect();
    if probe.chars().count() < 3 {
        return None;
    }
    let sql = format!(
        "{ROW_SQL} AND m.id IN (SELECT id FROM messages ORDER BY date DESC LIMIT {SEARCH_RECENT}) \
         AND (instr({}, ?1) > 0 OR instr({}, ?1) > 0) ORDER BY m.date DESC LIMIT 1",
        squashed_sql("t.c0body"),
        squashed_sql("t.c1subject"),
    );
    conn.query_row(&sql, [&probe], row)
        .optional()
        .ok()
        .flatten()
}

/// Every message of the selected one's thread: same conversation, or the same base subject,
/// or a shared case/ticket number. Oldest first, duplicates (same author, date, and body)
/// removed.
fn thread_rows(conn: &Connection, selected: &Row) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut push_all = |sql: &str, param: &dyn rusqlite::ToSql| {
        if let Ok(mut st) = conn.prepare(sql) {
            if let Ok(found) = st.query_map([param], row) {
                for r in found.flatten() {
                    if !rows.iter().any(|x| x.id == r.id) {
                        rows.push(r);
                    }
                }
            }
        }
    };
    push_all(
        &format!("{ROW_SQL} AND m.conversationID = ?1 LIMIT 200"),
        &selected.conversation,
    );
    // Subject-based matches stay near the selected message in time (see THREAD_WINDOW_MICROS).
    let (from, to) = (
        selected.date - THREAD_WINDOW_MICROS,
        selected.date + THREAD_WINDOW_MICROS,
    );
    let near = |sql: &str, param: &str| -> Vec<Row> {
        let Ok(mut st) = conn.prepare(sql) else {
            return Vec::new();
        };
        st.query_map(rusqlite::params![param, from, to], row)
            .map(|found| found.flatten().collect())
            .unwrap_or_default()
    };
    for key in thread_keys(&selected.subject) {
        let found = near(
            &format!(
                "{ROW_SQL} AND m.date BETWEEN ?2 AND ?3 AND instr(t.c1subject, ?1) > 0 LIMIT 200"
            ),
            &key,
        );
        for r in found {
            // The number must still be a case/ticket key in this subject, not a stray match.
            if thread_keys(&r.subject).contains(&key) && !rows.iter().any(|x| x.id == r.id) {
                rows.push(r);
            }
        }
    }
    let base = base_subject(&selected.subject);
    if base.chars().count() >= 8 {
        // Same subject once Re:/Fwd: are stripped; compared in Rust because SQLite can't
        // strip the prefixes.
        let found = near(
            &format!(
                "{ROW_SQL} AND m.date BETWEEN ?2 AND ?3 AND instr(lower(t.c1subject), ?1) > 0 LIMIT 200"
            ),
            &base,
        );
        for r in found {
            if base_subject(&r.subject) == base && !rows.iter().any(|x| x.id == r.id) {
                rows.push(r);
            }
        }
    }
    rows.sort_by_key(|r| r.date);
    // Duplicates: the same message stored twice (same author, date, body), and repeated
    // automated notices whose body is identical to an earlier one ("New correspondence added"
    // three times). The selected message itself always stays.
    let key = |r: &Row| (r.author.clone(), norm(&r.body));
    let mut seen = vec![key(selected)];
    let mut unique: Vec<Row> = Vec::new();
    for r in rows {
        if r.id == selected.id {
            unique.push(r);
            continue;
        }
        let k = key(&r);
        if !seen.contains(&k) {
            seen.push(k);
            unique.push(r);
        }
    }
    unique
}

/// Keep up to `THREAD_MAX_MESSAGES` around the selected message, nearest first, earlier
/// messages preferred two to one (the reply usually depends on what came before).
fn pick_thread(rows: &[Row], selected_id: i64) -> Vec<ThreadMessage> {
    let Some(pos) = rows.iter().position(|r| r.id == selected_id) else {
        return Vec::new();
    };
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
        .map(|i| {
            let r = &rows[i];
            let body = r.body.trim();
            let mut text = char_prefix(body, THREAD_MESSAGE_CHARS);
            if body.chars().count() > THREAD_MESSAGE_CHARS {
                text.push_str(" …");
            }
            ThreadMessage {
                date: format_date(r.date),
                from: r.author.clone(),
                subject: r.subject.clone(),
                body: text,
                later: i > pos,
            }
        })
        .collect()
}

/// Look the selection up in each profile's index. `None` if no index holds it.
pub fn find(selected: &str, indexes: &[PathBuf]) -> Option<MailHit> {
    for path in indexes {
        let Some(conn) = open_read_only(path) else {
            continue;
        };
        let Some(hit) = find_selected(&conn, selected) else {
            continue;
        };
        let thread = pick_thread(&thread_rows(&conn, &hit), hit.id);
        // Never log mail content (subjects, senders, bodies), even at debug level.
        tracing::debug!(thread = thread.len(), "mail: found in Thunderbird index");
        return Some(MailHit {
            subject: hit.subject,
            from: hit.author,
            to: hit.recipients,
            date: format_date(hit.date),
            body: hit.body,
            source: "Thunderbird".into(),
            thread,
        });
    }
    None
}

/// Look up by the window title's subject (Quick Ask over an open message window).
pub fn find_by_subject(subject: &str, indexes: &[PathBuf]) -> Option<MailHit> {
    let base = base_subject(subject);
    if base.chars().count() < 4 {
        return None;
    }
    for path in indexes {
        let Some(conn) = open_read_only(path) else {
            continue;
        };
        let sql = format!(
            "{ROW_SQL} AND instr(lower(t.c1subject), ?1) > 0 ORDER BY m.date DESC LIMIT 20"
        );
        let Ok(mut st) = conn.prepare(&sql) else {
            continue;
        };
        let rows: Vec<Row> = st
            .query_map([&base], row)
            .map(|r| r.flatten().collect())
            .unwrap_or_default();
        let Some(hit) = rows.into_iter().find(|r| base_subject(&r.subject) == base) else {
            continue;
        };
        let thread = pick_thread(&thread_rows(&conn, &hit), hit.id);
        return Some(MailHit {
            subject: hit.subject,
            from: hit.author,
            to: hit.recipients,
            date: format_date(hit.date),
            body: hit.body,
            source: "Thunderbird".into(),
            thread,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal gloda schema with the tables and columns AIShot reads.
    fn fixture(dir: &Path) -> PathBuf {
        let db = dir.join(INDEX_FILE);
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE messages (id INTEGER PRIMARY KEY, folderID INTEGER, messageKey INTEGER,
                 conversationID INTEGER, date INTEGER, headerMessageID TEXT, deleted INTEGER,
                 jsonAttributes TEXT, notability INTEGER);
             CREATE TABLE messagesText_content (docid INTEGER PRIMARY KEY, c0body TEXT,
                 c1subject TEXT, c2attachmentNames TEXT, c3author TEXT, c4recipients TEXT);",
        )
        .unwrap();
        // Invented data. date in microseconds: 2026-11-16 11:20 UTC = 1794828000 s
        let msgs: [(i64, i64, i64, &str, &str, &str); 6] = [
            (1, 10, 1_794_828_000, "Example Cloud: You have opened a new support case: 900000000000001",
             "Example Cloud <support@example.com>", "We have opened case 900000000000001 to address your issue."),
            (2, 11, 1_794_828_060, "[Case 900000000000001] New correspondence added",
             "Example Cloud <support@example.com> undefined", "A new correspondence was added to case 900000000000001\n\nTo view this correspondence, visit the Support Center."),
            (3, 12, 1_795_700_000, "[CASE 900000000000001] Billing plan",
             "Example Cloud <support@example.com>", "Hello Alex, please confirm the subscription was intentional."),
            (4, 12, 1_795_702_000, "RE: [CASE 900000000000001] Billing plan",
             "Alex <alex@example.org>", "Hi Priya, yes it was intentional."),
            (5, 12, 1_795_702_000, "RE: [CASE 900000000000001] Billing plan",
             "Alex <alex@example.org>", "Hi Priya, yes it was intentional."),
            (6, 20, 1_795_800_000, "Lunch", "Friend <friend@example.net>", "Pizza at noon?"),
        ];
        for (id, conv, secs, subject, author, body) in msgs {
            conn.execute(
                "INSERT INTO messages (id, conversationID, date, deleted) VALUES (?1, ?2, ?3, 0)",
                rusqlite::params![id, conv, secs * 1_000_000],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO messagesText_content (docid, c0body, c1subject, c3author, c4recipients)
                 VALUES (?1, ?2, ?3, ?4, 'alex@example.org')",
                rusqlite::params![id, body, subject, author],
            )
            .unwrap();
        }
        db
    }

    #[test]
    fn finds_the_selected_email_and_its_whole_case_thread() {
        let d = tempfile::tempdir().unwrap();
        let db = fixture(d.path());
        // The selection spans a line break in the stored body.
        let hit = find(
            "A new correspondence was added to case 900000000000001 To view this",
            &[db],
        )
        .unwrap();
        assert_eq!(
            hit.subject,
            "[Case 900000000000001] New correspondence added"
        );
        assert_eq!(hit.date, "2026-11-16 11:21 UTC");
        // Different conversations, tied together by the case number; the duplicate reply is
        // dropped; the unrelated "Lunch" email is not included; "undefined" is cleaned.
        assert!(!hit.from.contains("undefined"));
        let subjects: Vec<_> = hit.thread.iter().map(|m| m.subject.as_str()).collect();
        assert_eq!(subjects.len(), 3, "{subjects:?}");
        assert!(subjects[0].contains("opened a new support case"));
        assert!(!hit.thread[0].later);
        assert!(hit.thread[2].later && hit.thread[2].body.contains("intentional"));
        assert!(!subjects.iter().any(|s| s.contains("Lunch")));
    }

    #[test]
    fn selection_with_paragraphs_joined_still_matches() {
        // Thunderbird's window reports the selection with no space between paragraphs, while
        // the index keeps the line break.
        let d = tempfile::tempdir().unwrap();
        let db = fixture(d.path());
        let hit = find(
            "case 900000000000001To view this correspondence, visit",
            &[db],
        )
        .unwrap();
        assert_eq!(
            hit.subject,
            "[Case 900000000000001] New correspondence added"
        );
        assert_eq!(squash("Hi Alex,\r\n\u{a0}Welcome  to"), "hialex,welcometo");
    }

    #[test]
    fn subject_matches_far_away_in_time_are_not_the_thread() {
        let d = tempfile::tempdir().unwrap();
        let db = fixture(d.path());
        let conn = Connection::open(&db).unwrap();
        // Same case number, three years later: a different case that reuses the number.
        conn.execute(
            "INSERT INTO messages (id, conversationID, date, deleted) VALUES (7, 30, ?1, 0)",
            [1_890_000_000i64 * 1_000_000],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messagesText_content (docid, c0body, c1subject, c3author) VALUES
             (7, 'Unrelated later case.', '[Case 900000000000001] Reopened', 'Example Cloud')",
            [],
        )
        .unwrap();
        drop(conn);
        let hit = find("We have opened case 900000000000001", &[db]).unwrap();
        assert!(!hit.thread.iter().any(|m| m.subject.contains("Reopened")));
    }

    #[test]
    fn unrelated_selection_finds_nothing() {
        let d = tempfile::tempdir().unwrap();
        let db = fixture(d.path());
        assert!(find("quarterly revenue forecast", &[db]).is_none());
    }

    #[test]
    fn subject_lookup_strips_reply_prefixes() {
        let d = tempfile::tempdir().unwrap();
        let db = fixture(d.path());
        let hit = find_by_subject("Re: [CASE 900000000000001] Billing plan", &[db]).unwrap();
        assert!(hit.subject.contains("Billing plan"));
    }

    #[test]
    fn subject_helpers() {
        assert_eq!(base_subject("RE: Fwd: Re[2]: Budget"), "budget");
        assert_eq!(
            thread_keys("[Case 900000000000001] x Ticket #48213 [JIRA-12]"),
            ["900000000000001", "48213", "JIRA-12"]
        );
        assert!(thread_keys("Meeting at 10").is_empty());
        // Bare numbers are not thread keys: order numbers, dates, phone numbers.
        assert!(thread_keys("Your order 4061234567 has shipped").is_empty());
        assert!(thread_keys("Invoice 20261116").is_empty());
        assert_eq!(thread_keys("Re: Request ID: 778899 approved"), ["778899"]);
        assert_eq!(format_date(0), "1970-01-01 00:00 UTC");
    }
}
