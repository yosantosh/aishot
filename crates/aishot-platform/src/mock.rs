//! In-memory platform services for tests: fixed monitors, windows, and selection.

use std::sync::Arc;

use crate::screen::CapturedMonitor;
use crate::selection::TextSelectionCapture;
use crate::traits::{Platform, PlatformError, ScreenCapture, SelectionReader, WindowLister};
use crate::windows::WindowInfo;

#[derive(Debug, Clone, Default)]
pub struct MockScreen {
    pub monitors: Vec<CapturedMonitor>,
}

impl ScreenCapture for MockScreen {
    fn capture_all(&self) -> Result<Vec<CapturedMonitor>, PlatformError> {
        if self.monitors.is_empty() {
            return Err(PlatformError::Capture("no monitors in mock".into()));
        }
        Ok(self.monitors.clone())
    }
}

#[derive(Debug, Clone, Default)]
pub struct MockWindows {
    pub windows: Vec<WindowInfo>,
}

impl WindowLister for MockWindows {
    fn active_window(&self) -> Option<WindowInfo> {
        self.windows
            .iter()
            .find(|w| w.is_focused)
            .or_else(|| self.windows.first())
            .cloned()
    }

    fn list_windows(&self) -> Vec<WindowInfo> {
        self.windows.clone()
    }
}

#[derive(Debug, Clone, Default)]
pub struct MockSelection {
    pub capture: Option<TextSelectionCapture>,
}

impl SelectionReader for MockSelection {
    fn read_selection(&self) -> Option<TextSelectionCapture> {
        self.capture.clone()
    }
}

impl Platform {
    pub fn mock(screen: MockScreen, windows: MockWindows, selection: MockSelection) -> Self {
        Self {
            screen: Arc::new(screen),
            windows: Arc::new(windows),
            selection: Arc::new(selection),
        }
    }
}

/// A black monitor of the given physical size, for capture and placement tests.
pub fn monitor(
    id: u32,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    scale_factor: f32,
) -> CapturedMonitor {
    CapturedMonitor {
        id,
        name: format!("Mock {id}"),
        x,
        y,
        width,
        height,
        scale_factor,
        is_primary: id == 1,
        rgba: std::sync::Arc::new(vec![0; width as usize * height as usize * 4]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_platform_returns_fixed_services() {
        let focused = WindowInfo {
            title: "Notes".into(),
            is_focused: true,
            ..Default::default()
        };
        let other = WindowInfo {
            title: "Browser".into(),
            ..Default::default()
        };
        let p = Platform::mock(
            MockScreen {
                monitors: vec![monitor(1, 0, 0, 4, 2, 1.0)],
            },
            MockWindows {
                windows: vec![other, focused],
            },
            MockSelection {
                capture: Some(TextSelectionCapture {
                    text: "entropy".into(),
                    window: None,
                }),
            },
        );
        assert_eq!(p.screen.capture_all().unwrap()[0].rgba.len(), 4 * 2 * 4);
        assert_eq!(p.windows.active_window().unwrap().title, "Notes");
        assert_eq!(p.windows.list_windows().len(), 2);
        assert_eq!(p.selection.read_selection().unwrap().text, "entropy");
    }

    #[test]
    fn empty_mock_screen_is_an_error() {
        assert!(MockScreen::default().capture_all().is_err());
    }
}
