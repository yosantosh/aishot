//! Instant fullscreen GPUI capture overlay displaying the frozen xcap monitor framebuffer.

use std::sync::Arc;

use aishot_core::images::{prepare_rgba_screenshot, CropRect};
use aishot_core::prompt::SourceContext;
use aishot_platform::screen::{normalize_selection, CapturedMonitor};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, IconName, Selectable as _, Sizable as _};
use gpui_kit::{
    actions, bounds, div, hsla, img, point, px, rgb, size, App, AppContext as _, Context,
    FocusHandle, ImageSource, InteractiveElement as _, IntoElement, KeyBinding, MouseButton,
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
    focus_handle: FocusHandle,
    on_open_history: Arc<dyn Fn(&mut App) + Send + Sync>,
    on_open_settings: Arc<dyn Fn(&mut App) + Send + Sync>,
}

impl CaptureOverlay {
    pub fn open(
        state: Arc<AppState>,
        monitor: CapturedMonitor,
        context: SourceContext,
        instant_ai: bool,
        on_open_history: Arc<dyn Fn(&mut App) + Send + Sync>,
        on_open_settings: Arc<dyn Fn(&mut App) + Send + Sync>,
        cx: &mut App,
    ) {
        let scale = monitor.scale_factor.max(1.0);
        let lw = monitor.width as f32 / scale;
        let lh = monitor.height as f32 / scale;
        let lx = monitor.x as f32 / scale;
        let ly = monitor.y as f32 / scale;

        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds(
                point(px(lx), px(ly)),
                size(px(lw), px(lh)),
            ))),
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: true,
            show: true,
            is_movable: false,
            is_resizable: false,
            ..Default::default()
        };

        let _ = gpui_kit::open_window(opts, cx, move |window, cx| {
            let entity = cx.new(|cx| {
                Self::new(
                    state,
                    monitor,
                    context,
                    instant_ai,
                    on_open_history,
                    on_open_settings,
                    cx,
                )
            });
            let fh = entity.read(cx).focus_handle.clone();
            fh.focus(window, cx);
            entity
        });
    }

    fn new(
        state: Arc<AppState>,
        monitor: CapturedMonitor,
        context: SourceContext,
        instant_ai: bool,
        on_open_history: Arc<dyn Fn(&mut App) + Send + Sync>,
        on_open_settings: Arc<dyn Fn(&mut App) + Send + Sync>,
        cx: &mut Context<Self>,
    ) -> Self {
        let frozen_img = rgba_to_render_image(monitor.width, monitor.height, monitor.rgba.clone());
        let auto_send = instant_ai || state.prefs_snapshot().auto_send;
        Self {
            state,
            monitor,
            frozen_img,
            context,
            drag_start: None,
            drag_current: None,
            auto_send,
            focus_handle: cx.focus_handle(),
            on_open_history,
            on_open_settings,
        }
    }

    fn current_logical_rect(&self) -> Option<(f32, f32, f32, f32)> {
        let (x0, y0) = self.drag_start?;
        let (x1, y1) = self.drag_current?;
        Some((x0.min(x1), y0.min(y1), (x1 - x0).abs(), (y1 - y0).abs()))
    }

    fn finish_selection(
        &mut self,
        whole_screen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scale = self.monitor.scale_factor.max(1.0);
        let (crop_rect, single_click_pt, anchor) = if whole_screen {
            (None, None, Some((40.0, 40.0)))
        } else if let Some((lx, ly, lw, lh)) = self.current_logical_rect() {
            if lw < 6.0 && lh < 6.0 {
                let px_x = ((lx * scale).round() as u32).min(self.monitor.width.saturating_sub(1));
                let px_y = ((ly * scale).round() as u32).min(self.monitor.height.saturating_sub(1));
                (None, Some((px_x, px_y)), Some((lx, ly)))
            } else {
                let rect = CropRect {
                    x: (lx * scale).round().max(0.0) as u32,
                    y: (ly * scale).round().max(0.0) as u32,
                    width: (lw * scale).round().max(1.0) as u32,
                    height: (lh * scale).round().max(1.0) as u32,
                };
                (Some(rect), None, Some((lx + lw, ly)))
            }
        } else {
            return;
        };

        let sel = normalize_selection(
            self.monitor.width,
            self.monitor.height,
            crop_rect,
            single_click_pt.is_some(),
            whole_screen,
        );
        let work_dir = aishot_core::db::data_dir()
            .join("captures")
            .join(uuid::Uuid::new_v4().to_string());
        let prep = prepare_rgba_screenshot(
            self.monitor.width,
            self.monitor.height,
            self.monitor.rgba.clone(),
            crop_rect,
            single_click_pt,
            &work_dir,
        )
        .unwrap_or_default();

        let launch = PopupLaunch::Screenshot {
            full_path: prep.full_path,
            crop_path: prep.crop_path,
            selection: sel,
            context: self.context.clone(),
        };
        let state = Arc::clone(&self.state);
        let on_hist = Arc::clone(&self.on_open_history);
        let on_sett = Arc::clone(&self.on_open_settings);
        window.remove_window();
        PopupWindow::open(state, launch, anchor, on_hist, on_sett, cx);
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
            return;
        }
        let prefs = self.state.prefs_snapshot();
        let idx = models
            .iter()
            .position(|m| m.id == prefs.active_model)
            .unwrap_or(0);
        let next = &models[(idx + 1) % models.len()];
        self.state
            .set_provider_model(prefs.active_provider, next.id.clone());
        cx.notify();
    }
}

impl Render for CaptureOverlay {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
            .on_action(|_: &CancelOverlay, window, _| window.remove_window())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    let p = (f32::from(ev.position.x), f32::from(ev.position.y));
                    this.drag_start = Some(p);
                    this.drag_current = Some(p);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.drag_start.is_some() {
                    this.drag_current = Some((f32::from(ev.position.x), f32::from(ev.position.y)));
                    cx.notify();
                }
            }))
            .on_mouse_up(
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
                            .on_click(move |_, window, cx| {
                                window.remove_window();
                                on_hist(cx);
                            }),
                    )
                    .child(
                        Button::new("ov-sett")
                            .ghost()
                            .small()
                            .icon(IconName::Settings)
                            .on_click(move |_, window, cx| {
                                window.remove_window();
                                on_sett(cx);
                            }),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(TEXT_PRIMARY))
                            .pl_1()
                            .child("Drag or click · Esc"),
                    ),
            );

        // The overlay itself appears instantly; only the toolbar eases up 8 px.
        root.child(toolbar.with_animation(
            "overlay-toolbar-enter",
            Animation::new(MOTION_NORMAL).with_easing(ease_out_quint()),
            |el, t| el.bottom(px(20.0 + 8.0 * t)).opacity(t),
        ))
    }
}
