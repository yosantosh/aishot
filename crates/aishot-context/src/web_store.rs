//! In-memory store of page text pushed by the AIShot browser extension (browser/content.js).

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use aishot_core::doc_context::{CHARS_PER_TOKEN, FULL_DOC_TOKENS};
use aishot_core::prompt::SourceContext;
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};

use aishot_platform::windows::WindowInfo;

pub const MAX_AGE: Duration = Duration::from_secs(90);
pub const MAX_ITEMS: usize = 12;
pub const MAX_CONTEXT_CHARS: usize = FULL_DOC_TOKENS * CHARS_PER_TOKEN;
/// Chrome extension IDs allowed to talk to the native host. The ID is derived from the public
/// `key` in `browser/manifest.json`. Firefox passes its add-on ID instead.
pub const ALLOWED_EXTENSION_ORIGINS: &[&str] = &[CHROME_EXTENSION_ORIGIN, FIREFOX_ADDON_ID];
/// Chromium-based browsers (Chrome, Edge, Brave, Chromium, Vivaldi, Opera).
pub const CHROME_EXTENSION_ORIGIN: &str = "chrome-extension://efhhnehfdnoljoagkeeepfndilllkgkl/";
/// `browser_specific_settings.gecko.id` in `browser/manifest.json`.
pub const FIREFOX_ADDON_ID: &str = "aishot@local";
/// Native messaging host name the extension connects to.
pub const NATIVE_HOST_NAME: &str = "io.github.aishot.webcontext";

/// Chrome and Edge pass the caller origin as the first argument; Firefox passes the manifest
/// path and the add-on ID. Accept the host only when one of them is ours.
pub fn caller_is_allowed<S: AsRef<str>>(args: &[S]) -> bool {
    args.iter()
        .any(|a| ALLOWED_EXTENSION_ORIGINS.contains(&a.as_ref().trim()))
}

/// Remove the query string and fragment, which often carry tokens or personal ids.
pub fn strip_url_secrets(url: &str) -> String {
    let end = url.find(['?', '#']).unwrap_or(url.len());
    url[..end].to_string()
}

const BROWSER_HINTS: &[&str] = &[
    "chrome", "chromium", "brave", "edge", "msedge", "vivaldi", "opera", "firefox",
];

static WS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+").unwrap());
static SCHEME_WWW_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"^https?://(?:www\.)?").unwrap());

fn norm(text: &str) -> String {
    WS_RE.replace_all(text, " ").trim().to_lowercase()
}

fn char_prefix(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

/// The browser window (title already normalized) shows this tab. Browsers title the window
/// "<tab title> - <browser>", so the window title must start with the whole tab title and
/// continue only with " - " / " — " (a stored "Google Docs" tab must not match the window
/// "Budget - Google Docs - Chrome"). Very short tab titles never match.
fn tab_title_matches(window_title: &str, tab_title: &str) -> bool {
    let tab = norm(tab_title);
    if tab.chars().count() < 4 {
        return false;
    }
    match window_title.strip_prefix(tab.as_str()) {
        Some("") => true,
        Some(rest) => {
            rest.starts_with(" - ")
                || rest.starts_with(" — ")
                || rest.starts_with(" – ")
                // Stored titles are cut at 200-300 chars; a cut one continues anywhere.
                || tab.chars().count() >= 190
        }
        None => false,
    }
}

/// Match on the process name only. Substrings of titles or paths misfire ("edge" is inside
/// "knowledge"), so the name must equal a known browser executable.
pub fn is_browser_window(win: Option<&WindowInfo>) -> bool {
    let Some(w) = win else {
        return false;
    };
    let source = if w.app.is_empty() {
        &w.exe_path
    } else {
        &w.app
    };
    let name = source
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("")
        .to_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    BROWSER_HINTS.contains(&name)
}

/// One message from the extension. `kind` is `aishot-selection` (the default, also for older
/// extensions that didn't send it), `aishot-page`, `aishot-mail`, or `aishot-tabs`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WebContextMessage {
    #[serde(default, rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub selected: String,
    #[serde(default)]
    pub context: String,
    #[serde(default)]
    pub heading: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub tab_title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub description: String,
    /// Page snapshot: h1-h3 outline, one per line.
    #[serde(default)]
    pub headings: String,
    #[serde(default)]
    pub lang: String,
    #[serde(default)]
    pub tab_id: i64,
    /// Webmail: the thread's subject and messages, oldest first.
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub messages: Vec<WebMailMessage>,
    /// Open tabs of every normal (non-private) browser window.
    #[serde(default)]
    pub tabs: Vec<WebTab>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebMailMessage {
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub body: String,
    /// The page showed the whole message (collapsed ones show a snippet).
    #[serde(default)]
    pub full: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebTab {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub audible: bool,
}

/// The main content of a tab, sent when it becomes visible (Quick Ask about a page).
#[derive(Debug, Clone)]
pub struct WebPageItem {
    pub tab_id: i64,
    pub title: String,
    pub url: String,
    pub lang: String,
    pub description: String,
    pub headings: String,
    pub content: String,
    pub at: Instant,
}

/// A webmail thread read from the page.
#[derive(Debug, Clone)]
pub struct WebMailItem {
    pub subject: String,
    pub title: String,
    pub url: String,
    pub messages: Vec<WebMailMessage>,
    pub at: Instant,
}

/// Page snapshots and mail threads are kept longer than selections: the user may read a page
/// for a while before asking.
pub const PAGE_MAX_AGE: Duration = Duration::from_secs(30 * 60);
const MAX_PAGES: usize = 16;
const MAX_MAILS: usize = 6;
const MAX_TABS: usize = 60;
const MAIL_MESSAGES: usize = 12;
const MAIL_BODY_CHARS: usize = 6_000;

#[derive(Debug, Clone)]
pub struct WebContextItem {
    pub selected: String,
    pub norm: String,
    pub context: String,
    pub heading: String,
    pub title: String,
    pub url: String,
    pub description: String,
    pub at: Instant,
}

/// Keeps the last few browser page contexts in RAM; nothing is written to disk.
#[derive(Default)]
pub struct WebContextStore {
    items: Mutex<VecDeque<WebContextItem>>,
    pages: Mutex<VecDeque<WebPageItem>>,
    mails: Mutex<VecDeque<WebMailItem>>,
    tabs: Mutex<Option<(Vec<WebTab>, Instant)>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl WebContextStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Store one message from the extension; `false` if it was empty or not understood.
    pub fn push(&self, msg: WebContextMessage) -> bool {
        match msg.kind.as_str() {
            "" | "aishot-selection" => self.push_selection(msg),
            "aishot-page" => self.push_page(msg),
            "aishot-mail" => self.push_mail(msg),
            "aishot-tabs" => self.push_tabs(msg),
            _ => false,
        }
    }

    fn push_page(&self, msg: WebContextMessage) -> bool {
        if msg.context.trim().chars().count() < 40 {
            return false;
        }
        let title = if msg.tab_title.is_empty() {
            msg.title
        } else {
            msg.tab_title
        };
        let item = WebPageItem {
            tab_id: msg.tab_id,
            title: char_prefix(&title, 300).to_string(),
            url: char_prefix(&strip_url_secrets(&msg.url), 500).to_string(),
            lang: char_prefix(&msg.lang, 20).to_string(),
            description: char_prefix(&msg.description, 400).to_string(),
            headings: char_prefix(&msg.headings, 6_000).to_string(),
            content: char_prefix(&msg.context, MAX_CONTEXT_CHARS).to_string(),
            at: Instant::now(),
        };
        let mut g = lock(&self.pages);
        // One snapshot per tab (the newest), else per URL.
        g.retain(|p| {
            if item.tab_id > 0 {
                p.tab_id != item.tab_id
            } else {
                p.url != item.url
            }
        });
        if g.len() >= MAX_PAGES {
            g.pop_front();
        }
        g.push_back(item);
        true
    }

    fn push_mail(&self, msg: WebContextMessage) -> bool {
        let messages: Vec<WebMailMessage> = msg
            .messages
            .into_iter()
            .rev()
            .take(MAIL_MESSAGES)
            .rev()
            .map(|m| WebMailMessage {
                from: char_prefix(&m.from, 200).to_string(),
                date: char_prefix(&m.date, 80).to_string(),
                body: char_prefix(m.body.trim(), MAIL_BODY_CHARS).to_string(),
                full: m.full,
            })
            .filter(|m| !m.body.is_empty())
            .collect();
        if messages.is_empty() {
            return false;
        }
        let item = WebMailItem {
            subject: char_prefix(msg.subject.trim(), 300).to_string(),
            title: char_prefix(
                if msg.tab_title.is_empty() {
                    &msg.title
                } else {
                    &msg.tab_title
                },
                300,
            )
            .to_string(),
            url: char_prefix(&strip_url_secrets(&msg.url), 500).to_string(),
            messages,
            at: Instant::now(),
        };
        let mut g = lock(&self.mails);
        g.retain(|m| m.subject != item.subject || item.subject.is_empty());
        if g.len() >= MAX_MAILS {
            g.pop_front();
        }
        g.push_back(item);
        true
    }

    fn push_tabs(&self, msg: WebContextMessage) -> bool {
        let tabs: Vec<WebTab> = msg
            .tabs
            .into_iter()
            .take(MAX_TABS)
            .map(|t| WebTab {
                title: char_prefix(t.title.trim(), 200).to_string(),
                url: char_prefix(&strip_url_secrets(&t.url), 300).to_string(),
                active: t.active,
                audible: t.audible,
            })
            .collect();
        *lock(&self.tabs) = Some((tabs, Instant::now()));
        true
    }

    /// The newest page snapshot whose tab title matches the window title.
    pub fn page_for_window(&self, win: Option<&WindowInfo>) -> Option<WebPageItem> {
        let title = norm(&win?.title);
        let now = Instant::now();
        lock(&self.pages)
            .iter()
            .rev()
            .filter(|p| now.duration_since(p.at) <= PAGE_MAX_AGE)
            .find(|p| tab_title_matches(&title, &p.title))
            .cloned()
    }

    /// The webmail thread holding `selected` (in any message body), else the newest one whose
    /// tab matches the window when `selected` is empty.
    pub fn mail_for(&self, selected: &str, win: Option<&WindowInfo>) -> Option<WebMailItem> {
        let now = Instant::now();
        let g = lock(&self.mails);
        let fresh = || {
            g.iter()
                .rev()
                .filter(move |m| now.duration_since(m.at) <= PAGE_MAX_AGE)
        };
        let window = win.map(|w| norm(&w.title));
        // The thread must be the one in this window's tab.
        let same_tab = |m: &WebMailItem| match &window {
            Some(t) => tab_title_matches(t, &m.title),
            None => true,
        };
        let probe: String = norm(selected).chars().take(120).collect();
        if probe.chars().count() >= 3 {
            return fresh()
                .filter(|m| same_tab(m))
                .find(|m| m.messages.iter().any(|x| norm(&x.body).contains(&probe)))
                .cloned();
        }
        let title = window?;
        fresh()
            .find(|m| tab_title_matches(&title, &m.title))
            .cloned()
    }

    /// [`mail_for`](Self::mail_for), polling up to `wait` for the extension's message.
    pub fn mail_for_within(
        &self,
        selected: &str,
        win: Option<&WindowInfo>,
        wait: Duration,
    ) -> Option<WebMailItem> {
        let deadline = Instant::now() + wait;
        loop {
            if let Some(m) = self.mail_for(selected, win) {
                return Some(m);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// The open tabs, if the extension sent them in the last 30 minutes.
    pub fn tabs(&self) -> Vec<WebTab> {
        match &*lock(&self.tabs) {
            Some((t, at)) if at.elapsed() <= PAGE_MAX_AGE => t.clone(),
            _ => Vec::new(),
        }
    }

    fn push_selection(&self, msg: WebContextMessage) -> bool {
        let selected = msg.selected.trim();
        if selected.chars().count() < 2 {
            return false;
        }
        let title = if !msg.tab_title.is_empty() {
            msg.tab_title
        } else {
            msg.title
        };
        let item = WebContextItem {
            selected: char_prefix(selected, 8000).to_string(),
            norm: char_prefix(&norm(selected), 400).to_string(),
            context: char_prefix(&msg.context, MAX_CONTEXT_CHARS).to_string(),
            heading: char_prefix(&msg.heading, 200).to_string(),
            title: char_prefix(&title, 300).to_string(),
            url: char_prefix(&strip_url_secrets(&msg.url), 500).to_string(),
            description: char_prefix(&msg.description, 400).to_string(),
            at: Instant::now(),
        };
        let mut guard = self.items.lock().unwrap_or_else(|p| p.into_inner());
        if guard.len() >= MAX_ITEMS {
            guard.pop_front();
        }
        guard.push_back(item);
        true
    }

    pub fn match_selection(&self, selected_text: &str, wait: Duration) -> Option<WebContextItem> {
        let target = norm(selected_text);
        let target = char_prefix(&target, 400);
        if target.is_empty() {
            return None;
        }
        let deadline = Instant::now() + wait;
        loop {
            let now = Instant::now();
            {
                let guard = self.items.lock().unwrap_or_else(|p| p.into_inner());
                for item in guard.iter().rev() {
                    if now.duration_since(item.at) > MAX_AGE {
                        continue;
                    }
                    let n = &item.norm;
                    let t120 = char_prefix(target, 120);
                    let n120 = char_prefix(n, 120);
                    if n == target
                        || (target.chars().count() >= 12
                            && (n.starts_with(t120) || target.starts_with(n120)))
                    {
                        return Some(item.clone());
                    }
                }
            }
            if now >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    pub fn for_window(
        &self,
        win: Option<&WindowInfo>,
        max_age: Duration,
    ) -> Option<WebContextItem> {
        let title = norm(&win?.title);
        if title.is_empty() {
            return None;
        }
        let now = Instant::now();
        let guard = self.items.lock().unwrap_or_else(|p| p.into_inner());
        for item in guard.iter().rev() {
            if now.duration_since(item.at) > max_age {
                continue;
            }
            if tab_title_matches(&title, &item.title) {
                return Some(item.clone());
            }
        }
        None
    }

    pub fn latest(&self, max_age: Duration) -> Option<WebContextItem> {
        let now = Instant::now();
        let guard = self.items.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .back()
            .filter(|item| now.duration_since(item.at) <= max_age)
            .cloned()
    }

    pub fn build_context(
        &self,
        selected_text: &str,
        win: Option<&WindowInfo>,
    ) -> Option<SourceContext> {
        let wait = if is_browser_window(win) {
            Duration::from_millis(350)
        } else {
            Duration::ZERO
        };
        let item = self.match_selection(selected_text, wait)?;
        if item.context.is_empty() {
            return None;
        }
        Some(item_to_source_context(&item, win))
    }
}

pub fn item_to_source_context(item: &WebContextItem, win: Option<&WindowInfo>) -> SourceContext {
    let mut parts = Vec::new();
    if !item.heading.is_empty() {
        parts.push(format!("Section heading: {}", item.heading));
    }
    if !item.description.is_empty() {
        parts.push(format!("Page description: {}", item.description));
    }
    parts.push(item.context.clone());

    let stripped = SCHEME_WWW_RE.replace(&item.url, "");
    let host = stripped.split('/').next().unwrap_or("").to_string();
    let app = win
        .map(|w| w.app.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "browser".into());
    let window_title = if !item.title.is_empty() {
        item.title.clone()
    } else {
        win.map(|w| w.title.clone()).unwrap_or_default()
    };
    SourceContext {
        file_name: String::new(),
        location: if host.is_empty() {
            "web page".into()
        } else {
            format!("web page {host}")
        },
        app,
        window_title,
        url: item.url.clone(),
        scope_desc: format!(
            "surrounding page section from {}",
            char_prefix(&item.url, 200)
        ),
        text: parts.join("\n\n"),
        has_window_image: false,
        session: String::new(),
        intent_hint: String::new(),
    }
}

/// Quick Ask about a page: its main content, outline, and description.
pub fn page_to_source_context(page: &WebPageItem, win: Option<&WindowInfo>) -> SourceContext {
    let mut parts = Vec::new();
    if !page.description.is_empty() {
        parts.push(format!("Page description: {}", page.description));
    }
    if !page.headings.is_empty() {
        parts.push(format!("Page outline:\n{}", page.headings));
    }
    parts.push(page.content.clone());
    let stripped = SCHEME_WWW_RE.replace(&page.url, "");
    let host = stripped.split('/').next().unwrap_or("").to_string();
    SourceContext {
        file_name: String::new(),
        location: if host.is_empty() {
            "web page".into()
        } else {
            format!("web page {host}")
        },
        app: win
            .map(|w| w.app.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "browser".into()),
        window_title: page.title.clone(),
        url: page.url.clone(),
        scope_desc: format!(
            "main content of the open page{}",
            if page.lang.is_empty() {
                String::new()
            } else {
                format!(" (language {})", page.lang)
            }
        ),
        text: parts.join("\n\n"),
        has_window_image: false,
        session: String::new(),
        intent_hint: String::new(),
    }
}

/// A webmail thread as a mail hit: the message holding the selection (else the newest) is the
/// open message, the others its thread.
pub fn mail_to_hit(mail: &WebMailItem, selected: &str) -> crate::mail::MailHit {
    let probe: String = norm(selected).chars().take(120).collect();
    let current = (probe.chars().count() >= 3)
        .then(|| {
            mail.messages
                .iter()
                .rposition(|m| norm(&m.body).contains(&probe))
        })
        .flatten()
        .unwrap_or(mail.messages.len().saturating_sub(1));
    let cur = &mail.messages[current];
    let host = SCHEME_WWW_RE.replace(&mail.url, "");
    let source = host.split('/').next().unwrap_or("webmail").to_string();
    crate::mail::MailHit {
        subject: mail.subject.clone(),
        from: cur.from.clone(),
        to: String::new(),
        date: cur.date.clone(),
        body: crate::mail::window_around(&cur.body, selected),
        source,
        thread: nearest_thread(mail, current),
    }
}

/// The other messages of the thread: the `THREAD_MAX_MESSAGES` nearest to the open one
/// (earlier preferred on ties), in date order.
fn nearest_thread(mail: &WebMailItem, current: usize) -> Vec<crate::mail::ThreadMessage> {
    let mut idx: Vec<usize> = (0..mail.messages.len()).filter(|&i| i != current).collect();
    idx.sort_by_key(|&i| (i.abs_diff(current), i > current));
    idx.truncate(crate::mail::THREAD_MAX_MESSAGES);
    idx.sort_unstable();
    idx.into_iter()
        .map(|i| {
            let m = &mail.messages[i];
            crate::mail::ThreadMessage {
                date: m.date.clone(),
                from: m.from.clone(),
                subject: mail.subject.clone(),
                body: char_prefix(&m.body, crate::mail::THREAD_MESSAGE_CHARS).to_string(),
                later: i > current,
            }
        })
        .collect()
}

/// Read one Chrome/Firefox Native Messaging frame (4-byte little-endian length prefix + UTF-8 JSON).
pub fn read_native_message<R: Read>(reader: &mut R) -> io::Result<Option<WebContextMessage>> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > 1024 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid native message length",
        ));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    // A frame that isn't valid JSON (a lone surrogate from a cut emoji) was read in full, so
    // the stream stays in sync: report it as empty instead of ending the host.
    Ok(Some(serde_json::from_slice(&payload).unwrap_or_default()))
}

/// Write one Chrome/Firefox Native Messaging response frame.
pub fn write_native_message<W: Write>(writer: &mut W, ok: bool) -> io::Result<()> {
    let body: &[u8] = if ok {
        b"{\"ok\":true}"
    } else {
        b"{\"ok\":false}"
    };
    writer.write_all(&(body.len() as u32).to_le_bytes())?;
    writer.write_all(body)?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stores_matches_and_builds_context() {
        let store = WebContextStore::new();
        assert!(!store.push(WebContextMessage {
            selected: "a".into(),
            ..Default::default()
        }));
        assert!(store.push(WebContextMessage {
            selected: "Entropy measures disorder".into(),
            context: "Full thermodynamics section about entropy and heat.".into(),
            heading: "Second Law".into(),
            title: "Thermodynamics - Wikipedia".into(),
            url: "https://en.wikipedia.org/wiki/Entropy".into(),
            ..Default::default()
        }));
        let win = WindowInfo {
            app: "chrome".into(),
            title: "Thermodynamics - Wikipedia - Google Chrome".into(),
            ..Default::default()
        };
        assert!(is_browser_window(Some(&win)));
        assert!(store
            .for_window(Some(&win), Duration::from_secs(60))
            .is_some());
        let ctx = store
            .build_context("entropy   measures disorder", Some(&win))
            .unwrap();
        assert_eq!(ctx.location, "web page en.wikipedia.org");
        assert!(ctx.text.contains("Section heading: Second Law"));
    }

    #[test]
    fn browser_detection_uses_process_name_only() {
        let w = |app: &str, title: &str| WindowInfo {
            app: app.into(),
            title: title.into(),
            ..Default::default()
        };
        assert!(is_browser_window(Some(&w("msedge", "Docs"))));
        assert!(is_browser_window(Some(&w(
            r"C:\Program Files\Google\Chrome\chrome.exe",
            ""
        ))));
        assert!(!is_browser_window(Some(&w(
            "notepad",
            "knowledge base - Edge notes"
        ))));
    }

    #[test]
    fn short_tab_titles_do_not_match_every_window() {
        let store = WebContextStore::new();
        store.push(WebContextMessage {
            selected: "selected words".into(),
            context: "ctx".into(),
            title: "a".into(),
            ..Default::default()
        });
        let win = WindowInfo {
            app: "chrome".into(),
            title: "Banking - a secure page - Google Chrome".into(),
            ..Default::default()
        };
        assert!(store
            .for_window(Some(&win), Duration::from_secs(60))
            .is_none());
    }

    #[test]
    fn url_query_and_fragment_are_stripped() {
        assert_eq!(
            strip_url_secrets("https://mail.example.com/inbox?token=abc&u=1#msg-9"),
            "https://mail.example.com/inbox"
        );
        let store = WebContextStore::new();
        store.push(WebContextMessage {
            selected: "hello world".into(),
            context: "ctx".into(),
            url: "https://site.example/page?session=secret".into(),
            ..Default::default()
        });
        let item = store.latest(Duration::from_secs(60)).unwrap();
        assert_eq!(item.url, "https://site.example/page");
    }

    #[test]
    fn only_our_extension_may_call_the_host() {
        assert!(caller_is_allowed(&[
            "chrome-extension://efhhnehfdnoljoagkeeepfndilllkgkl/"
        ]));
        assert!(caller_is_allowed(&["/path/manifest.json", "aishot@local"]));
        assert!(!caller_is_allowed(&[
            "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/"
        ]));
        assert!(!caller_is_allowed::<&str>(&[]));
    }

    #[test]
    fn page_snapshot_serves_quick_ask_for_its_tab() {
        let store = WebContextStore::new();
        assert!(store.push(WebContextMessage {
            kind: "aishot-page".into(),
            tab_title: "Photosynthesis overview - Example Encyclopedia".into(),
            url: "https://encyclopedia.example.org/photosynthesis?ref=abc".into(),
            lang: "en".into(),
            headings: "h1: Photosynthesis\nh2: Light reactions".into(),
            context: "Photosynthesis converts light energy into chemical energy in plants.".into(),
            tab_id: 7,
            ..Default::default()
        }));
        let win = WindowInfo {
            app: "chrome".into(),
            title: "Photosynthesis overview - Example Encyclopedia - Google Chrome".into(),
            ..Default::default()
        };
        let page = store.page_for_window(Some(&win)).unwrap();
        assert_eq!(page.url, "https://encyclopedia.example.org/photosynthesis");
        let ctx = page_to_source_context(&page, Some(&win));
        assert!(ctx.text.contains("Page outline:\nh1: Photosynthesis"));
        assert!(ctx.scope_desc.contains("language en"));
        // A newer snapshot of the same tab replaces the old one.
        store.push(WebContextMessage {
            kind: "aishot-page".into(),
            tab_title: "Respiration - Example Encyclopedia".into(),
            context: "Cellular respiration releases energy from glucose in every cell.".into(),
            tab_id: 7,
            ..Default::default()
        });
        assert!(store.page_for_window(Some(&win)).is_none());
        // Unknown kinds are ignored.
        assert!(!store.push(WebContextMessage {
            kind: "something-else".into(),
            selected: "hello there".into(),
            ..Default::default()
        }));
    }

    #[test]
    fn tab_titles_match_only_the_window_showing_them() {
        let w = |t: &str| norm(t);
        assert!(tab_title_matches(
            &w("Budget - Google Docs - Google Chrome"),
            "Budget - Google Docs"
        ));
        // A site-name tab must not match a different document's window.
        assert!(!tab_title_matches(
            &w("Budget - Google Docs - Google Chrome"),
            "Google Docs"
        ));
        assert!(!tab_title_matches(&w("Budgets 2026 - Brave"), "Budget"));
        assert!(!tab_title_matches(&w("Inbox - Brave"), "Inb"));
        // A mail thread stored from another tab never answers for this window.
        let store = WebContextStore::new();
        store.push(WebContextMessage {
            kind: "aishot-mail".into(),
            subject: "Salary".into(),
            tab_title: "Salary - Example Mail".into(),
            messages: vec![WebMailMessage {
                body: "the new salary is attached".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
        let news = WindowInfo {
            app: "chrome".into(),
            title: "Local news - Example Times - Google Chrome".into(),
            ..Default::default()
        };
        assert!(store.mail_for("the new salary", Some(&news)).is_none());
        assert!(store.mail_for("", Some(&news)).is_none());
    }

    #[test]
    fn webmail_thread_from_the_page() {
        let store = WebContextStore::new();
        let msg = |from: &str, body: &str| WebMailMessage {
            from: from.into(),
            date: "Dec 1".into(),
            body: body.into(),
            full: true,
        };
        assert!(store.push(WebContextMessage {
            kind: "aishot-mail".into(),
            subject: "Venue booking".into(),
            tab_title: "Venue booking - alex@example.com - Example Mail".into(),
            url: "https://mail.google.com/mail/u/0/#inbox/FMfcg".into(),
            messages: vec![
                msg(
                    "Alex <alex@example.com>",
                    "Can we book the hall for Friday?"
                ),
                msg(
                    "Sam <sam@example.com>",
                    "The hall is free on Friday after 3 pm."
                ),
                msg(
                    "Alex <alex@example.com>",
                    "Great, please confirm the deposit amount."
                ),
            ],
            ..Default::default()
        }));
        let m = store.mail_for("free on Friday after 3", None).unwrap();
        let hit = mail_to_hit(&m, "free on Friday after 3");
        assert_eq!(hit.from, "Sam <sam@example.com>");
        assert_eq!(hit.thread.len(), 2);
        assert!(!hit.thread[0].later && hit.thread[1].later);
        assert_eq!(hit.source, "mail.google.com");
        // Without a selection: the tab title matches the window.
        let win = WindowInfo {
            app: "msedge".into(),
            title: "Venue booking - alex@example.com - Example Mail - Microsoft Edge".into(),
            ..Default::default()
        };
        let m = store.mail_for("", Some(&win)).unwrap();
        assert_eq!(
            mail_to_hit(&m, "").body,
            "Great, please confirm the deposit amount."
        );
        // A thread longer than the cap keeps the messages nearest the open one.
        let long = WebMailItem {
            subject: "s".into(),
            title: String::new(),
            url: String::new(),
            messages: (0..20)
                .map(|i| msg("x", &format!("message number {i}")))
                .collect(),
            at: Instant::now(),
        };
        let hit = mail_to_hit(&long, "message number 10");
        assert_eq!(hit.thread.len(), crate::mail::THREAD_MAX_MESSAGES);
        assert!(hit.thread.iter().any(|t| t.body == "message number 9"));
        assert!(!hit.thread.iter().any(|t| t.body == "message number 0"));
    }

    #[test]
    fn roundtrips_native_messaging_frame() {
        let msg = serde_json::json!({"selected": "hello world", "context": "surrounding text", "url": "https://example.com"});
        let bytes = serde_json::to_vec(&msg).unwrap();
        let mut wire = Vec::new();
        wire.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        wire.extend_from_slice(&bytes);

        let mut cursor = io::Cursor::new(wire);
        let parsed = read_native_message(&mut cursor).unwrap().unwrap();
        assert_eq!(parsed.selected, "hello world");
        assert!(read_native_message(&mut cursor).unwrap().is_none());

        let mut out = Vec::new();
        write_native_message(&mut out, true).unwrap();
        assert_eq!(&out[4..], b"{\"ok\":true}");

        // A malformed frame (lone surrogate) doesn't end the stream; the next frame still reads.
        let bad = br#"{"selected": "cut"#;
        let good = br#"{"type":"aishot-page","context":"next"}"#;
        let mut wire = Vec::new();
        for f in [&bad[..], &good[..]] {
            wire.extend_from_slice(&(f.len() as u32).to_le_bytes());
            wire.extend_from_slice(f);
        }
        let mut cursor = io::Cursor::new(wire);
        let first = read_native_message(&mut cursor).unwrap().unwrap();
        assert!(first.kind.is_empty() && first.selected.is_empty());
        assert_eq!(
            read_native_message(&mut cursor).unwrap().unwrap().context,
            "next"
        );
    }
}
