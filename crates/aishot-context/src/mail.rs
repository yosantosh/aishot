//! Read-only email context extraction for Mailspring, Thunderbird/Betterbird, and Maildir stores.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use aishot_core::prompt::SourceContext;
use once_cell::sync::Lazy;
use regex::Regex;
use rusqlite::{Connection, OpenFlags};

use aishot_platform::windows::WindowInfo;

pub const MAX_BODY_CHARS: usize = 24_000;
pub const SIDE_CHARS: usize = 6_000;
pub const MBOX_TAIL_BYTES: u64 = 24 * 1024 * 1024;

static SCRIPT_STYLE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?is)<(?:script|style|head)\b.*?</(?:script|style|head)>").unwrap());
static BREAK_TAG_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)<br\s*/?>|</(?:p|div|tr|li|h[1-6]|blockquote)>").unwrap());
static TAG_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?s)<[^>]+>").unwrap());
static SPACES_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[ \t\u{00a0}]+").unwrap());
static LINE_TRIM_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[ \t]*\n[ \t]*").unwrap());
static BLANK_LINES_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\n{3,}").unwrap());
static WS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+").unwrap());
static WORD_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[\w']{3,}").unwrap());
static PHRASE_WORD_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[\w']+").unwrap());
static PREFIX_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)^\s*(?:Mailspring|Thunderbird|Betterbird|Geary|Evolution)\s*[·\-—:]\s*")
        .unwrap()
});
static SUFFIX_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\s*[-—]\s*(?:Mozilla Thunderbird|Thunderbird|Betterbird|Geary|Evolution)\s*$")
        .unwrap()
});

#[derive(Debug, Clone, Default)]
pub struct MailHit {
    pub subject: String,
    pub from: String,
    pub to: String,
    pub date: String,
    pub body: String,
    pub source: String,
}

pub fn mail_app_for(win: Option<&WindowInfo>) -> &'static str {
    let Some(w) = win else {
        return "";
    };
    let hay = format!("{} {} {}", w.app, w.exe_path, w.title).to_lowercase();
    if hay.contains("mailspring") {
        "mailspring"
    } else if hay.contains("thunderbird") || hay.contains("betterbird") {
        "thunderbird"
    } else if hay.contains("outlook") {
        "outlook"
    } else if hay.contains("evolution") {
        "evolution"
    } else if hay.contains("geary") {
        "geary"
    } else {
        ""
    }
}

pub fn html_to_text(raw: &str) -> String {
    let s = SCRIPT_STYLE_RE.replace_all(raw, " ");
    let s = BREAK_TAG_RE.replace_all(&s, "\n");
    let s = TAG_RE.replace_all(&s, " ");
    let s = s
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    let s = SPACES_RE.replace_all(&s, " ");
    let s = LINE_TRIM_RE.replace_all(&s, "\n");
    BLANK_LINES_RE.replace_all(&s, "\n\n").trim().to_string()
}

fn norm(text: &str) -> String {
    let s = text
        .replace(['\u{2019}', '\u{2018}'], "'")
        .replace(['\u{201c}', '\u{201d}'], "\"");
    WS_RE.replace_all(&s, " ").trim().to_lowercase()
}

fn char_prefix(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

pub fn window_around(body: &str, selected: &str) -> String {
    let chars: Vec<char> = body.chars().collect();
    if chars.len() <= MAX_BODY_CHARS {
        return body.to_string();
    }
    let norm_sel = norm(selected);
    let probe = char_prefix(&norm_sel, 80);
    let norm_body = norm(body);
    let idx = if probe.is_empty() {
        None
    } else {
        norm_body.find(probe)
    };
    let Some(byte_pos) = idx else {
        return format!("{} …", chars[..MAX_BODY_CHARS].iter().collect::<String>());
    };
    let approx_char_idx = norm_body[..byte_pos].chars().count().min(chars.len());
    let sel_chars = selected.chars().count();
    let start = approx_char_idx.saturating_sub(SIDE_CHARS);
    let end = (approx_char_idx + sel_chars + SIDE_CHARS).min(chars.len());
    let mid: String = chars[start..end].iter().collect();
    format!(
        "{}{}{}",
        if start > 0 { "… " } else { "" },
        mid,
        if end < chars.len() { " …" } else { "" }
    )
}

fn fts_query(selected: &str) -> String {
    WORD_RE
        .find_iter(selected)
        .take(12)
        .map(|m| format!("\"{}\"", m.as_str().replace('"', "")))
        .collect::<Vec<_>>()
        .join(" ")
}

fn fts_phrase(selected: &str) -> String {
    let words: Vec<String> = PHRASE_WORD_RE
        .find_iter(selected)
        .take(16)
        .map(|m| m.as_str().replace('"', ""))
        .collect();
    if words.len() >= 2 {
        format!("\"{}\"", words.join(" "))
    } else {
        String::new()
    }
}

#[derive(Debug, Clone)]
pub struct MailContextFinder {
    home: PathBuf,
    app_data: Option<PathBuf>,
}

impl Default for MailContextFinder {
    fn default() -> Self {
        Self::new(
            dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")),
            dirs::config_dir(),
        )
    }
}

impl MailContextFinder {
    pub fn new(home: PathBuf, app_data: Option<PathBuf>) -> Self {
        Self { home, app_data }
    }

    pub fn mailspring_dbs(&self) -> Vec<PathBuf> {
        let mut cands = vec![
            self.home.join("snap/mailspring/common/edgehill.db"),
            self.home.join(".config/Mailspring/edgehill.db"),
            self.home
                .join(".var/app/com.getmailspring.Mailspring/config/Mailspring/edgehill.db"),
            self.home
                .join("Library/Application Support/Mailspring/edgehill.db"),
        ];
        if let Some(cfg) = &self.app_data {
            cands.push(cfg.join("Mailspring/edgehill.db"));
        }
        cands.into_iter().filter(|p| p.is_file()).collect()
    }

    pub fn thunderbird_mboxes(&self) -> Vec<PathBuf> {
        let mut roots = vec![
            self.home.join(".thunderbird"),
            self.home.join("snap/thunderbird/common/.thunderbird"),
            self.home
                .join(".var/app/org.mozilla.Thunderbird/.thunderbird"),
            self.home
                .join(".var/app/net.thunderbird.Thunderbird/.thunderbird"),
            self.home.join("Library/Thunderbird/Profiles"),
        ];
        if let Some(cfg) = &self.app_data {
            roots.push(cfg.join("Thunderbird/Profiles"));
            roots.push(cfg.join("Betterbird/Profiles"));
        }
        let mut boxes: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
        for root in roots {
            if !root.is_dir() {
                continue;
            }
            for mail_dir in ["Mail", "ImapMail"] {
                collect_mboxes_in(&root, mail_dir, &mut boxes);
            }
        }
        boxes.sort_by_key(|a| std::cmp::Reverse(a.0));
        boxes.into_iter().take(40).map(|(_, p)| p).collect()
    }

    pub fn find(&self, selected: &str, app: &str, deadline: Duration) -> Option<MailHit> {
        let sel = selected.trim();
        if sel.chars().count() < 3 {
            return None;
        }
        let t_end = Instant::now() + deadline;
        let order = if app == "thunderbird" {
            ["thunderbird", "mailspring"]
        } else {
            ["mailspring", "thunderbird"]
        };
        for store in order {
            if Instant::now() > t_end {
                break;
            }
            let mut hit = match store {
                "mailspring" => self.find_mailspring(sel),
                _ => self.find_mbox(sel, t_end),
            };
            if let Some(ref mut h) = hit {
                h.body = window_around(&h.body, sel);
                return hit;
            }
        }
        None
    }

    pub fn find_by_subject(&self, window_title: &str) -> Option<MailHit> {
        let s1 = PREFIX_RE.replace(window_title, "");
        let subject = SUFFIX_RE.replace(&s1, "").trim().to_string();
        if subject.chars().count() < 4
            || matches!(
                subject.to_lowercase().as_str(),
                "inbox" | "mailspring" | "all mail" | "sent" | "drafts"
            )
        {
            return None;
        }
        let like_pat = format!("{}%", char_prefix(&subject, 120).replace('%', ""));
        for db_path in self.mailspring_dbs() {
            let Ok(conn) = Connection::open_with_flags(
                db_path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            ) else {
                continue;
            };
            let _ = conn.busy_timeout(Duration::from_millis(200));
            let row = conn.query_row(
                "SELECT m.subject, m.date, json_extract(m.data, '$.from[0].email'),
                        json_extract(m.data, '$.from[0].name'), json_extract(m.data, '$.to[0].email'), b.value
                 FROM Message m JOIN MessageBody b ON b.id = m.id
                 WHERE m.subject = ?1 OR m.subject LIKE ?2 ORDER BY m.date DESC LIMIT 1",
                rusqlite::params![subject, like_pat],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                        r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                        r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    ))
                },
            );
            if let Ok((subj, date, from_email, from_name, to_email, body_html)) = row {
                return Some(MailHit {
                    subject: subj,
                    from: format!("{from_name} <{from_email}>").trim().to_string(),
                    to: to_email,
                    date: date.to_string(),
                    body: window_around(&html_to_text(&body_html), ""),
                    source: "Mailspring".into(),
                });
            }
        }
        None
    }

    fn find_mailspring(&self, sel: &str) -> Option<MailHit> {
        let query = fts_query(sel);
        if query.is_empty() {
            return None;
        }
        let target = norm(sel);
        let t80 = char_prefix(&target, 80);
        for db_path in self.mailspring_dbs() {
            let Ok(conn) = Connection::open_with_flags(
                db_path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            ) else {
                continue;
            };
            let _ = conn.busy_timeout(Duration::from_millis(200));
            let mut thread_ids: Vec<String> = Vec::new();
            for q in [fts_phrase(sel), query.clone()] {
                if q.is_empty() {
                    continue;
                }
                if let Ok(mut st) = conn.prepare(
                    "SELECT s.content_id FROM ThreadSearch s JOIN Thread t ON t.id = s.content_id
                     WHERE ThreadSearch MATCH ?1 ORDER BY t.lastMessageTimestamp DESC LIMIT 40",
                ) {
                    thread_ids = st
                        .query_map([q], |r| r.get(0))
                        .map(|rows| rows.flatten().collect())
                        .unwrap_or_default();
                    if !thread_ids.is_empty() {
                        break;
                    }
                }
            }
            for tid in thread_ids {
                let Ok(mut st) = conn.prepare(
                    "SELECT m.subject, m.date, json_extract(m.data, '$.from[0].email'),
                            json_extract(m.data, '$.from[0].name'), json_extract(m.data, '$.to[0].email'), b.value
                     FROM Message m JOIN MessageBody b ON b.id = m.id
                     WHERE m.threadId = ?1 ORDER BY m.date DESC LIMIT 10",
                ) else {
                    continue;
                };
                let rows = st
                    .query_map([tid], |r| {
                        Ok((
                            r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                            r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                            r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                            r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                            r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                            r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                        ))
                    })
                    .map(|r| r.flatten().collect::<Vec<_>>())
                    .unwrap_or_default();
                for (subject, date, from_email, from_name, to_email, body_html) in rows {
                    let body = html_to_text(&body_html);
                    if !t80.is_empty()
                        && (norm(&body).contains(t80) || norm(&subject).contains(&target))
                    {
                        return Some(MailHit {
                            subject,
                            from: format!("{from_name} <{from_email}>").trim().to_string(),
                            to: to_email,
                            date: date.to_string(),
                            body,
                            source: "Mailspring".into(),
                        });
                    }
                }
            }
        }
        None
    }

    fn find_mbox(&self, sel: &str, t_end: Instant) -> Option<MailHit> {
        let probe = norm(sel);
        let p40 = char_prefix(&probe, 40);
        let raw_pat = regex::escape(char_prefix(sel.trim(), 40)).replace("\\ ", r"\s+");
        let Ok(raw_re) = Regex::new(&format!("(?i){raw_pat}")) else {
            return None;
        };
        for box_path in self.thunderbird_mboxes() {
            if Instant::now() > t_end {
                return None;
            }
            let Ok(mut fh) = File::open(&box_path) else {
                continue;
            };
            let size = fh.metadata().map(|m| m.len()).unwrap_or(0);
            let start = size.saturating_sub(MBOX_TAIL_BYTES);
            if fh.seek(SeekFrom::Start(start)).is_err() {
                continue;
            }
            let mut buf = Vec::new();
            if fh.read_to_end(&mut buf).is_err() {
                continue;
            }
            let text = String::from_utf8_lossy(&buf);
            let Some(m) = raw_re.find(&text) else {
                continue;
            };
            let msg_start = text[..m.start()]
                .rfind("\nFrom ")
                .map(|i| i + 1)
                .unwrap_or(0);
            let msg_end = text[m.end()..]
                .find("\nFrom ")
                .map(|i| m.end() + i)
                .unwrap_or(text.len());
            let chunk = &text[msg_start..msg_end];
            let chunk = chunk
                .strip_prefix("From ")
                .and_then(|rest| rest.split_once('\n').map(|(_, after)| after))
                .unwrap_or(chunk);
            let hit = parse_rfc2822_message(chunk);
            if norm(&hit.body).contains(p40)
                || norm(&hit.subject).contains(p40)
                || !hit.body.is_empty()
            {
                return Some(hit);
            }
        }
        None
    }
}

fn collect_mboxes_in(root: &Path, mail_dir: &str, out: &mut Vec<(std::time::SystemTime, PathBuf)>) {
    let Ok(profiles) = std::fs::read_dir(root) else {
        return;
    };
    for prof in profiles.flatten() {
        let base = prof.path().join(mail_dir);
        if base.is_dir() {
            walk_mbox_dir(&base, 0, out);
        }
    }
}

fn walk_mbox_dir(dir: &Path, depth: usize, out: &mut Vec<(std::time::SystemTime, PathBuf)>) {
    if depth > 5 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk_mbox_dir(&p, depth + 1, out);
        } else if p.is_file() && p.extension().is_none() {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !name.starts_with('.') {
                if let Ok(meta) = p.metadata() {
                    if meta.len() > 0 {
                        let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                        out.push((mtime, p));
                    }
                }
            }
        }
    }
}

fn parse_rfc2822_message(raw: &str) -> MailHit {
    let (hdrs, body_raw) = raw
        .split_once("\r\n\r\n")
        .or_else(|| raw.split_once("\n\n"))
        .unwrap_or((raw, ""));
    let mut subject = String::new();
    let mut from = String::new();
    let mut to = String::new();
    let mut date = String::new();
    for line in hdrs.lines() {
        let low = line.to_ascii_lowercase();
        if let Some(v) = low.strip_prefix("subject:").map(|_| &line[8..]) {
            subject = v.trim().chars().take(300).collect();
        } else if let Some(v) = low.strip_prefix("from:").map(|_| &line[5..]) {
            from = v.trim().chars().take(300).collect();
        } else if let Some(v) = low.strip_prefix("to:").map(|_| &line[3..]) {
            to = v.trim().chars().take(300).collect();
        } else if let Some(v) = low.strip_prefix("date:").map(|_| &line[5..]) {
            date = v.trim().chars().take(300).collect();
        }
    }
    let body =
        if body_raw.contains("<html") || body_raw.contains("<div") || body_raw.contains("<p>") {
            html_to_text(body_raw)
        } else {
            body_raw.trim().to_string()
        };
    MailHit {
        subject,
        from,
        to,
        date,
        body,
        source: "Thunderbird".into(),
    }
}

pub fn build_mail_context(hit: &MailHit, win: Option<&WindowInfo>) -> SourceContext {
    let mut head = vec![
        format!("Subject: {}", hit.subject),
        format!("From: {}", hit.from),
    ];
    if !hit.to.is_empty() {
        head.push(format!("To: {}", hit.to));
    }
    if !hit.date.is_empty() {
        head.push(format!("Date: {}", hit.date));
    }
    let app = win
        .map(|w| w.app.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| hit.source.clone());
    SourceContext {
        file_name: String::new(),
        location: format!(
            "email \"{}\" ({})",
            char_prefix(&hit.subject, 80),
            hit.source
        ),
        app,
        window_title: win.map(|w| w.title.clone()).unwrap_or_default(),
        url: String::new(),
        scope_desc: "the full email the selection is from".into(),
        text: format!("{}\n\n{}", head.join("\n"), hit.body),
        has_window_image: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_html_cleanly() {
        let s =
            html_to_text("<style>p{color:red}</style><p>Hello&nbsp;<b>World</b></p><br>Next line");
        assert_eq!(s, "Hello World\n\nNext line");
    }

    #[test]
    fn finds_thunderbird_mbox_message() {
        let d = tempfile::tempdir().unwrap();
        let mbox_dir = d.path().join(".thunderbird/abc.default/ImapMail/imap.test");
        std::fs::create_dir_all(&mbox_dir).unwrap();
        let mbox = mbox_dir.join("INBOX");
        std::fs::write(
            &mbox,
            "From sender@example.com Mon Jan 1 00:00:00 2026\nSubject: Quantum Exam\nFrom: Prof <prof@edu>\n\nRemember to derive Schrodinger equation.\n\nFrom other@example.com Tue Jan 2 00:00:00 2026\nSubject: Lunch\n\nPizza at noon.\n",
        )
        .unwrap();
        let finder = MailContextFinder::new(d.path().to_path_buf(), None);
        let hit = finder
            .find(
                "derive Schrodinger equation",
                "thunderbird",
                Duration::from_secs(1),
            )
            .unwrap();
        assert_eq!(hit.subject, "Quantum Exam");
        assert_eq!(hit.source, "Thunderbird");
        let ctx = build_mail_context(&hit, None);
        assert!(ctx.text.contains("Prof <prof@edu>"));
    }

    #[test]
    fn finds_mailspring_sqlite_message() {
        let d = tempfile::tempdir().unwrap();
        let cfg = d.path().join("Mailspring");
        std::fs::create_dir_all(&cfg).unwrap();
        let db = cfg.join("edgehill.db");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE Thread(id TEXT PRIMARY KEY, lastMessageTimestamp INTEGER);
             CREATE TABLE Message(id TEXT PRIMARY KEY, threadId TEXT, subject TEXT, date INTEGER, data TEXT);
             CREATE TABLE MessageBody(id TEXT PRIMARY KEY, value TEXT);
             CREATE VIRTUAL TABLE ThreadSearch USING fts5(content_id UNINDEXED, body);
             INSERT INTO Thread VALUES('t1', 1700000000);
             INSERT INTO Message VALUES('m1', 't1', 'Lab Report Feedback', 1700000000, '{\"from\":[{\"name\":\"Dr. Rao\",\"email\":\"rao@uni.edu\"}],\"to\":[{\"email\":\"student@uni.edu\"}]}');
             INSERT INTO MessageBody VALUES('m1', '<p>Your Fourier transform derivation looks great.</p>');
             INSERT INTO ThreadSearch VALUES('t1', 'Fourier transform derivation feedback');",
        )
        .unwrap();
        drop(conn);

        let finder = MailContextFinder::new(d.path().to_path_buf(), Some(d.path().to_path_buf()));
        let hit = finder
            .find(
                "Fourier transform derivation",
                "mailspring",
                Duration::from_secs(1),
            )
            .unwrap();
        assert_eq!(hit.subject, "Lab Report Feedback");
        assert!(hit.from.contains("Dr. Rao"));
        let by_subj = finder
            .find_by_subject("Mailspring · Lab Report Feedback")
            .unwrap();
        assert_eq!(by_subj.subject, "Lab Report Feedback");
    }
}
