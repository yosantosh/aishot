//! Platform service traits and the native implementations behind them.

use std::sync::Arc;

use crate::screen::{capture_all_monitors, CapturedMonitor};
use crate::selection::{capture_selection, TextSelectionCapture};
use crate::windows::{self, WindowInfo};

#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("screen capture failed: {0}")]
    Capture(String),
    #[error("{0} is not supported on this platform yet")]
    Unsupported(&'static str),
    #[error("permission needed: {0}")]
    PermissionDenied(String),
}

/// Captures every monitor in one pass.
pub trait ScreenCapture: Send + Sync {
    fn capture_all(&self) -> Result<Vec<CapturedMonitor>, PlatformError>;
}

/// Lists visible top-level windows and finds the focused one.
pub trait WindowLister: Send + Sync {
    fn active_window(&self) -> Option<WindowInfo>;
    /// Visible, non-minimized windows in top-to-bottom z-order.
    fn list_windows(&self) -> Vec<WindowInfo>;
    /// Mouse position in physical virtual-desktop pixels, if known.
    fn cursor_position(&self) -> Option<(i32, i32)> {
        None
    }
}

/// Reads the text the user has selected in the focused app.
pub trait SelectionReader: Send + Sync {
    fn read_selection(&self) -> Option<TextSelectionCapture>;

    /// Watcher variant: the clipboard fallback is only allowed when the release looked like a
    /// text selection. Platforms without a separate path fall back to `read_selection`.
    fn read_selection_for_watch(&self, allow_clipboard: bool) -> Option<TextSelectionCapture> {
        let _ = allow_clipboard;
        self.read_selection()
    }
}

/// The set of OS services one AIShot process uses.
#[derive(Clone)]
pub struct Platform {
    pub screen: Arc<dyn ScreenCapture>,
    pub windows: Arc<dyn WindowLister>,
    pub selection: Arc<dyn SelectionReader>,
}

impl Platform {
    /// Services backed by the real OS APIs of the current platform.
    pub fn native() -> Self {
        Self {
            screen: Arc::new(NativeScreen),
            windows: Arc::new(NativeWindows),
            selection: Arc::new(NativeSelection),
        }
    }
}

struct NativeScreen;

impl ScreenCapture for NativeScreen {
    fn capture_all(&self) -> Result<Vec<CapturedMonitor>, PlatformError> {
        #[cfg(target_os = "macos")]
        if !crate::permissions::screen_recording_granted() {
            crate::permissions::request_screen_recording();
            return Err(PlatformError::PermissionDenied(
                "Screen Recording. Allow AIShot in System Settings > Privacy & Security > Screen Recording, then quit and reopen AIShot.".into(),
            ));
        }
        capture_all_monitors().map_err(PlatformError::Capture)
    }
}

struct NativeWindows;

impl WindowLister for NativeWindows {
    fn active_window(&self) -> Option<WindowInfo> {
        windows::active_window()
    }

    fn list_windows(&self) -> Vec<WindowInfo> {
        windows::list_windows()
    }

    fn cursor_position(&self) -> Option<(i32, i32)> {
        windows::cursor_position()
    }
}

struct NativeSelection;

impl SelectionReader for NativeSelection {
    fn read_selection(&self) -> Option<TextSelectionCapture> {
        capture_selection()
    }

    fn read_selection_for_watch(&self, allow_clipboard: bool) -> Option<TextSelectionCapture> {
        crate::selection::capture_selection_for_watch(allow_clipboard)
    }
}
