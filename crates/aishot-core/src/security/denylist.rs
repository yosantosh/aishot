//! Protected apps and windows: AIShot never reads, captures, or sends their content.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protection {
    /// Normal app: context may be read.
    Allowed,
    /// Password manager, banking app, private browsing, or a user-listed app.
    /// The window title is shown as "Protected app" and no content is read or sent.
    Protected,
}

/// Built-in protected process names (lowercase, without `.exe`).
const DEFAULT_PROCESSES: &[&str] = &[
    "1password",
    "bitwarden",
    "keepass",
    "keepassxc",
    "keepassx",
    "lastpass",
    "dashlane",
    "enpass",
    "nordpass",
    "roboform",
    "proton pass",
    "protonpass",
    "keeper",
    "passwords",
    "keychain access",
    "credentialuibroker",
    "consent",
    "logonui",
    "lockapp",
];

/// Window title fragments that mark private browsing or sign-in prompts (lowercase).
const DEFAULT_TITLE_MARKERS: &[&str] = &[
    "inprivate",
    "incognito",
    "private browsing",
    "private window",
    "password manager",
    "windows security",
    "credential manager",
    "user account control",
];

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Denylist {
    /// Extra process names the user added (case-insensitive, `.exe` optional).
    pub processes: Vec<String>,
    /// Extra window-title fragments the user added (case-insensitive).
    pub title_markers: Vec<String>,
}

fn normalize_process(name: &str) -> String {
    let base = name
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(name)
        .trim()
        .to_lowercase();
    base.strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".app"))
        .unwrap_or(&base)
        .to_string()
}

impl Denylist {
    /// Decide whether an app's content may be read. `process` may be a name or a full path.
    pub fn check(&self, process: &str, window_title: &str) -> Protection {
        let proc = normalize_process(process);
        let title = window_title.to_lowercase();
        let proc_hit = DEFAULT_PROCESSES.iter().any(|p| proc == *p)
            || self.processes.iter().any(|p| normalize_process(p) == proc);
        let title_hit = DEFAULT_TITLE_MARKERS.iter().any(|m| title.contains(m))
            || self
                .title_markers
                .iter()
                .filter(|m| !m.trim().is_empty())
                .any(|m| title.contains(&m.to_lowercase()));
        if proc_hit || title_hit {
            Protection::Protected
        } else {
            Protection::Allowed
        }
    }

    pub fn is_protected(&self, process: &str, window_title: &str) -> bool {
        self.check(process, window_title) == Protection::Protected
    }

    /// A browser tab (web vaults have no process of their own): the title markers, plus the
    /// password-manager names appearing in the tab title ("Bitwarden Web Vault").
    pub fn is_protected_tab(&self, title: &str, url: &str) -> bool {
        let t = title.to_lowercase();
        let named = DEFAULT_PROCESSES
            .iter()
            .filter(|p| p.len() >= 6)
            .chain(["vault", "sign in", "log in", "login"].iter())
            .any(|p| t.contains(p));
        named || self.is_protected("", title) || self.is_protected("", url)
    }
}

/// Title shown in context and history instead of a protected window's real title.
pub const PROTECTED_TITLE: &str = "Protected app";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_managers_are_protected_by_name_or_path() {
        let d = Denylist::default();
        assert!(d.is_protected("Bitwarden.exe", "Vault"));
        assert!(d.is_protected(r"C:\Program Files\KeePassXC\KeePassXC.exe", "db.kdbx"));
        assert!(d.is_protected("/Applications/1Password.app", "1Password"));
    }

    #[test]
    fn private_browsing_windows_are_protected_by_title() {
        let d = Denylist::default();
        assert!(d.is_protected("msedge", "New tab - [InPrivate] - Microsoft Edge"));
        assert!(d.is_protected("chrome", "New Tab - Google Chrome (Incognito)"));
        assert!(d.is_protected("firefox", "Mozilla Firefox Private Browsing"));
    }

    #[test]
    fn normal_apps_are_allowed() {
        let d = Denylist::default();
        assert!(!d.is_protected("notepad.exe", "notes.txt - Notepad"));
        assert!(!d.is_protected("chrome", "Rust docs - Google Chrome"));
        assert!(!d.is_protected("keepnotes", "Shopping list"));
    }

    #[test]
    fn user_entries_extend_the_list() {
        let d = Denylist {
            processes: vec!["MyBank.exe".into()],
            title_markers: vec!["Payroll".into(), "  ".into()],
        };
        assert!(d.is_protected("mybank", "Accounts"));
        assert!(d.is_protected("excel", "Payroll 2026.xlsx - Excel"));
        assert!(!d.is_protected("excel", "Budget.xlsx - Excel"));
    }
}
