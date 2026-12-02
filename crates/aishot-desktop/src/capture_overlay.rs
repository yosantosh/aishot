//! Instant fullscreen GPUI capture overlay displaying the frozen xcap monitor framebuffer.

use std::sync::Arc;

use aishot_core::images::prepare_rgba_screenshot;
use aishot_core::prompt::SourceContext;
use aishot_platform::screen::{
    logical_to_crop, logical_to_pixel, normalize_selection, CapturedMonitor,
};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, IconName, Selectable as _, Sizable as _};
use gpui_kit::{
    actions, bounds, div, hsla, img, point, px, rgb, size, App, AppContext as _, Context,
    FocusHandle, ImageSource, InteractiveElement as _, IntoElement as _, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Render, RenderImage,
    SharedString, Styled as _, Window, WindowBounds, WindowKind, WindowOptions,
};

use crate::app_state::AppState;
use crate::popup_window::{PopupLaunch, PopupWindow};
use crate::svg_render::rgba_to_render_image;
use gpui_kit::{ease_out_quint, Animation, AnimationExt as _};

use crate::theme::{
    Glass, GlassExt as _, ACCENT_AMBER, ACCENT_BLUE, MOTION_NORMAL, RADIUS_SM, TEXT_MUTED,
    TEXT_ON_PRIMARY, TEXT_PRIMARY,
};

actions!(aishot_overlay, [CancelOverlay]);

const OVERLAY_CONTEXT: &str = "AIShotOverlay";

pub fn register_bindings(cx: &mut App) {
    cx.bind_keys([KeyBinding::new(
        "escape",
        CancelOverlay,
        Some(OVERLAY_CONTEXT),
    )]);
}

pub struct CaptureOverlay {
    state: Arc<AppState>,
    monitor: CapturedMonitor,
    frozen_img: Option<Arc<RenderImage>>,
    context: SourceContext,
    drag_start: Option<(f32, f32)>,
    drag_current: Option<(f32, f32)>,
    auto_send: bool,
    /// Set once the selection is taken, so mouse-up, mouse-up-outside, and a no-button move can't
    /// finish it twice.
    finished: bool,
    /// The monitor the user was working on gets the toolbar and keyboard focus.
    is_main: bool,
    /// Every overlay window of this capture, so finishing or cancelling closes all of them.
    group: Arc<std::sync::Mutex<Vec<gpui_kit::AnyWindowHandle>>>,
    focus_handle: FocusHandle,
    on_open_history: Arc<dyn Fn(&mut App) + Send + Sync>,
    on_open_settings: Arc<dyn Fn(&mut App) + Send + Sync>,
}

/// One frozen frame per monitor, already converted for display, ready to open on the UI thread.
pub struct PreparedOverlay {
    pub monitor: CapturedMonitor,
    pub image: Option<Arc<RenderImage>>,
}

/// Capture all monitors and convert the frames for display. Runs on a background thread.
pub fn prepare_overlays(
    state: &AppState,
) -> Result<Vec<PreparedOverlay>, aishot_platform::PlatformError> {
    let monitors = state.platform.screen.capture_all()?;
    Ok(monitors
        .into_iter()
        .map(|m| {
            let image = rgba_to_render_image(m.width, m.height, (*m.rgba).clone());
            PreparedOverlay { monitor: m, image }
        })
        .collect())
}

fn close_group(group: &std::sync::Mutex<Vec<gpui_kit::AnyWindowHandle>>, cx: &mut App) {
    let handles: Vec<_> = std::mem::take(&mut *group.lock().unwrap_or_else(|p| p.into_inner()));
    for h in handles {
        let _ = h.update(cx, |_, window, _| window.remove_window());
    }
}

impl CaptureOverlay {
    /// Open one frozen overlay per monitor. `main_monitor` (where the user was working) gets the
    /// toolbar and keyboard focus.
    #[allow(clippy::too_many_arguments)]
    pub fn open_all(
        state: Arc<AppState>,
        overlays: Vec<PreparedOverlay>,
        main_monitor: u32,
        context: SourceContext,
        instant_ai: bool,
        on_open_history: Arc<dyn Fn(&mut App) + Send + Sync>,
        on_open_settings: Arc<dyn Fn(&mut App) + Send + Sync>,
        cx: &mut App,
    ) {
        let group = Arc::new(std::sync::Mutex::new(Vec::new()));
        let main_id = if overlays.iter().any(|o| o.monitor.id == main_monitor) {
            main_monitor
        } else {
            overlays.first().map(|o| o.monitor.id).unwrap_or(0)
        };
        // Open the non-main monitors first so the main one ends up on top with focus.
        let mut overlays = overlays;
        overlays.sort_by_key(|o| o.monitor.id == main_id);
        for o in overlays {
            let is_main = o.monitor.id == main_id;
            let (lx, ly, lw, lh) = o.monitor.logical_bounds();
            let display_id = cx
                .displays()
                .into_iter()
                .find(|d| {
                    let b = d.bounds();
                    (f32::from(b.origin.x) - lx).abs() < 2.0
                        && (f32::from(b.origin.y) - ly).abs() < 2.0
                })
                .map(|d| d.id());
            let opts = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds(
                    point(px(lx), px(ly)),
                    size(px(lw), px(lh)),
                ))),
                display_id,
                titlebar: None,
                kind: WindowKind::PopUp,
                focus: is_main,
                show: true,
                is_movable: false,
                is_resizable: false,
                ..Default::default()
            };
            let (state, context, group2) =
                (Arc::clone(&state), context.clone(), Arc::clone(&group));
            let (on_hist, on_sett) = (Arc::clone(&on_open_history), Arc::clone(&on_open_settings));
            let monitor_name = o.monitor.name.clone();
            let opened = gpui_kit::open_window(opts, cx, move |window, cx| {
                let entity = cx.new(|cx| Self {
                    auto_send: instant_ai || state.prefs_snapshot().auto_send,
                    state,
                    monitor: o.monitor,
                    frozen_img: o.image,
                    context,
                    drag_start: None,
                    drag_current: None,
                    finished: false,
                    is_main,
                    group: group2,
                    focus_handle: cx.focus_handle(),
                    on_open_history: on_hist,
                    on_open_settings: on_sett,
                });
                if is_main {
                    let fh = entity.read(cx).focus_handle.clone();
                    fh.focus(window, cx);
                }
                entity
            });
            match opened {
                Ok((handle, _)) => group.lock().unwrap_or_else(|p| p.into_inner()).push(handle),
                Err(e) => {
                    tracing::warn!("couldn't open the capture overlay on {monitor_name}: {e}")
                }
            }
        }
        if group.lock().unwrap_or_else(|p| p.into_inner()).is_empty() {
            state.end_capture();
        }
    }

    fn current_logical_rect(&self) -> Option<(f32, f32, f32, f32)> {
        let (x0, y0) = self.drag_start?;
        let (x1, y1) = self.drag_current?;
        Some((x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs()))
    }

    /// Close every overlay of this capture. The window running this handler is closed directly:
    /// updating it through its own handle from inside its event handler fails silently, which
    /// left the overlay stuck on screen after mouse-up. The other monitors' overlays are closed
    /// right after this handler returns.
    fn close_all(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.end_capture();
        window.remove_window();
        let group = Arc::clone(&self.group);
        cx.defer(move |cx| close_group(&group, cx));
    }

    fn finish_selection(
        &mut self,
        whole_screen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.finished {
            return;
        }
        self.state.end_capture();
        let (crop_rect, single_click_pt, anchor) = if whole_screen {
            (None, None, Some((40.0, 40.0)))
        } else if let Some((lx, ly, lw, lh)) = self.current_logical_rect() {
            if lw < 6.0 && lh < 6.0 {
                (
                    None,
                    Some(logical_to_pixel(&self.monitor, lx, ly)),
                    Some((lx, ly)),
                )
            } else {
                (
                    logical_to_crop(&self.monitor, lx, ly, lw, lh),
                    None,
                    Some((lx + lw, ly)),
                )
            }
        } else {
            return;
        };

        self.finished = true;
        self.drag_start = None;
        let sel = normalize_selection(
            self.monitor.width,
            self.monitor.height,
            crop_rect,
            single_click_pt.is_some(),
            whole_screen,
        );
        let (mon_lx, mon_ly, _, _) = self.monitor.logical_bounds();
        // Popup anchor in screen logical coordinates (overlay-local + monitor origin).
        let anchor = anchor.map(|(x, y)| (x + mon_lx, y + mon_ly));
        let work_dir = aishot_core::db::data_dir()
            .join("captures")
            .join(uuid::Uuid::new_v4().to_string());
        let monitor = self.monitor.clone();
        let context = self.context.clone();
        let state = Arc::clone(&self.state);
        let on_hist = Arc::clone(&self.on_open_history);
        let on_sett = Arc::clone(&self.on_open_settings);
        // Close the overlays now so the screen is usable at once; crop + encode (tens of ms on
        // a 4K frame) runs off the UI thread, then the popup opens.
        self.close_all(window, cx);
        let task = cx.background_executor().spawn(async move {
            prepare_rgba_screenshot(
                monitor.width,
                monitor.height,
                (*monitor.rgba).clone(),
                crop_rect,
                single_click_pt,
                &work_dir,
            )
        });
        cx.spawn(async move |_, cx| {
            let prep = match task.await {
                Ok(p) => p,
                Err(e) => {
                    tracing::error!("couldn't prepare the screenshot: {e}");
                    return;
                }
            };
            let launch = PopupLaunch::Screenshot {
                full_path: prep.full_path,
                crop_path: prep.crop_path,
                selection: sel,
                context,
            };
            cx.update(|cx| PopupWindow::open(state, launch, anchor, on_hist, on_sett, cx));
        })
        .detach();
    }

    fn cycle_provider(&mut self, cx: &mut Context<Self>) {
        let rows = self
            .state
            .cached_providers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if rows.is_empty() {
            return;
        }
        let cur = self.state.prefs_snapshot().active_provider;
        let idx = rows.iter().position(|r| r.id == cur).unwrap_or(0);
        let next = &rows[(idx + 1) % rows.len()];
        self.state
            .set_provider_model(next.id.clone(), next.default_model.clone());
        cx.notify();
    }

    fn cycle_model(&mut self, cx: &mut Context<Self>) {
        let models = self
            .state
            .cached_models
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        if models.is_empty() {
            // Not loaded yet (or it failed): ask the provider again.
            self.state
                .refresh_models_for(self.state.prefs_snapshot().active_provider);
            return;
        }
        let prefs = self.state.prefs_snapshot();
        let idx = models
            .iter()
            .position(|m| m.id == prefs.active_model)
            .unwrap_or(0);
        let next = &models[(idx + 1) % models.len()];
        self.state.set_model(next.id.clone());
        cx.notify();
    }
}

impl Render for CaptureOverlay {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl gpui_kit::IntoElement {
        let prefs = self.state.prefs_snapshot();
        let rect = self.current_logical_rect();
        let on_hist = Arc::clone(&self.on_open_history);
        let on_sett = Arc::clone(&self.on_open_settings);

        let mut root = div()
            .id("capture-overlay-root")
            .relative()
            .size_full()
            .bg(rgb(0x000000))
            .key_context(OVERLAY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(
                cx.listener(|this, _: &CancelOverlay, window, cx| this.close_all(window, cx)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    let p = (f32::from(ev.position.x), f32::from(ev.position.y));
                    this.drag_start = Some(p);
                    this.drag_current = Some(p);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                if this.drag_start.is_some() {
                    this.drag_current = Some((f32::from(ev.position.x), f32::from(ev.position.y)));
                    // Some touchpads lift without sending mouse-up to the window; if the move
                    // reports no button held, the drag is over.
                    if ev.pressed_button.is_none() {
                        this.finish_selection(false, window, cx);
                        return;
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                    if this.drag_start.is_some() {
                        this.drag_current =
                            Some((f32::from(ev.position.x), f32::from(ev.position.y)));
                        this.finish_selection(false, window, cx);
                    }
                }),
            )
            // Released past the window edge (fast drag to the screen border, or a touchpad lift).
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, window, cx| {
                    if this.drag_start.is_some() {
                        this.finish_selection(false, window, cx);
                    }
                }),
            );

        if let Some(frozen) = &self.frozen_img {
            root = root.child(img(ImageSource::Render(frozen.clone())).size_full());
        }

        // Subtle dark tint over frozen desktop
        root = root.child(div().absolute().inset_0().bg(hsla(0.0, 0.0, 0.0, 0.28)));

        if let Some((x, y, w, h)) = rect {
            root = root.child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(w.max(2.0)))
                    .h(px(h.max(2.0)))
                    .border_2()
                    .border_color(rgb(ACCENT_BLUE))
                    .bg(hsla(216.0 / 360.0, 0.98, 0.71, 0.14)),
            );
        }

        // Floating glass toolbar (stop mouse propagation so clicking pills doesn't start a drag)
        let toolbar = div()
            .id("overlay-toolbar")
            .absolute()
            .bottom(px(28.0))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                h_flex()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .glass(Glass::Floating)
                    .child(
                        div()
                            .px_2()
                            .py_1()
                            .rounded(px(RADIUS_SM))
                            .bg(rgb(TEXT_PRIMARY))
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .text_color(rgb(TEXT_ON_PRIMARY))
                            .child("AI Shot"),
                    )
                    .child(
                        Button::new("ov-provider")
                            .ghost()
                            .small()
                            .label(SharedString::from(format!("{} ▾", prefs.active_provider)))
                            .on_click(cx.listener(|this, _, _, cx| this.cycle_provider(cx))),
                    )
                    .child(
                        Button::new("ov-model")
                            .ghost()
                            .small()
                            .label(SharedString::from(if prefs.active_model.is_empty() {
                                "Default model ▾".to_string()
                            } else {
                                format!("{} ▾", prefs.active_model)
                            }))
                            .on_click(cx.listener(|this, _, _, cx| this.cycle_model(cx))),
                    )
                    .child(
                        Button::new("ov-autosend")
                            .ghost()
                            .small()
                            .selected(self.auto_send)
                            .label(if self.auto_send { "⚡ Auto" } else { "Manual" })
                            .text_color(rgb(if self.auto_send {
                                ACCENT_AMBER
                            } else {
                                TEXT_MUTED
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.auto_send = this.state.toggle_auto_send();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("ov-screen")
                            .ghost()
                            .small()
                            .label("Full Screen")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.finish_selection(true, window, cx)
                            })),
                    )
                    .child(
                        Button::new("ov-hist")
                            .ghost()
                            .small()
                            .label("History")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_all(window, cx);
                                on_hist(cx);
                            })),
                    )
                    .child(
                        Button::new("ov-sett")
                            .ghost()
                            .small()
                            .icon(IconName::Settings)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_all(window, cx);
                                on_sett(cx);
                            })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(TEXT_PRIMARY))
                            .pl_1()
                            .child("Drag or click · Esc"),
                    ),
            );

        // Other monitors: frozen frame and drag only; the toolbar lives on the main monitor.
        if !self.is_main {
            return root.into_any_element();
        }
        // The overlay itself appears instantly; only the toolbar eases up 8 px.
        root.child(toolbar.with_animation(
            "overlay-toolbar-enter",
            Animation::new(MOTION_NORMAL).with_easing(ease_out_quint()),
            |el, t| el.bottom(px(20.0 + 8.0 * t)).opacity(t),
        ))
        .into_any_element()
    }
}
