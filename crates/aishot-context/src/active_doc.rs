//! Resolve active readable documents (PDF/DOCX/XLSX/PPTX/EPUB/code) from open windows.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use aishot_core::doc_context::{self, DocUnits};
use aishot_core::prompt::SourceContext;
use aishot_core::security::fs::join_inside;

use aishot_platform::windows::WindowInfo;

pub const MAX_DOC_BYTES: u64 = 80 * 1024 * 1024;

pub const READABLE_EXTS: &[&str] = &[
    "pdf", "epub", "rtf", "ipynb", "djvu", "xlsx", "xlsm", "ods", "csv", "tsv", "docx", "odt",
    "pptx", "md", "markdown", "txt", "rst", "tex", "py", "js", "jsx", "ts", "tsx", "go", "rs", "c",
    "cpp", "h", "hpp", "java", "kt", "sh", "json", "yaml", "yml", "toml", "xml", "html", "css",
    "sql",
];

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
    "\\AppData\\Local\\Temp\\",
    "\\node_modules\\",
    "\\.git\\",
];

pub fn is_readable_user_file(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let s = path.to_string_lossy();
    if IGNORE_PARTS.iter().any(|p| s.contains(p)) {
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
    match std::fs::metadata(path) {
        Ok(m) => m.is_file() && m.len() > 0 && m.len() <= MAX_DOC_BYTES,
        Err(_) => false,
    }
}

/// Extract likely document/code filename candidates from a window title (e.g. `"engine.rs - aishot - Antigravity"`).
pub fn title_filename_candidates(window_title: &str) -> Vec<String> {
    let mut out = Vec::new();
    for sep in [" - ", " — ", " | ", " · "] {
        for seg in window_title.split(sep) {
            let trimmed = seg
                .trim()
                .trim_matches(|c| c == '*' || c == '"' || c == '\'');
            if trimmed.contains('.') && trimmed.len() <= 160 && !trimmed.contains("://") {
                out.push(trimmed.to_string());
            }
        }
    }
    out
}

fn push_if_ok(p: PathBuf, found: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>) {
    let real = std::fs::canonicalize(&p).unwrap_or(p);
    if is_readable_user_file(&real) && seen.insert(real.clone()) {
        found.push(real);
    }
}

/// Resolve open readable document paths for `win`.
pub fn resolve_open_files(win: &WindowInfo) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut seen = HashSet::new();

    #[cfg(target_os = "linux")]
    if win.pid > 1 {
        for p in linux_pid_files(win.pid, &win.title) {
            push_if_ok(p, &mut found, &mut seen);
        }
    }

    #[cfg(target_os = "macos")]
    if win.pid > 1 {
        for p in macos_pid_files(win.pid) {
            push_if_ok(p, &mut found, &mut seen);
        }
    }

    // Cross-platform fallback: match filename segment in window title against user Documents/Desktop/Downloads.
    if found.is_empty() && !win.title.is_empty() {
        let names = title_filename_candidates(&win.title);
        if !names.is_empty() {
            for dir in [
                dirs::document_dir(),
                dirs::desktop_dir(),
                dirs::download_dir(),
            ]
            .into_iter()
            .flatten()
            {
                // Window titles are untrusted (a web page controls its tab title): only plain
                // file names are joined, and the resolved file must stay inside `dir`.
                for name in &names {
                    if let Some(cand) = join_inside(&dir, name) {
                        if cand.is_file() {
                            push_if_ok(cand, &mut found, &mut seen);
                        }
                    }
                }
            }
        }
    }

    if !win.title.is_empty() && found.len() > 1 {
        let t_low = win.title.to_lowercase();
        found.sort_by_key(|p| {
            let fname = p
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_lowercase();
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_lowercase();
            (!t_low.contains(&fname), !t_low.contains(&stem))
        });
    }
    found.truncate(8);
    found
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
            let raw = s.strip_prefix("file://").unwrap_or(&s);
            let p = PathBuf::from(raw);
            if p.is_absolute() {
                out.push(p);
            } else if let Some(ref c) = cwd {
                out.push(c.join(p));
            }
        }
    }
    if out.is_empty() {
        if let Some(ref c) = cwd {
            for name in title_filename_candidates(window_title) {
                out.push(c.join(name));
            }
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn macos_pid_files(pid: u32) -> Vec<PathBuf> {
    let Ok(out) = std::process::Command::new("lsof")
        .args(["-Fn", "-p", &pid.to_string()])
        .output()
    else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.strip_prefix('n'))
        .map(PathBuf::from)
        .collect()
}

/// Load the most relevant open document for `win` and slice a bounded `SourceContext` around `selected` / `visible_text`.
pub fn resolve_doc_context(
    win: &WindowInfo,
    selected: &str,
    visible_text: &str,
) -> Option<SourceContext> {
    for path in resolve_open_files(win) {
        let Some(doc) = doc_context::load(&path) else {
            continue;
        };
        if let Some(ctx) = build_doc_source_context(&path, &doc, win, selected, visible_text) {
            return Some(ctx);
        }
    }
    None
}

pub fn build_doc_source_context(
    path: &Path,
    doc: &DocUnits,
    win: &WindowInfo,
    selected: &str,
    visible_text: &str,
) -> Option<SourceContext> {
    let idx = if !selected.trim().is_empty() {
        doc_context::locate_selection(doc, selected, None)
    } else if !visible_text.trim().is_empty() {
        doc_context::locate_visible(doc, visible_text, None)
    } else {
        Some(0)
    };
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
    })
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
        let ctx = build_doc_source_context(&p, &doc, &win, "quantum states", "").unwrap();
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

    #[cfg(windows)]
    #[test]
    fn ignores_files_in_windows_temp() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("notes.txt");
        std::fs::write(&p, "secret scratch data").unwrap();
        assert!(!is_readable_user_file(&p));
    }
}
