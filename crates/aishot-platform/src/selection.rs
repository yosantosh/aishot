//! Grab highlighted text from the focused window (Windows UIA TextPattern + clipboard-preserving fallback).

#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::time::Duration;

use crate::windows::{self, WindowInfo};

#[derive(Debug, Clone, Default)]
pub struct TextSelectionCapture {
    pub text: String,
    pub window: Option<WindowInfo>,
}

/// Grab currently highlighted text and foreground window metadata. Returns nothing for protected
/// apps (password managers, private browsing) or when the focus is in a password field.
pub fn capture_selection() -> Option<TextSelectionCapture> {
    capture_selection_inner(true)
}

/// The selection watcher calls this after a drag or double click. UI Automation is always tried;
/// the clipboard fallback sends Ctrl+C, so the caller allows it only when the gesture touched
/// text (I-beam cursor at press or release).
pub fn capture_selection_for_watch(allow_clipboard: bool) -> Option<TextSelectionCapture> {
    capture_selection_inner(allow_clipboard)
}

fn capture_selection_inner(allow_clipboard: bool) -> Option<TextSelectionCapture> {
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
    let app = win.as_ref().map(|w| w.app.clone()).unwrap_or_default();
    #[cfg(target_os = "windows")]
    if focused_is_password() {
        tracing::debug!(%app, "selection: focus is a password field (or unknown); skipped");
        return None;
    }

    #[cfg(target_os = "windows")]
    if let Some(txt) = win_uia_selection().filter(|s| !s.trim().is_empty()) {
        tracing::debug!(%app, chars = txt.chars().count(), "selection: read via UI Automation");
        return Some(TextSelectionCapture {
            text: txt,
            window: win,
        });
    }

    if !allow_clipboard {
        tracing::debug!(%app, "selection: UI Automation had none; copy fallback not allowed");
        return None;
    }
    if win.as_ref().is_some_and(|w| {
        copy_key_is_unsafe(if w.app.is_empty() {
            &w.exe_path
        } else {
            &w.app
        })
    }) {
        tracing::debug!(%app, "selection: terminal; copy fallback skipped");
        return None;
    }
    #[cfg(target_os = "windows")]
    if !wait_for_modifiers_released() {
        tracing::debug!(%app, "selection: modifier keys still held; copy fallback skipped");
        return None;
    }

    // Clipboard-preserving fallback (apps without UI Automation text: Brave/Chrome by default,
    // many Electron and canvas apps).
    match clipboard_copy_selection(win.as_ref()).filter(|s| !s.trim().is_empty()) {
        Some(txt) => {
            tracing::debug!(%app, chars = txt.chars().count(), "selection: read via copy");
            Some(TextSelectionCapture {
                text: txt,
                window: win,
            })
        }
        None => {
            tracing::debug!(%app, "selection: copy produced no text");
            None
        }
    }
}

/// Apps where a simulated Ctrl+C does something other than copy: in a terminal it interrupts the
/// running program. The copy fallback never runs there.
const NO_COPY_KEY_APPS: &[&str] = &[
    "windowsterminal",
    "openconsole",
    "conhost",
    "cmd",
    "powershell",
    "pwsh",
    "wezterm-gui",
    "alacritty",
    "mintty",
    "kitty",
    "putty",
    "tabby",
    "hyper",
    "terminal",
    "iterm2",
    "warp",
    "ghostty",
];

fn copy_key_is_unsafe(app: &str) -> bool {
    let base = app
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(app)
        .trim()
        .to_lowercase();
    let base = base
        .strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".app"))
        .unwrap_or(&base);
    NO_COPY_KEY_APPS.contains(&base)
}

/// A simulated Ctrl+C while the user still holds Shift, Alt, or Win becomes another shortcut
/// (Ctrl+Shift+C opens DevTools in browsers). Wait briefly for release (the Ctrl+Alt+E hotkey
/// path arrives with keys still down); give up if they stay held.
#[cfg(target_os = "windows")]
fn wait_for_modifiers_released() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    let held = || {
        [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
            .iter()
            // SAFETY: reads the async key state of a virtual key.
            .any(|vk| unsafe { GetAsyncKeyState(i32::from(*vk)) } as u16 & 0x8000 != 0)
    };
    let started = std::time::Instant::now();
    while held() {
        if started.elapsed() > Duration::from_millis(400) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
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

/// How long to wait for the app to answer the simulated copy.
#[cfg(any(target_os = "windows", target_os = "macos"))]
const COPY_WAIT: Duration = Duration::from_millis(150);
#[cfg(any(target_os = "windows", target_os = "macos"))]
const COPY_POLL: Duration = Duration::from_millis(10);

/// Windows: copy the selection with Ctrl+C, read it, then restore the user's clipboard exactly.
///
/// The clipboard change counter decides everything, never text comparison:
/// - counter unchanged: the app copied nothing (no selection). Nothing to restore, and the old
///   clipboard text is never mistaken for a selection.
/// - counter moved once and still matches when restoring: put the snapshot back.
/// - counter moved again before restore: the user (or another app) copied something new; leave it.
///
/// If the clipboard can't be saved (locked, or larger than the snapshot limit), no copy is sent,
/// so the user's clipboard is never lost.
#[cfg(target_os = "windows")]
fn clipboard_copy_selection(_win: Option<&WindowInfo>) -> Option<String> {
    let snapshot = crate::clipboard::snapshot()?;
    let before = crate::clipboard::sequence();

    send_ctrl_c_windows();

    let started = std::time::Instant::now();
    let mut after = before;
    while started.elapsed() < COPY_WAIT {
        std::thread::sleep(COPY_POLL);
        after = crate::clipboard::sequence();
        if after != before {
            break;
        }
    }
    if after == before {
        return None;
    }
    // Apps write the clipboard in several steps (Chromium's PDF viewer: empty, then HTML,
    // then text, about 9 counter changes in a few ms). Wait until the counter stops moving,
    // or the text may not be there yet and the restore would race the app's last writes.
    let settled = wait_for_clipboard_settle(after);
    let copied = arboard::Clipboard::new()
        .ok()
        .and_then(|mut cb| cb.get_text().ok());

    // Restore even when no text came out (an image or file copy), so the user's clipboard
    // always comes back.
    if !crate::clipboard::restore(&snapshot, settled) {
        tracing::debug!("clipboard changed again before restore; leaving the new content");
    }
    copied
}

/// How long the clipboard counter must stay still to count as settled, and the most AIShot
/// waits for that.
#[cfg(target_os = "windows")]
const SETTLE_QUIET: Duration = Duration::from_millis(30);
#[cfg(target_os = "windows")]
const SETTLE_MAX: Duration = Duration::from_millis(250);

/// The clipboard counter once it has been still for `SETTLE_QUIET` (bounded by `SETTLE_MAX`).
#[cfg(target_os = "windows")]
fn wait_for_clipboard_settle(mut seq: u32) -> u32 {
    let started = std::time::Instant::now();
    let mut still_since = std::time::Instant::now();
    while started.elapsed() < SETTLE_MAX {
        std::thread::sleep(Duration::from_millis(5));
        let now = crate::clipboard::sequence();
        if now != seq {
            seq = now;
            still_since = std::time::Instant::now();
        } else if still_since.elapsed() >= SETTLE_QUIET {
            break;
        }
    }
    seq
}

/// macOS: send Cmd+C, read the text, restore the old pasteboard. `arboard` has no change
/// counter, so a selection is "new text that differs from what was there".
#[cfg(target_os = "macos")]
fn clipboard_copy_selection(_win: Option<&WindowInfo>) -> Option<String> {
    let snapshot = crate::clipboard::snapshot()?;
    let mut cb = arboard::Clipboard::new().ok()?;
    let previous = cb.get_text().ok();
    send_cmd_c_macos();

    let started = std::time::Instant::now();
    let mut copied = None;
    while started.elapsed() < COPY_WAIT {
        std::thread::sleep(COPY_POLL);
        let now = cb.get_text().ok();
        if now.is_some() && now != previous {
            copied = now;
            break;
        }
    }
    copied.as_ref()?;
    crate::clipboard::restore(&snapshot, 0);
    copied
}

/// Linux: the GNOME extension owns selection for now; no simulated copy.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn clipboard_copy_selection(_win: Option<&WindowInfo>) -> Option<String> {
    None
}

#[cfg(target_os = "macos")]
fn send_cmd_c_macos() {
    use std::ffi::c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreateKeyboardEvent(source: *mut c_void, key: u16, down: bool) -> *mut c_void;
        fn CGEventSetFlags(event: *mut c_void, flags: u64);
        fn CGEventPost(tap: u32, event: *mut c_void);
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    const KEY_C: u16 = 8;
    const FLAG_COMMAND: u64 = 1 << 20;
    const HID_EVENT_TAP: u32 = 0;
    for down in [true, false] {
        // SAFETY: creates, posts, and releases one keyboard event.
        unsafe {
            let event = CGEventCreateKeyboardEvent(std::ptr::null_mut(), KEY_C, down);
            if event.is_null() {
                return;
            }
            CGEventSetFlags(event, FLAG_COMMAND);
            CGEventPost(HID_EVENT_TAP, event);
            CFRelease(event);
        }
    }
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
