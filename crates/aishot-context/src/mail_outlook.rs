//! Outlook (new Outlook `olk.exe`, classic `outlook.exe`, and Outlook on the web in a browser):
//! read the open email and its conversation from the window over UI Automation.
//!
//! Why not the mail files: classic Outlook keeps mail in a binary `.ost`/`.pst` store and new
//! Outlook in an encrypted local cache, neither safely readable without Outlook. Both apps
//! expose the reading pane as accessible text instead: a `Document` (new Outlook / web, a
//! WebView2 page) or the message body control (classic), with each conversation message as an
//! item whose accessible name holds sender, date, and preview.
//!
//! This module turns that text into a `MailHit`. The Windows tree walk lives in `a11y`; the
//! parsing here is pure, so it is tested on any OS.

use crate::mail::{MailHit, ThreadMessage, THREAD_MAX_MESSAGES, THREAD_MESSAGE_CHARS};

/// Outlook builds: new Outlook (`olk`), classic (`outlook`), and the web app in a browser
/// (title "Mail - Name - Outlook").
pub fn is_outlook(app: &str, title: &str) -> bool {
    let app = app.to_ascii_lowercase();
    let title = title.to_ascii_lowercase();
    app == "olk"
        || app == "outlook"
        || app == "hxoutlook"
        || title.ends_with("- outlook")
        || title.contains("- outlook -")
        || title.contains("outlook.office.com")
        || title.contains("outlook.live.com")
}

/// Text pieces read from a mail window, in tree order. Named for Outlook, where it started;
/// the same shape fits every mail app and webmail.
#[derive(Debug, Clone, Default)]
pub struct OutlookView {
    /// Window title; Outlook and webmail put the open message's subject first.
    pub title: String,
    /// Accessible name of the reading pane document (the subject in Thunderbird and others).
    pub document_name: String,
    /// The reading pane's document text (the open message, or the whole conversation).
    pub reading_pane: String,
    /// Accessible names of conversation items, e.g.
    /// "Priya, Hello Alex, please confirm..., Thu 27-11-2026 15:00".
    pub conversation_items: Vec<String>,
}

fn char_prefix(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn norm(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Subject from an Outlook window title: "Subject - Mail - Name - Outlook" or
/// "Subject - Name - Outlook".
pub fn subject_from_title(title: &str) -> String {
    let mut parts: Vec<&str> = title.split(" - ").map(str::trim).collect();
    while parts.last().is_some_and(|p| {
        let p = p.to_ascii_lowercase();
        p == "outlook"
            || p.starts_with("microsoft")
            || p.contains("browser")
            || p.contains("edge")
            || p.contains("chrome")
            || p.contains("brave")
            || p.contains("firefox")
    }) {
        parts.pop();
    }
    // Drop the account name and the folder ("Mail", "Inbox").
    if parts.len() >= 2 {
        parts.pop();
    }
    if parts.last().is_some_and(|p| {
        matches!(
            p.to_ascii_lowercase().as_str(),
            "mail" | "inbox" | "calendar"
        )
    }) {
        parts.pop();
    }
    let subject = parts.join(" - ");
    if matches!(
        subject.to_ascii_lowercase().as_str(),
        "" | "mail" | "inbox" | "outlook"
    ) {
        String::new()
    } else {
        subject
    }
}

/// Build the mail context from what the Outlook window shows. `None` if the selection isn't
/// in the reading pane (the user selected something else in Outlook, such as the folder list).
pub fn hit_from_view(view: &OutlookView, selected: &str) -> Option<MailHit> {
    let pane = view.reading_pane.trim();
    if pane.is_empty() {
        return None;
    }
    let probe = char_prefix(&norm(selected), 60);
    if !probe.is_empty() && !norm(pane).contains(&probe) {
        return None;
    }
    let (header, body) = split_reading_pane(pane);
    // Subject: a "Subject:" line in the pane, else the window title (Outlook and webmail
    // titles start with it). The reading pane's own document name is the subject in
    // Thunderbird and several other clients.
    let subject = [
        header.subject.clone(),
        view.document_name.clone(),
        subject_from_title(&view.title),
    ]
    .into_iter()
    .map(|s| s.trim().to_string())
    .find(|s| !s.is_empty() && !is_folder_title(s))
    .unwrap_or_default();
    // A conversation item's name is "sender, subject or preview, date". Items from the inbox
    // list (other emails) have the same shape, so only items that carry this message's
    // subject are treated as its thread; with no subject known, none are. The item whose
    // preview is the start of the open message is that message itself, so it isn't repeated.
    let subject_key = norm(&subject);
    let open_preview = char_prefix(&norm(body), 40);
    let thread: Vec<ThreadMessage> = view
        .conversation_items
        .iter()
        .map(|s| s.trim())
        .filter(|s| {
            let n = norm(s);
            !s.is_empty()
                && subject_key.chars().count() >= 4
                && n.contains(&subject_key)
                && (open_preview.is_empty() || !n.contains(&open_preview))
        })
        .take(THREAD_MAX_MESSAGES)
        .map(|s| ThreadMessage {
            date: String::new(),
            from: String::new(),
            subject: String::new(),
            body: char_prefix(s, THREAD_MESSAGE_CHARS),
            later: false,
        })
        .collect();
    Some(MailHit {
        subject,
        from: header.from,
        to: header.to,
        date: header.date,
        body: body.to_string(),
        // The caller names the actual app ("Gmail", "eM Client").
        source: "Outlook".into(),
        thread,
    })
}

#[derive(Debug, Default)]
struct PaneHeader {
    from: String,
    to: String,
    date: String,
    subject: String,
}

/// Names that are a folder or app view, not a message subject.
fn is_folder_title(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "inbox" | "mail" | "outlook" | "gmail" | "sent" | "drafts" | "archive" | "search"
    )
}

/// The reading pane starts with sender / recipients / date lines; split them from the body.
/// Offsets come from `split_inclusive`, so they include each line's own `\n` or `\r\n` and
/// always land on a character boundary.
fn split_reading_pane(pane: &str) -> (PaneHeader, &str) {
    let mut header = PaneHeader::default();
    let mut body_start = 0;
    let mut offset = 0;
    for line in pane.split_inclusive('\n').take(12) {
        offset += line.len();
        let l = line.trim();
        // Header names are ASCII, so their byte length is the same in `l`.
        let low = l.to_ascii_lowercase();
        let value = |name: &str| l.get(name.len()..).unwrap_or("").trim().to_string();
        if low.starts_with("from:") {
            header.from = value("from:");
        } else if low.starts_with("to:") {
            header.to = value("to:");
        } else if low.starts_with("sent:") {
            header.date = value("sent:");
        } else if low.starts_with("date:") {
            header.date = value("date:");
        } else if low.starts_with("subject:") {
            header.subject = value("subject:");
        } else if !low.starts_with("cc:") {
            continue;
        }
        body_start = offset;
    }
    (header, pane[body_start..].trim_start())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_new_classic_and_web_outlook() {
        assert!(is_outlook("olk", "Inbox - Alex - Outlook"));
        assert!(is_outlook("OUTLOOK", "Inbox - s@x.com - Outlook"));
        assert!(is_outlook(
            "msedge",
            "Mail - Alex Doe - Outlook - Microsoft Edge"
        ));
        assert!(!is_outlook("thunderbird", "Inbox - Mozilla Thunderbird"));
        assert!(!is_outlook("notepad", "outlook notes.txt - Notepad"));
    }

    #[test]
    fn subject_comes_from_the_title() {
        assert_eq!(
            subject_from_title("[CASE 9001] Billing plan - Alex Doe - Outlook"),
            "[CASE 9001] Billing plan"
        );
        assert_eq!(
            subject_from_title("Quarterly review - Mail - Alex - Outlook - Microsoft Edge"),
            "Quarterly review"
        );
        assert_eq!(subject_from_title("Inbox - Alex - Outlook"), "");
    }

    #[test]
    fn reading_pane_becomes_the_email_with_its_conversation() {
        let view = OutlookView {
            document_name: String::new(),
            title: "Billing plan - Alex - Outlook".into(),
            reading_pane: "From: Example Support <support@example.com>\nTo: Alex\nSent: 27 Nov 2026 15:00\n\nHello Alex,\nThank you for the confirmation.".into(),
            conversation_items: vec![
                "Alex Doe, Billing plan, Hi Priya, yes it was intentional, 27-11-2026 13:33"
                    .into(),
                "Example Support, Billing plan, Hello Alex, Thank you for the confirmation., 27-11-2026 15:00"
                    .into(),
                // An inbox-list row for another email: must not become part of this thread.
                "Bank, Your statement is ready, View your November statement, 27-11-2026 09:00"
                    .into(),
            ],
        };
        let hit = hit_from_view(&view, "Thank you for the confirmation").unwrap();
        assert_eq!(hit.subject, "Billing plan");
        assert_eq!(hit.from, "Example Support <support@example.com>");
        assert_eq!(hit.date, "27 Nov 2026 15:00");
        assert!(hit.body.starts_with("Hello Alex"));
        assert_eq!(hit.source, "Outlook");
        // The earlier reply is kept; the item that is the open message itself is not repeated.
        assert_eq!(hit.thread.len(), 1);
        assert!(hit.thread[0].body.contains("intentional"));
    }

    #[test]
    fn crlf_and_non_ascii_headers_do_not_break_the_split() {
        let view = OutlookView {
            document_name: String::new(),
            title: "Plan - Alex - Outlook".into(),
            reading_pane:
                "From: José Müller <jose@example.com>\r\nTo: Zoë\r\n\r\nHallo Zoë, über den Plan…"
                    .into(),
            conversation_items: Vec::new(),
        };
        let hit = hit_from_view(&view, "über den Plan").unwrap();
        assert_eq!(hit.from, "José Müller <jose@example.com>");
        assert_eq!(hit.to, "Zoë");
        assert!(hit.body.starts_with("Hallo Zoë"));
    }

    #[test]
    fn any_mail_window_subject_from_the_document_name() {
        // Thunderbird, eM Client, and others: the window title is the folder, the reading
        // pane's document is named after the message.
        let view = OutlookView {
            title: "Inbox - alex@example.com - Mozilla Thunderbird".into(),
            document_name: "Your credits are ready".into(),
            reading_pane: "Hi Alex,Welcome to Example Cloud. Your credits are now active.".into(),
            conversation_items: vec!["Bank, Your statement is ready, 09:00".into()],
        };
        let hit = hit_from_view(&view, "Welcome to Example Cloud").unwrap();
        assert_eq!(hit.subject, "Your credits are ready");
        assert!(hit.body.contains("now active"));
        // An inbox row for another email is not part of this message's thread.
        assert!(hit.thread.is_empty());
    }

    #[test]
    fn selection_outside_the_reading_pane_is_not_an_email() {
        let view = OutlookView {
            reading_pane: "Hello Alex".into(),
            ..Default::default()
        };
        assert!(hit_from_view(&view, "Junk Email").is_none());
    }
}
