//! Context layer: what else the user has open (Phase 13).
//!
//! - The window list: every visible window top to bottom, its app, category, and monitor.
//!   Protected windows (password managers, private browsing, sign-in prompts, user-listed
//!   apps) are listed as "hidden": no title, no app name beyond the category.
//! - An app classifier: process name first, then title hints, with user overrides.
//! - Small adapters where the accessibility tree and the file resolver are weak:
//!   File Explorer (current folder and selected files), terminals (the last lines of the
//!   visible buffer), code editors (the open file and its language).
//! - The browser's open tabs, from the extension.
//!
//! The result is a short text block the prompt adds as background ("open windows").

use std::collections::BTreeMap;

use aishot_core::security::denylist::PROTECTED_TITLE;
use aishot_core::security::Denylist;
use aishot_platform::windows::WindowInfo;
use serde::Serialize;

use crate::web_store::WebContextStore;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Browser,
    Editor,
    Terminal,
    Office,
    Pdf,
    Mail,
    Chat,
    Files,
    Media,
    Design,
    Other,
}

impl Category {
    pub fn label(self) -> &'static str {
        match self {
            Category::Browser => "browser",
            Category::Editor => "code editor",
            Category::Terminal => "terminal",
            Category::Office => "office",
            Category::Pdf => "PDF viewer",
            Category::Mail => "mail",
            Category::Chat => "chat",
            Category::Files => "file manager",
            Category::Media => "media",
            Category::Design => "design",
            Category::Other => "app",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "browser" => Category::Browser,
            "editor" | "code" | "ide" => Category::Editor,
            "terminal" | "shell" => Category::Terminal,
            "office" | "document" | "documents" => Category::Office,
            "pdf" | "reader" => Category::Pdf,
            "mail" | "email" => Category::Mail,
            "chat" => Category::Chat,
            "files" | "file manager" => Category::Files,
            "media" | "music" | "video" => Category::Media,
            "design" => Category::Design,
            "other" => Category::Other,
            _ => return None,
        })
    }
}

/// Process names (lower case, no `.exe` / `.app`) by category. Covers the common apps on
/// Windows, macOS, and Linux.
const APPS: &[(&str, Category)] = &[
    // Browsers
    ("chrome", Category::Browser),
    ("google chrome", Category::Browser),
    ("chromium", Category::Browser),
    ("msedge", Category::Browser),
    ("microsoft edge", Category::Browser),
    ("brave", Category::Browser),
    ("brave browser", Category::Browser),
    ("firefox", Category::Browser),
    ("vivaldi", Category::Browser),
    ("opera", Category::Browser),
    ("safari", Category::Browser),
    ("arc", Category::Browser),
    ("zen", Category::Browser),
    // Code editors and IDEs
    ("code", Category::Editor),
    ("code - insiders", Category::Editor),
    ("cursor", Category::Editor),
    ("windsurf", Category::Editor),
    ("vscodium", Category::Editor),
    ("codium", Category::Editor),
    ("antigravity", Category::Editor),
    ("kiro", Category::Editor),
    ("zed", Category::Editor),
    ("sublime_text", Category::Editor),
    ("sublime text", Category::Editor),
    ("notepad++", Category::Editor),
    ("idea64", Category::Editor),
    ("pycharm64", Category::Editor),
    ("webstorm64", Category::Editor),
    ("clion64", Category::Editor),
    ("rustrover64", Category::Editor),
    ("goland64", Category::Editor),
    ("rider64", Category::Editor),
    ("studio64", Category::Editor),
    ("devenv", Category::Editor),
    ("xcode", Category::Editor),
    ("intellij idea", Category::Editor),
    ("pycharm", Category::Editor),
    ("gedit", Category::Editor),
    ("gnome-text-editor", Category::Editor),
    ("kate", Category::Editor),
    ("notepad", Category::Editor),
    ("textedit", Category::Editor),
    // Terminals
    ("windowsterminal", Category::Terminal),
    ("cmd", Category::Terminal),
    ("powershell", Category::Terminal),
    ("pwsh", Category::Terminal),
    ("conhost", Category::Terminal),
    ("wezterm-gui", Category::Terminal),
    ("alacritty", Category::Terminal),
    ("kitty", Category::Terminal),
    ("ghostty", Category::Terminal),
    ("terminal", Category::Terminal),
    ("iterm2", Category::Terminal),
    ("warp", Category::Terminal),
    ("gnome-terminal-server", Category::Terminal),
    ("konsole", Category::Terminal),
    ("xterm", Category::Terminal),
    ("tilix", Category::Terminal),
    ("xfce4-terminal", Category::Terminal),
    ("mintty", Category::Terminal),
    // Office
    ("winword", Category::Office),
    ("excel", Category::Office),
    ("powerpnt", Category::Office),
    ("onenote", Category::Office),
    ("microsoft word", Category::Office),
    ("microsoft excel", Category::Office),
    ("microsoft powerpoint", Category::Office),
    ("soffice", Category::Office),
    ("soffice.bin", Category::Office),
    ("libreoffice", Category::Office),
    ("pages", Category::Office),
    ("numbers", Category::Office),
    ("keynote", Category::Office),
    ("wps", Category::Office),
    ("obsidian", Category::Office),
    ("notion", Category::Office),
    // PDF and e-book readers
    ("acrobat", Category::Pdf),
    ("acrord32", Category::Pdf),
    ("sumatrapdf", Category::Pdf),
    ("foxitpdfreader", Category::Pdf),
    ("preview", Category::Pdf),
    ("evince", Category::Pdf),
    ("okular", Category::Pdf),
    ("zathura", Category::Pdf),
    ("calibre", Category::Pdf),
    // Chat
    ("slack", Category::Chat),
    ("discord", Category::Chat),
    ("teams", Category::Chat),
    ("ms-teams", Category::Chat),
    ("microsoft teams", Category::Chat),
    ("telegram", Category::Chat),
    ("whatsapp", Category::Chat),
    ("signal", Category::Chat),
    ("zoom", Category::Chat),
    ("messages", Category::Chat),
    // File managers
    ("explorer", Category::Files),
    ("finder", Category::Files),
    ("nautilus", Category::Files),
    ("dolphin", Category::Files),
    ("thunar", Category::Files),
    ("nemo", Category::Files),
    // Media
    ("spotify", Category::Media),
    ("vlc", Category::Media),
    ("music", Category::Media),
    ("mpv", Category::Media),
    ("photos", Category::Media),
    // Design
    ("figma", Category::Design),
    ("photoshop", Category::Design),
    ("illustrator", Category::Design),
    ("blender", Category::Design),
    ("gimp", Category::Design),
    ("inkscape", Category::Design),
];

/// Process name without folders and extension, lower case.
pub fn process_name(win: &WindowInfo) -> String {
    let src = if win.exe_path.is_empty() {
        &win.app
    } else {
        &win.exe_path
    };
    let name = src.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
    name.strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".app"))
        .unwrap_or(&name)
        .to_string()
}

/// The category of a window: the user's override, then the process name, then mail apps,
/// then title hints (a browser showing a PDF is still a browser).
pub fn classify(win: &WindowInfo, overrides: &BTreeMap<String, String>) -> Category {
    let name = process_name(win);
    if let Some(c) = overrides.get(&name).and_then(|c| Category::parse(c)) {
        return c;
    }
    if !crate::mail::mail_app_for(Some(win)).is_empty()
        && !crate::web_store::is_browser_window(Some(win))
    {
        return Category::Mail;
    }
    if let Some((_, c)) = APPS.iter().find(|(n, _)| *n == name) {
        return *c;
    }
    let t = win.title.to_lowercase();
    if t.ends_with(".pdf") || t.contains(".pdf - ") || t.contains(".pdf — ") {
        return Category::Pdf;
    }
    Category::Other
}

/// One window in the list.
#[derive(Debug, Clone, Serialize)]
pub struct SessionWindow {
    pub app: String,
    pub title: String,
    pub category: Category,
    pub focused: bool,
    /// Protected: title and app withheld.
    pub hidden: bool,
    /// 1-based monitor number when there is more than one monitor.
    pub monitor: Option<usize>,
}

/// What the user has open.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Session {
    pub windows: Vec<SessionWindow>,
    pub tabs: Vec<crate::web_store::WebTab>,
    /// Extra detail about the active window from an adapter (folder, terminal lines, file).
    pub active_detail: Option<String>,
}

/// Most windows and tabs listed (z-order, top first).
const MAX_WINDOWS: usize = 20;
const MAX_TABS: usize = 25;
/// The block stays short: it is the lowest-priority context.
pub const SESSION_MAX_CHARS: usize = 2_500;

/// The list of open windows, the browser's tabs, and adapter detail for `active`.
pub fn session_snapshot(active: Option<&WindowInfo>, web: &WebContextStore) -> Session {
    session_from(
        aishot_platform::windows::list_windows(),
        aishot_platform::screen::monitor_placements(),
        active,
        web,
        &Default::default(),
        &Denylist::default(),
    )
}

/// [`session_snapshot`] from given windows and monitors (pure apart from the adapters).
pub fn session_from(
    windows: Vec<WindowInfo>,
    monitors: Vec<aishot_platform::screen::MonitorPlacement>,
    active: Option<&WindowInfo>,
    web: &WebContextStore,
    overrides: &BTreeMap<String, String>,
    denylist: &Denylist,
) -> Session {
    let monitor_of = |w: &WindowInfo| -> Option<usize> {
        if monitors.len() < 2 {
            return None;
        }
        let (cx, cy) = (
            w.bounds.x + w.bounds.width / 2,
            w.bounds.y + w.bounds.height / 2,
        );
        monitors
            .iter()
            .position(|m| m.contains_physical(cx, cy))
            .map(|i| i + 1)
    };
    let mut out = Vec::new();
    for w in windows.iter().take(MAX_WINDOWS * 2) {
        if out.len() >= MAX_WINDOWS {
            break;
        }
        let name = process_name(w);
        // AIShot's own windows are not part of what the user is doing.
        if name.starts_with("aishot") {
            continue;
        }
        let process = if w.exe_path.is_empty() {
            &w.app
        } else {
            &w.exe_path
        };
        let hidden = denylist.is_protected(process, &w.title);
        let focused = w.is_focused || active.is_some_and(|a| a.id != 0 && a.id == w.id);
        out.push(SessionWindow {
            app: if hidden { String::new() } else { w.app.clone() },
            title: if hidden {
                PROTECTED_TITLE.into()
            } else {
                w.title.chars().take(160).collect()
            },
            category: if hidden {
                Category::Other
            } else {
                classify(w, overrides)
            },
            focused,
            hidden,
            monitor: monitor_of(w),
        });
    }
    let active_detail = active
        .filter(|a| {
            !denylist.is_protected(
                if a.exe_path.is_empty() {
                    &a.app
                } else {
                    &a.exe_path
                },
                &a.title,
            )
        })
        .and_then(|a| adapters::detail(a, classify(a, overrides)));
    // Tabs: from the extension when it sent them, else from the front browser window's tab
    // strip (no extension needed). Private windows give none. Each tab gets the same check
    // as windows: a "Bitwarden" or sign-in tab shows only as protected.
    let mut tabs = web.tabs();
    if tabs.is_empty() {
        tabs = read_tabs(&windows, active);
    }
    let tabs = tabs
        .into_iter()
        .take(MAX_TABS)
        .map(|mut t| {
            if denylist.is_protected_tab(&t.title, &t.url) {
                t.title = PROTECTED_TITLE.into();
                t.url.clear();
            }
            t
        })
        .collect();
    Session {
        windows: out,
        tabs,
        active_detail,
    }
}

/// Tab titles of the active window if it is a browser, else of the frontmost browser window,
/// read from its tab strip. Skipped in tests (no real windows) and for private windows.
fn read_tabs(windows: &[WindowInfo], active: Option<&WindowInfo>) -> Vec<crate::web_store::WebTab> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    // Reading a tab strip costs up to about a second on a slow PC, so a window's tabs are
    // reused for 20 s.
    type TabCache = Option<(u64, Instant, Vec<crate::web_store::WebTab>)>;
    static CACHE: Mutex<TabCache> = Mutex::new(None);
    if cfg!(test) {
        return Vec::new();
    }
    let browser = active
        .filter(|a| crate::web_store::is_browser_window(Some(a)))
        .or_else(|| {
            windows
                .iter()
                .find(|w| crate::web_store::is_browser_window(Some(w)))
        });
    let Some(b) = browser else {
        return Vec::new();
    };
    if Denylist::default().is_protected(&b.app, &b.title) {
        return Vec::new();
    }
    if let Ok(c) = CACHE.lock() {
        if let Some((id, at, tabs)) = c.as_ref() {
            if *id == b.id && at.elapsed() < Duration::from_secs(20) {
                return tabs.clone();
            }
        }
    }
    let tabs: Vec<crate::web_store::WebTab> = crate::a11y::browser_tab_titles(b)
        .unwrap_or_default()
        .into_iter()
        .map(|(title, active)| crate::web_store::WebTab {
            title,
            url: String::new(),
            active,
            audible: false,
        })
        .collect();
    if let Ok(mut c) = CACHE.lock() {
        *c = Some((b.id, Instant::now(), tabs.clone()));
    }
    tabs
}

impl Session {
    /// The short text block for the prompt: other windows (not the active one, which the
    /// main context already describes), grouped by category, then browser tabs.
    pub fn to_prompt_text(&self) -> String {
        let mut lines = Vec::new();
        if let Some(d) = &self.active_detail {
            lines.push(format!("Active window detail: {d}"));
        }
        let others: Vec<&SessionWindow> = self.windows.iter().filter(|w| !w.focused).collect();
        if !others.is_empty() {
            lines.push("Other open windows (front to back):".into());
            for w in others {
                let mon = w
                    .monitor
                    .map(|m| format!(" [monitor {m}]"))
                    .unwrap_or_default();
                if w.hidden {
                    lines.push(format!("- {}{mon}", PROTECTED_TITLE));
                } else {
                    lines.push(format!(
                        "- {}: {} ({}){mon}",
                        w.category.label(),
                        w.title,
                        w.app
                    ));
                }
            }
        }
        if !self.tabs.is_empty() {
            lines.push("Browser tabs:".into());
            for t in &self.tabs {
                let host = t
                    .url
                    .split("://")
                    .nth(1)
                    .and_then(|r| r.split('/').next())
                    .unwrap_or("");
                let mut flags = Vec::new();
                if t.active {
                    flags.push("active");
                }
                if t.audible {
                    flags.push("playing audio");
                }
                let flags = if flags.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", flags.join(", "))
                };
                lines.push(if host.is_empty() {
                    format!("- {}{flags}", t.title)
                } else {
                    format!("- {} ({host}){flags}", t.title)
                });
            }
        }
        let mut text = lines.join("\n");
        if text.chars().count() > SESSION_MAX_CHARS {
            let cut: String = text.chars().take(SESSION_MAX_CHARS).collect();
            text = match cut.rfind('\n') {
                Some(i) => format!("{}\n…", &cut[..i]),
                None => cut,
            };
        }
        text
    }
}

/// Per-category adapters: one short line of detail about the active window.
pub mod adapters {
    use super::Category;
    use aishot_platform::windows::WindowInfo;

    pub fn detail(win: &WindowInfo, cat: Category) -> Option<String> {
        match cat {
            Category::Files => files(win),
            Category::Terminal => terminal(win),
            Category::Editor => editor(win),
            _ => None,
        }
    }

    /// Language of a source file from its extension.
    pub fn language(file: &str) -> Option<&'static str> {
        let ext = file.rsplit('.').next()?.to_ascii_lowercase();
        Some(match ext.as_str() {
            "rs" => "Rust",
            "py" => "Python",
            "js" | "mjs" | "cjs" => "JavaScript",
            "ts" | "mts" => "TypeScript",
            "tsx" => "TypeScript (React)",
            "jsx" => "JavaScript (React)",
            "go" => "Go",
            "java" => "Java",
            "kt" | "kts" => "Kotlin",
            "swift" => "Swift",
            "c" | "h" => "C",
            "cpp" | "cc" | "cxx" | "hpp" => "C++",
            "cs" => "C#",
            "rb" => "Ruby",
            "php" => "PHP",
            "sh" | "bash" | "zsh" => "shell",
            "ps1" => "PowerShell",
            "sql" => "SQL",
            "html" | "htm" => "HTML",
            "css" | "scss" => "CSS",
            "json" => "JSON",
            "yaml" | "yml" => "YAML",
            "toml" => "TOML",
            "md" | "markdown" => "Markdown",
            "tex" => "LaTeX",
            "dart" => "Dart",
            "lua" => "Lua",
            "r" => "R",
            "ipynb" => "Jupyter notebook",
            "vue" => "Vue",
            "svelte" => "Svelte",
            _ => return None,
        })
    }

    /// VS Code family and most editors title windows "file - folder - App"; JetBrains uses
    /// "project – file". The first segment that looks like a file name is the open file.
    pub fn editor(win: &WindowInfo) -> Option<String> {
        let parts: Vec<String> = win
            .title
            .replace(" – ", " - ")
            .replace(" — ", " - ")
            .split(" - ")
            .map(|p| {
                p.trim()
                    .trim_start_matches(['●', '•', '*'])
                    .trim()
                    .to_string()
            })
            .collect();
        let pos = parts
            .iter()
            .position(|p| !p.contains(' ') && p.contains('.') && language(p).is_some())?;
        let file = parts[pos].clone();
        // VS Code family: "file - folder - App" (folder after the file). JetBrains:
        // "project - file" (project before). The app's own name is the last segment.
        let last = parts.len() - 1;
        let folder = if pos + 1 < last {
            Some(parts[pos + 1].clone())
        } else if pos > 0 && pos == last {
            Some(parts[pos - 1].clone())
        } else {
            None
        }
        .filter(|f| !f.is_empty() && f.chars().count() <= 60);
        let lang = language(&file).unwrap_or("text");
        Some(match folder {
            Some(f) => format!("editing {file} ({lang}) in project \"{f}\""),
            None => format!("editing {file} ({lang})"),
        })
    }

    /// The last lines of the terminal's visible text (accessibility text of the window).
    pub fn terminal(win: &WindowInfo) -> Option<String> {
        let snap = crate::a11y::window_snapshot(win)?;
        let text = snap.text_under(snap.main_content(), 20_000);
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim_end)
            .filter(|l| !l.trim().is_empty())
            .collect();
        if lines.is_empty() {
            return None;
        }
        let tail = &lines[lines.len().saturating_sub(15)..];
        Some(format!("terminal, last lines:\n{}", tail.join("\n")))
    }

    /// File Explorer: the folder and selected items of this window.
    pub fn files(win: &WindowInfo) -> Option<String> {
        #[cfg(windows)]
        {
            let (folder, selected) = super::explorer::folder_view(win.id as isize, &win.title)?;
            Some(describe_folder(&folder, &selected))
        }
        #[cfg(not(windows))]
        {
            let _ = win;
            None
        }
    }

    pub fn describe_folder(folder: &str, selected: &[String]) -> String {
        if selected.is_empty() {
            format!("folder {folder}")
        } else {
            let shown: Vec<&str> = selected.iter().take(10).map(String::as_str).collect();
            let more = selected.len().saturating_sub(shown.len());
            format!(
                "folder {folder}, selected: {}{}",
                shown.join(", "),
                if more > 0 {
                    format!(" and {more} more")
                } else {
                    String::new()
                }
            )
        }
    }
}

#[cfg(windows)]
mod explorer {
    //! File Explorer's current folder and selection through the Shell's window list
    //! (`IShellWindows`), on a worker thread with a time limit (about 500 ms measured).

    use windows::core::{Interface, BSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IDispatch, CLSCTX_LOCAL_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{
        Folder2, FolderItem, IShellFolderViewDual, IShellWindows, IWebBrowser2, ShellWindows,
    };

    /// `title` is the Explorer window's title: on Windows 11 every tab of a window shares its
    /// HWND, and the window title is the active tab's folder name.
    pub fn folder_view(hwnd: isize, title: &str) -> Option<(String, Vec<String>)> {
        let title = title.to_string();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("aishot-explorer".into())
            .spawn(move || {
                let _ = tx.send(read(hwnd, &title));
            })
            .ok()?;
        rx.recv_timeout(std::time::Duration::from_millis(900))
            .ok()
            .flatten()
    }

    struct Com(bool);
    impl Drop for Com {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: pairs with the successful CoInitializeEx in `read` on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }

    fn read(hwnd: isize, title: &str) -> Option<(String, Vec<String>)> {
        // SAFETY: COM calls on this thread's apartment; every interface is released on drop.
        unsafe {
            let _com = Com(CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok());
            let windows: IShellWindows =
                CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER).ok()?;
            let n = windows.Count().ok()?;
            // Tabs of this window; the one whose folder name is the window title is the
            // visible one (else the first).
            let mut tabs: Vec<IWebBrowser2> = Vec::new();
            for i in 0..n.min(64) {
                let Ok(disp) = windows.Item(&VARIANT::from(i)) else {
                    continue;
                };
                let Ok(browser) = disp.cast::<IWebBrowser2>() else {
                    continue;
                };
                if browser.HWND().ok().map(|h| h.0 as isize) == Some(hwnd) {
                    tabs.push(browser);
                }
            }
            let t = title.trim().to_lowercase();
            let pick = tabs
                .iter()
                .position(|b| {
                    b.LocationName()
                        .map(|n| {
                            let n = n.to_string().to_lowercase();
                            !n.is_empty() && (t == n || t.starts_with(&format!("{n} - ")))
                        })
                        .unwrap_or(false)
                })
                .unwrap_or(0);
            {
                let browser = tabs.get(pick)?;
                let doc: IDispatch = browser.Document().ok()?;
                let view: IShellFolderViewDual = doc.cast().ok()?;
                let folder: Folder2 = view.Folder().ok()?.cast().ok()?;
                let path = folder.Self_().ok()?.Path().ok()?.to_string();
                let mut selected = Vec::new();
                if let Ok(items) = view.SelectedItems() {
                    let count = items.Count().unwrap_or(0);
                    for j in 0..count.min(50) {
                        if let Ok(item) = items.Item(&VARIANT::from(j)) {
                            let item: FolderItem = item;
                            let name: BSTR = item.Name().unwrap_or_default();
                            selected.push(name.to_string());
                        }
                    }
                }
                Some((path, selected))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(app: &str, title: &str) -> WindowInfo {
        WindowInfo {
            app: app.into(),
            title: title.into(),
            ..Default::default()
        }
    }

    #[test]
    fn classifies_by_process_then_title_with_overrides() {
        let none = BTreeMap::new();
        assert_eq!(classify(&win("msedge", "News"), &none), Category::Browser);
        assert_eq!(
            classify(&win("Code", "main.rs - aishot - Visual Studio Code"), &none),
            Category::Editor
        );
        assert_eq!(
            classify(&win("WindowsTerminal", "pwsh"), &none),
            Category::Terminal
        );
        assert_eq!(
            classify(&win("WINWORD", "Report - Word"), &none),
            Category::Office
        );
        assert_eq!(
            classify(&win("thunderbird", "Inbox"), &none),
            Category::Mail
        );
        assert_eq!(
            classify(&win("explorer", "Downloads"), &none),
            Category::Files
        );
        assert_eq!(
            classify(&win("someviewer", "paper.pdf - Viewer"), &none),
            Category::Pdf
        );
        assert_eq!(
            classify(&win("unknownapp", "Hello"), &none),
            Category::Other
        );
        let mut o = BTreeMap::new();
        o.insert("unknownapp".to_string(), "chat".to_string());
        assert_eq!(
            classify(&win("unknownapp.exe", "Hello"), &o),
            Category::Chat
        );
    }

    #[test]
    fn protected_windows_are_listed_as_hidden() {
        let windows = vec![
            WindowInfo {
                is_focused: true,
                ..win("code", "main.rs - aishot - Visual Studio Code")
            },
            win("keepassxc", "Passwords.kdbx - KeePassXC"),
            win("msedge", "Bank statement - [InPrivate] - Microsoft Edge"),
            win("aishot-desktop", "AIShot"),
            win("spotify", "Song - Artist"),
        ];
        let s = session_from(
            windows,
            Vec::new(),
            None,
            &WebContextStore::new(),
            &BTreeMap::new(),
            &Denylist::default(),
        );
        assert_eq!(s.windows.len(), 4, "AIShot's own window is skipped");
        let text = s.to_prompt_text();
        assert!(!text.contains("KeePassXC") && !text.contains("Passwords.kdbx"));
        assert!(!text.contains("Bank statement"));
        assert_eq!(text.matches(PROTECTED_TITLE).count(), 2);
        assert!(text.contains("media: Song - Artist (spotify)"));
        // The focused window is the main context, not repeated here.
        assert!(!text.contains("main.rs - aishot"));
    }

    #[test]
    fn monitors_numbered_only_with_several() {
        use aishot_platform::screen::MonitorPlacement;
        let m = |x| MonitorPlacement {
            x,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
        };
        let mut w = win("spotify", "Song");
        w.bounds = aishot_platform::windows::WindowBounds {
            x: 2000,
            y: 100,
            width: 800,
            height: 600,
        };
        let one = session_from(
            vec![w.clone()],
            vec![m(0)],
            None,
            &WebContextStore::new(),
            &BTreeMap::new(),
            &Denylist::default(),
        );
        assert_eq!(one.windows[0].monitor, None);
        let two = session_from(
            vec![w],
            vec![m(0), m(1920)],
            None,
            &WebContextStore::new(),
            &BTreeMap::new(),
            &Denylist::default(),
        );
        assert_eq!(two.windows[0].monitor, Some(2));
    }

    #[test]
    fn tabs_and_length_cap() {
        let store = WebContextStore::new();
        store.push(crate::web_store::WebContextMessage {
            kind: "aishot-tabs".into(),
            tabs: (0..40)
                .map(|i| crate::web_store::WebTab {
                    title: format!("Tab number {i} about a long topic name here"),
                    url: format!("https://example.com/p{i}?secret=1"),
                    active: i == 3,
                    audible: false,
                })
                .collect(),
            ..Default::default()
        });
        let s = session_from(
            Vec::new(),
            Vec::new(),
            None,
            &store,
            &BTreeMap::new(),
            &Denylist::default(),
        );
        assert_eq!(s.tabs.len(), MAX_TABS);
        // Password-manager and sign-in tabs are masked like windows.
        let vault = WebContextStore::new();
        vault.push(crate::web_store::WebContextMessage {
            kind: "aishot-tabs".into(),
            tabs: vec![
                crate::web_store::WebTab {
                    title: "Bitwarden Web Vault".into(),
                    url: "https://vault.bitwarden.com/".into(),
                    ..Default::default()
                },
                crate::web_store::WebTab {
                    title: "Recipes for dinner".into(),
                    url: "https://food.example.com/".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        let t = session_from(
            Vec::new(),
            Vec::new(),
            None,
            &vault,
            &BTreeMap::new(),
            &Denylist::default(),
        )
        .to_prompt_text();
        assert!(!t.contains("Bitwarden") && !t.contains("vault.bitwarden"));
        assert!(t.contains(PROTECTED_TITLE) && t.contains("Recipes for dinner"));
        let text = s.to_prompt_text();
        assert!(text.contains("(example.com) [active]"));
        assert!(!text.contains("secret"));
        assert!(text.chars().count() <= SESSION_MAX_CHARS + 2);
    }

    #[test]
    fn editor_titles_give_file_language_and_project() {
        let d = adapters::editor(&win("Code", "● main.rs - aishot - Visual Studio Code")).unwrap();
        assert_eq!(d, "editing main.rs (Rust) in project \"aishot\"");
        let d = adapters::editor(&win("pycharm64", "shop – views.py")).unwrap();
        assert!(d.starts_with("editing views.py (Python)"), "{d}");
        assert!(adapters::editor(&win("Code", "Welcome - Visual Studio Code")).is_none());
        assert_eq!(
            adapters::describe_folder(r"C:\Docs", &["a.pdf".into(), "b.txt".into()]),
            r"folder C:\Docs, selected: a.pdf, b.txt"
        );
    }
}
