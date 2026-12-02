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
pub const ALLOWED_EXTENSION_ORIGINS: &[&str] = &[
    "chrome-extension://efhhnehfdnoljoagkeeepfndilllkgkl/",
    "aishot@local",
];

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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WebContextMessage {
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
}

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
}

impl WebContextStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, msg: WebContextMessage) -> bool {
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
            let tab = norm(&item.title);
            let tab60 = char_prefix(&tab, 60);
            // Very short tab titles ("a", "Home") would match almost any window.
            if tab60.chars().count() >= 8 && (title.starts_with(tab60) || title.contains(tab60)) {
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
    }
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
    let msg = serde_json::from_slice(&payload)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(Some(msg))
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
    }
}
