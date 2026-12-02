//! Global hotkey definitions and single vs. double-PrtScr state machine.

use std::time::{Duration, Instant};

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

pub const DOUBLE_PRESS_WINDOW: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTrigger {
    CaptureOverlay,
    CaptureInstantAi,
    QuickAsk,
    ExplainSelection,
    OpenHistory,
}

/// Distinguishes single PrtScr (normal/augmented capture) from double PrtScr <= 500ms (direct AI mode).
#[derive(Debug, Default)]
pub struct DoubleTapDetector {
    last_press: Option<Instant>,
}

impl DoubleTapDetector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_prtscr_at(&mut self, now: Instant) -> CaptureTrigger {
        if let Some(prev) = self.last_press {
            if now.duration_since(prev) <= DOUBLE_PRESS_WINDOW {
                self.last_press = None;
                return CaptureTrigger::CaptureInstantAi;
            }
        }
        self.last_press = Some(now);
        CaptureTrigger::CaptureOverlay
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

impl RegisteredHotkeys {
    pub fn register_defaults() -> Result<Self, String> {
        let manager = GlobalHotKeyManager::new()
            .map_err(|e| format!("GlobalHotKeyManager init failed: {e}"))?;
        let prtscr = HotKey::new(None, Code::PrintScreen);
        let ai_shot = HotKey::new(Some(Modifiers::META | Modifiers::SHIFT), Code::KeyA);
        let quick_ask = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyI);
        let explain_sel = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyE);
        let history = HotKey::new(Some(Modifiers::META | Modifiers::SHIFT), Code::KeyH);

        let mut failed = Vec::new();
        for (name, hk) in [
            ("Print Screen", prtscr),
            ("Win+Shift+A", ai_shot),
            ("Ctrl+Alt+I", quick_ask),
            ("Ctrl+Alt+E", explain_sel),
            ("Win+Shift+H", history),
        ] {
            if let Err(e) = manager.register(hk) {
                tracing::warn!("{name} is already used by another app or by Windows: {e}");
                failed.push(name);
            }
        }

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

    pub fn poll_event(&mut self) -> Option<CaptureTrigger> {
        let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() else {
            return None;
        };
        if ev.state != HotKeyState::Pressed {
            return None;
        }
        if ev.id == self.prtscr_id {
            Some(self.detector.on_prtscr_at(Instant::now()))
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_tap_prtscr_within_500ms_triggers_instant_ai() {
        let mut d = DoubleTapDetector::new();
        let t0 = Instant::now();
        assert_eq!(d.on_prtscr_at(t0), CaptureTrigger::CaptureOverlay);
        assert_eq!(
            d.on_prtscr_at(t0 + Duration::from_millis(250)),
            CaptureTrigger::CaptureInstantAi
        );
        // Third tap starts a new single cycle
        assert_eq!(
            d.on_prtscr_at(t0 + Duration::from_millis(350)),
            CaptureTrigger::CaptureOverlay
        );
    }

    #[test]
    fn slow_prtscr_taps_stay_overlay() {
        let mut d = DoubleTapDetector::new();
        let t0 = Instant::now();
        assert_eq!(d.on_prtscr_at(t0), CaptureTrigger::CaptureOverlay);
        assert_eq!(
            d.on_prtscr_at(t0 + Duration::from_millis(700)),
            CaptureTrigger::CaptureOverlay
        );
    }
}
