//! Registers AIShot's native messaging host with the installed browsers, so the AIShot
//! browser extension can hand page context to the app.
//!
//! - Windows: a manifest file in AIShot's data folder, and one `HKCU` key per browser pointing
//!   at it (Chrome, Edge, Brave, Chromium, Vivaldi, Opera, Firefox).
//! - macOS and Linux: the manifest copied into each installed browser's
//!   `NativeMessagingHosts` (Firefox: `native-messaging-hosts`) folder.
//!
//! Chromium-based browsers only start the host for the extension ids in `allowed_origins`;
//! Firefox only for `allowed_extensions`. The host itself checks the caller again.

use std::path::{Path, PathBuf};

use serde::Serialize;

/// The browsers AIShot can register with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Browser {
    Chrome,
    Edge,
    Brave,
    Chromium,
    Vivaldi,
    Opera,
    Firefox,
}

impl Browser {
    pub const ALL: [Browser; 7] = [
        Browser::Chrome,
        Browser::Edge,
        Browser::Brave,
        Browser::Chromium,
        Browser::Vivaldi,
        Browser::Opera,
        Browser::Firefox,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Browser::Chrome => "Google Chrome",
            Browser::Edge => "Microsoft Edge",
            Browser::Brave => "Brave",
            Browser::Chromium => "Chromium",
            Browser::Vivaldi => "Vivaldi",
            Browser::Opera => "Opera",
            Browser::Firefox => "Firefox",
        }
    }

    pub fn is_firefox(self) -> bool {
        self == Browser::Firefox
    }

    /// `HKCU` key holding the host's manifest path (Windows).
    #[cfg(windows)]
    fn registry_key(self, host: &str) -> String {
        let base = match self {
            Browser::Chrome => r"Software\Google\Chrome",
            Browser::Edge => r"Software\Microsoft\Edge",
            Browser::Brave => r"Software\BraveSoftware\Brave-Browser",
            Browser::Chromium => r"Software\Chromium",
            // Opera reads Chrome's key (Opera's developer docs); Vivaldi reads Chrome's too
            // in practice, so both use it.
            Browser::Vivaldi | Browser::Opera => r"Software\Google\Chrome",
            Browser::Firefox => r"Software\Mozilla",
        };
        format!(r"{base}\NativeMessagingHosts\{host}")
    }

    /// The browser's profile root, which exists when it is installed and has run (Windows).
    #[cfg(windows)]
    fn installed(self) -> bool {
        let local = dirs::data_local_dir();
        let roaming = dirs::data_dir();
        let p = match self {
            Browser::Chrome => local.map(|d| d.join(r"Google\Chrome\User Data")),
            Browser::Edge => local.map(|d| d.join(r"Microsoft\Edge\User Data")),
            Browser::Brave => local.map(|d| d.join(r"BraveSoftware\Brave-Browser\User Data")),
            Browser::Chromium => local.map(|d| d.join(r"Chromium\User Data")),
            Browser::Vivaldi => local.map(|d| d.join(r"Vivaldi\User Data")),
            Browser::Opera => roaming.map(|d| d.join(r"Opera Software\Opera Stable")),
            Browser::Firefox => roaming.map(|d| d.join(r"Mozilla\Firefox")),
        };
        p.is_some_and(|p| p.is_dir())
    }

    /// Folder the browser reads host manifests from (macOS and Linux), and the profile folder
    /// whose presence means it is installed.
    #[cfg(not(windows))]
    fn manifest_dir(self) -> Option<(PathBuf, PathBuf)> {
        let home = dirs::home_dir()?;
        #[cfg(target_os = "macos")]
        let root = home.join("Library/Application Support");
        #[cfg(not(target_os = "macos"))]
        let root = home.join(".config");
        #[cfg(target_os = "macos")]
        let profile = match self {
            Browser::Chrome => "Google/Chrome",
            Browser::Edge => "Microsoft Edge",
            Browser::Brave => "BraveSoftware/Brave-Browser",
            Browser::Chromium => "Chromium",
            Browser::Vivaldi => "Vivaldi",
            Browser::Opera => "com.operasoftware.Opera",
            Browser::Firefox => "Mozilla",
        };
        #[cfg(not(target_os = "macos"))]
        let profile = match self {
            Browser::Chrome => "google-chrome",
            Browser::Edge => "microsoft-edge",
            Browser::Brave => "BraveSoftware/Brave-Browser",
            Browser::Chromium => "chromium",
            Browser::Vivaldi => "vivaldi",
            Browser::Opera => "opera",
            Browser::Firefox => "",
        };
        // Opera reads Chrome's host folder (Opera's developer docs), so its manifest goes
        // there; Opera's own profile folder tells whether it is installed.
        if self == Browser::Opera {
            #[cfg(target_os = "macos")]
            let chrome = root.join("Google/Chrome");
            #[cfg(not(target_os = "macos"))]
            let chrome = root.join("google-chrome");
            return Some((chrome.join("NativeMessagingHosts"), root.join(profile)));
        }
        if self.is_firefox() {
            // Firefox reads `~/.mozilla/native-messaging-hosts` on Linux and
            // `~/Library/Application Support/Mozilla/NativeMessagingHosts` on macOS.
            #[cfg(target_os = "macos")]
            return Some((
                root.join("Mozilla/NativeMessagingHosts"),
                root.join("Firefox"),
            ));
            #[cfg(not(target_os = "macos"))]
            return Some((
                home.join(".mozilla/native-messaging-hosts"),
                home.join(".mozilla/firefox"),
            ));
        }
        let p = root.join(profile);
        Some((p.join("NativeMessagingHosts"), p))
    }
}

/// What the host manifest must say.
#[derive(Debug, Clone)]
pub struct HostSpec<'a> {
    /// `io.github.aishot.webcontext`
    pub name: &'a str,
    /// Absolute path of the AIShot CLI executable that speaks native messaging.
    pub exe: &'a Path,
    /// `chrome-extension://<id>/` for Chromium browsers.
    pub chrome_origin: &'a str,
    /// The Firefox add-on id.
    pub firefox_id: &'a str,
}

/// Manifest JSON for one browser family.
pub fn manifest_json(spec: &HostSpec, firefox: bool) -> String {
    let mut m = serde_json::json!({
        "name": spec.name,
        "description": "AIShot page context",
        "path": spec.exe.to_string_lossy(),
        "type": "stdio",
    });
    if firefox {
        m["allowed_extensions"] = serde_json::json!([spec.firefox_id]);
    } else {
        m["allowed_origins"] = serde_json::json!([spec.chrome_origin]);
    }
    serde_json::to_string_pretty(&m).unwrap_or_default()
}

/// One browser's registration state.
#[derive(Debug, Clone, Serialize)]
pub struct HostStatus {
    pub browser: Browser,
    pub name: &'static str,
    pub installed: bool,
    pub registered: bool,
}

/// Register the host with every installed browser. Returns the browsers it was registered with.
pub fn register(spec: &HostSpec, data_dir: &Path) -> std::io::Result<Vec<Browser>> {
    if !spec.exe.is_absolute() || !spec.exe.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "the AIShot host program was not found next to the app",
        ));
    }
    imp::register(spec, data_dir)
}

/// Remove the host from every browser.
pub fn unregister(name: &str, data_dir: &Path) -> std::io::Result<()> {
    // An empty or path-like name would delete the whole NativeMessagingHosts key or reach
    // outside it.
    if name.trim().is_empty() || name.contains(['\\', '/']) || name.contains("..") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "bad host name",
        ));
    }
    imp::unregister(name, data_dir)
}

/// Which browsers are installed and which have the host registered for `exe`.
pub fn status(name: &str, exe: &Path, data_dir: &Path) -> Vec<HostStatus> {
    imp::status(name, exe, data_dir)
}

fn write_file(path: &Path, body: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    let _ = std::fs::remove_file(&tmp);
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, path)
}

/// The manifest at `path` names `exe` as its program.
fn manifest_points_at(path: &Path, exe: &Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v["path"].as_str().map(PathBuf::from))
        .is_some_and(|p| p == exe)
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegDeleteTreeW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn manifest_path(data_dir: &Path, name: &str, firefox: bool) -> PathBuf {
        let file = if firefox {
            format!("{name}.firefox.json")
        } else {
            format!("{name}.json")
        };
        data_dir.join("browser").join(file)
    }

    fn set_default(key: &str, value: &str) -> std::io::Result<()> {
        let (k, v) = (wide(key), wide(value));
        // SAFETY: valid wide strings; the default value (null name) of a per-user key.
        let rc = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                std::ptr::null(),
                REG_SZ,
                v.as_ptr().cast(),
                (v.len() * 2) as u32,
            )
        };
        if rc == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(rc as i32))
        }
    }

    fn get_default(key: &str) -> Option<String> {
        let k = wide(key);
        let mut buf = vec![0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        // SAFETY: valid wide string; buffer size in bytes.
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                k.as_ptr(),
                std::ptr::null(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        (rc == ERROR_SUCCESS).then(|| {
            let len = (size as usize / 2).saturating_sub(1).min(buf.len());
            String::from_utf16_lossy(&buf[..len])
        })
    }

    pub fn register(spec: &HostSpec, data_dir: &Path) -> std::io::Result<Vec<Browser>> {
        let mut done = Vec::new();
        for firefox in [false, true] {
            let path = manifest_path(data_dir, spec.name, firefox);
            write_file(&path, &manifest_json(spec, firefox))?;
            for b in Browser::ALL.iter().filter(|b| b.is_firefox() == firefox) {
                if !b.installed() {
                    continue;
                }
                set_default(&b.registry_key(spec.name), &path.to_string_lossy())?;
                done.push(*b);
            }
        }
        Ok(done)
    }

    pub fn unregister(name: &str, data_dir: &Path) -> std::io::Result<()> {
        for b in Browser::ALL {
            let k = wide(&b.registry_key(name));
            // SAFETY: deletes a per-user key this module created (missing keys are fine).
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, k.as_ptr()) };
        }
        for firefox in [false, true] {
            let _ = std::fs::remove_file(manifest_path(data_dir, name, firefox));
        }
        Ok(())
    }

    pub fn status(name: &str, exe: &Path, data_dir: &Path) -> Vec<HostStatus> {
        Browser::ALL
            .iter()
            .map(|&b| {
                let manifest = manifest_path(data_dir, name, b.is_firefox());
                let registered = get_default(&b.registry_key(name))
                    .is_some_and(|v| Path::new(&v) == manifest)
                    && manifest_points_at(&manifest, exe);
                HostStatus {
                    browser: b,
                    name: b.name(),
                    installed: b.installed(),
                    registered,
                }
            })
            .collect()
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn register(spec: &HostSpec, _data_dir: &Path) -> std::io::Result<Vec<Browser>> {
        let mut done = Vec::new();
        for b in Browser::ALL {
            let Some((dir, profile)) = b.manifest_dir() else {
                continue;
            };
            if !profile.is_dir() {
                continue;
            }
            write_file(
                &dir.join(format!("{}.json", spec.name)),
                &manifest_json(spec, b.is_firefox()),
            )?;
            done.push(b);
        }
        Ok(done)
    }

    pub fn unregister(name: &str, _data_dir: &Path) -> std::io::Result<()> {
        for b in Browser::ALL {
            if let Some((dir, _)) = b.manifest_dir() {
                let _ = std::fs::remove_file(dir.join(format!("{name}.json")));
            }
        }
        Ok(())
    }

    pub fn status(name: &str, exe: &Path, _data_dir: &Path) -> Vec<HostStatus> {
        Browser::ALL
            .iter()
            .map(|&b| {
                let (installed, registered) = match b.manifest_dir() {
                    Some((dir, profile)) => (
                        profile.is_dir(),
                        manifest_points_at(&dir.join(format!("{name}.json")), exe),
                    ),
                    None => (false, false),
                };
                HostStatus {
                    browser: b,
                    name: b.name(),
                    installed,
                    registered,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests_allow_only_our_extension() {
        let exe = PathBuf::from(if cfg!(windows) {
            r"C:\Program Files\AIShot\aishot.exe"
        } else {
            "/opt/aishot/aishot"
        });
        let spec = HostSpec {
            name: "io.github.aishot.webcontext",
            exe: &exe,
            chrome_origin: "chrome-extension://abc/",
            firefox_id: "aishot@local",
        };
        let chrome: serde_json::Value = serde_json::from_str(&manifest_json(&spec, false)).unwrap();
        assert_eq!(
            chrome["allowed_origins"],
            serde_json::json!(["chrome-extension://abc/"])
        );
        assert!(chrome.get("allowed_extensions").is_none());
        assert_eq!(
            chrome["path"].as_str().map(PathBuf::from),
            Some(exe.clone())
        );
        let ff: serde_json::Value = serde_json::from_str(&manifest_json(&spec, true)).unwrap();
        assert_eq!(
            ff["allowed_extensions"],
            serde_json::json!(["aishot@local"])
        );
        assert!(ff.get("allowed_origins").is_none());
    }

    #[test]
    fn register_refuses_a_missing_program() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("missing-aishot");
        let spec = HostSpec {
            name: "io.github.aishot.test",
            exe: &exe,
            chrome_origin: "chrome-extension://abc/",
            firefox_id: "aishot@local",
        };
        assert!(register(&spec, d.path()).is_err());
    }
}
