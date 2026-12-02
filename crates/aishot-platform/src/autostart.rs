//! Start AIShot when the user signs in.
//!
//! - Windows: `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\AIShot` = `"<exe>" --background`
//!   (per user, no admin rights).
//! - macOS: a LaunchAgent plist in `~/Library/LaunchAgents`.
//! - Linux: an XDG autostart `.desktop` file.
//!
//! `--background` starts AIShot in the tray without opening a window.

use std::path::{Path, PathBuf};

pub const BACKGROUND_FLAG: &str = "--background";
pub const NAME: &str = "AIShot";

/// The command line written to the OS: quoted exe path plus `--background`.
pub fn command_line(exe: &Path) -> String {
    format!("\"{}\" {BACKGROUND_FLAG}", exe.display())
}

pub fn is_enabled() -> bool {
    imp::read().is_some()
}

/// True if autostart points at a different exe than `exe` (for example after the app moved).
pub fn is_stale(exe: &Path) -> bool {
    imp::read().is_some_and(|cmd| cmd != command_line(exe))
}

pub fn enable(exe: &Path) -> std::io::Result<()> {
    imp::write(&command_line(exe), exe)
}

pub fn disable() -> std::io::Result<()> {
    imp::remove()
}

fn current_exe() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

/// Turn autostart on for the running exe, once, on first run (the user can turn it off in
/// Settings). Also repairs a stale entry after the app was moved.
pub fn ensure_default_on() {
    let Some(exe) = current_exe() else { return };
    if !is_enabled() || is_stale(&exe) {
        if let Err(e) = enable(&exe) {
            tracing::warn!("couldn't turn on start with Windows: {e}");
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::path::Path;

    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
    };

    const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn read() -> Option<String> {
        let (key, val) = (wide(RUN), wide(super::NAME));
        let mut buf = vec![0u16; 2048];
        let mut size = (buf.len() * 2) as u32;
        // SAFETY: valid wide strings; buffer size given in bytes.
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                val.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if rc != ERROR_SUCCESS {
            return None;
        }
        let len = (size as usize / 2).saturating_sub(1).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }

    pub fn write(cmd: &str, _exe: &Path) -> std::io::Result<()> {
        let (key, val, data) = (wide(RUN), wide(super::NAME), wide(cmd));
        // SAFETY: valid wide strings; data length in bytes including the terminator.
        let rc = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                val.as_ptr(),
                REG_SZ,
                data.as_ptr().cast(),
                (data.len() * 2) as u32,
            )
        };
        if rc == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(rc as i32))
        }
    }

    pub fn remove() -> std::io::Result<()> {
        let (key, val) = (wide(RUN), wide(super::NAME));
        // SAFETY: valid wide strings.
        unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), val.as_ptr()) };
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::path::{Path, PathBuf};

    fn plist() -> Option<PathBuf> {
        dirs::home_dir().map(|h| h.join("Library/LaunchAgents/io.github.aishot.plist"))
    }

    pub fn read() -> Option<String> {
        let text = std::fs::read_to_string(plist()?).ok()?;
        let exe = text.split("<string>").nth(2)?.split("</string>").next()?;
        Some(super::command_line(Path::new(exe)))
    }

    pub fn write(_cmd: &str, exe: &Path) -> std::io::Result<()> {
        let p = plist().ok_or_else(|| std::io::Error::other("no home folder"))?;
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let exe = exe
            .display()
            .to_string()
            .replace('&', "&amp;")
            .replace('<', "&lt;");
        std::fs::write(
            p,
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n<key>Label</key><string>io.github.aishot</string>\n<key>ProgramArguments</key><array><string>{exe}</string><string>{}</string></array>\n<key>RunAtLoad</key><true/>\n</dict></plist>\n",
                super::BACKGROUND_FLAG
            ),
        )
    }

    pub fn remove() -> std::io::Result<()> {
        match plist() {
            Some(p) => std::fs::remove_file(p).or_else(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(e),
            }),
            None => Ok(()),
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod imp {
    use std::path::{Path, PathBuf};

    fn desktop_file() -> Option<PathBuf> {
        dirs::config_dir().map(|c| c.join("autostart/aishot.desktop"))
    }

    pub fn read() -> Option<String> {
        let text = std::fs::read_to_string(desktop_file()?).ok()?;
        text.lines()
            .find_map(|l| l.strip_prefix("Exec="))
            .map(str::to_string)
    }

    pub fn write(cmd: &str, _exe: &Path) -> std::io::Result<()> {
        let p = desktop_file().ok_or_else(|| std::io::Error::other("no config folder"))?;
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(
            p,
            format!("[Desktop Entry]\nType=Application\nName=AIShot\nExec={cmd}\nX-GNOME-Autostart-enabled=true\n"),
        )
    }

    pub fn remove() -> std::io::Result<()> {
        match desktop_file() {
            Some(p) => std::fs::remove_file(p).or_else(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(e),
            }),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_line_quotes_paths_with_spaces() {
        let cmd = command_line(Path::new(r"C:\Program Files\AIShot\aishot-desktop.exe"));
        assert_eq!(
            cmd,
            "\"C:\\Program Files\\AIShot\\aishot-desktop.exe\" --background"
        );
    }
}
