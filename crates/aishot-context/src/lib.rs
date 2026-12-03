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
pub mod web_store;

use std::sync::Arc;
use std::time::Duration;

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

        // 1. Browser extension (most accurate DOM section + URL + heading)
        if let Some(ctx) = self.web_store.build_context(selected_text, win_ref) {
            return ctx;
        }

        // 2. Open local document (PDF / DOCX / XLSX / PPTX / EPUB / Code)
        if let Some(w) = win_ref {
            if let Some(ctx) = active_doc::resolve_doc_context(w, selected_text, "") {
                return ctx;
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
            if let Some(item) = self.web_store.for_window(win_ref, Duration::from_secs(600)) {
                if !item.context.is_empty() {
                    return web_store::item_to_source_context(&item, win_ref);
                }
            }
        }

        if let Some(w) = win_ref {
            if let Some(ctx) = active_doc::resolve_doc_context(w, "", "") {
                return ctx;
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

        if let Some(ctx) = a11y::read_window_context(win_ref) {
            return ctx;
        }

        base_window_context(win_ref)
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
