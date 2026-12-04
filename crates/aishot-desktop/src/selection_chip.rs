//! The tiny, focus-free "Ask AI" chip that appears after a text selection (plan E1, Phase 8).
//!
//! It opens just below the release point, never takes keyboard focus, and closes on click,
//! timeout, or a press anywhere else. Clicking it resolves the selection's context in the
//! background and opens the answer popup. Context is resolved only on click, so the chip itself
//! shows within the 100 ms budget.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aishot_platform::windows::WindowInfo;
use gpui_kit::component::h_flex;
use gpui_kit::{
    bounds, div, point, px, rgb, size, AnyWindowHandle, App, AppContext as _, Context,
    InteractiveElement as _, IntoElement, ParentElement as _, Render,
    StatefulInteractiveElement as _, Styled as _, Window, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions,
};
use gpui_kit::{ease_out_quint, Animation, AnimationExt as _};

use crate::app_state::AppState;
use crate::popup_window::{PopupLaunch, PopupWindow};
use crate::theme::{Glass, GlassExt as _, ACCENT_BLUE, MOTION_FAST, TEXT_PRIMARY};

const CHIP_WIDTH: f32 = 96.0;
const CHIP_HEIGHT: f32 = 32.0;

/// The open chip and its rect in mouse units, for hit-testing global presses.
struct OpenChip {
    handle: AnyWindowHandle,
    mouse_rect: (i32, i32, i32, i32),
}

static OPEN: Mutex<Option<OpenChip>> = Mutex::new(None);
/// Bumped by every press and every new chip. A selection read that finishes after the user has
/// pressed again, or a timer of a replaced chip, sees a newer value and does nothing.
static GENERATION: AtomicU64 = AtomicU64::new(0);

/// Start a new selection request; pass the result to [`open`].
pub fn begin_request() -> u64 {
    GENERATION.fetch_add(1, Ordering::SeqCst) + 1
}

fn is_current(generation: u64) -> bool {
    GENERATION.load(Ordering::SeqCst) == generation
}

/// True when a global press at this point (OS mouse units) landed on the open chip.
pub fn contains_point(x: i32, y: i32) -> bool {
    OPEN.lock()
        .ok()
        .and_then(|open| open.as_ref().map(|c| c.mouse_rect))
        .is_some_and(|(left, top, right, bottom)| x >= left && x < right && y >= top && y < bottom)
}

/// Forget the open chip and cancel pending reads and timers, returning its handle.
fn take_open() -> Option<OpenChip> {
    begin_request();
    OPEN.lock().unwrap_or_else(|p| p.into_inner()).take()
}

/// Close the chip if one is open, and cancel any selection read still in flight. Not for use
/// inside the chip's own handlers: GPUI ignores a window updating itself through its handle.
pub fn dismiss(cx: &mut App) {
    if let Some(open) = take_open() {
        let _ = open
            .handle
            .update(cx, |_, window, _| window.remove_window());
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ChipPlacement {
    /// Chip origin in GPUI logical coordinates.
    pub anchor: (f32, f32),
    /// The monitor's logical bounds, to pick the matching GPUI display.
    pub monitor_bounds: (f32, f32, f32, f32),
    /// The chip in OS mouse units (physical pixels on Windows, points on macOS).
    pub mouse_rect: (i32, i32, i32, i32),
}

/// Chip origin just below/right of the release point, flipped near the right or bottom edge
/// and kept inside the monitor. Pure so the edge cases are tested.
pub fn chip_origin(
    logical_x: f32,
    logical_y: f32,
    monitor_bounds: (f32, f32, f32, f32),
) -> (f32, f32) {
    let (mon_x, mon_y, mon_w, mon_h) = monitor_bounds;
    let mut x = logical_x + 10.0;
    let mut y = logical_y + 14.0;
    if x + CHIP_WIDTH > mon_x + mon_w {
        x = logical_x - CHIP_WIDTH - 10.0;
    }
    if y + CHIP_HEIGHT > mon_y + mon_h {
        y = logical_y - CHIP_HEIGHT - 14.0;
    }
    (x.max(mon_x + 4.0), y.max(mon_y + 4.0))
}

/// Place the chip for a release point in OS mouse units, using that monitor's own scale.
pub fn place_at(mouse_x: i32, mouse_y: i32) -> Option<ChipPlacement> {
    use aishot_platform::screen::POINTS_ARE_LOGICAL;
    let monitor = aishot_platform::screen::monitor_info_at_point(mouse_x, mouse_y)?;
    // Mouse units per logical pixel.
    let unit = if POINTS_ARE_LOGICAL {
        1.0
    } else {
        monitor.scale()
    };
    let monitor_bounds = monitor.logical_bounds();
    let (x, y) = chip_origin(mouse_x as f32 / unit, mouse_y as f32 / unit, monitor_bounds);
    Some(ChipPlacement {
        anchor: (x, y),
        monitor_bounds,
        mouse_rect: (
            (x * unit).floor() as i32,
            (y * unit).floor() as i32,
            ((x + CHIP_WIDTH) * unit).ceil() as i32,
            ((y + CHIP_HEIGHT) * unit).ceil() as i32,
        ),
    })
}

/// Open the chip for a finished selection read, unless the user pressed again meanwhile.
#[allow(clippy::too_many_arguments)]
pub fn open(
    generation: u64,
    state: Arc<AppState>,
    text: String,
    window_info: Option<WindowInfo>,
    placement: ChipPlacement,
    timeout_ms: u64,
    on_open_history: Arc<dyn Fn(&mut App) + Send + Sync>,
    on_open_settings: Arc<dyn Fn(&mut App) + Send + Sync>,
    cx: &mut App,
) {
    if !is_current(generation) {
        return;
    }
    if let Some(old) = OPEN.lock().unwrap_or_else(|p| p.into_inner()).take() {
        let _ = old.handle.update(cx, |_, window, _| window.remove_window());
    }

    let display_id = cx
        .displays()
        .into_iter()
        .find(|display| {
            let b = display.bounds();
            (f32::from(b.origin.x) - placement.monitor_bounds.0).abs() < 2.0
                && (f32::from(b.origin.y) - placement.monitor_bounds.1).abs() < 2.0
        })
        .map(|display| display.id());

    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds(
            point(px(placement.anchor.0), px(placement.anchor.1)),
            size(px(CHIP_WIDTH), px(CHIP_HEIGHT)),
        ))),
        display_id,
        titlebar: None,
        kind: WindowKind::PopUp,
        // Never steal focus from the app the user is reading.
        focus: false,
        show: true,
        is_movable: false,
        is_resizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };

    let chip = SelectionChip {
        state,
        text,
        window_info,
        anchor: placement.anchor,
        on_open_history,
        on_open_settings,
    };
    match gpui_kit::open_window(opts, cx, move |_, cx| cx.new(|_| chip)) {
        Ok((handle, _)) => {
            *OPEN.lock().unwrap_or_else(|p| p.into_inner()) = Some(OpenChip {
                handle,
                mouse_rect: placement.mouse_rect,
            });
            // Auto-hide. A press or a newer chip changes the generation, which cancels this.
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(timeout_ms))
                    .await;
                if is_current(generation) {
                    cx.update(dismiss);
                }
            })
            .detach();
        }
        Err(e) => tracing::warn!("couldn't open the selection chip: {e}"),
    }
}

struct SelectionChip {
    state: Arc<AppState>,
    text: String,
    window_info: Option<WindowInfo>,
    anchor: (f32, f32),
    on_open_history: Arc<dyn Fn(&mut App) + Send + Sync>,
    on_open_settings: Arc<dyn Fn(&mut App) + Send + Sync>,
}

impl SelectionChip {
    /// Resolve context off the UI thread (it can take hundreds of ms), then open the popup.
    /// The window captured at selection time is used: by now AIShot itself is in front.
    fn ask(&mut self, cx: &mut App) {
        let state = Arc::clone(&self.state);
        let text = self.text.clone();
        let win = self.window_info.clone();
        let anchor = self.anchor;
        let (on_hist, on_sett) = (
            Arc::clone(&self.on_open_history),
            Arc::clone(&self.on_open_settings),
        );
        let st = Arc::clone(&state);
        let task = cx.background_executor().spawn(async move {
            let context = st.resolve_with_session(win.as_ref(), &text, false, || {
                st.context.resolve_selection_context(&text, win.as_ref())
            });
            (text, context)
        });
        cx.spawn(async move |cx| {
            let (selected_text, context) = task.await;
            cx.update(|cx| {
                PopupWindow::open(
                    state,
                    PopupLaunch::TextSelection {
                        selected_text,
                        context,
                    },
                    Some(anchor),
                    on_hist,
                    on_sett,
                    cx,
                )
            });
        })
        .detach();
    }
}

impl Render for SelectionChip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .id("selection-chip")
            .size_full()
            .items_center()
            .justify_center()
            .gap_1p5()
            .glass(Glass::Floating)
            .rounded_full()
            .cursor_pointer()
            .text_color(rgb(TEXT_PRIMARY))
            .on_click(cx.listener(|this, _, window, cx| {
                this.ask(cx);
                take_open();
                window.remove_window();
            }))
            .child(div().text_sm().text_color(rgb(ACCENT_BLUE)).child("✦"))
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .child("Ask AI"),
            )
            .with_animation(
                "chip-enter",
                Animation::new(MOTION_FAST).with_easing(ease_out_quint()),
                |el, t| el.opacity(t),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chip_sits_below_right_and_flips_at_the_edges() {
        let monitor = (0.0, 0.0, 1920.0, 1080.0);
        assert_eq!(chip_origin(300.0, 200.0, monitor), (310.0, 214.0));

        let (x, y) = chip_origin(1910.0, 1070.0, monitor);
        assert!(x >= 4.0 && x + CHIP_WIDTH <= 1920.0);
        assert!(y >= 4.0 && y + CHIP_HEIGHT <= 1080.0);

        // Second monitor to the right at a negative-free offset.
        let right = (1920.0, 0.0, 1280.0, 720.0);
        let (x, _) = chip_origin(1921.0, 10.0, right);
        assert!(x >= 1924.0 - 0.01);
    }

    #[test]
    fn a_press_cancels_a_pending_selection_read() {
        let first = begin_request();
        assert!(is_current(first));
        let _press = begin_request();
        assert!(!is_current(first));
    }
}
