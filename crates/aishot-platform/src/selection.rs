//! Grab highlighted text from the focused window (Windows UIA TextPattern + clipboard-preserving fallback).

use crate::windows::{self, WindowInfo};

#[derive(Debug, Clone, Default)]
pub struct TextSelectionCapture {
    pub text: String,
    pub window: Option<WindowInfo>,
}

/// Grab currently highlighted text and foreground window metadata. Returns nothing for protected
/// apps (password managers, private browsing) or when the focus is in a password field.
pub fn capture_selection() -> Option<TextSelectionCapture> {
    let win = windows::active_window();
    if let Some(w) = &win {
        let denylist = aishot_core::security::Denylist::default();
        if denylist.is_protected(
            if w.exe_path.is_empty() {
                &w.app
            } else {
                &w.exe_path
            },
            &w.title,
        ) {
            return None;
        }
    }
    #[cfg(target_os = "windows")]
    if focused_is_password() {
        return None;
    }

    #[cfg(target_os = "windows")]
    if let Some(txt) = win_uia_selection().filter(|s| !s.trim().is_empty()) {
        return Some(TextSelectionCapture {
            text: txt,
            window: win,
        });
    }

    // Clipboard-preserving fallback (also works on Linux/macOS or non-UIA Electron/Canvas apps)
    if let Some(txt) = clipboard_copy_selection().filter(|s| !s.trim().is_empty()) {
        return Some(TextSelectionCapture {
            text: txt,
            window: win,
        });
    }

    None
}

/// True when the focused control is a password field, or when that can't be determined.
#[cfg(target_os = "windows")]
fn focused_is_password() -> bool {
    use uiautomation::UIAutomation;
    // If UI Automation itself is unavailable, the clipboard fallback is still allowed (many
    // apps don't expose UIA). If the focused element is found but its type can't be read, treat
    // it as a password field and read nothing.
    let Ok(auto) = UIAutomation::new() else {
        return false;
    };
    let Ok(el) = auto.get_focused_element() else {
        return false;
    };
    el.is_password().unwrap_or(true)
}

#[cfg(target_os = "windows")]
fn win_uia_selection() -> Option<String> {
    use uiautomation::patterns::UITextPattern;
    use uiautomation::UIAutomation;

    let auto = UIAutomation::new().ok()?;
    let el = auto.get_focused_element().ok()?;
    // Never read a password field; treat an unknown answer as a password field.
    if el.is_password().unwrap_or(true) {
        return None;
    }
    let pat = el.get_pattern::<UITextPattern>().ok()?;
    let ranges = pat.get_selection().ok()?;
    let mut parts = Vec::new();
    for r in ranges {
        if let Ok(t) = r.get_text(16_000) {
            if !t.is_empty() {
                parts.push(t);
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

fn clipboard_copy_selection() -> Option<String> {
    let mut cb = arboard::Clipboard::new().ok()?;
    let previous = cb.get_text().ok();
    #[cfg(target_os = "windows")]
    {
        send_ctrl_c_windows();
        std::thread::sleep(std::time::Duration::from_millis(65));
    }
    let copied = cb.get_text().ok();
    if let Some(prev) = previous {
        if copied.as_deref() != Some(prev.as_str()) {
            let _ = cb.set_text(prev);
        }
    }
    copied
}

#[cfg(target_os = "windows")]
fn send_ctrl_c_windows() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_C, VK_CONTROL,
    };

    fn key(vk: u16, flags: u32) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }

    let inputs = [
        key(VK_CONTROL, 0),
        key(VK_C, 0),
        key(VK_C, KEYEVENTF_KEYUP),
        key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    // SAFETY: Standard Win32 SendInput with a static-length array of initialized INPUT structs.
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    }
}
