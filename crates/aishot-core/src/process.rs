//! Finding CLI binaries and running them safely (fixed argv, timeouts, no console window on Windows).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// Run a short helper command (fixed argv, no stdin) and keep up to 32 MB of its output,
/// stopping it at `timeout`.
pub use crate::doc_context::run_capped as run_capped_output;

/// Locate an executable on PATH or in extra per-user dirs. On Windows this also finds the
/// `.cmd`/`.exe`/`.ps1` shims that npm, winget and scoop create.
pub fn find_binary(names: &[&str], extra_dirs: &[&str]) -> Option<PathBuf> {
    for name in names {
        if let Ok(p) = which::which(name) {
            return Some(p);
        }
    }
    let home = dirs::home_dir()?;
    let mut dirs: Vec<PathBuf> = extra_dirs.iter().map(|d| home.join(d)).collect();
    dirs.extend(user_bin_dirs(&home));
    for dir in dirs {
        for name in names {
            for cand in candidate_names(name) {
                let p = dir.join(&cand);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn candidate_names(name: &str) -> Vec<String> {
    if cfg!(windows) {
        vec![
            format!("{name}.exe"),
            format!("{name}.cmd"),
            format!("{name}.bat"),
            format!("{name}.ps1"),
            name.to_string(),
        ]
    } else {
        vec![name.to_string()]
    }
}

/// Common per-user install locations that are often missing from a GUI app's PATH.
pub fn user_bin_dirs(home: &Path) -> Vec<PathBuf> {
    let mut v = vec![
        home.join(".local/bin"),
        home.join(".cargo/bin"),
        home.join(".bun/bin"),
        home.join(".npm-global/bin"),
    ];
    if cfg!(windows) {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            v.push(PathBuf::from(appdata).join("npm"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let local = PathBuf::from(local);
            v.push(local.join("Microsoft/WinGet/Links"));
            v.push(local.join("Programs"));
        }
        v.push(home.join("scoop/shims"));
    } else if cfg!(target_os = "macos") {
        v.push(PathBuf::from("/opt/homebrew/bin"));
        v.push(PathBuf::from("/usr/local/bin"));
    } else {
        v.push(PathBuf::from("/usr/local/bin"));
        v.push(PathBuf::from("/snap/bin"));
    }
    // npm prefix used by this machine's node, if node lives in a per-user dir
    if let Ok(node) = which::which("node") {
        if let Some(dir) = node.parent() {
            v.push(dir.to_path_buf());
        }
    }
    v
}

/// PATH for child processes: the current PATH plus the per-user bin dirs above, so CLIs
/// installed by npm/curl scripts are found even when AIShot was started from a desktop launcher.
pub fn child_path() -> std::ffi::OsString {
    let mut parts: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    if let Some(home) = dirs::home_dir() {
        for d in user_bin_dirs(&home) {
            if !parts.contains(&d) && d.is_dir() {
                parts.insert(0, d);
            }
        }
        for d in [".opencode/bin", ".grok/bin"] {
            let p = home.join(d);
            if !parts.contains(&p) && p.is_dir() {
                parts.insert(0, p);
            }
        }
    }
    std::env::join_paths(parts).unwrap_or_default()
}

/// Build a Command for `program` that works for Windows script shims too.
pub fn command(program: &Path) -> Command {
    let ext = program
        .extension()
        .and_then(OsStr::to_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut cmd = if cfg!(windows) && (ext == "cmd" || ext == "bat") {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(program);
        c
    } else if cfg!(windows) && ext == "ps1" {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(program);
        c
    } else {
        Command::new(program)
    };
    cmd.env("PATH", child_path());
    cmd.env("NO_COLOR", "1");
    cmd.env("TERM", "dumb");
    cmd.kill_on_drop(true);
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW: never flash a console window when AIShot runs a CLI
        cmd.creation_flags(0x0800_0000);
    }
    cmd
}

#[derive(Debug, Clone)]
pub struct Output {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl Output {
    pub fn ok(&self) -> bool {
        !self.timed_out && self.code == Some(0)
    }
    pub fn combined(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
            .trim()
            .to_string()
    }
}

/// Run a command to completion with a timeout; optional stdin text.
pub async fn run(
    mut cmd: Command,
    stdin: Option<&str>,
    timeout: Duration,
) -> std::io::Result<Output> {
    cmd.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    if let (Some(text), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let _ = pipe.write_all(text.as_bytes()).await;
        drop(pipe);
    }
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(res) => {
            let out = res?;
            Ok(Output {
                code: out.status.code(),
                stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                timed_out: false,
            })
        }
        Err(_) => Ok(Output {
            code: None,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: true,
        }),
    }
}

/// Run `program args...` found by `find_binary` with a timeout.
pub async fn run_argv(program: &Path, args: &[&str], timeout: Duration) -> std::io::Result<Output> {
    let mut cmd = command(program);
    cmd.args(args);
    run(cmd, None, timeout).await
}

/// Run a full argv where argv[0] is looked up on PATH (installers: npm, winget, brew, powershell, sh).
pub async fn run_tool(argv: &[&str], timeout: Duration) -> std::io::Result<Output> {
    let (head, rest) = argv
        .split_first()
        .ok_or_else(|| std::io::Error::other("empty argv"))?;
    let program = find_binary(&[head], &[]).unwrap_or_else(|| PathBuf::from(head));
    run_argv(&program, rest, timeout).await
}
