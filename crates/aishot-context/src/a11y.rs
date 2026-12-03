//! Bounded OS accessibility tree reader (Windows UIA / macOS AX) mirroring `daemon/a11y_context.py`.
//! Works for browsers without extension, Gmail PWA, New Outlook, PDF viewers, editors, and terminals.

use aishot_core::prompt::SourceContext;
use once_cell::sync::Lazy;
use regex::Regex;

use aishot_platform::windows::WindowInfo;

pub const MAX_NODES: usize = 2500;
pub const MAX_DEPTH: usize = 45;
pub const CONTEXT_CHARS: usize = 24_000;
pub const SIDE_CHARS: usize = 6_000;

static WS_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+").unwrap());

fn norm(text: &str) -> String {
    let s = text
        .replace('\u{2019}', "'")
        .replace(['\u{201c}', '\u{201d}'], "\"")
        .replace('\u{fffc}', " ");
    WS_RE.replace_all(&s, " ").trim().to_lowercase()
}

fn char_prefix(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

/// Slice a bounded window of `CONTEXT_CHARS` around `selected` inside extracted UI tree text.
pub fn window_around_text(full: &str, selected: &str) -> String {
    let chars: Vec<char> = full.chars().collect();
    if chars.len() <= CONTEXT_CHARS {
        return full.to_string();
    }
    let norm_sel = norm(selected);
    let probe = char_prefix(&norm_sel, 80);
    let norm_full = norm(full);
    let idx = if probe.is_empty() {
        None
    } else {
        norm_full.find(probe)
    };
    let Some(byte_pos) = idx else {
        return format!("{} …", chars[..CONTEXT_CHARS].iter().collect::<String>());
    };
    let approx_char = norm_full[..byte_pos].chars().count().min(chars.len());
    let sel_chars = selected.chars().count();
    let start = approx_char.saturating_sub(SIDE_CHARS);
    let end = (approx_char + sel_chars + SIDE_CHARS).min(chars.len());
    let mid: String = chars[start..end].iter().collect();
    format!(
        "{}{}{}",
        if start > 0 { "… " } else { "" },
        mid,
        if end < chars.len() { " …" } else { "" }
    )
}

/// Combine extracted UI text chunks into a `SourceContext` anchored around `selected`.
pub fn assemble_a11y_context(
    chunks: &[String],
    url: String,
    win: Option<&WindowInfo>,
    selected: &str,
) -> Option<SourceContext> {
    let mut joined = String::new();
    let mut last_norm = String::new();
    for chunk in chunks {
        let t = chunk.trim();
        if t.chars().count() < 2 {
            continue;
        }
        let n = norm(t);
        if n == last_norm {
            continue;
        }
        last_norm = n;
        if !joined.is_empty() {
            joined.push('\n');
        }
        joined.push_str(t);
        if joined.chars().count() >= CONTEXT_CHARS * 2 {
            break;
        }
    }
    if joined.trim().is_empty() {
        return None;
    }
    let window = window_around_text(&joined, selected);
    Some(SourceContext {
        file_name: String::new(),
        location: if url.is_empty() {
            "active window text".into()
        } else {
            "browser accessibility view".into()
        },
        app: win.map(|w| w.app.clone()).unwrap_or_default(),
        window_title: win.map(|w| w.title.clone()).unwrap_or_default(),
        url,
        scope_desc: "visible text read from the active application window".into(),
        text: window,
        has_window_image: false,
    })
}

/// Read bounded surrounding text around `selected` from the active OS accessibility tree.
pub fn read_selection_context(win: Option<&WindowInfo>, selected: &str) -> Option<SourceContext> {
    #[cfg(target_os = "windows")]
    {
        return win_uia::read_window(win, selected);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (win, selected);
        None
    }
}

/// Read visible text from the active application window via accessibility APIs.
pub fn read_window_context(win: Option<&WindowInfo>) -> Option<SourceContext> {
    read_selection_context(win, "")
}

/// The open message and its conversation list in any mail app or webmail window: the largest
/// document or text control is the reading pane, list/tree items are conversation rows.
pub fn read_mail_view(win: Option<&WindowInfo>) -> Option<crate::mail_outlook::OutlookView> {
    #[cfg(target_os = "windows")]
    {
        return win_uia::read_mail_view(win);
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = win;
        None
    }
}

#[cfg(target_os = "windows")]
mod win_uia {
    use super::{assemble_a11y_context, MAX_DEPTH, MAX_NODES};
    use aishot_core::prompt::SourceContext;
    use aishot_platform::windows::WindowInfo;
    use std::time::{Duration, Instant};
    use uiautomation::patterns::{UITextPattern, UIValuePattern};
    use uiautomation::types::ControlType;
    use uiautomation::{UIAutomation, UIElement};

    const BUDGET: Duration = Duration::from_millis(350);

    pub fn read_window(win: Option<&WindowInfo>, selected: &str) -> Option<SourceContext> {
        let auto = UIAutomation::new().ok()?;
        let root = if let Some(w) = win.filter(|w| w.id != 0) {
            auto.element_from_handle((w.id as isize).into())
                .ok()
                .or_else(|| auto.get_focused_element().ok())?
        } else {
            auto.get_focused_element().ok()?
        };
        let walker = auto.get_control_view_walker().ok()?;
        let deadline = Instant::now() + BUDGET;
        let mut chunks: Vec<String> = Vec::new();
        let mut url = String::new();
        let mut visited = 0usize;

        fn walk(
            walker: &uiautomation::UITreeWalker,
            node: &UIElement,
            depth: usize,
            visited: &mut usize,
            deadline: Instant,
            chunks: &mut Vec<String>,
            url: &mut String,
        ) {
            if depth > MAX_DEPTH || *visited >= MAX_NODES || Instant::now() > deadline {
                return;
            }
            *visited += 1;

            let ct = node.get_control_type().ok();
            let is_text_like = matches!(
                ct,
                Some(
                    ControlType::Text
                        | ControlType::Document
                        | ControlType::Edit
                        | ControlType::Hyperlink
                        | ControlType::ListItem
                        | ControlType::DataItem
                        | ControlType::Header
                )
            );

            if matches!(ct, Some(ControlType::Document)) {
                if let Ok(pat) = node.get_pattern::<UITextPattern>() {
                    if let Ok(range) = pat.get_document_range() {
                        if let Ok(txt) = range.get_text(60_000) {
                            if !txt.trim().is_empty() {
                                chunks.push(txt);
                            }
                        }
                    }
                }
            }

            // Skip password fields entirely (and anything whose type can't be read).
            if node.is_password().unwrap_or(true) {
                return;
            }

            if url.is_empty() && matches!(ct, Some(ControlType::Edit | ControlType::Document)) {
                if let Ok(val) = node.get_pattern::<UIValuePattern>() {
                    if let Ok(v) = val.get_value() {
                        if v.starts_with("http://") || v.starts_with("https://") {
                            *url = v.chars().take(500).collect();
                        }
                    }
                }
            }

            if is_text_like {
                if let Ok(name) = node.get_name() {
                    if !name.trim().is_empty() {
                        chunks.push(name);
                    }
                }
            }

            let Ok(mut child) = walker.get_first_child(node) else {
                return;
            };
            loop {
                walk(walker, &child, depth + 1, visited, deadline, chunks, url);
                if *visited >= MAX_NODES || Instant::now() > deadline {
                    break;
                }
                match walker.get_next_sibling(&child) {
                    Ok(next) => child = next,
                    Err(_) => break,
                }
            }
        }

        walk(
            &walker,
            &root,
            0,
            &mut visited,
            deadline,
            &mut chunks,
            &mut url,
        );
        assemble_a11y_context(&chunks, url, win, selected)
    }

    /// Outlook's reading pane is the largest `Document` (new Outlook and the web app render
    /// mail in a WebView) or, in classic Outlook, the largest text control; conversation
    /// messages are `ListItem`/`TreeItem`/`DataItem` names.
    pub fn read_mail_view(win: Option<&WindowInfo>) -> Option<crate::mail_outlook::OutlookView> {
        let auto = UIAutomation::new().ok()?;
        let w = win.filter(|w| w.id != 0)?;
        let root = auto.element_from_handle((w.id as isize).into()).ok()?;
        let walker = auto.get_control_view_walker().ok()?;
        let deadline = Instant::now() + BUDGET;
        // (document name, document text) of the largest text control.
        let mut best_doc = (String::new(), String::new());
        let mut items: Vec<String> = Vec::new();
        let mut visited = 0usize;

        fn walk(
            walker: &uiautomation::UITreeWalker,
            node: &UIElement,
            depth: usize,
            visited: &mut usize,
            deadline: Instant,
            best_doc: &mut (String, String),
            items: &mut Vec<String>,
        ) {
            if depth > MAX_DEPTH || *visited >= MAX_NODES || Instant::now() > deadline {
                return;
            }
            *visited += 1;
            if node.is_password().unwrap_or(true) {
                return;
            }
            let ct = node.get_control_type().ok();
            if matches!(ct, Some(ControlType::Document | ControlType::Edit)) {
                if let Ok(pat) = node.get_pattern::<UITextPattern>() {
                    if let Ok(txt) = pat.get_document_range().and_then(|r| r.get_text(60_000)) {
                        if txt.trim().len() > best_doc.1.trim().len() {
                            *best_doc = (node.get_name().unwrap_or_default(), txt);
                        }
                    }
                }
                // The message body is the document; don't walk into its paragraphs.
                if matches!(ct, Some(ControlType::Document)) {
                    return;
                }
            }
            if matches!(
                ct,
                Some(ControlType::ListItem | ControlType::TreeItem | ControlType::DataItem)
            ) && items.len() < 60
            {
                if let Ok(name) = node.get_name() {
                    if name.trim().chars().count() > 20 {
                        items.push(name);
                    }
                }
            }
            let Ok(mut child) = walker.get_first_child(node) else {
                return;
            };
            loop {
                walk(
                    walker,
                    &child,
                    depth + 1,
                    visited,
                    deadline,
                    best_doc,
                    items,
                );
                if *visited >= MAX_NODES || Instant::now() > deadline {
                    break;
                }
                match walker.get_next_sibling(&child) {
                    Ok(next) => child = next,
                    Err(_) => break,
                }
            }
        }

        walk(
            &walker,
            &root,
            0,
            &mut visited,
            deadline,
            &mut best_doc,
            &mut items,
        );
        if best_doc.1.trim().is_empty() {
            return None;
        }
        Some(crate::mail_outlook::OutlookView {
            title: w.title.clone(),
            document_name: best_doc.0,
            reading_pane: best_doc.1,
            conversation_items: items,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_and_windows_a11y_chunks() {
        let chunks = vec![
            "Inbox".into(),
            "Inbox".into(),
            "Project update: release scheduled for Friday.".into(),
        ];
        let win = WindowInfo {
            app: "msedge".into(),
            title: "Gmail".into(),
            ..Default::default()
        };
        let ctx = assemble_a11y_context(
            &chunks,
            "https://mail.google.com/mail/u/0/#inbox".into(),
            Some(&win),
            "Friday",
        )
        .unwrap();
        assert_eq!(ctx.location, "browser accessibility view");
        assert!(ctx.text.contains("Project update"));
        assert_eq!(ctx.text.matches("Inbox").count(), 1);
    }
}
