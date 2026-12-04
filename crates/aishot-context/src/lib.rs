//! Cross-platform context extraction orchestrator: combines browser extension, local documents,
//! email stores, and bounded OS accessibility trees into `aishot_core::prompt::SourceContext`.

pub mod a11y;
#[cfg(target_os = "linux")]
mod a11y_linux;
#[cfg(target_os = "macos")]
mod a11y_mac;
pub mod a11y_tree;
#[cfg(target_os = "windows")]
mod a11y_win;
pub mod active_doc;
pub mod ipc;
pub mod mail;
pub mod mail_apple;
pub mod mail_apps;
pub mod mail_outlook;
pub mod mail_outlook_mac;
pub mod mail_thunderbird;
pub mod session;
pub mod web_store;

use std::sync::Arc;
use std::time::Duration;

use aishot_core::doc_context;
use aishot_core::prompt::SourceContext;
use aishot_core::security::denylist::PROTECTED_TITLE;
use aishot_core::security::Denylist;

use crate::mail::{build_mail_context, mail_app_for, MailContextFinder};
use crate::web_store::{is_browser_window, WebContextStore};
use aishot_platform::windows::WindowInfo;

/// Coordinates all local context providers for instant selections and quick-ask prompts.
#[derive(Clone, Default)]
pub struct ContextResolver {
    pub web_store: Arc<WebContextStore>,
    pub mail_finder: Arc<MailContextFinder>,
}

impl ContextResolver {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resolve rich surrounding context for a highlighted text selection.
    pub fn resolve_selection_context(
        &self,
        selected_text: &str,
        win: Option<&WindowInfo>,
    ) -> SourceContext {
        let active = win
            .cloned()
            .or_else(aishot_platform::windows::active_window);
        let win_ref = active.as_ref();
        if is_protected(win_ref) {
            return protected_context();
        }

        // 1. Browser extension. Webmail first: the whole thread read from the page (exact
        // senders and dates); else the DOM section around the selection.
        // Only on a webmail tab: a thread stored from another tab must never answer a question
        // about a news page.
        if is_browser_window(win_ref) && !mail_app_for(win_ref).is_empty() {
            // The extension sends a selection's thread right after the selection: wait for it
            // as briefly as for the section.
            let wait = Duration::from_millis(350);
            if let Some(mail) = self.web_store.mail_for_within(selected_text, win_ref, wait) {
                let mut hit = web_store::mail_to_hit(&mail, selected_text);
                if let Some(name) = mail::mail_app_name(win_ref) {
                    hit.source = name.into();
                }
                return build_mail_context(&hit, win_ref);
            }
        }
        if let Some(ctx) = self.web_store.build_context(selected_text, win_ref) {
            return ctx;
        }

        // 2. The file open in the window (PDF, Office, LibreOffice, EPUB, text, code), when the
        // selection is found in it or the file is small enough to send whole. A file where the
        // selection isn't found (unsaved edits, a different file of the same name) is used
        // only if the window itself gives nothing (step 5).
        let open = win_ref.and_then(active_doc::open_doc);
        if let (Some(w), Some(open)) = (win_ref, open.as_ref()) {
            let idx = doc_context::locate_selection(&open.doc, selected_text, open.page_hint);
            // A small file the app reported itself is sent whole even without a match (the
            // selection may be in a header, or reworded by the copy); one matched by name
            // must contain the selection.
            if idx.is_some() || (open.exact && doc_context::sent_whole(&open.doc)) {
                if let Some(ctx) = active_doc::doc_source_context(open, w, idx) {
                    return ctx;
                }
            }
        }

        // 3. Email, in every mail app and webmail (see `mail_apps`):
        let mail_app = mail_app_for(win_ref);
        let read_window = || {
            a11y::read_mail_view(win_ref)
                .and_then(|view| mail_outlook::hit_from_view(&view, selected_text))
                .map(|mut hit| {
                    if let Some(name) = mail::mail_app_name(win_ref) {
                        hit.source = name.into();
                    }
                    hit.body = mail::window_around(&hit.body, selected_text);
                    hit
                })
        };
        // 3a. Windows Outlook has no readable store: the window first.
        if mail_app == "outlook" && !cfg!(target_os = "macos") {
            if let Some(hit) = read_window() {
                return build_mail_context(&hit, win_ref);
            }
        }
        // 3b. Apps with a readable store, with the whole thread: Thunderbird / Betterbird /
        // Postbox (index, then mbox), Mailspring, Apple Mail, Outlook for Mac.
        let has_store = !mail_app.is_empty()
            && mail_app != "window"
            && (mail_app != "outlook" || cfg!(target_os = "macos"));
        if has_store || win_ref.is_none() {
            if let Some(hit) =
                self.mail_finder
                    .find(selected_text, mail_app, Duration::from_millis(400))
            {
                return build_mail_context(&hit, win_ref);
            }
        }
        // 3c. Every other mail app and webmail, and stores that didn't have the message (not
        // indexed yet, no Full Disk Access on macOS): the open message is on screen.
        if !mail_app.is_empty() {
            if let Some(hit) = read_window() {
                return build_mail_context(&hit, win_ref);
            }
        }

        // 4. Bounded OS Accessibility tree (Windows UIA / macOS AX) — covers Gmail PWA, New Outlook, browsers without extension, IDEs
        if let Some(ctx) = a11y::read_selection_context(win_ref, selected_text) {
            return ctx;
        }

        // 5. The open file, at the viewer's page or the file's saved cursor.
        if let (Some(w), Some(open)) = (win_ref, open.as_ref()) {
            if let Some(ctx) = active_doc::doc_source_context(open, w, open.page_hint) {
                return ctx;
            }
        }

        base_window_context(win_ref)
    }

    /// Resolve context for Quick-Ask or screenshot over the active window.
    pub fn resolve_window_context(&self, win: Option<&WindowInfo>) -> SourceContext {
        let active = win
            .cloned()
            .or_else(aishot_platform::windows::active_window);
        let win_ref = active.as_ref();
        if is_protected(win_ref) {
            return protected_context();
        }

        if is_browser_window(win_ref) {
            // Webmail: the open thread. Else the page's main content (sent when the tab became
            // visible), else the section around the last selection on that tab.
            if let Some(mail) = self
                .web_store
                .mail_for("", win_ref)
                .filter(|_| !mail_app_for(win_ref).is_empty())
            {
                let mut hit = web_store::mail_to_hit(&mail, "");
                if let Some(name) = mail::mail_app_name(win_ref) {
                    hit.source = name.into();
                }
                return build_mail_context(&hit, win_ref);
            }
            if let Some(page) = self.web_store.page_for_window(win_ref) {
                return web_store::page_to_source_context(&page, win_ref);
            }
            if let Some(item) = self.web_store.for_window(win_ref, Duration::from_secs(600)) {
                if !item.context.is_empty() {
                    return web_store::item_to_source_context(&item, win_ref);
                }
            }
        }

        let open = win_ref.and_then(active_doc::open_doc);
        // The window's tree, when it was read to find the page (reused below).
        let mut snap = None;
        if let Some(w) = win_ref {
            if let Some(open) = open.as_ref() {
                // Where the user is: the viewer's page box, the file's saved cursor, or (for a
                // long file) the page whose text is on screen.
                // A file matched only by name (recent lists) must also match what's on
                // screen, so a same-name older copy never stands in for the open one.
                let known = open.exact
                    && (open.page_hint.is_some()
                        || open.doc.default_unit.is_some()
                        || doc_context::sent_whole(&open.doc));
                let idx = if known {
                    open.page_hint
                } else {
                    snap = a11y::window_snapshot(w);
                    snap.as_ref()
                        .map(|s| s.text_under(s.main_content(), a11y::CONTEXT_CHARS))
                        .and_then(|visible| doc_context::locate_visible(&open.doc, &visible, None))
                };
                if known || idx.is_some() {
                    if let Some(ctx) = active_doc::doc_source_context(open, w, idx) {
                        return ctx;
                    }
                }
            }
            let mail_app = mail_app_for(Some(w));
            let has_store = !mail_app.is_empty()
                && mail_app != "window"
                && (mail_app != "outlook" || cfg!(target_os = "macos"));
            if has_store {
                if let Some(hit) = self.mail_finder.find_by_subject(&w.title) {
                    return build_mail_context(&hit, Some(w));
                }
            }
            if !mail_app.is_empty() {
                if let Some(mut hit) = a11y::read_mail_view(Some(w))
                    .and_then(|view| mail_outlook::hit_from_view(&view, ""))
                {
                    if let Some(name) = mail::mail_app_name(Some(w)) {
                        hit.source = name.into();
                    }
                    return build_mail_context(&hit, Some(w));
                }
            }
        }

        let window_ctx = match snap {
            Some(s) => a11y_tree::context_from_snapshot(&s, win_ref, ""),
            None => a11y::read_window_context(win_ref),
        };
        if let Some(ctx) = window_ctx {
            return ctx;
        }

        if let (Some(w), Some(open)) = (win_ref, open.as_ref()) {
            if let Some(ctx) = active_doc::doc_source_context(open, w, None) {
                return ctx;
            }
        }

        base_window_context(win_ref)
    }
}

impl ContextResolver {
    /// Add the open-windows block (other windows, browser tabs, active-window detail) to
    /// `ctx`. Skipped for protected windows. `overrides` maps process names to categories.
    pub fn with_session(
        &self,
        mut ctx: SourceContext,
        win: Option<&WindowInfo>,
        overrides: &std::collections::BTreeMap<String, String>,
    ) -> SourceContext {
        if ctx.window_title == PROTECTED_TITLE {
            return ctx;
        }
        let active = win
            .cloned()
            .or_else(aishot_platform::windows::active_window);
        let s = session::session_from(
            aishot_platform::windows::list_windows(),
            aishot_platform::screen::monitor_placements(),
            active.as_ref(),
            &self.web_store,
            overrides,
            &Denylist::default(),
        );
        ctx.session = s.to_prompt_text();
        ctx
    }
}

/// Password managers, private browsing, and sign-in prompts never give context.
fn is_protected(win: Option<&WindowInfo>) -> bool {
    win.is_some_and(|w| {
        let process = if w.exe_path.is_empty() {
            &w.app
        } else {
            &w.exe_path
        };
        Denylist::default().is_protected(process, &w.title)
    })
}

/// Context for a protected window: no title, file, URL, or text.
fn protected_context() -> SourceContext {
    SourceContext {
        app: PROTECTED_TITLE.into(),
        window_title: PROTECTED_TITLE.into(),
        ..Default::default()
    }
}

fn base_window_context(win: Option<&WindowInfo>) -> SourceContext {
    let Some(w) = win else {
        return SourceContext::default();
    };
    SourceContext {
        app: w.app.clone(),
        window_title: w.title.clone(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web_store::WebContextMessage;

    #[test]
    fn prefers_web_store_for_matching_browser_selection() {
        let resolver = ContextResolver::new();
        assert!(resolver.web_store.push(WebContextMessage {
            selected: "Fourier transform".into(),
            context: "A Fourier transform decomposes a signal into frequencies.".into(),
            title: "Signal Processing".into(),
            url: "https://example.org/fft".into(),
            ..Default::default()
        }));
        let win = WindowInfo {
            app: "msedge".into(),
            title: "Signal Processing - Microsoft Edge".into(),
            ..Default::default()
        };
        let ctx = resolver.resolve_selection_context("Fourier transform", Some(&win));
        assert_eq!(ctx.url, "https://example.org/fft");
        assert!(ctx.text.contains("decomposes a signal"));
    }

    #[test]
    fn protected_windows_give_no_context() {
        let resolver = ContextResolver::new();
        resolver.web_store.push(WebContextMessage {
            selected: "account number".into(),
            context: "Your balance is 12,000".into(),
            title: "Bank".into(),
            ..Default::default()
        });
        let win = WindowInfo {
            app: "msedge".into(),
            title: "Bank - [InPrivate] - Microsoft Edge".into(),
            ..Default::default()
        };
        let ctx = resolver.resolve_selection_context("account number", Some(&win));
        assert!(ctx.text.is_empty() && ctx.url.is_empty());
        assert_eq!(ctx.window_title, PROTECTED_TITLE);
        let ctx = resolver.resolve_window_context(Some(&win));
        assert!(ctx.text.is_empty());
    }
}
