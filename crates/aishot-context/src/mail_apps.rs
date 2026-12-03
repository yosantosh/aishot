//! Which window is an email app, and how AIShot reads its mail.
//!
//! Desktop apps are recognized by their process name only (window titles misfire: a file
//! named "outlook notes.txt" is not Outlook). Webmail is recognized by the browser tab title,
//! because the process is just the browser.
//!
//! Every mail app gets the same three-step treatment in `ContextResolver`:
//! 1. its own mail store when it has a readable one (Thunderbird index, Apple Mail index,
//!    Outlook for Mac cache, Mailspring database, Evolution/Geary/KMail maildirs), with the
//!    whole thread;
//! 2. otherwise, or when the store doesn't have the message yet, the open message read from
//!    the window over accessibility (UI Automation on Windows, AT-SPI on Linux, AX on macOS);
//! 3. the browser extension for webmail, when installed (Phase 11), else step 2.

/// How AIShot reads mail for an app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailSource {
    /// Thunderbird / Betterbird: global index, then decoded mbox.
    Thunderbird,
    /// Apple Mail: Envelope Index + .emlx.
    AppleMail,
    /// Outlook: Outlook for Mac's profile cache on macOS; the window on Windows.
    Outlook,
    /// Mailspring: its SQLite database.
    Mailspring,
    /// Apps whose store isn't readable or isn't supported yet: read the open message from
    /// the window (eM Client, Mailbird, Spark, Windows Mail, Evolution, Geary, KMail, ...).
    Window,
}

/// A known mail app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MailApp {
    /// Shown in answers and logs.
    pub name: &'static str,
    pub source: MailSource,
}

/// Desktop mail apps by process name (lower case, without `.exe` / `.app`). Covers the common
/// clients on Windows, macOS, and Linux.
const DESKTOP_APPS: &[(&str, &str, MailSource)] = &[
    ("thunderbird", "Thunderbird", MailSource::Thunderbird),
    ("betterbird", "Betterbird", MailSource::Thunderbird),
    ("mail", "Apple Mail", MailSource::AppleMail),
    ("olk", "Outlook", MailSource::Outlook),
    ("outlook", "Outlook", MailSource::Outlook),
    ("microsoft outlook", "Outlook", MailSource::Outlook),
    ("hxoutlook", "Windows Mail", MailSource::Window),
    ("mailspring", "Mailspring", MailSource::Mailspring),
    ("mailclient", "eM Client", MailSource::Window),
    ("emclient", "eM Client", MailSource::Window),
    ("mailbird", "Mailbird", MailSource::Window),
    ("spark", "Spark", MailSource::Window),
    ("spark desktop", "Spark", MailSource::Window),
    ("airmail", "Airmail", MailSource::Window),
    ("airmail 5", "Airmail", MailSource::Window),
    ("canary mail", "Canary Mail", MailSource::Window),
    ("mimestream", "Mimestream", MailSource::Window),
    ("postbox", "Postbox", MailSource::Thunderbird),
    ("evolution", "Evolution", MailSource::Window),
    ("geary", "Geary", MailSource::Window),
    ("kmail", "KMail", MailSource::Window),
    ("claws-mail", "Claws Mail", MailSource::Window),
    ("sylpheed", "Sylpheed", MailSource::Window),
    ("tutanota-desktop", "Tuta", MailSource::Window),
    ("tuta mail", "Tuta", MailSource::Window),
    ("proton mail", "Proton Mail", MailSource::Window),
    ("protonmail", "Proton Mail", MailSource::Window),
    ("hey", "HEY", MailSource::Window),
    ("superhuman", "Superhuman", MailSource::Window),
];

/// Webmail by browser tab title. Titles look like "Inbox (3) - alex@gmail.com - Gmail" or
/// "Mail - Alex Doe - Outlook". Each marker must be the title's last part.
const WEBMAIL_TITLES: &[(&str, &str)] = &[
    ("gmail", "Gmail"),
    ("outlook", "Outlook on the web"),
    ("yahoo mail", "Yahoo Mail"),
    ("proton mail", "Proton Mail"),
    ("zoho mail", "Zoho Mail"),
    ("icloud mail", "iCloud Mail"),
    ("fastmail", "Fastmail"),
    ("tuta", "Tuta"),
    ("aol mail", "AOL Mail"),
    ("gmx", "GMX"),
    ("mail.com", "mail.com"),
    ("yandex mail", "Yandex Mail"),
    ("roundcube webmail", "Roundcube"),
];

fn process_name(app: &str, exe_path: &str) -> String {
    let source = if app.is_empty() { exe_path } else { app };
    let base = source
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(source)
        .trim()
        .to_lowercase();
    base.strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".app"))
        .unwrap_or(&base)
        .to_string()
}

/// A desktop mail app, by its process.
pub fn desktop_app(app: &str, exe_path: &str) -> Option<MailApp> {
    let name = process_name(app, exe_path);
    // macOS bundle ids ("com.apple.mail") and Linux app ids ("org.gnome.Evolution").
    let id_name = name.rsplit('.').next().unwrap_or(&name);
    DESKTOP_APPS
        .iter()
        .find(|(proc, _, _)| *proc == name || (name.contains('.') && *proc == id_name))
        .map(|&(_, name, source)| MailApp { name, source })
}

/// Webmail open in a browser tab, by the browser window title (browser name removed).
pub fn webmail(title: &str) -> Option<MailApp> {
    let mut parts: Vec<String> = title
        .split([' ', '\u{2013}', '\u{2014}'])
        .collect::<Vec<_>>()
        .join(" ")
        .split(" - ")
        .map(|p| p.trim().to_lowercase())
        .filter(|p| !p.is_empty())
        .collect();
    // Drop the browser's own suffix ("Google Chrome", "Microsoft Edge", "Brave", ...).
    while parts.last().is_some_and(|p| {
        [
            "chrome", "chromium", "edge", "brave", "firefox", "opera", "vivaldi", "safari", "arc",
        ]
        .iter()
        .any(|b| p.contains(b))
            || p.starts_with("profile ")
            || p.starts_with("personal")
            || p.starts_with("work")
    }) {
        parts.pop();
    }
    let last = parts.last()?;
    WEBMAIL_TITLES
        .iter()
        .find(|(marker, _)| last == marker)
        .map(|&(_, name)| MailApp {
            name,
            source: MailSource::Window,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_apps_on_all_platforms() {
        let app = |a: &str, p: &str| desktop_app(a, p).map(|m| (m.name, m.source));
        assert_eq!(
            app("", r"C:\Program Files\Mozilla Thunderbird\thunderbird.exe"),
            Some(("Thunderbird", MailSource::Thunderbird))
        );
        assert_eq!(app("olk", ""), Some(("Outlook", MailSource::Outlook)));
        assert_eq!(app("OUTLOOK", ""), Some(("Outlook", MailSource::Outlook)));
        assert_eq!(
            app("MailClient", ""),
            Some(("eM Client", MailSource::Window))
        );
        assert_eq!(app("Mail", ""), Some(("Apple Mail", MailSource::AppleMail)));
        assert_eq!(
            app("Microsoft Outlook", "/Applications/Microsoft Outlook.app"),
            Some(("Outlook", MailSource::Outlook))
        );
        assert_eq!(
            app("org.gnome.Evolution", ""),
            Some(("Evolution", MailSource::Window))
        );
        assert_eq!(app("geary", ""), Some(("Geary", MailSource::Window)));
        assert_eq!(app("kmail", ""), Some(("KMail", MailSource::Window)));
        // Not mail apps, whatever the title says.
        assert_eq!(app("notepad", ""), None);
        assert_eq!(app("code", ""), None);
        assert_eq!(app("mailcheck-tool", ""), None);
    }

    #[test]
    fn webmail_by_tab_title() {
        let web = |t: &str| webmail(t).map(|m| m.name);
        assert_eq!(
            web("Inbox (3) - alex@gmail.com - Gmail - Google Chrome"),
            Some("Gmail")
        );
        assert_eq!(
            web("Billing plan - alex@example.com - Gmail - Brave"),
            Some("Gmail")
        );
        assert_eq!(
            web("Mail - Alex Doe - Outlook - Work - Microsoft\u{200b} Edge"),
            Some("Outlook on the web")
        );
        assert_eq!(
            web("Inbox | Proton Mail - Proton Mail - Firefox"),
            Some("Proton Mail")
        );
        assert_eq!(
            web("(2) Yahoo Mail - Yahoo Mail - Opera"),
            Some("Yahoo Mail")
        );
        // A page that merely mentions mail is not webmail.
        assert_eq!(
            web("How to set up Gmail filters - Google Search - Google Chrome"),
            None
        );
        assert_eq!(web("Outlook tips for students - YouTube - Brave"), None);
        assert_eq!(web("Rust docs - Google Chrome"), None);
    }
}
