//! Global hotkeys and the Print Screen single/double-tap logic.
//!
//! Single PrtScr = capture overlay. Double PrtScr (second press within `DOUBLE_PRESS_WINDOW`) =
//! instant AI capture. A single press is only reported once the window has passed without a
//! second press, so a double tap never opens the overlay first.

use std::time::{Duration, Instant};

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

/// Short enough that a single press still feels instant, long enough for a natural double tap.
pub const DOUBLE_PRESS_WINDOW: Duration = Duration::from_millis(300);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTrigger {
    CaptureOverlay,
    CaptureInstantAi,
    QuickAsk,
    ExplainSelection,
    OpenHistory,
}

/// Tells a single press from a double press without firing the single one early.
#[derive(Debug, Default)]
pub struct DoubleTapDetector {
    pending: Option<Instant>,
}

impl DoubleTapDetector {
    pub fn new() -> Self {
        Self::default()
    }

    /// A press arrived. Returns `CaptureInstantAi` for the second press of a double tap;
    /// otherwise remembers the press and returns `None` (it may still become a double).
    pub fn press(&mut self, now: Instant) -> Option<CaptureTrigger> {
        match self.pending {
            Some(first) if now.duration_since(first) <= DOUBLE_PRESS_WINDOW => {
                self.pending = None;
                Some(CaptureTrigger::CaptureInstantAi)
            }
            _ => {
                self.pending = Some(now);
                None
            }
        }
    }

    /// Call regularly: returns `CaptureOverlay` once a pending single press has timed out.
    pub fn tick(&mut self, now: Instant) -> Option<CaptureTrigger> {
        match self.pending {
            Some(first) if now.duration_since(first) > DOUBLE_PRESS_WINDOW => {
                self.pending = None;
                Some(CaptureTrigger::CaptureOverlay)
            }
            _ => None,
        }
    }

    pub fn is_waiting(&self) -> bool {
        self.pending.is_some()
    }
}

pub struct RegisteredHotkeys {
    pub manager: GlobalHotKeyManager,
    pub prtscr_id: u32,
    pub ai_shot_id: u32,
    pub quick_ask_id: u32,
    pub explain_sel_id: u32,
    pub history_id: u32,
    /// Shortcuts another app (or Windows) already holds, shown in Settings.
    pub failed: Vec<&'static str>,
    detector: DoubleTapDetector,
}

/// macOS keyboards have no Print Screen key; Cmd+Shift+2 is AIShot's capture key there.
#[cfg(target_os = "macos")]
fn capture_key() -> (&'static str, HotKey) {
    (
        "Cmd+Shift+2",
        HotKey::new(Some(Modifiers::META | Modifiers::SHIFT), Code::Digit2),
    )
}

#[cfg(not(target_os = "macos"))]
fn capture_key() -> (&'static str, HotKey) {
    ("Print Screen", HotKey::new(None, Code::PrintScreen))
}

impl RegisteredHotkeys {
    pub fn register_defaults() -> Result<Self, String> {
        let manager = GlobalHotKeyManager::new()
            .map_err(|e| format!("Global hotkeys are unavailable: {e}"))?;
        let (capture_name, prtscr) = capture_key();
        let ai_shot = HotKey::new(Some(Modifiers::META | Modifiers::SHIFT), Code::KeyA);
        let quick_ask = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyI);
        let explain_sel = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyE);
        let history = HotKey::new(Some(Modifiers::META | Modifiers::SHIFT), Code::KeyH);

        let mut failed = Vec::new();
        for (name, hk) in [
            (capture_name, prtscr),
            ("Ctrl+Alt+I", quick_ask),
            ("Ctrl+Alt+E", explain_sel),
            ("Win+Shift+H", history),
        ] {
            if let Err(e) = manager.register(hk) {
                tracing::warn!("{name} is already used by another app or by Windows: {e}");
                failed.push(name);
            }
        }
        // AI capture: Win+Shift+A, or Ctrl+Alt+A when Windows already uses Win+Shift+A
        // (newer Windows 11 builds give it to a built-in feature).
        let ai_shot = match manager.register(ai_shot) {
            Ok(()) => ai_shot,
            Err(_) => {
                let fallback = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyA);
                match manager.register(fallback) {
                    Ok(()) => {
                        tracing::info!(
                            "Win+Shift+A is taken by Windows; AI capture uses Ctrl+Alt+A"
                        );
                        fallback
                    }
                    Err(e) => {
                        tracing::warn!("no AI capture shortcut available: {e}");
                        failed.push("Win+Shift+A / Ctrl+Alt+A");
                        ai_shot
                    }
                }
            }
        };

        Ok(Self {
            manager,
            prtscr_id: prtscr.id(),
            ai_shot_id: ai_shot.id(),
            quick_ask_id: quick_ask.id(),
            explain_sel_id: explain_sel.id(),
            history_id: history.id(),
            failed,
            detector: DoubleTapDetector::new(),
        })
    }

    /// All triggers ready now: hotkey presses plus a single PrtScr whose double-tap window ended.
    pub fn poll(&mut self) -> Vec<CaptureTrigger> {
        let now = Instant::now();
        let mut out = Vec::new();
        while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
            if ev.state != HotKeyState::Pressed {
                continue;
            }
            let t = if ev.id == self.prtscr_id {
                self.detector.press(now)
            } else if ev.id == self.ai_shot_id {
                Some(CaptureTrigger::CaptureInstantAi)
            } else if ev.id == self.quick_ask_id {
                Some(CaptureTrigger::QuickAsk)
            } else if ev.id == self.explain_sel_id {
                Some(CaptureTrigger::ExplainSelection)
            } else if ev.id == self.history_id {
                Some(CaptureTrigger::OpenHistory)
            } else {
                None
            };
            out.extend(t);
        }
        out.extend(self.detector.tick(now));
        out
    }

    /// True while a single PrtScr press is waiting to see if a second one follows (the event
    /// loop polls faster then).
    pub fn waiting_for_double_tap(&self) -> bool {
        self.detector.is_waiting()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_tap_fires_only_instant_ai() {
        let mut d = DoubleTapDetector::new();
        let t0 = Instant::now();
        assert_eq!(d.press(t0), None);
        assert_eq!(d.tick(t0 + Duration::from_millis(100)), None);
        assert_eq!(
            d.press(t0 + Duration::from_millis(200)),
            Some(CaptureTrigger::CaptureInstantAi)
        );
        // Nothing left pending: the overlay never opens for a double tap.
        assert_eq!(d.tick(t0 + Duration::from_secs(2)), None);
    }

    #[test]
    fn single_tap_fires_overlay_after_the_window() {
        let mut d = DoubleTapDetector::new();
        let t0 = Instant::now();
        assert_eq!(d.press(t0), None);
        assert!(d.is_waiting());
        assert_eq!(d.tick(t0 + DOUBLE_PRESS_WINDOW), None);
        assert_eq!(
            d.tick(t0 + DOUBLE_PRESS_WINDOW + Duration::from_millis(1)),
            Some(CaptureTrigger::CaptureOverlay)
        );
        assert!(!d.is_waiting());
    }

    #[test]
    fn slow_second_press_starts_a_new_cycle() {
        let mut d = DoubleTapDetector::new();
        let t0 = Instant::now();
        assert_eq!(d.press(t0), None);
        assert_eq!(
            d.tick(t0 + Duration::from_millis(400)),
            Some(CaptureTrigger::CaptureOverlay)
        );
        assert_eq!(d.press(t0 + Duration::from_millis(450)), None);
        assert!(d.is_waiting());
    }
}
