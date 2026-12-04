//! Context layer L1: the active window's accessibility tree, on every platform.
//!
//! One generic reader per OS copies a bounded part of the tree into an
//! [`a11y_tree::Snapshot`](crate::a11y_tree::Snapshot) (Windows: UI Automation, with MSAA for
//! LibreOffice; macOS: AX; Linux: AT-SPI); the shared code in `a11y_tree` finds the selection,
//! climbs to its container, skips chrome, and cuts the text window. Works for documents (Word,
//! LibreOffice, Pages), spreadsheets, slides, browsers without the extension, PDF viewers,
//! mail apps, editors, and chat apps.

use aishot_core::prompt::SourceContext;

use aishot_platform::windows::WindowInfo;

pub use crate::a11y_tree::{window_around_text, CONTEXT_CHARS, MAX_DEPTH, MAX_NODES, SIDE_CHARS};

fn norm(text: &str) -> String {
    crate::a11y_tree::norm(text)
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
        session: String::new(),
        intent_hint: String::new(),
    })
}

/// Time a full window read may take (the focused-selection fast path usually answers in a
/// few tens of ms). Measured on a low-end PC: one UI Automation subtree request takes 370 ms
/// for Notepad and 770 ms for File Explorer. The resolver runs it off the UI thread.
pub const READ_BUDGET: std::time::Duration = std::time::Duration::from_millis(700);

/// A bounded copy of the window's accessibility tree on this platform (`None` where there is
/// no reader yet or the OS refused access).
pub fn window_snapshot(win: &WindowInfo) -> Option<crate::a11y_tree::Snapshot> {
    #[cfg(target_os = "windows")]
    {
        if win.id == 0 {
            return None;
        }
        crate::a11y_win::snapshot(win, READ_BUDGET)
    }
    #[cfg(target_os = "macos")]
    {
        crate::a11y_mac::snapshot(win, READ_BUDGET)
    }
    #[cfg(target_os = "linux")]
    {
        crate::a11y_linux::snapshot(win, READ_BUDGET)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = win;
        None
    }
}

/// A browser's address bar and PDF page box (see `a11y_win::viewer_fields`).
#[cfg(target_os = "windows")]
pub fn viewer_fields(win: &WindowInfo) -> Option<(String, String)> {
    if win.id == 0 {
        return None;
    }
    crate::a11y_win::viewer_fields(win, std::time::Duration::from_millis(300))
}

/// Tab titles of a browser window from its tab strip (no extension needed), with whether
/// each is the selected tab. `None` where the OS reader is unavailable.
pub fn browser_tab_titles(win: &WindowInfo) -> Option<Vec<(String, bool)>> {
    let budget = std::time::Duration::from_millis(600);
    #[cfg(target_os = "windows")]
    {
        if win.id == 0 {
            return None;
        }
        crate::a11y_win::tab_titles(win, budget)
    }
    #[cfg(target_os = "macos")]
    {
        crate::a11y_mac::tab_titles(win, budget)
    }
    #[cfg(target_os = "linux")]
    {
        crate::a11y_linux::tab_titles(win, budget)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        let _ = (win, budget);
        None
    }
}

/// The document (a `file://` URL) the app's focused window shows, from `AXDocument`.
#[cfg(target_os = "macos")]
pub fn window_document(win: &WindowInfo) -> Option<String> {
    crate::a11y_mac::window_document(win)
}

/// The MSAA reader on its own (for `aishot a11y-dump --msaa`).
#[cfg(target_os = "windows")]
pub fn debug_msaa_snapshot(win: &WindowInfo) -> Option<crate::a11y_tree::Snapshot> {
    crate::a11y_win::msaa_snapshot(win, READ_BUDGET)
}

/// Read bounded surrounding text around `selected` from the active OS accessibility tree.
pub fn read_selection_context(win: Option<&WindowInfo>, selected: &str) -> Option<SourceContext> {
    let w = win?;
    let snap = window_snapshot(w)?;
    crate::a11y_tree::context_from_snapshot(&snap, Some(w), selected)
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
        // macOS and Linux: the same view from the generic snapshot.
        let w = win?;
        mail_view_from_snapshot(&window_snapshot(w)?, w)
    }
}

/// Reading pane = the document (or text box) with the most text; conversation rows = list
/// items with a readable name.
pub fn mail_view_from_snapshot(
    snap: &crate::a11y_tree::Snapshot,
    win: &WindowInfo,
) -> Option<crate::mail_outlook::OutlookView> {
    use crate::a11y_tree::Role;
    let (doc, text) = snap
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| matches!(n.role, Role::Document | Role::Edit) && !n.password)
        .map(|(i, _)| (i, snap.text_under(i, 60_000)))
        .max_by_key(|(_, t)| t.len())?;
    if text.trim().is_empty() {
        return None;
    }
    let items = snap
        .nodes
        .iter()
        .filter(|n| n.role == Role::ListItem && n.name.trim().chars().count() > 20)
        .take(60)
        .map(|n| n.name.clone())
        .collect();
    Some(crate::mail_outlook::OutlookView {
        title: win.title.clone(),
        document_name: snap.nodes[doc].name.clone(),
        reading_pane: text,
        conversation_items: items,
    })
}

#[cfg(target_os = "windows")]
mod win_uia {
    use super::{MAX_DEPTH, MAX_NODES};
    use aishot_platform::windows::WindowInfo;
    use std::time::{Duration, Instant};
    use uiautomation::patterns::UITextPattern;
    use uiautomation::types::ControlType;
    use uiautomation::{UIAutomation, UIElement};

    const BUDGET: Duration = Duration::from_millis(350);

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
