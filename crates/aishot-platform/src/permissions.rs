//! macOS privacy permissions AIShot needs.
//!
//! - Screen Recording: required to capture the screen. `CGPreflightScreenCaptureAccess` checks it
//!   without a prompt; `CGRequestScreenCaptureAccess` shows the system prompt once.
//! - Accessibility: required to read selected text and the focused app (Phase 8/9).
//!   `AXIsProcessTrusted` checks it.
//!
//! macOS only applies a newly granted Screen Recording permission after the app restarts.

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
}

#[cfg(target_os = "macos")]
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

#[cfg(target_os = "macos")]
pub fn screen_recording_granted() -> bool {
    // SAFETY: no arguments; documented to be callable from any thread.
    unsafe { CGPreflightScreenCaptureAccess() }
}

#[cfg(target_os = "macos")]
pub fn request_screen_recording() {
    // SAFETY: no arguments; shows the system prompt at most once per app.
    unsafe {
        CGRequestScreenCaptureAccess();
    }
}

#[cfg(target_os = "macos")]
pub fn accessibility_granted() -> bool {
    // SAFETY: no arguments.
    unsafe { AXIsProcessTrusted() }
}

#[cfg(not(target_os = "macos"))]
pub fn screen_recording_granted() -> bool {
    true
}

#[cfg(not(target_os = "macos"))]
pub fn request_screen_recording() {}

#[cfg(not(target_os = "macos"))]
pub fn accessibility_granted() -> bool {
    true
}
