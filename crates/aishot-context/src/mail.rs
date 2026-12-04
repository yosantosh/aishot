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
    /// Other messages of the same thread, oldest first, excluding this one.
    pub thread: Vec<ThreadMessage>,
}

/// One earlier or later message in the selected email's thread.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadMessage {
    pub date: String,
    pub from: String,
    pub subject: String,
    pub body: String,
    /// Sent after the selected message.
    pub later: bool,
}

/// Thread messages kept, nearest to the selected message first (earlier ones preferred).
pub const THREAD_MAX_MESSAGES: usize = 8;
/// Characters kept per thread message; the selected message keeps its full window.
pub const THREAD_MESSAGE_CHARS: usize = 1_500;

/// The mail store to search for a window: `thunderbird`, `apple_mail`, `outlook`,
/// `mailspring`, `window` (a mail app or webmail read from the window), or `""` (not mail).
pub fn mail_app_for(win: Option<&WindowInfo>) -> &'static str {
    let Some(w) = win else {
        return "";
    };
    use crate::mail_apps::{desktop_app, webmail, MailSource};
    let app = desktop_app(&w.app, &w.exe_path).or_else(|| {
        crate::web_store::is_browser_window(Some(w))
            .then(|| webmail(&w.title))
            .flatten()
    });
    match app.map(|a| a.source) {
        Some(MailSource::Thunderbird) => "thunderbird",
        Some(MailSource::AppleMail) => "apple_mail",
        Some(MailSource::Outlook) => "outlook",
        Some(MailSource::Mailspring) => "mailspring",
        Some(MailSource::Window) => "window",
        None => "",
    }
}

/// Display name of the mail app or webmail in a window ("eM Client", "Gmail"), if any.
pub fn mail_app_name(win: Option<&WindowInfo>) -> Option<&'static str> {
    let w = win?;
    crate::mail_apps::desktop_app(&w.app, &w.exe_path)
        .or_else(|| {
            crate::web_store::is_browser_window(Some(w))
                .then(|| crate::mail_apps::webmail(&w.title))
                .flatten()
        })
        .map(|a| a.name)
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

    /// Thunderbird / Betterbird profile folders on Linux, macOS, and Windows.
    pub fn thunderbird_profile_roots(&self) -> Vec<PathBuf> {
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
        roots
    }

    pub fn thunderbird_mboxes(&self) -> Vec<PathBuf> {
        let mut boxes: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
        for root in self.thunderbird_profile_roots() {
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
        let order: &[&str] = match app {
            "thunderbird" => &["thunderbird", "mailspring"],
            "apple_mail" => &["apple_mail"],
            "outlook" => &["outlook_mac"],
            _ => &["mailspring", "thunderbird"],
        };
        for &store in order {
            if Instant::now() > t_end {
                break;
            }
            let mut hit = match store {
                "mailspring" => self.find_mailspring(sel),
                "apple_mail" => crate::mail_apple::find(
                    sel,
                    &self.home,
                    t_end.saturating_duration_since(Instant::now()),
                ),
                "outlook_mac" => crate::mail_outlook_mac::find(sel, &self.home),
                // Thunderbird's own index first (decoded bodies, whole thread, a few ms);
                // the raw mbox scan only if the index doesn't have the message yet.
                _ => crate::mail_thunderbird::find(
                    sel,
                    &crate::mail_thunderbird::index_paths(&self.thunderbird_profile_roots()),
                )
                .or_else(|| self.find_mbox(sel, t_end)),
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
        if let Some(hit) = crate::mail_thunderbird::find_by_subject(
            &subject,
            &crate::mail_thunderbird::index_paths(&self.thunderbird_profile_roots()),
        )
        .or_else(|| crate::mail_apple::find_by_subject(&subject, &self.home))
        .or_else(|| crate::mail_outlook_mac::find_by_subject(&subject, &self.home))
        {
            return Some(hit);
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
                    thread: Vec::new(),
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
                            thread: Vec::new(),
                        });
                    }
                }
            }
        }
        None
    }

    /// Fallback when Thunderbird's index doesn't have the message (indexing off, or a very new
    /// message): scan the newest part of each mbox, decode every message (quoted-printable,
    /// base64, HTML), and match the selection against the decoded text, newest message first.
    fn find_mbox(&self, sel: &str, t_end: Instant) -> Option<MailHit> {
        let probe = norm(sel);
        let p40 = char_prefix(&probe, 40).to_string();
        if p40.chars().count() < 3 {
            return None;
        }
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
            if let Some(hit) = find_in_mbox_text(&text, &p40, t_end) {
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

/// Messages of an mbox chunk, newest (last) first, decoded and matched against `probe`
/// (normalized, lower case). Stops at the deadline.
fn find_in_mbox_text(text: &str, probe: &str, t_end: Instant) -> Option<MailHit> {
    let mut starts: Vec<usize> = text.match_indices("\nFrom ").map(|(i, _)| i + 1).collect();
    if text.starts_with("From ") {
        starts.insert(0, 0);
    }
    for (n, &s) in starts.iter().enumerate().rev() {
        if n % 64 == 0 && Instant::now() > t_end {
            return None;
        }
        let end = starts.get(n + 1).map(|e| e - 1).unwrap_or(text.len());
        let chunk = &text[s..end];
        let chunk = chunk
            .split_once('\n')
            .map(|(_, after)| after)
            .unwrap_or(chunk);
        let hit = parse_rfc2822_message(chunk);
        if norm(&hit.body).contains(probe) || norm(&hit.subject).contains(probe) {
            return Some(hit);
        }
    }
    None
}

fn split_headers(raw: &str) -> (&str, &str) {
    raw.split_once("\r\n\r\n")
        .or_else(|| raw.split_once("\n\n"))
        .unwrap_or((raw, ""))
}

/// Header value by name, with folded continuation lines joined.
fn header(headers: &str, name: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in headers.lines() {
        if inside && (line.starts_with(' ') || line.starts_with('\t')) {
            out.push(' ');
            out.push_str(line.trim());
            continue;
        }
        inside = false;
        if let Some((key, value)) = line.split_once(':') {
            if key.trim().eq_ignore_ascii_case(name) {
                out = value.trim().to_string();
                inside = true;
            }
        }
    }
    out
}

/// A parameter of a header value, e.g. `boundary` of a `Content-Type`.
fn header_param(value: &str, param: &str) -> Option<String> {
    let low = value.to_ascii_lowercase();
    let key = format!("{}=", param.to_ascii_lowercase());
    let start = low.find(&key)? + key.len();
    let rest = &value[start..];
    let v = if let Some(stripped) = rest.strip_prefix('"') {
        stripped.split('"').next().unwrap_or("")
    } else {
        rest.split([';', ' ', '\r', '\n']).next().unwrap_or("")
    };
    (!v.is_empty()).then(|| v.to_string())
}

fn decode_quoted_printable(s: &str) -> Vec<u8> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'=' {
            // Soft line break.
            if bytes.get(i + 1) == Some(&b'\r') && bytes.get(i + 2) == Some(&b'\n') {
                i += 3;
                continue;
            }
            if bytes.get(i + 1) == Some(&b'\n') {
                i += 2;
                continue;
            }
            let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
            if let (Some(h), Some(l)) = (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            ) {
                out.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn decode_base64(s: &str) -> Vec<u8> {
    use base64::Engine as _;
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    base64::engine::general_purpose::STANDARD
        .decode(clean.trim_end_matches('='))
        .or_else(|_| {
            base64::engine::general_purpose::STANDARD_NO_PAD.decode(clean.trim_end_matches('='))
        })
        .unwrap_or_default()
}

/// Decode one MIME part body by its `Content-Transfer-Encoding`. Non-UTF-8 charsets fall back
/// to lossy UTF-8, which keeps ASCII text readable.
fn decode_part(headers: &str, body: &str) -> String {
    let encoding = header(headers, "Content-Transfer-Encoding").to_ascii_lowercase();
    let bytes = match encoding.as_str() {
        "quoted-printable" => decode_quoted_printable(body),
        "base64" => decode_base64(body),
        _ => body.as_bytes().to_vec(),
    };
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The readable text of a MIME message: the first `text/plain` part, else the first
/// `text/html` part as text, searching nested multiparts.
pub fn mime_text(headers: &str, body: &str, depth: usize) -> String {
    let ctype = header(headers, "Content-Type");
    let low = ctype.to_ascii_lowercase();
    if low.starts_with("multipart/") && depth < 6 {
        let Some(boundary) = header_param(&ctype, "boundary") else {
            return body.trim().to_string();
        };
        let delim = format!("--{boundary}");
        let parts: Vec<(&str, &str)> = body
            .split(&delim)
            .skip(1)
            .filter(|p| !p.starts_with("--"))
            .map(|p| split_headers(p.trim_start_matches(['\r', '\n'])))
            .collect();
        let pick = |want: &str| {
            parts.iter().find(|(h, _)| {
                header(h, "Content-Type")
                    .to_ascii_lowercase()
                    .starts_with(want)
                    && !header(h, "Content-Disposition")
                        .to_ascii_lowercase()
                        .starts_with("attachment")
            })
        };
        if let Some((h, b)) = pick("text/plain") {
            return decode_part(h, b).trim().to_string();
        }
        for (h, b) in &parts {
            if header(h, "Content-Type")
                .to_ascii_lowercase()
                .starts_with("multipart/")
            {
                let text = mime_text(h, b, depth + 1);
                if !text.is_empty() {
                    return text;
                }
            }
        }
        if let Some((h, b)) = pick("text/html") {
            return html_to_text(&decode_part(h, b));
        }
        return String::new();
    }
    let text = decode_part(headers, body);
    if low.starts_with("text/html")
        || text.contains("<html")
        || text.contains("<div")
        || text.contains("<p>")
    {
        html_to_text(&text)
    } else {
        text.trim().to_string()
    }
}

fn parse_rfc2822_message(raw: &str) -> MailHit {
    let (hdrs, body_raw) = split_headers(raw);
    let cut = |s: String| s.chars().take(300).collect::<String>();
    MailHit {
        subject: cut(header(hdrs, "Subject")),
        from: cut(header(hdrs, "From")),
        to: cut(header(hdrs, "To")),
        date: cut(header(hdrs, "Date")),
        body: mime_text(hdrs, body_raw, 0),
        source: "Thunderbird".into(),
        thread: Vec::new(),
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
        scope_desc: if hit.thread.is_empty() {
            "the full email the selection is from".into()
        } else {
            "the email the selection is from, plus the other messages of its thread".into()
        },
        text: format!(
            "{}\n\n{}{}",
            head.join("\n"),
            hit.body,
            thread_text(&hit.thread)
        ),
        has_window_image: false,
        session: String::new(),
        intent_hint: String::new(),
    }
}

/// The thread as plain text: earlier messages, then later ones, each with date and sender.
fn thread_text(thread: &[ThreadMessage]) -> String {
    if thread.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    for (label, later) in [
        ("Earlier messages in this thread (oldest first)", false),
        ("Later messages in this thread", true),
    ] {
        let msgs: Vec<&ThreadMessage> = thread.iter().filter(|m| m.later == later).collect();
        if msgs.is_empty() {
            continue;
        }
        out.push_str(&format!("\n\n--- {label} ---"));
        for m in msgs {
            out.push_str(&format!(
                "\n\n[{}] {}\nSubject: {}\n{}",
                m.date, m.from, m.subject, m.body
            ));
        }
    }
    out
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
