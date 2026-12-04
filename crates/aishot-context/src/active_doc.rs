//! Context layer L2: which file is open in the active window, and the right part of it.
//!
//! Sources, most exact first:
//! - Browsers: the address bar, when it holds a local file (PDFs opened in Edge, Chrome,
//!   Brave, Firefox). Nothing else, because a web page controls its own title.
//! - macOS: the focused window's `AXDocument` (Preview, TextEdit, Office for Mac, ...).
//! - Linux and macOS: files the process has open or was started with (`/proc`, `lsof`).
//! - The app's own recent-files list, matched to the window title: LibreOffice (every OS),
//!   Microsoft Office and Acrobat (Windows registry).
//! - The OS recent-files list, when the title holds the full file name: the Windows Recent
//!   folder, Linux `recently-used.xbel`.
//! - A file of that name in Documents, Desktop, or Downloads.
//!
//! Mail windows are skipped: the mail readers handle them, and a subject can look like a file
//! name.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aishot_core::doc_context::{self, DocUnits, Kind};
use aishot_core::prompt::SourceContext;
use aishot_core::security::fs::join_inside;

use aishot_platform::windows::WindowInfo;

pub const MAX_DOC_BYTES: u64 = 80 * 1024 * 1024;

pub const READABLE_EXTS: &[&str] = &[
    "pdf", "epub", "rtf", "ipynb", "djvu", "xlsx", "xlsm", "ods", "csv", "tsv", "docx", "odt",
    "odp", "pptx", "md", "markdown", "txt", "rst", "tex", "py", "js", "jsx", "ts", "tsx", "go",
    "rs", "c", "cpp", "h", "hpp", "java", "kt", "sh", "json", "yaml", "yml", "toml", "xml", "html",
    "css", "sql",
];

/// Folders whose files a process keeps open without the user opening them (caches, browser
/// profiles, temp files). Used for the open-files scan, not for explicit sources.
const IGNORE_PARTS: &[&str] = &[
    "/.cache/",
    "/.local/share/Trash/",
    "/.local/share/aishot/",
    "/.mozilla/",
    "/node_modules/",
    "/__pycache__/",
    "/.git/",
    "/usr/share/",
    "/usr/lib/",
    // macOS app data (iCloud Drive's `~/Library/Mobile Documents/` is user files, kept).
    "/Library/Caches/",
    "/Library/Application Support/",
    "/Library/Containers/",
    "/Library/Group Containers/",
    "/Library/Preferences/",
    "/Library/Logs/",
    "/Library/Saved Application State/",
    "/private/var/folders/",
    "/System/",
    "/Applications/",
    "\\AppData\\Local\\Temp\\",
    "\\node_modules\\",
    "\\.git\\",
];

/// A UNC path (`\\server\share`, `\\?\UNC\...`, `//server`). Opening one can send the user's
/// Windows credentials to that server, so no source may return one.
fn is_network_path(s: &str) -> bool {
    match s.strip_prefix(r"\\?\") {
        Some(rest) => rest
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("UNC\\")),
        None => s.starts_with(r"\\") || s.starts_with("//"),
    }
}

/// A mapped network drive (`Z:\` on an SMB share): checked before any file call, because
/// touching it connects to the server and can stall for seconds when it is offline.
fn on_network_drive(s: &str) -> bool {
    #[cfg(windows)]
    {
        let b = s.as_bytes();
        if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            const DRIVE_REMOTE: u32 = 4;
            let root = windows::core::HSTRING::from(format!("{}:\\", b[0] as char));
            // SAFETY: reads the drive type of a root path; no file is touched.
            return unsafe { windows::Win32::Storage::FileSystem::GetDriveTypeW(&root) }
                == DRIVE_REMOTE;
        }
        false
    }
    #[cfg(not(windows))]
    {
        let _ = s;
        false
    }
}

/// A local file AIShot can read: absolute, not on the network, a readable type, not empty,
/// at most `MAX_DOC_BYTES`, and not AIShot's own data.
pub fn is_openable(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let s = path.to_string_lossy();
    if is_network_path(&s) || on_network_drive(&s) {
        return false;
    }
    let Some(ext) = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
    else {
        return false;
    };
    if !READABLE_EXTS.contains(&ext.as_str()) {
        return false;
    }
    if let Ok(data) = std::fs::canonicalize(aishot_core::db::data_dir()) {
        if std::fs::canonicalize(path).is_ok_and(|p| p.starts_with(&data)) {
            return false;
        }
    }
    match std::fs::metadata(path) {
        Ok(m) => m.is_file() && m.len() > 0 && m.len() <= MAX_DOC_BYTES,
        Err(_) => false,
    }
}

/// [`is_openable`], and not in a cache or temp folder (for the open-files scan).
pub fn is_readable_user_file(path: &Path) -> bool {
    let s = path.to_string_lossy();
    !IGNORE_PARTS.iter().any(|p| s.contains(p)) && is_openable(path)
}

/// Extract likely document/code filename candidates from a window title (e.g. `"engine.rs - aishot - Antigravity"`).
pub fn title_filename_candidates(window_title: &str) -> Vec<String> {
    let mut out = Vec::new();
    for sep in [" - ", " — ", " | ", " · "] {
        for seg in window_title.split(sep) {
            let trimmed = clean_segment(seg);
            if trimmed.contains('.') && trimmed.len() <= 160 && !trimmed.contains("://") {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

/// One title segment without unsaved-change markers ("*notes.txt", "● main.rs") or a trailing
/// "[Read-Only]" / "[Compatibility Mode]".
fn clean_segment(seg: &str) -> &str {
    let mut s = seg
        .trim()
        .trim_start_matches(['*', '●', '•'])
        .trim()
        .trim_matches(|c| c == '"' || c == '\'');
    while let Some(i) = s.rfind(" [").filter(|_| s.ends_with(']')) {
        s = s[..i].trim_end();
    }
    s
}

/// Title segments, lower-cased and cleaned.
fn title_segments(title: &str) -> Vec<String> {
    let mut segs = vec![title.to_string()];
    for sep in [" - ", " — ", " | ", " · "] {
        segs = segs
            .iter()
            .flat_map(|s| s.split(sep).map(str::to_string).collect::<Vec<_>>())
            .collect();
    }
    segs.iter()
        .map(|s| clean_segment(s).to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

/// How well `path` matches the window title: 2 = a title segment is the file name, 1 = the
/// first segment is the name without its extension ("report - Word"), 0 = no match.
fn title_match(title: &str, path: &Path) -> u8 {
    let segs = title_segments(title);
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();
    if name.is_empty() {
        0
    } else if segs.contains(&name) {
        2
    } else if segs.first().is_some_and(|s| *s == stem) {
        1
    } else {
        0
    }
}

/// `file:///C:/a%20b.pdf`, `C:/a b.pdf` (Windows) or `file:///home/a.pdf`, `/home/a.pdf` to a
/// local path. Anything else (web URLs, `file://server/...`) is `None`.
pub fn path_from_location(s: &str) -> Option<PathBuf> {
    let s = s.trim();
    let raw = match s.get(..7).filter(|p| p.eq_ignore_ascii_case("file://")) {
        Some(_) => {
            // `#page=3` and `?query` are not part of the path.
            let rest = s[7..].split(['#', '?']).next().unwrap_or("");
            percent_decode(rest.strip_prefix("localhost").unwrap_or(rest))?
        }
        None => s.to_string(),
    };
    #[cfg(windows)]
    {
        let r = raw
            .strip_prefix('/')
            .filter(|r| r.as_bytes().get(1) == Some(&b':'))
            .unwrap_or(&raw);
        let b = r.as_bytes();
        (b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\'))
            .then(|| PathBuf::from(r.replace('/', "\\")))
    }
    #[cfg(not(windows))]
    {
        (raw.starts_with('/') && !raw.starts_with("//")).then(|| PathBuf::from(raw))
    }
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Paths in source order, deduplicated by their canonical form. `exact` marks paths the app
/// itself reported (address bar, `AXDocument`, open handles); the others were matched by name.
#[derive(Default)]
struct Found {
    paths: Vec<(PathBuf, bool)>,
    seen: HashSet<PathBuf>,
}

impl Found {
    fn push(&mut self, p: PathBuf, check: fn(&Path) -> bool, exact: bool) {
        if !check(&p) {
            return;
        }
        let real = std::fs::canonicalize(&p).unwrap_or(p);
        // Canonical form of a mapped network drive is `\\?\UNC\...`: check again.
        if is_network_path(&real.to_string_lossy()) {
            return;
        }
        if self.seen.insert(real.clone()) {
            self.paths.push((real, exact));
        }
    }
}

/// The file open in a window, parsed, with the viewer's current page when it reports one.
pub struct OpenDoc {
    pub path: PathBuf,
    pub doc: Arc<DocUnits>,
    /// 0-based page from the viewer's page box (browser PDF viewers on Windows).
    pub page_hint: Option<usize>,
    /// The app reported this file itself; `false` when it was matched by name from a
    /// recent-files list or folder, so it may be an older copy or a different file.
    pub exact: bool,
}

/// Terminals: a program running inside sets the title (escape codes), so it never names a file.
fn is_terminal(app: &str) -> bool {
    matches!(
        app,
        "windowsterminal"
            | "cmd"
            | "powershell"
            | "pwsh"
            | "conhost"
            | "wezterm-gui"
            | "alacritty"
            | "kitty"
            | "gnome-terminal-server"
            | "konsole"
            | "xterm"
            | "terminal"
            | "iterm2"
            | "tilix"
            | "xfce4-terminal"
            | "mintty"
            | "ghostty"
    )
}

/// Candidate files for `win`, best first, plus the viewer's page when known.
fn sources(win: &WindowInfo) -> (Vec<(PathBuf, bool)>, Option<usize>) {
    let mut found = Found::default();
    let app = app_name(win);
    if !crate::mail::mail_app_for(Some(win)).is_empty() || is_terminal(&app) {
        return (Vec::new(), None);
    }

    if crate::web_store::is_browser_window(Some(win)) {
        let (address, page) = browser_fields(win);
        let page = page
            .trim()
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|&n| n >= 1)
            .map(|n| n - 1);
        // The tab title must also be that file's name (browsers title a local file with its
        // name), so a stray address value can't name another file.
        if let Some(p) = path_from_location(&address).filter(|p| title_match(&win.title, p) == 2) {
            found.push(p, is_openable, true);
        }
        return (found.paths, page);
    }

    #[cfg(target_os = "macos")]
    if let Some(p) = crate::a11y::window_document(win).and_then(|u| path_from_location(&u)) {
        found.push(p, is_openable, true);
    }

    // Files the process holds open or was started with: only the one the title names (an
    // app keeps settings, logs, and caches open too).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if win.pid > 1 && !win.title.is_empty() {
        #[cfg(target_os = "linux")]
        let held = linux_pid_files(win.pid, &win.title);
        #[cfg(target_os = "macos")]
        let held = macos_pid_files(win.pid);
        for p in held {
            if title_match(&win.title, &p) > 0 {
                found.push(p, is_readable_user_file, true);
            }
        }
    }

    if !win.title.is_empty() {
        // The app's own recent list: a name without extension is enough ("report - Word").
        let mut app_recent: Vec<PathBuf> = Vec::new();
        if is_libreoffice(&app) {
            let segs = title_segments(&win.title);
            for (p, title) in libreoffice_recent() {
                let t = title.to_lowercase();
                if title_match(&win.title, &p) > 0 || (!t.is_empty() && segs.first() == Some(&t)) {
                    app_recent.push(p);
                }
            }
        }
        #[cfg(windows)]
        {
            app_recent.extend(
                win_recent::app_mru(&app)
                    .into_iter()
                    .filter(|p| title_match(&win.title, p) > 0),
            );
        }
        for p in app_recent {
            found.push(p, is_openable, false);
        }

        // The OS recent list: only on the exact file name.
        let names: Vec<String> = title_filename_candidates(&win.title)
            .into_iter()
            .map(|n| n.to_lowercase())
            .collect();
        if !names.is_empty() {
            #[cfg(windows)]
            for p in win_recent::recent_folder(&names) {
                found.push(p, is_openable, false);
            }
            #[cfg(target_os = "linux")]
            for p in linux_recent(&names) {
                found.push(p, is_openable, false);
            }
        }

        // Last resort: a file of that name in the usual folders. Window titles are
        // untrusted, so only plain file names are joined and the file must stay inside.
        if found.paths.is_empty() {
            for dir in [
                dirs::document_dir(),
                dirs::desktop_dir(),
                dirs::download_dir(),
            ]
            .into_iter()
            .flatten()
            {
                for name in title_filename_candidates(&win.title) {
                    if let Some(cand) = join_inside(&dir, &name) {
                        if cand.is_file() {
                            found.push(cand, is_readable_user_file, false);
                        }
                    }
                }
            }
        }
    }

    let mut paths = found.paths;
    if paths.len() > 1 && !win.title.is_empty() {
        // Stable: within one match level, source order (most exact, most recent) stays.
        paths.sort_by_key(|(p, exact)| (std::cmp::Reverse(title_match(&win.title, p)), !exact));
    }
    paths.truncate(8);
    (paths, None)
}

/// Executable name without extension, lower-cased ("winword", "soffice").
fn app_name(win: &WindowInfo) -> String {
    let src = if win.exe_path.is_empty() {
        &win.app
    } else {
        &win.exe_path
    };
    let name = src.rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
    name.strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".bin"))
        .unwrap_or(&name)
        .to_string()
}

fn is_libreoffice(app: &str) -> bool {
    matches!(
        app,
        "soffice" | "swriter" | "scalc" | "simpress" | "sdraw" | "libreoffice"
    ) || app.starts_with("libreoffice")
}

/// The browser's address bar and PDF page box.
fn browser_fields(win: &WindowInfo) -> (String, String) {
    #[cfg(windows)]
    {
        crate::a11y::viewer_fields(win).unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        // The accessibility tree costs up to its full budget here, so only read it when the
        // title names a readable file (a local PDF or text file).
        let named_file = title_filename_candidates(&win.title).iter().any(|n| {
            Path::new(n)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| READABLE_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        });
        if !named_file {
            return Default::default();
        }
        // Only an edit box outside the page (the toolbar's address bar): text fields inside a
        // web page are under a Document node and the page controls their value.
        let address = crate::a11y::window_snapshot(win)
            .and_then(|s| {
                s.nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| n.role == crate::a11y_tree::Role::Edit && !n.password)
                    .filter(|(i, _)| !s.inside_document(*i))
                    .map(|(_, n)| n.text.clone())
                    .find(|t| path_from_location(t).is_some())
            })
            .unwrap_or_default();
        (address, String::new())
    }
}

/// Longest finding and parsing the open file may hold up an answer; a slower first parse
/// finishes in the background for the next ask.
const OPEN_BUDGET: std::time::Duration = std::time::Duration::from_millis(1500);

/// The open file in `win`, if one can be found and read. Only the best candidate that can be
/// read is used: when it is still parsing (or timed out), the answer goes without a file
/// rather than with a lower-ranked one.
pub fn open_doc(win: &WindowInfo) -> Option<OpenDoc> {
    let t0 = std::time::Instant::now();
    let (paths, page_hint) = sources(win);
    for (path, exact) in paths {
        let left = OPEN_BUDGET.saturating_sub(t0.elapsed());
        match doc_context::load_cached_within(&path, left) {
            doc_context::Load::Ready(doc) => {
                let page_hint =
                    page_hint.filter(|&p| doc.kind == Kind::Paged && p < doc.units.len());
                return Some(OpenDoc {
                    path,
                    doc,
                    page_hint,
                    exact,
                });
            }
            doc_context::Load::Pending => return None,
            // Not readable (wrong format, scanned PDF): the next candidate.
            doc_context::Load::Unreadable => {}
        }
        if t0.elapsed() >= OPEN_BUDGET {
            return None;
        }
    }
    None
}

/// Resolve open readable document paths for `win`, best first.
pub fn resolve_open_files(win: &WindowInfo) -> Vec<PathBuf> {
    sources(win).0.into_iter().map(|(p, _)| p).collect()
}

/// LibreOffice's recent documents (the Start Center list), most recent first, with the title
/// LibreOffice shows for each. Same file on every OS: `registrymodifications.xcu` in the user
/// profile.
pub fn libreoffice_recent() -> Vec<(PathBuf, String)> {
    let Some(base) = dirs::config_dir() else {
        return Vec::new();
    };
    let file = ["LibreOffice", "libreoffice"]
        .iter()
        .map(|d| {
            base.join(d)
                .join("4")
                .join("user")
                .join("registrymodifications.xcu")
        })
        .find(|p| p.is_file());
    let Some(raw) = file.and_then(|f| {
        use std::io::Read;
        let mut s = String::new();
        std::fs::File::open(f)
            .ok()?
            .take(8 * 1024 * 1024)
            .read_to_string(&mut s)
            .ok()?;
        Some(s)
    }) else {
        return Vec::new();
    };
    parse_libreoffice_picklist(&raw)
}

fn xml_unescape(s: &str) -> String {
    s.replace("&apos;", "'")
        .replace("&quot;", "\"")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

fn parse_libreoffice_picklist(raw: &str) -> Vec<(PathBuf, String)> {
    use once_cell::sync::Lazy;
    use regex::Regex;
    static ITEM: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r#"(?s)\[(?:'|&apos;)PickList(?:'|&apos;)\]/ItemList"><node oor:name="([^"]+)"[^>]*>(.*?)</node>"#)
            .unwrap()
    });
    static TITLE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r#"oor:name="Title"[^>]*><value>([^<]*)</value>"#).unwrap());
    static ORDER: Lazy<Regex> = Lazy::new(|| {
        Regex::new(r#"(?s)\[(?:'|&apos;)PickList(?:'|&apos;)\]/OrderList"><node oor:name="(\d+)"[^>]*><prop oor:name="HistoryItemRef"[^>]*><value>([^<]*)</value>"#)
            .unwrap()
    });
    let order: std::collections::HashMap<String, usize> = ORDER
        .captures_iter(raw)
        .filter_map(|c| Some((xml_unescape(&c[2]), c[1].parse().ok()?)))
        .collect();
    let mut items: Vec<(usize, PathBuf, String)> = ITEM
        .captures_iter(raw)
        .take(200)
        .filter_map(|c| {
            let url = xml_unescape(&c[1]);
            let title = TITLE
                .captures(&c[2])
                .map(|t| xml_unescape(&t[1]))
                .unwrap_or_default();
            let rank = order.get(&url).copied().unwrap_or(usize::MAX);
            Some((rank, path_from_location(&url)?, title))
        })
        .collect();
    items.sort_by_key(|(rank, ..)| *rank);
    items.into_iter().map(|(_, p, t)| (p, t)).collect()
}

/// GTK's recent files (`recently-used.xbel`), newest last in the file; only exact name matches.
#[cfg(target_os = "linux")]
fn linux_recent(names: &[String]) -> Vec<PathBuf> {
    use once_cell::sync::Lazy;
    use regex::Regex;
    static HREF: Lazy<Regex> =
        Lazy::new(|| Regex::new(r#"<bookmark\b[^>]*\bhref="(file://[^"]+)""#).unwrap());
    let Some(file) = dirs::data_dir().map(|d| d.join("recently-used.xbel")) else {
        return Vec::new();
    };
    let Ok(raw) = std::fs::read_to_string(file) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = HREF
        .captures_iter(&raw)
        .filter_map(|c| path_from_location(&xml_unescape(&c[1])))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| names.contains(&n.to_lowercase()))
        })
        .collect();
    out.reverse();
    out
}

#[cfg(target_os = "linux")]
fn linux_pid_files(pid: u32, window_title: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let fd_dir = format!("/proc/{pid}/fd");
    if let Ok(entries) = std::fs::read_dir(fd_dir) {
        for entry in entries.flatten() {
            if let Ok(target) = std::fs::read_link(entry.path()) {
                out.push(target);
            }
        }
    }
    let cwd = std::fs::read_link(format!("/proc/{pid}/cwd")).ok();
    if let Ok(raw_cmd) = std::fs::read(format!("/proc/{pid}/cmdline")) {
        for arg in raw_cmd.split(|&b| b == 0).skip(1) {
            let s = String::from_utf8_lossy(arg);
            if s.is_empty() || s.starts_with('-') {
                continue;
            }
            if let Some(p) = path_from_location(&s) {
                out.push(p);
            } else if let Some(ref c) = cwd {
                out.push(c.join(&*s));
            }
        }
    }
    if out.is_empty() {
        if let Some(ref c) = cwd {
            for name in title_filename_candidates(window_title) {
                if let Some(p) = join_inside(c, &name) {
                    out.push(p);
                }
            }
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn macos_pid_files(pid: u32) -> Vec<PathBuf> {
    // `-b` avoids kernel calls that block on stale network mounts, `-w` drops warnings; the
    // run is stopped after 600 ms.
    let mut cmd = std::process::Command::new("/usr/sbin/lsof");
    cmd.args(["-b", "-w", "-Fn", "-p", &pid.to_string()]);
    let Some(out) =
        aishot_core::process::run_capped_output(cmd, std::time::Duration::from_millis(600))
    else {
        return Vec::new();
    };
    out.lines()
        .filter_map(|l| l.strip_prefix('n'))
        .map(PathBuf::from)
        .collect()
}

#[cfg(windows)]
mod win_recent {
    //! Windows recent-file lists: the shell's Recent folder (`.lnk` per file, named after it),
    //! Microsoft Office's File MRU, and Acrobat's recent files (registry).

    use std::path::PathBuf;

    use windows::core::{Interface, HSTRING, PWSTR};
    use windows::Win32::Foundation::ERROR_MORE_DATA;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED, STGM_READ,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER,
        KEY_READ, REG_BINARY, REG_EXPAND_SZ, REG_SZ,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

    /// Balances a successful `CoInitializeEx` on this thread.
    struct Com(bool);
    impl Drop for Com {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: pairs with the successful CoInitializeEx in `com()` on this thread.
                unsafe { CoUninitialize() };
            }
        }
    }
    fn com() -> Com {
        // SAFETY: plain COM initialisation; S_OK and S_FALSE are both balanced on drop.
        Com(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }

    /// Targets of Recent-folder shortcuts named after one of `names` (lower-case file names),
    /// newest first. Only matching shortcuts are opened, so this stays fast with thousands.
    pub fn recent_folder(names: &[String]) -> Vec<PathBuf> {
        let Some(dir) = dirs::data_dir().map(|d| d.join(r"Microsoft\Windows\Recent")) else {
            return Vec::new();
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut links: Vec<(std::time::SystemTime, PathBuf)> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_lowercase();
                let target = name.strip_suffix(".lnk")?;
                names.iter().any(|n| n == target).then(|| {
                    let t = e
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::UNIX_EPOCH);
                    (t, e.path())
                })
            })
            .take(20)
            .collect();
        links.sort_by(|a, b| b.0.cmp(&a.0));
        let _com = com();
        links
            .into_iter()
            .filter_map(|(_, lnk)| link_target(&lnk))
            .collect()
    }

    fn link_target(lnk: &std::path::Path) -> Option<PathBuf> {
        // SAFETY: standard IShellLink use; the stored path is read, never resolved (no
        // network or disk search).
        unsafe {
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
            let file: IPersistFile = link.cast().ok()?;
            file.Load(&HSTRING::from(lnk.as_os_str()), STGM_READ).ok()?;
            let mut buf = [0u16; 1024];
            link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            (len > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..len])))
        }
    }

    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: closes a key this guard opened.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }

    fn open(parent: HKEY, sub: &str) -> Option<Key> {
        let mut h = HKEY::default();
        // SAFETY: read-only open of a per-user key; the handle is closed by `Key`.
        let r = unsafe { RegOpenKeyExW(parent, &HSTRING::from(sub), Some(0), KEY_READ, &mut h) };
        r.is_ok().then_some(Key(h))
    }

    fn subkeys(k: &Key) -> Vec<String> {
        let mut out = Vec::new();
        for i in 0..64u32 {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            // SAFETY: `buf` and `len` describe a valid buffer.
            let r = unsafe {
                RegEnumKeyExW(
                    k.0,
                    i,
                    Some(PWSTR(buf.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            };
            if r.is_err() {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        out
    }

    /// (name, text) of string values; binary values are read as UTF-8 (Acrobat).
    fn values(k: &Key) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for i in 0..200u32 {
            let mut name = [0u16; 256];
            let mut name_len = name.len() as u32;
            let mut data = vec![0u8; 8192];
            let mut data_len = data.len() as u32;
            let mut typ = 0u32;
            // SAFETY: every pointer refers to a live buffer of the stated size.
            let r = unsafe {
                RegEnumValueW(
                    k.0,
                    i,
                    Some(PWSTR(name.as_mut_ptr())),
                    &mut name_len,
                    None,
                    Some(&mut typ as *mut u32),
                    Some(data.as_mut_ptr()),
                    Some(&mut data_len as *mut u32),
                )
            };
            if r == ERROR_MORE_DATA {
                continue;
            }
            if r.is_err() {
                break;
            }
            let data = &data[..(data_len as usize).min(data.len())];
            let text = if typ == REG_SZ.0 || typ == REG_EXPAND_SZ.0 {
                let wide: Vec<u16> = data
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                String::from_utf16_lossy(&wide)
            } else if typ == REG_BINARY.0 {
                String::from_utf8_lossy(data).into_owned()
            } else {
                continue;
            };
            out.push((
                String::from_utf16_lossy(&name[..name_len as usize]),
                text.trim_end_matches('\0').to_string(),
            ));
        }
        out
    }

    /// Office File MRU entries: `[F00000000][T01DA...][O00000000]*C:\path\file.docx`, in
    /// "Item 1", "Item 2", ... order (newest first).
    fn office_items(k: &Key) -> Vec<PathBuf> {
        let mut items: Vec<(u32, PathBuf)> = values(k)
            .into_iter()
            .filter_map(|(name, v)| {
                let n: u32 = name.strip_prefix("Item ")?.trim().parse().ok()?;
                let path = v.rsplit('*').next()?.trim();
                (!path.is_empty() && !path.starts_with('<')).then(|| (n, PathBuf::from(path)))
            })
            .collect();
        items.sort_by_key(|(n, _)| *n);
        items.into_iter().map(|(_, p)| p).collect()
    }

    /// The recent-files list of `app` (Word, Excel, PowerPoint, Acrobat), newest first.
    pub fn app_mru(app: &str) -> Vec<PathBuf> {
        let office = match app {
            "winword" => Some("Word"),
            "excel" => Some("Excel"),
            "powerpnt" => Some("PowerPoint"),
            _ => None,
        };
        let mut out = Vec::new();
        if let Some(office) = office {
            for ver in ["16.0", "15.0"] {
                let base = format!(r"Software\Microsoft\Office\{ver}\{office}");
                // Signed in: one list per account under "User MRU"; else "File MRU".
                if let Some(users) = open(HKEY_CURRENT_USER, &format!(r"{base}\User MRU")) {
                    for id in subkeys(&users) {
                        if let Some(k) = open(users.0, &format!(r"{id}\File MRU")) {
                            out.extend(office_items(&k));
                        }
                    }
                }
                if let Some(k) = open(HKEY_CURRENT_USER, &format!(r"{base}\File MRU")) {
                    out.extend(office_items(&k));
                }
            }
        }
        if matches!(app, "acrobat" | "acrord32") {
            for product in ["Adobe Acrobat", "Acrobat Reader"] {
                let base = format!(r"Software\Adobe\{product}\DC\AVGeneral\cRecentFiles");
                let Some(list) = open(HKEY_CURRENT_USER, &base) else {
                    continue;
                };
                let mut keys = subkeys(&list);
                // "c1" is the newest.
                keys.sort_by_key(|k| k.trim_start_matches('c').parse::<u32>().unwrap_or(u32::MAX));
                for key in keys {
                    let Some(k) = open(list.0, &key) else {
                        continue;
                    };
                    if let Some((_, v)) = values(&k).into_iter().find(|(n, _)| n == "tDIText") {
                        // "/C/Users/me/file.pdf"
                        let mut parts = v.trim_start_matches('/').splitn(2, '/');
                        if let (Some(drive), Some(rest)) = (parts.next(), parts.next()) {
                            if drive.len() == 1 {
                                out.push(PathBuf::from(format!(
                                    "{drive}:\\{}",
                                    rest.replace('/', "\\")
                                )));
                            }
                        }
                    }
                }
            }
        }
        out
    }
}

/// The context for an open document at unit `idx` (`None`: its saved cursor or start).
pub fn doc_source_context(
    open: &OpenDoc,
    win: &WindowInfo,
    idx: Option<usize>,
) -> Option<SourceContext> {
    build_doc_source_context(&open.path, &open.doc, win, idx)
}

pub fn build_doc_source_context(
    path: &Path,
    doc: &DocUnits,
    win: &WindowInfo,
    idx: Option<usize>,
) -> Option<SourceContext> {
    let window = doc_context::build_window(doc, idx);
    if window.text.trim().is_empty() {
        return None;
    }
    Some(SourceContext {
        file_name: path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string(),
        location: window.location,
        app: win.app.clone(),
        window_title: win.title.clone(),
        url: String::new(),
        scope_desc: window.scope,
        text: window.text,
        has_window_image: false,
        session: String::new(),
        intent_hint: String::new(),
    })
}

/// Load the most relevant open document for `win` and slice a bounded `SourceContext` around
/// `selected` (or, without one, `visible_text`).
pub fn resolve_doc_context(
    win: &WindowInfo,
    selected: &str,
    visible_text: &str,
) -> Option<SourceContext> {
    let open = open_doc(win)?;
    let idx = if !selected.trim().is_empty() {
        doc_context::locate_selection(&open.doc, selected, open.page_hint)
    } else if !visible_text.trim().is_empty() {
        doc_context::locate_visible(&open.doc, visible_text, open.page_hint)
    } else {
        open.page_hint
    };
    doc_source_context(&open, win, idx.or(open.page_hint))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_filename_candidates_from_titles() {
        let c = title_filename_candidates("*prompt.rs - aishot - Visual Studio Code");
        assert!(c.iter().any(|x| x == "prompt.rs"));
        let c2 = title_filename_candidates("quantum_notes.pdf — Preview");
        assert!(c2.iter().any(|x| x == "quantum_notes.pdf"));
        let c3 = title_filename_candidates("● report.docx [Compatibility Mode] - Word");
        assert!(c3.iter().any(|x| x == "report.docx"), "{c3:?}");
    }

    #[test]
    fn title_matching_needs_a_whole_name() {
        let p = Path::new("/docs/grades.csv");
        assert_eq!(title_match("grades.csv - LibreOffice Calc", p), 2);
        assert_eq!(title_match("grades - Excel", p), 1);
        assert_eq!(title_match("my-grades.csv - LibreOffice Calc", p), 0);
        assert_eq!(title_match("Report on grades - Word", p), 0);
        assert_eq!(title_match("*grades.csv - Notepad", p), 2);
    }

    #[test]
    fn locations_become_local_paths_only() {
        #[cfg(windows)]
        {
            assert_eq!(
                path_from_location("file:///C:/Users/Example/My%20Notes.pdf"),
                Some(PathBuf::from(r"C:\Users\Example\My Notes.pdf"))
            );
            assert_eq!(
                path_from_location("C:/Users/Example/a.pdf"),
                Some(PathBuf::from(r"C:\Users\Example\a.pdf"))
            );
            assert_eq!(path_from_location("file://server/share/a.pdf"), None);
        }
        #[cfg(not(windows))]
        {
            assert_eq!(
                path_from_location("file:///home/example/My%20Notes.pdf"),
                Some(PathBuf::from("/home/example/My Notes.pdf"))
            );
            assert_eq!(path_from_location("file://server/share/a.pdf"), None);
        }
        #[cfg(windows)]
        assert_eq!(
            path_from_location("file:///C:/Docs/a.pdf#page=3"),
            Some(PathBuf::from(r"C:\Docs\a.pdf"))
        );
        #[cfg(not(windows))]
        assert_eq!(
            path_from_location("file:///docs/a.pdf#page=3"),
            Some(PathBuf::from("/docs/a.pdf"))
        );
        assert_eq!(path_from_location("https://example.com/a.pdf"), None);
        assert_eq!(path_from_location("example.com/a.pdf"), None);
        assert!(percent_decode("bad%zz").is_none());
        assert_eq!(percent_decode("end%").as_deref(), Some("end%"));
    }

    #[test]
    fn network_paths_are_refused() {
        assert!(is_network_path(r"\\server\share\a.pdf"));
        assert!(is_network_path(r"\\?\UNC\server\share\a.pdf"));
        assert!(is_network_path("//server/share/a.pdf"));
        assert!(!is_network_path(r"\\?\C:\Users\a.pdf"));
        assert!(!is_network_path(r"C:\Users\a.pdf"));
    }

    #[test]
    fn libreoffice_picklist_is_read_in_order() {
        #[cfg(windows)]
        let (u1, u2) = (
            "file:///C:/Docs/old%20notes.odt",
            "file:///C:/Docs/grades.csv",
        );
        #[cfg(not(windows))]
        let (u1, u2) = ("file:///docs/old%20notes.odt", "file:///docs/grades.csv");
        let xcu = format!(
            r#"<item oor:path="/org.openoffice.Office.Histories/Histories/org.openoffice.Office.Histories:HistoryInfo['PickList']/ItemList"><node oor:name="{u1}" oor:op="replace"><prop oor:name="Title" oor:op="fuse"><value>old notes</value></prop></node></item>
<item oor:path="/org.openoffice.Office.Histories/Histories/org.openoffice.Office.Histories:HistoryInfo['PickList']/ItemList"><node oor:name="{u2}" oor:op="replace"><prop oor:name="Title" oor:op="fuse"><value>grades</value></prop></node></item>
<item oor:path="/org.openoffice.Office.Histories/Histories/org.openoffice.Office.Histories:HistoryInfo['PickList']/OrderList"><node oor:name="0" oor:op="replace"><prop oor:name="HistoryItemRef" oor:op="fuse"><value>{u2}</value></prop></node></item>
<item oor:path="/org.openoffice.Office.Histories/Histories/org.openoffice.Office.Histories:HistoryInfo['PickList']/OrderList"><node oor:name="1" oor:op="replace"><prop oor:name="HistoryItemRef" oor:op="fuse"><value>{u1}</value></prop></node></item>"#
        );
        let items = parse_libreoffice_picklist(&xcu);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].1, "grades");
        assert!(items[0].0.ends_with("grades.csv"));
        assert!(items[1].0.ends_with("old notes.odt"));
    }

    #[test]
    fn builds_source_context_from_loaded_doc() {
        // The system temp dir is in IGNORE_PARTS on Windows, so use a dir under the crate.
        let d = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let p = d.path().join("notes.txt");
        std::fs::write(
            &p,
            "First section.\n\nSchrodinger wave equation explains quantum states.\n\nEnd.",
        )
        .unwrap();
        assert!(is_readable_user_file(&p));
        let doc = doc_context::load(&p).unwrap();
        let win = WindowInfo {
            app: "notepad".into(),
            title: "notes.txt - Notepad".into(),
            ..Default::default()
        };
        let idx = doc_context::locate_selection(&doc, "quantum states", None);
        let ctx = build_doc_source_context(&p, &doc, &win, idx).unwrap();
        assert_eq!(ctx.file_name, "notes.txt");
        assert!(ctx.text.contains("Schrodinger wave equation"));
    }

    #[test]
    fn title_with_a_path_cannot_reach_files_outside_the_folder() {
        // A page titled with an absolute path or `..` must never resolve to a file.
        for title in [
            r"C:\Windows\win.ini - Google Chrome",
            "/etc/hosts - Firefox",
            "../../secret.txt - Chrome",
        ] {
            for name in title_filename_candidates(title) {
                let base = std::env::temp_dir();
                assert!(join_inside(&base, &name).is_none(), "{title}: {name}");
            }
        }
    }

    #[test]
    fn browser_and_mail_titles_never_pick_a_file_by_name() {
        // A web page titled like a file in Documents must not make AIShot read that file.
        let d = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
        let p = d.path().join("budget.csv");
        std::fs::write(&p, "a,b\n1,2\n").unwrap();
        for (app, title) in [
            ("chrome", "budget.csv - Google Chrome"),
            ("thunderbird", "budget.csv - Mozilla Thunderbird"),
        ] {
            let win = WindowInfo {
                app: app.into(),
                title: title.into(),
                ..Default::default()
            };
            assert!(
                resolve_open_files(&win).iter().all(|f| f != &p),
                "{app} picked a file by its title"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn ignores_files_in_windows_temp() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("notes.txt");
        std::fs::write(&p, "secret scratch data").unwrap();
        assert!(!is_readable_user_file(&p));
        // An explicit source (the app's own document) may be in Temp: attachments open there.
        assert!(is_openable(&p));
    }
}
