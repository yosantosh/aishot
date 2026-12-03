//! Apple Mail (macOS): find the selected email and its conversation from Mail's own index,
//! `~/Library/Mail/V<n>/MailData/Envelope Index` (SQLite), and the message files (`.emlx`).
//!
//! The index holds subjects, senders, dates, mailboxes, and `conversation_id` per message, but
//! no body text (a sparse `summaries` table has some). Bodies are in `<ROWID>.emlx` files: a
//! byte-count line, the raw MIME message, then an Apple property list. So the lookup reads the
//! newest messages' bodies within a deadline and matches the selection against decoded text.
//!
//! Layout follows the public forensics references for V10 (macOS 10.15 to 26):
//! macforensics.app/en/artifacts/mail and kb.macfor.io/docs/communication/mail/envelope-index.
//! Reading `~/Library/Mail` needs Full Disk Access for AIShot on macOS; without it the files
//! can't be opened and this source is skipped.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags};

use crate::mail::{mime_text, MailHit, ThreadMessage, THREAD_MAX_MESSAGES, THREAD_MESSAGE_CHARS};

/// Newest messages whose bodies are read when looking for the selection.
const SCAN_MESSAGES: usize = 400;
/// Seconds between 1970-01-01 and 2001-01-01 (Apple's reference date).
const APPLE_EPOCH_OFFSET: i64 = 978_307_200;

/// `~/Library/Mail/V<n>` folders, newest version first.
pub fn mail_roots(home: &Path) -> Vec<PathBuf> {
    let base = home.join("Library/Mail");
    let Ok(entries) = std::fs::read_dir(&base) else {
        return Vec::new();
    };
    let mut roots: Vec<(u32, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            let v = name.strip_prefix('V')?.parse::<u32>().ok()?;
            let p = e.path();
            p.join("MailData/Envelope Index")
                .is_file()
                .then_some((v, p))
        })
        .collect();
    roots.sort_by_key(|(v, _)| std::cmp::Reverse(*v));
    roots.into_iter().map(|(_, p)| p).collect()
}

/// Index dates are Unix seconds on current macOS; some versions stored seconds since 2001.
/// A Unix date before 2008 can't be a real received date here, so treat it as Apple time.
fn unix_seconds(raw: i64) -> i64 {
    if raw > 0 && raw < 1_200_000_000 {
        raw + APPLE_EPOCH_OFFSET
    } else {
        raw
    }
}

fn format_date(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        (rem % 3600) / 60
    )
}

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

fn norm(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn char_prefix(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn percent_decode(s: &str) -> String {
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            if let (Some(h), Some(l)) = (
                b.get(i + 1).copied().and_then(hex),
                b.get(i + 2).copied().and_then(hex),
            ) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One decoded URL segment as a single folder name, or `None` if it could leave the folder it
/// is joined to (`..`, `.`, separators, an absolute path, NUL).
fn safe_segment(raw: &str) -> Option<String> {
    let s = percent_decode(raw);
    let bad = s.is_empty()
        || s == "."
        || s == ".."
        || s.contains(['/', '\\', '\0'])
        || (s.len() >= 2 && s.as_bytes()[1] == b':');
    (!bad).then_some(s)
}

/// `imap://<account-uuid>/INBOX/Projects` to `<root>/<account-uuid>/INBOX.mbox/Projects.mbox`.
/// The values come from Mail's database; every segment is checked so the result can never
/// point outside `root`.
pub fn mailbox_dir(root: &Path, url: &str) -> Option<PathBuf> {
    let rest = url.split_once("://")?.1;
    let mut parts = rest.split('/').filter(|p| !p.is_empty());
    let mut dir = root.join(safe_segment(parts.next()?)?);
    for p in parts {
        dir = dir.join(format!("{}.mbox", safe_segment(p)?));
    }
    dir.starts_with(root).then_some(dir)
}

/// Mail spreads files over `Data/<d3>/<d2>/<d1>/Messages/` using the reversed thousands digits
/// of the ROWID (ROWID 123456 in `Data/3/2/1/Messages`); small ROWIDs sit in `Data/Messages`.
pub fn emlx_subdir(rowid: i64) -> PathBuf {
    let mut p = PathBuf::from("Data");
    let thousands = rowid / 1000;
    if thousands > 0 {
        for c in thousands.to_string().chars().rev() {
            p.push(c.to_string());
        }
    }
    p.push("Messages");
    p
}

/// The `.emlx` (or `.partial.emlx`) file for a message. Mailboxes hold one store folder per
/// account sync (a UUID) above `Data`; both layouts are tried, then a bounded search.
fn find_emlx(mailbox: &Path, rowid: i64, t_end: Instant) -> Option<PathBuf> {
    let names = [format!("{rowid}.emlx"), format!("{rowid}.partial.emlx")];
    let sub = emlx_subdir(rowid);
    let mut bases = vec![mailbox.to_path_buf()];
    if let Ok(entries) = std::fs::read_dir(mailbox) {
        bases.extend(
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir() && p.join("Data").is_dir()),
        );
    }
    for base in &bases {
        for n in &names {
            let p = base.join(&sub).join(n);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    // Older or unusual layouts: search the mailbox, a few levels deep, within the deadline.
    fn search(dir: &Path, names: &[String], depth: usize, t_end: Instant) -> Option<PathBuf> {
        if depth > 7 || Instant::now() > t_end {
            return None;
        }
        for e in std::fs::read_dir(dir).ok()?.flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.extension().is_some_and(|x| x == "mbox") {
                    continue; // a child mailbox, not this one
                }
                if let Some(found) = search(&p, names, depth + 1, t_end) {
                    return Some(found);
                }
            } else if names
                .iter()
                .any(|n| p.file_name().is_some_and(|f| f == n.as_str()))
            {
                return Some(p);
            }
        }
        None
    }
    search(mailbox, &names, 0, t_end)
}

/// Body text of an `.emlx`: skip the byte-count line, keep that many bytes of MIME, decode.
pub fn emlx_text(raw: &[u8]) -> String {
    let (count_line, rest) = match raw.iter().position(|&b| b == b'\n') {
        Some(i) => (&raw[..i], &raw[i + 1..]),
        None => return String::new(),
    };
    let len = std::str::from_utf8(count_line)
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(rest.len())
        .min(rest.len());
    let msg = String::from_utf8_lossy(&rest[..len]);
    let (headers, body) = msg
        .split_once("\r\n\r\n")
        .or_else(|| msg.split_once("\n\n"))
        .unwrap_or((&msg, ""));
    mime_text(headers, body, 0)
}

#[derive(Debug, Clone)]
struct Row {
    rowid: i64,
    conversation: i64,
    date: i64,
    subject: String,
    sender: String,
    summary: String,
    mailbox_url: String,
}

const ROW_SQL: &str = "SELECT m.ROWID, m.conversation_id, \
     COALESCE(m.date_received, m.date_sent, 0), \
     COALESCE(m.subject_prefix, '') || COALESCE(s.subject, ''), \
     COALESCE(NULLIF(a.comment, '') || ' <' || a.address || '>', a.address, ''), \
     COALESCE(su.summary, ''), COALESCE(mb.url, '') \
     FROM messages m \
     LEFT JOIN subjects s ON s.ROWID = m.subject \
     LEFT JOIN addresses a ON a.ROWID = m.sender \
     LEFT JOIN summaries su ON su.ROWID = m.summary \
     LEFT JOIN mailboxes mb ON mb.ROWID = m.mailbox \
     WHERE m.deleted = 0";

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        rowid: r.get(0)?,
        conversation: r.get::<_, Option<i64>>(1)?.unwrap_or(0),
        date: unix_seconds(r.get::<_, Option<i64>>(2)?.unwrap_or(0)),
        subject: r.get(3)?,
        sender: r.get(4)?,
        summary: r.get(5)?,
        mailbox_url: r.get(6)?,
    })
}

fn open_index(root: &Path) -> Option<Connection> {
    let conn = Connection::open_with_flags(
        root.join("MailData/Envelope Index"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(200));
    Some(conn)
}

/// Thread messages read after the selected one is found may take this much longer.
const THREAD_GRACE: Duration = Duration::from_millis(300);

fn body_of(root: &Path, r: &Row, t_end: Instant) -> String {
    if let Some(p) = mailbox_dir(root, &r.mailbox_url).and_then(|mb| find_emlx(&mb, r.rowid, t_end))
    {
        if let Ok(raw) = std::fs::read(p) {
            let text = emlx_text(&raw);
            if !text.trim().is_empty() {
                return text;
            }
        }
    }
    r.summary.clone()
}

fn to_hit(conn: &Connection, root: &Path, hit: &Row, body: String) -> MailHit {
    let t_end = Instant::now() + THREAD_GRACE;
    let mut thread: Vec<Row> = Vec::new();
    if hit.conversation != 0 {
        if let Ok(mut st) = conn.prepare(&format!(
            "{ROW_SQL} AND m.conversation_id = ?1 ORDER BY 3 LIMIT 100"
        )) {
            if let Ok(rows) = st.query_map([hit.conversation], row) {
                thread = rows.flatten().collect();
            }
        }
    }
    let pos = thread.iter().position(|r| r.rowid == hit.rowid);
    let messages: Vec<ThreadMessage> = match pos {
        None => Vec::new(),
        Some(pos) => {
            // Nearest messages first, earlier ones preferred two to one.
            let mut keep: Vec<usize> = Vec::new();
            let (mut back, mut fwd) = (pos, pos + 1);
            while keep.len() < THREAD_MAX_MESSAGES && (back > 0 || fwd < thread.len()) {
                for _ in 0..2 {
                    if back > 0 && keep.len() < THREAD_MAX_MESSAGES {
                        back -= 1;
                        keep.push(back);
                    }
                }
                if fwd < thread.len() && keep.len() < THREAD_MAX_MESSAGES {
                    keep.push(fwd);
                    fwd += 1;
                }
            }
            keep.sort_unstable();
            keep.into_iter()
                .map(|i| {
                    let r = &thread[i];
                    let text = body_of(root, r, t_end);
                    let mut b = char_prefix(text.trim(), THREAD_MESSAGE_CHARS);
                    if text.trim().chars().count() > THREAD_MESSAGE_CHARS {
                        b.push_str(" …");
                    }
                    ThreadMessage {
                        date: format_date(r.date),
                        from: r.sender.clone(),
                        subject: r.subject.clone(),
                        body: b,
                        later: i > pos,
                    }
                })
                .collect()
        }
    };
    MailHit {
        subject: hit.subject.clone(),
        from: hit.sender.clone(),
        to: String::new(),
        date: format_date(hit.date),
        body,
        source: "Apple Mail".into(),
        thread: messages,
    }
}

/// Find the selection in the newest messages (summaries first, then message bodies) within
/// `deadline`.
pub fn find(selected: &str, home: &Path, deadline: Duration) -> Option<MailHit> {
    let probe = char_prefix(&norm(selected), 60);
    if probe.chars().count() < 3 {
        return None;
    }
    let t_end = Instant::now() + deadline;
    for root in mail_roots(home) {
        let Some(conn) = open_index(&root) else {
            continue;
        };
        let Ok(mut st) = conn.prepare(&format!(
            "{ROW_SQL} ORDER BY COALESCE(m.date_received, m.date_sent, 0) DESC LIMIT {SCAN_MESSAGES}"
        )) else {
            continue;
        };
        let recent: Vec<Row> = st
            .query_map([], row)
            .map(|r| r.flatten().collect())
            .unwrap_or_default();
        drop(st);
        if let Some(r) = recent
            .iter()
            .find(|r| norm(&r.summary).contains(&probe) || norm(&r.subject).contains(&probe))
        {
            let body = body_of(&root, r, Instant::now() + THREAD_GRACE);
            return Some(to_hit(&conn, &root, r, body));
        }
        for r in &recent {
            if Instant::now() > t_end {
                return None;
            }
            let body = body_of(&root, r, t_end);
            if norm(&body).contains(&probe) {
                return Some(to_hit(&conn, &root, r, body));
            }
        }
    }
    None
}

/// Look up the newest message with this subject (Mail's message windows are titled with it).
pub fn find_by_subject(subject: &str, home: &Path) -> Option<MailHit> {
    let want = norm(subject);
    if want.chars().count() < 4 {
        return None;
    }
    for root in mail_roots(home) {
        let Some(conn) = open_index(&root) else {
            continue;
        };
        let Ok(mut st) = conn.prepare(&format!(
            "{ROW_SQL} AND lower(s.subject) = ?1 ORDER BY 3 DESC LIMIT 1"
        )) else {
            continue;
        };
        let hit = st
            .query_map([&want], row)
            .ok()
            .and_then(|mut rows| rows.next())
            .and_then(Result::ok);
        drop(st);
        if let Some(r) = hit {
            let body = body_of(&root, &r, Instant::now() + THREAD_GRACE);
            return Some(to_hit(&conn, &root, &r, body));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Envelope Index tables and columns AIShot reads (V10 layout), plus `.emlx` files.
    fn fixture(home: &Path) {
        let root = home.join("Library/Mail/V10");
        std::fs::create_dir_all(root.join("MailData")).unwrap();
        let conn = Connection::open(root.join("MailData/Envelope Index")).unwrap();
        conn.execute_batch(
            "CREATE TABLE messages (ROWID INTEGER PRIMARY KEY, sender INTEGER, subject_prefix TEXT,
                 subject INTEGER, summary INTEGER, date_sent INTEGER, date_received INTEGER,
                 mailbox INTEGER, deleted INTEGER NOT NULL DEFAULT 0,
                 conversation_id INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE subjects (ROWID INTEGER PRIMARY KEY, subject TEXT);
             CREATE TABLE addresses (ROWID INTEGER PRIMARY KEY, address TEXT, comment TEXT);
             CREATE TABLE summaries (ROWID INTEGER PRIMARY KEY, summary TEXT);
             CREATE TABLE mailboxes (ROWID INTEGER PRIMARY KEY, url TEXT);
             INSERT INTO mailboxes VALUES (1, 'imap://ACC-1/INBOX');
             INSERT INTO subjects VALUES (1, 'Lab report'), (2, 'Lunch');
             INSERT INTO addresses VALUES (1, 'rao@example.edu', 'Dr. Rao'), (2, 'me@example.edu', '');
             INSERT INTO messages VALUES
                 (1001, 1, NULL, 1, NULL, 1795700000, 1795700000, 1, 0, 7),
                 (1002, 2, 'Re: ', 1, NULL, 1795703600, 1795703600, 1, 0, 7),
                 (1003, 1, NULL, 2, NULL, 1795710000, 1795710000, 1, 0, 9);",
        )
        .unwrap();
        let store = root.join("ACC-1/INBOX.mbox/STORE-UUID");
        for (rowid, body) in [
            (
                1001,
                "Please fix the Fourier transform derivation in section 2.",
            ),
            (1002, "Thanks, I=E2=80=99ll fix the derivation tonight."),
            (1003, "Pizza at noon?"),
        ] {
            let dir = store.join(emlx_subdir(rowid));
            std::fs::create_dir_all(&dir).unwrap();
            let mime = format!(
                "Subject: x\r\nContent-Type: text/plain; charset=utf-8\r\n\
                 Content-Transfer-Encoding: quoted-printable\r\n\r\n{body}\r\n"
            );
            let emlx = format!(
                "{}\n{mime}<?xml version=\"1.0\"?><plist></plist>",
                mime.len()
            );
            std::fs::write(dir.join(format!("{rowid}.emlx")), emlx).unwrap();
        }
    }

    #[test]
    fn finds_the_email_by_its_body_and_reads_the_conversation() {
        let d = tempfile::tempdir().unwrap();
        fixture(d.path());
        let hit = find(
            "Fourier transform derivation",
            d.path(),
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(hit.subject, "Lab report");
        assert_eq!(hit.from, "Dr. Rao <rao@example.edu>");
        assert_eq!(hit.source, "Apple Mail");
        assert!(hit.body.contains("section 2"));
        // The reply in the same conversation, decoded from quoted-printable; not the lunch mail.
        assert_eq!(hit.thread.len(), 1);
        assert!(hit.thread[0].later);
        assert!(hit.thread[0]
            .body
            .contains("I\u{2019}ll fix the derivation"));
        assert_eq!(hit.thread[0].subject, "Re: Lab report");
    }

    #[test]
    fn subject_lookup_and_missing_mail_folder() {
        let d = tempfile::tempdir().unwrap();
        fixture(d.path());
        assert_eq!(
            find_by_subject("Lunch", d.path()).unwrap().body,
            "Pizza at noon?"
        );
        let empty = tempfile::tempdir().unwrap();
        assert!(find("anything here", empty.path(), Duration::from_secs(1)).is_none());
    }

    #[test]
    fn layout_helpers() {
        assert_eq!(emlx_subdir(123_456), PathBuf::from("Data/3/2/1/Messages"));
        assert_eq!(emlx_subdir(42), PathBuf::from("Data/Messages"));
        assert_eq!(
            mailbox_dir(Path::new("/m"), "imap://ACC/INBOX/My%20Folder").unwrap(),
            PathBuf::from("/m/ACC/INBOX.mbox/My Folder.mbox")
        );
        // Segments that could escape the Mail folder are refused.
        assert!(mailbox_dir(Path::new("/m"), "imap://%2E%2E/INBOX").is_none());
        assert!(mailbox_dir(Path::new("/m"), "imap://ACC/..").is_none());
        assert!(mailbox_dir(Path::new("/m"), "imap://%2Fetc/passwd").is_none());
        assert!(mailbox_dir(Path::new("/m"), "imap://ACC/a%5Cb").is_none());
        // Malformed escapes and non-ASCII never panic.
        assert_eq!(percent_decode("%a\u{e9}x%"), "%a\u{e9}x%");
        // Apple reference-date seconds are converted; Unix seconds are kept.
        assert_eq!(unix_seconds(816_000_000), 816_000_000 + APPLE_EPOCH_OFFSET);
        assert_eq!(unix_seconds(1_795_700_000), 1_795_700_000);
        // The byte count covers "ab\n\ncd" (6 bytes); the plist after it is ignored.
        assert_eq!(emlx_text(b"6\nab\n\ncd<plist/>"), "cd");
    }
}
