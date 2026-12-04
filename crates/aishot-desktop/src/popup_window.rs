//! Frameless, draggable floating GPUI mini-popup anchored near the user's selection.

use std::sync::Arc;
use std::time::Duration;

use aishot_core::error::AiError;
use aishot_core::prompt::{
    quick_prompt, screenshot_prompt, selection_prompt, PromptOptions, RenderFormat,
    ScreenSelection, SourceContext,
};
use aishot_core::providers::{Cancel, TurnEvent, TurnOutput, TurnRequest};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, IconName, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    actions, bounds, div, point, px, rgb, size, App, AppContext as _, Context, Entity, FocusHandle,
    InteractiveElement as _, IntoElement, KeyBinding, MouseButton, ParentElement as _, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};

use crate::app_state::AppState;
use gpui_kit::{ease_out_quint, Animation, AnimationExt as _};

use crate::theme::{
    Glass, GlassExt as _, ACCENT_GREEN, ACCENT_RED, BG_CARD, MOTION_NORMAL, TEXT_MUTED,
    TEXT_PRIMARY,
};
use crate::visual_renderer::render_visual_response;

actions!(aishot_popup, [ClosePopup]);

const POPUP_CONTEXT: &str = "AIShotPopup";
pub const POPUP_WIDTH: f32 = 520.0;
pub const POPUP_HEIGHT: f32 = 460.0;
/// Size before the layout hint arrives: small, so a one-line answer never opens a big box.
const START_SIZE: (f32, f32) = (420.0, 200.0);
/// The title strip (logical px).
const HEADER_HEIGHT: f32 = 38.0;
/// Smallest window with content: the title strip and a line of answer.
const CHROME_HEIGHT: f32 = HEADER_HEIGHT + 60.0;
/// Pointer this close (logical px) to the top or bottom edge reveals the header buttons or
/// the follow-up box.
const REVEAL_ZONE: f32 = 56.0;
/// Height of the window when minimized to its title strip.
const COLLAPSED_HEIGHT: f32 = 40.0;

/// Where the answer window goes and how it grows (plan E22): pure math in
/// `aishot_core::layout`, applied here.
#[derive(Clone)]
struct Fit {
    /// The doubt's rectangle in logical px, when known.
    doubt: Option<aishot_core::layout::Rect>,
    /// The doubt monitor's work area (minus taskbar) in logical px.
    work: aishot_core::layout::Rect,
    /// Logical-to-physical scale of that monitor, for moving the native window.
    scale: f32,
    adaptive: bool,
    placement: Option<aishot_core::layout::Placement>,
    /// The window moved once, when the layout hint arrived.
    moved_for_hint: bool,
    /// The user moved or resized the window: stop adapting.
    user_took_over: bool,
    /// When we last resized or moved it.
    last_apply: Option<std::time::Instant>,
    /// Maximized: the rectangle to go back to.
    restore_rect: Option<aishot_core::layout::Rect>,
    /// The one shrink-to-fit after streaming ended was done.
    shrunk_at_end: bool,
}

impl Fit {
    fn new(anchor: Option<(f32, f32)>, adaptive: bool) -> Self {
        use aishot_core::layout::Rect;
        // The monitor of the doubt, else of the mouse.
        let cursor = aishot_platform::windows::cursor_position();
        let probe = anchor
            .map(|(x, y)| {
                let s = cursor
                    .and_then(|(cx, cy)| aishot_platform::windows::work_area_at(cx, cy))
                    .map_or(1.0, |(_, s)| s);
                ((x * s) as i32, (y * s) as i32)
            })
            .or(cursor)
            .unwrap_or((0, 0));
        let (work, scale) = match aishot_platform::windows::work_area_at(probe.0, probe.1) {
            Some((b, s)) => (
                Rect::from_physical(
                    aishot_core::context::ScreenRect::new(b.x, b.y, b.width, b.height),
                    s,
                ),
                s,
            ),
            None => (Rect::new(0.0, 0.0, 1366.0, 728.0), 1.0),
        };
        // The doubt: a small box around the anchor (the chip sits just past the selection's
        // end; a region's anchor is its top-right corner).
        let doubt = anchor.map(|(x, y)| Rect::new(x - 220.0, y - 6.0, 230.0, 34.0));
        Self {
            doubt,
            work,
            scale,
            adaptive,
            placement: None,
            moved_for_hint: false,
            user_took_over: false,
            last_apply: None,
            restore_rect: None,
            shrunk_at_end: false,
        }
    }

    fn with_placement(mut self, p: aishot_core::layout::Placement) -> Self {
        self.placement = Some(p);
        self
    }

    fn place(&self, size: (f32, f32)) -> aishot_core::layout::Placement {
        aishot_core::layout::place_window(self.doubt, size, self.work)
    }
}

pub fn register_bindings(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", ClosePopup, Some(POPUP_CONTEXT))]);
}

#[derive(Debug, Clone)]
pub enum PopupLaunch {
    Screenshot {
        full_path: Option<std::path::PathBuf>,
        crop_path: Option<std::path::PathBuf>,
        selection: ScreenSelection,
        context: SourceContext,
    },
    TextSelection {
        selected_text: String,
        context: SourceContext,
    },
    QuickAsk {
        context: SourceContext,
        initial_prompt: Option<String>,
    },
    ReopenSession {
        session_id: String,
    },
    /// A finished answer shown as is (`aishot-desktop --gallery`: every block and math).
    Static {
        title: String,
        answer: String,
    },
}

/// A sample answer using every visual block and real math, for `--gallery`.
pub const GALLERY_ANSWER: &str = r#"<layout size="l" shape="tall"/>
<answer>The ball hits the ground at $v = \sqrt{2gh} \approx 14\,\text{m/s}$ from $h = 10\,\text{m}$.</answer>

<definition term="Kinetic energy">The energy an object has because it moves: $E_k = \tfrac{1}{2}mv^2$.</definition>

<formula title="Energy conservation"><tex>mgh = \frac{1}{2}mv^2 \;\Rightarrow\; v = \sqrt{2gh}</tex>
where $g \approx 9.8\,\text{m/s}^2$ and $h$ is the drop height. The mass $m$ cancels.</formula>

<steps>
1. Potential energy at the top: $E_p = mgh$.
2. All of it becomes kinetic energy: $mgh = \frac{1}{2}mv^2$.
3. Solve: $v = \sqrt{2 \cdot 9.8 \cdot 10} \approx 14\,\text{m/s}$.
</steps>

Some more math: the roots of $ax^2 + bx + c = 0$ are

$$x = \frac{-b \pm \sqrt{b^2 - 4ac}}{2a}$$

and $\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}$, $\sum_{n=1}^{\infty} \frac{1}{n^2} = \frac{\pi^2}{6}$, $\vec{F} = m\vec{a}$, $\alpha + \beta = \gamma$.

<example title="Everyday">A phone dropped from a table ($h \approx 0.8\,\text{m}$) lands at about $4\,\text{m/s}$.</example>

<keypoints>
- Speed depends on height, not mass
- <hl>Air resistance</hl> is ignored here
</keypoints>

<mistake>Using $v = gh$: the square root is missing, so the speed comes out far too large.</mistake>

<compare>
<card title="Free fall" tone="green">$v = \sqrt{2gh}$, no friction</card>
<card title="With drag" tone="amber">Lower speed, reaches a terminal velocity</card>
</compare>

<callout type="tip">Check units: $\sqrt{\text{m/s}^2 \cdot \text{m}} = \text{m/s}$ <badge>units ok</badge></callout>

<quiz><q>If the height is 4 times larger, how does $v$ change?</q><a>It doubles: $v \propto \sqrt{h}$.</a></quiz>

| Height | Speed |
|---|---|
| $1\,\text{m}$ | $4.4\,\text{m/s}$ |
| $10\,\text{m}$ | $14\,\text{m/s}$ |

```python
v = (2 * 9.8 * 10) ** 0.5  # 14.0
```
"#;

#[derive(Debug, Clone)]
pub struct PopupTurn {
    pub role: String,
    pub content: String,
    pub error: Option<AiError>,
}

enum StreamMsg {
    Status(String),
    Delta(String),
    Finished(Result<TurnOutput, AiError>),
}

pub struct PopupWindow {
    state: Arc<AppState>,
    session_id: String,
    badge: SharedString,
    turns: Vec<PopupTurn>,
    streaming: bool,
    status_line: SharedString,
    pinned: bool,
    images: Vec<std::path::PathBuf>,
    source_context: SourceContext,
    cancel_tx: Option<tokio::sync::watch::Sender<bool>>,
    followup: Entity<InputState>,
    focus_handle: FocusHandle,
    on_open_history: Arc<dyn Fn(&mut App) + Send + Sync>,
    on_open_settings: Arc<dyn Fn(&mut App) + Send + Sync>,
    _subscriptions: Vec<Subscription>,
    /// Size and placement; `None` until the window exists.
    fit: Option<Fit>,
    scroll: ScrollHandle,
    /// The header buttons and the follow-up box show only while the pointer is near them
    /// (or the follow-up box has focus or text, or the answer failed), so the answer stays
    /// clean.
    show_header: bool,
    show_footer: bool,
    /// The layout hint already applied.
    last_hint: Option<aishot_core::layout::LayoutHint>,
    /// Minimized to the title strip, and the size to restore.
    collapsed: bool,
    expanded_size: Option<(f32, f32)>,
    /// The popup has been the active window at least once.
    was_active: bool,
}

impl PopupWindow {
    /// Open the answer window next to the doubt. `anchor` is a logical point on the doubt
    /// (the chip, the end of a screenshot region), or `None` for the cursor's monitor.
    pub fn open(
        state: Arc<AppState>,
        launch: PopupLaunch,
        anchor: Option<(f32, f32)>,
        on_open_history: Arc<dyn Fn(&mut App) + Send + Sync>,
        on_open_settings: Arc<dyn Fn(&mut App) + Send + Sync>,
        cx: &mut App,
    ) {
        let adaptive = state.adaptive_window();
        let fit = Fit::new(anchor, adaptive);
        let first = fit.place(if adaptive {
            START_SIZE
        } else {
            (POPUP_WIDTH, POPUP_HEIGHT)
        });
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds(
                point(px(first.rect.x), px(first.rect.y)),
                size(px(first.rect.w), px(first.rect.h)),
            ))),
            titlebar: None,
            kind: WindowKind::PopUp,
            focus: true,
            show: true,
            is_movable: true,
            is_resizable: true,
            window_background: WindowBackgroundAppearance::Blurred,
            ..Default::default()
        };

        let _ = gpui_kit::open_window(opts, cx, move |window, cx| {
            cx.new(|cx| {
                let mut view =
                    Self::new(state, launch, on_open_history, on_open_settings, window, cx);
                view.fit = Some(fit.with_placement(first));
                view
            })
        });
    }

    fn new(
        state: Arc<AppState>,
        launch: PopupLaunch,
        on_open_history: Arc<dyn Fn(&mut App) + Send + Sync>,
        on_open_settings: Arc<dyn Fn(&mut App) + Send + Sync>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let followup =
            cx.new(|cx| InputState::new(window, cx).placeholder("Ask a follow-up… (Enter)"));
        let sub = cx.subscribe_in(&followup, window, |this, input, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let text = input.read(cx).value().trim().to_string();
                if !text.is_empty() && !this.streaming {
                    input.update(cx, |s, cx| s.set_value("", window, cx));
                    this.send_followup(text, cx);
                }
            }
        });
        let focus_handle = cx.focus_handle();
        // A click or tap on another window (the popup loses activation) folds it to its
        // title strip, unless pinned. Only after it has been active once, so opening it
        // behind another window never collapses it at once.
        let activation = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.was_active = true;
            } else if this.was_active && !this.pinned && !this.collapsed && !this.turns.is_empty() {
                this.toggle_collapsed(window, cx);
            }
        });

        let mut view = Self {
            state,
            session_id: uuid::Uuid::new_v4().to_string(),
            badge: "AIShot".into(),
            turns: Vec::new(),
            streaming: false,
            status_line: "".into(),
            // Unpinned: a click outside folds the popup to its title strip; pinned, it stays.
            pinned: false,
            images: Vec::new(),
            source_context: SourceContext::default(),
            cancel_tx: None,
            followup,
            focus_handle,
            on_open_history,
            on_open_settings,
            _subscriptions: vec![sub, activation],
            fit: None,
            scroll: ScrollHandle::new(),
            show_header: false,
            show_footer: false,
            last_hint: None,
            collapsed: false,
            expanded_size: None,
            was_active: false,
        };

        view.apply_launch(launch, cx);
        view
    }

    fn apply_launch(&mut self, launch: PopupLaunch, cx: &mut Context<Self>) {
        let prefs = self.state.prefs_snapshot();
        let prompt_opts = PromptOptions {
            custom_instruction: "",
            memory: "",
            style: prefs.style,
            format: RenderFormat::GpuiVisual,
        };

        match launch {
            PopupLaunch::Screenshot {
                full_path,
                crop_path,
                selection,
                context,
            } => {
                self.badge = SharedString::from(context_badge(
                    &context,
                    crop_path.is_some() || full_path.is_some(),
                ));
                self.source_context = context.clone();
                self.images = full_path.into_iter().chain(crop_path).collect();
                let prompt = screenshot_prompt(&selection, &context, &prompt_opts);
                let label = if selection.single_click {
                    "Explain clicked item"
                } else if selection.whole_screen {
                    "Explain screen"
                } else {
                    "Explain selected region"
                };
                self.start_turn(prompt, label.to_string(), true, cx);
            }
            PopupLaunch::TextSelection {
                selected_text,
                context,
            } => {
                self.badge = SharedString::from(context_badge(&context, false));
                self.source_context = context.clone();
                let prompt = selection_prompt(&selected_text, &context, &prompt_opts);
                self.start_turn(prompt, selected_text, false, cx);
            }
            PopupLaunch::QuickAsk {
                context,
                initial_prompt,
            } => {
                self.badge = SharedString::from(context_badge(&context, false));
                self.source_context = context.clone();
                if let Some(q) = initial_prompt.filter(|s| !s.trim().is_empty()) {
                    let prompt = quick_prompt(&q, &context, "", &[], true, &prompt_opts);
                    self.start_turn(prompt, q, false, cx);
                }
            }
            PopupLaunch::Static { title, answer } => {
                self.badge = SharedString::from(title);
                self.turns = vec![PopupTurn {
                    role: "assistant".into(),
                    content: answer,
                    error: None,
                }];
            }
            PopupLaunch::ReopenSession { session_id } => {
                self.session_id = session_id.clone();
                if let Some(s) = self.state.engine.db.session(&session_id) {
                    self.badge = SharedString::from(if s.title.is_empty() {
                        "Saved chat".into()
                    } else {
                        s.title
                    });
                    self.turns = s
                        .messages
                        .into_iter()
                        .map(|m| PopupTurn {
                            role: m.role,
                            content: m.content,
                            error: if m.error_text.is_empty() {
                                None
                            } else {
                                Some(AiError::new(
                                    aishot_core::error::ErrorKind::Internal,
                                    m.error_text,
                                    "",
                                ))
                            },
                        })
                        .collect();
                }
            }
        }
    }

    fn send_followup(&mut self, question: String, cx: &mut Context<Self>) {
        let prefs = self.state.prefs_snapshot();
        let first_turn = self.turns.is_empty();
        let prompt_opts = PromptOptions {
            custom_instruction: "",
            memory: "",
            style: prefs.style,
            format: RenderFormat::GpuiVisual,
        };
        let prompt = quick_prompt(
            &question,
            &self.source_context,
            "",
            &[],
            first_turn,
            &prompt_opts,
        );
        self.start_turn(prompt, question, first_turn, cx);
    }

    fn start_turn(
        &mut self,
        prompt: String,
        display_user: String,
        attach_images: bool,
        cx: &mut Context<Self>,
    ) {
        let prefs = self.state.prefs_snapshot();
        self.turns.push(PopupTurn {
            role: "user".into(),
            content: display_user.clone(),
            error: None,
        });
        self.turns.push(PopupTurn {
            role: "assistant".into(),
            content: String::new(),
            error: None,
        });
        self.streaming = true;
        self.status_line = "Thinking…".into();
        if let Some(fit) = self.fit.as_mut() {
            fit.shrunk_at_end = false;
        }
        cx.notify();

        let (cancel_tx, cancel) = Cancel::pair();
        self.cancel_tx = Some(cancel_tx);

        let (ui_tx, mut ui_rx) = tokio::sync::mpsc::unbounded_channel::<StreamMsg>();
        let engine = Arc::clone(&self.state.engine);
        let state_for_history = Arc::clone(&self.state);
        let session_id = self.session_id.clone();
        let provider_id = prefs.active_provider;
        // First turn of a screenshot ask: keep its images in history (E19).
        let history_images = (attach_images && !self.images.is_empty()).then(|| {
            let full = self.images.first().cloned();
            let crop = self.images.get(1).cloned();
            let protected = self.source_context.window_title
                == aishot_core::security::denylist::PROTECTED_TITLE;
            (full, crop, protected)
        });
        let app_name = self.source_context.app.clone();
        let req = TurnRequest {
            model: prefs.active_model,
            prompt,
            system: String::new(),
            images: if attach_images {
                self.images.clone()
            } else {
                Vec::new()
            },
            resume_id: String::new(),
            max_tokens: 0,
            fast: prefs.style == aishot_core::prompt::AnswerStyle::Fast,
            // The effort selector arrives with the overlay toolbar (Phase 17).
            effort: None,
        };

        self.state.runtime.spawn(async move {
            let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();
            let ui_tx_ev = ui_tx.clone();
            let fwd = tokio::spawn(async move {
                while let Some(ev) = ev_rx.recv().await {
                    let msg = match ev {
                        TurnEvent::Status(s) => StreamMsg::Status(s),
                        TurnEvent::Delta(d) => StreamMsg::Delta(d),
                    };
                    if ui_tx_ev.send(msg).is_err() {
                        break;
                    }
                }
            });
            let res = engine
                .ask(&session_id, &provider_id, req, &display_user, ev_tx, cancel)
                .await;
            let _ = fwd.await;
            if !app_name.is_empty() {
                let _ = engine
                    .db
                    .set_session_meta(&session_id, &app_name, &serde_json::json!({}));
            }
            if let Some((full, crop, protected)) = history_images {
                state_for_history.save_history_images(&session_id, full, crop, protected);
            }
            let _ = ui_tx.send(StreamMsg::Finished(res));
        });

        cx.spawn(async move |this, cx| {
            while let Some(first) = ui_rx.recv().await {
                let mut msgs = vec![first];
                while let Ok(more) = ui_rx.try_recv() {
                    msgs.push(more);
                }

                let mut finished = false;
                let _ = this.update(cx, |view, cx| {
                    for msg in msgs {
                        match msg {
                            StreamMsg::Status(s) => view.status_line = s.into(),
                            StreamMsg::Delta(d) => {
                                if let Some(last) = view.turns.last_mut() {
                                    last.content.push_str(&d);
                                }
                                view.status_line = "".into();
                            }
                            StreamMsg::Finished(res) => {
                                finished = true;
                                view.streaming = false;
                                view.cancel_tx = None;
                                view.status_line = "".into();
                                if let Some(last) = view.turns.last_mut() {
                                    match res {
                                        Ok(out) => {
                                            if !out.text.is_empty() {
                                                last.content = out.text;
                                            }
                                        }
                                        Err(err) => {
                                            last.error = Some(err);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    cx.notify();
                });

                if finished {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(20))
                    .await;
            }
        })
        .detach();
    }

    /// Adapt the window to the answer (plan E22), once per frame:
    /// 1. when the layout hint arrives, move and size the window to it, once;
    /// 2. while content grows, grow the window to fit (never shrink), away from the doubt,
    ///    up to 70% of the work area; past that the body scrolls;
    /// 3. once the user moves or resizes the window, stop.
    fn fit_to_content(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(next) = self.next_placement(window) {
            if let Some(fit) = self.fit.as_mut() {
                fit.placement = Some(next);
                // Our own change: not the user resizing.
                fit.last_apply = Some(std::time::Instant::now());
            }
            // Never resize or move during render: the OS answers with messages that re-enter
            // the UI framework mid-frame. Apply after this frame.
            cx.defer_in(window, move |this, window, _| {
                this.apply_placement(window, next)
            });
        }
    }

    /// The placement the window should take now, or `None` to leave it.
    fn next_placement(&mut self, window: &Window) -> Option<aishot_core::layout::Placement> {
        if self.collapsed {
            return None;
        }
        let latest = self
            .turns
            .iter()
            .rev()
            .find(|t| t.role == "assistant")
            .map(|t| t.content.clone())
            .unwrap_or_default();
        let overflow = f32::from(self.scroll.max_offset().y);
        let streaming = self.streaming;
        // Height the content needs: header + scrolled body content.
        let content_height = px(HEADER_HEIGHT)
            + self
                .scroll
                .bounds_for_item(0)
                .map_or(px(0.0), |b| b.size.height);
        let fit = self.fit.as_mut()?;
        if !fit.adaptive || fit.user_took_over {
            return None;
        }
        let placement = fit.placement?;
        // The user resized it (a drag is caught in the header's mouse-down): stop adapting.
        // Our own resize lands a frame or two later, so only check once it has settled.
        let v = window.viewport_size();
        let (ww, wh) = (f32::from(v.width), f32::from(v.height));
        let settled = fit
            .last_apply
            .is_none_or(|t| t.elapsed() > Duration::from_millis(400));
        if settled
            && fit.moved_for_hint
            && ((ww - placement.rect.w).abs() > 6.0 || (wh - placement.rect.h).abs() > 6.0)
        {
            fit.user_took_over = true;
            return None;
        }

        // 1. The hint: size and place once (the only move).
        if let Some((h, _)) = aishot_core::layout::LayoutHint::parse_prefix(&latest) {
            if !fit.moved_for_hint {
                self.last_hint = Some(h);
                fit.moved_for_hint = true;
                return Some(fit.place(h.base_size()));
            }
        }

        // 2. Grow to the content (never shrink), away from the doubt, up to the cap. The
        // scroll overflow is exactly how much taller the content is than the view, so one
        // step reaches the full height. At most ~15 resizes a second while text streams, and
        // only for growth of at least 8 px, so the window never flickers.
        let since = fit.last_apply.map_or(Duration::MAX, |t| t.elapsed());
        if overflow >= 8.0 && since >= Duration::from_millis(66) {
            let want_h = (placement.rect.h + overflow + 4.0).max(CHROME_HEIGHT);
            let next =
                aishot_core::layout::grow_window(placement, (placement.rect.w, want_h), fit.work);
            if next.rect.h - placement.rect.h >= 1.0 || (next.rect.y - placement.rect.y).abs() > 1.0
            {
                return Some(next);
            }
        }
        // 3. A short final answer in a big hinted window: once streaming ends, shrink once to
        // fit (the only shrink; nothing is moving any more).
        if !streaming && !fit.shrunk_at_end && fit.moved_for_hint && settled {
            fit.shrunk_at_end = true;
            let content_h = f32::from(content_height);
            if content_h > 0.0 && content_h + 12.0 < placement.rect.h {
                let h = (content_h + 12.0).max(aishot_core::layout::MIN_SIZE.1);
                let mut next = placement;
                if next.side == aishot_core::layout::Side::Above {
                    next.rect.y += next.rect.h - h;
                }
                next.rect.h = h;
                return Some(next);
            }
        }
        None
    }

    /// Size the GPUI window and move its native window to `p`.
    fn apply_placement(&mut self, window: &mut Window, p: aishot_core::layout::Placement) {
        if let Some(fit) = self.fit.as_mut() {
            fit.last_apply = Some(std::time::Instant::now());
        }
        let b = window.bounds();
        let moved = (f32::from(b.origin.x) - p.rect.x).abs() > 0.5
            || (f32::from(b.origin.y) - p.rect.y).abs() > 0.5;
        window.resize(size(px(p.rect.w), px(p.rect.h)));
        if moved {
            if let Some(fit) = &self.fit {
                let hwnd = native_handle(window);
                let (x, y) = (
                    (p.rect.x * fit.scale).round() as i32,
                    (p.rect.y * fit.scale).round() as i32,
                );
                // GPUI has no move API: move the native window (physical pixels). From
                // another thread, so Windows posts the move to the UI thread's queue instead
                // of handling it now, while the UI framework is still mid-update.
                let _ = std::thread::Builder::new()
                    .name("aishot-move".into())
                    .spawn(move || aishot_platform::windows::move_window(hwnd, x, y));
            }
        }
    }

    /// Minimize: fold the window to its title strip (the popup has no taskbar button, so an
    /// OS minimize would leave nothing to click). Click it again, or the title, to restore.
    fn toggle_collapsed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let v = window.viewport_size();
        let (w, h) = if self.collapsed {
            self.collapsed = false;
            self.expanded_size.unwrap_or((POPUP_WIDTH, POPUP_HEIGHT))
        } else {
            self.collapsed = true;
            // The full size to come back to (not the strip, if called twice).
            self.expanded_size = Some((f32::from(v.width), f32::from(v.height)));
            (f32::from(v.width).min(320.0), COLLAPSED_HEIGHT)
        };
        if let Some(fit) = self.fit.as_mut() {
            // Our own size change, not the user resizing.
            fit.last_apply = Some(std::time::Instant::now());
            if let Some(p) = fit.placement.as_mut() {
                p.rect.w = w;
                p.rect.h = h;
            }
        }
        // Resize after this update: this also runs from the OS's deactivate message, and a
        // resize inside it would re-enter the UI framework.
        cx.defer_in(window, move |_, window, _| {
            window.resize(size(px(w), px(h)))
        });
        cx.notify();
    }

    /// Maximize: grow to the monitor's whole work area; press again to go back to the size
    /// and place it had.
    fn toggle_maximized(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(fit) = self.fit.as_mut() else {
            return;
        };
        if self.collapsed {
            self.collapsed = false;
        }
        let current = window.bounds();
        let target = match fit.restore_rect.take() {
            Some(r) => r,
            None => {
                fit.restore_rect = Some(aishot_core::layout::Rect::new(
                    f32::from(current.origin.x),
                    f32::from(current.origin.y),
                    f32::from(window.viewport_size().width),
                    f32::from(window.viewport_size().height),
                ));
                fit.work
            }
        };
        // The user chose a size: stop adapting.
        fit.user_took_over = true;
        fit.last_apply = Some(std::time::Instant::now());
        let p = aishot_core::layout::Placement {
            rect: target,
            side: aishot_core::layout::Side::Center,
        };
        fit.placement = Some(p);
        cx.defer_in(window, move |this, window, _| {
            this.apply_placement(window, p)
        });
        cx.notify();
    }

    fn cancel_turn(&mut self, cx: &mut Context<Self>) {
        if let Some(tx) = self.cancel_tx.take() {
            let _ = tx.send(true);
        }
        self.streaming = false;
        self.status_line = "Cancelled".into();
        cx.notify();
    }

    fn copy_latest_answer(&self) {
        if let Some(ans) = self
            .turns
            .iter()
            .rev()
            .find(|t| t.role == "assistant" && !t.content.is_empty())
        {
            if let Ok(mut cb) = arboard::Clipboard::new() {
                let _ = cb.set_text(ans.content.clone());
            }
        }
    }
}

impl Render for PopupWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.fit_to_content(window, cx);
        let on_hist = Arc::clone(&self.on_open_history);
        let on_sett = Arc::clone(&self.on_open_settings);
        // The follow-up box stays visible while typing, with text in it, before any answer
        // (Quick Ask), or after an error; the header buttons while the pointer is near.
        let typing = !self.followup.read(cx).value().trim().is_empty()
            || gpui_kit::Focusable::focus_handle(self.followup.read(cx), cx).is_focused(window);
        let failed = self.turns.last().is_some_and(|t| t.error.is_some());
        let footer_shown = self.show_footer || typing || self.turns.is_empty() || failed;
        let header_shown = self.show_header || self.turns.is_empty();

        // macOS-style traffic lights, top left: close (red), minimize (yellow), maximize
        // (green). They are always there (window controls must never hide); their symbols
        // appear when the pointer is over the group, as on a Mac.
        let lights = h_flex()
            .id("traffic-lights")
            .group("traffic-lights")
            .flex_none()
            .gap(px(7.0))
            .items_center()
            .child(
                traffic_light("tl-close", 0xff5f57, "×")
                    .on_click(|_, window, _| window.remove_window()),
            )
            .child(
                traffic_light("tl-min", 0xfebc2e, "−")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_collapsed(window, cx))),
            )
            .child(
                traffic_light("tl-max", 0x28c840, "+")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_maximized(window, cx))),
            );

        let header = h_flex()
            .id("popup-header")
            .h(px(38.0))
            .px_3()
            .gap_2p5()
            .items_center()
            .border_b_1()
            .border_color(if header_shown {
                Glass::Window.border()
            } else {
                gpui_kit::hsla(0.0, 0.0, 0.0, 0.0)
            })
            .child(lights)
            .child(
                // The title is the OS drag area (mouse and touchpad).
                h_flex()
                    .id("popup-drag")
                    .flex_1()
                    .h_full()
                    // Folded, the strip is a click target to restore; else the drag area.
                    .when(!self.collapsed, |el| {
                        el.window_control_area(gpui_kit::WindowControlArea::Drag)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            if this.collapsed {
                                this.toggle_collapsed(window, cx);
                                return;
                            }
                            // Moved by the user: it is theirs now, stop adapting.
                            if let Some(fit) = this.fit.as_mut() {
                                fit.user_took_over = true;
                            }
                        }),
                    )
                    .gap_2()
                    .items_center()
                    .min_w_0()
                    .when(self.streaming, |el| {
                        el.child(
                            div()
                                .flex_none()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded_full()
                                .bg(rgb(ACCENT_GREEN)),
                        )
                    })
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::MEDIUM)
                            .text_color(rgb(TEXT_PRIMARY))
                            .truncate()
                            .child(self.badge.clone()),
                    ),
            )
            .child(
                h_flex()
                    .gap_0p5()
                    .flex_none()
                    // Hidden but in place: the title never shifts when they appear.
                    .when(!header_shown || self.collapsed, |el| el.invisible())
                    .child(
                        Button::new("copy-ans")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Copy)
                            .tooltip("Copy answer")
                            .on_click(cx.listener(|this, _, _, _| this.copy_latest_answer())),
                    )
                    .child(
                        Button::new("pin-btn")
                            .ghost()
                            .xsmall()
                            .selected(self.pinned)
                            .label(if self.pinned { "Pinned" } else { "Pin" })
                            .tooltip("Pinned: stays open when you click elsewhere")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pinned = !this.pinned;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("hist-btn")
                            .ghost()
                            .xsmall()
                            .label("History")
                            .on_click(move |_, _, cx| on_hist(cx)),
                    )
                    .child(
                        Button::new("sett-btn")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Settings)
                            .tooltip("Settings")
                            .on_click(move |_, _, cx| on_sett(cx)),
                    ),
            );

        let mut body = v_flex().gap_3().p_3().w_full();
        if self.turns.is_empty() {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(rgb(TEXT_MUTED))
                    .child("Ask anything about what is on your screen…"),
            );
        } else {
            for (idx, turn) in self.turns.iter().enumerate() {
                if turn.role == "user" {
                    body = body.child(
                        div()
                            .px_2p5()
                            .py_1p5()
                            .rounded(px(8.0))
                            .bg(rgb(BG_CARD))
                            .text_xs()
                            .text_color(rgb(TEXT_MUTED))
                            .child(SharedString::from(turn.content.clone())),
                    );
                } else {
                    if !turn.content.is_empty() {
                        let rendered = render_visual_response(
                            &format!("turn-{idx}"),
                            &turn.content,
                            (POPUP_WIDTH as u32).saturating_sub(48),
                        );
                        body = body.child(rendered);
                    }
                    if let Some(err) = &turn.error {
                        body = body.child(
                            v_flex()
                                .gap_1()
                                .p_2p5()
                                .rounded(px(8.0))
                                .bg(rgb(BG_CARD))
                                .border_1()
                                .border_color(rgb(ACCENT_RED))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_color(rgb(ACCENT_RED))
                                        .child(SharedString::from(err.message.clone())),
                                )
                                .when(!err.fix.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(TEXT_MUTED))
                                            .child(SharedString::from(err.fix.clone())),
                                    )
                                }),
                        );
                    }
                }
            }
        }

        if self.streaming && !self.status_line.is_empty() {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child(self.status_line.clone()),
            );
        }

        // The follow-up box: one small pill, the input plus an icon button (send, or stop
        // while answering).
        let send_or_stop = if self.streaming {
            Button::new("stop-turn")
                .ghost()
                .xsmall()
                .icon(IconName::Close)
                .tooltip("Stop")
                .on_click(cx.listener(|this, _, _, cx| this.cancel_turn(cx)))
        } else {
            Button::new("send-turn")
                .ghost()
                .xsmall()
                .icon(IconName::ArrowUp)
                .tooltip("Send (Enter)")
                .on_click(cx.listener(|this, _, window, cx| {
                    let text = this.followup.read(cx).value().trim().to_string();
                    if !text.is_empty() {
                        this.followup
                            .update(cx, |s, cx| s.set_value("", window, cx));
                        this.send_followup(text, cx);
                    }
                }))
        };
        let footer = h_flex()
            .id("followup-pill")
            .items_center()
            .gap_1()
            .pl_2p5()
            .pr_1()
            .h(px(34.0))
            .rounded_full()
            .bg(gpui_kit::hsla(0.0, 0.0, 0.06, 0.92))
            .border_1()
            .border_color(Glass::Window.border())
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.followup)
                        .appearance(false)
                        .bordered(false)
                        .xsmall(),
                ),
            )
            .child(send_or_stop);

        // The pill floats over the bottom of the answer, so hiding it gives the answer the
        // whole window; the body keeps room below its last line to scroll past it.
        let footer_layer = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .px_2p5()
            .pb_2()
            .when(!footer_shown, |el| el.invisible())
            .child(footer);

        v_flex()
            .size_full()
            .glass(Glass::Window)
            .text_color(rgb(TEXT_PRIMARY))
            .overflow_hidden()
            .id("popup-root")
            .key_context(POPUP_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(|_: &ClosePopup, window, _| window.remove_window())
            // Reveal the header buttons and the follow-up box when the pointer comes near.
            .on_mouse_move(
                cx.listener(|this, ev: &gpui_kit::MouseMoveEvent, window, cx| {
                    let y = f32::from(ev.position.y);
                    let h = f32::from(window.viewport_size().height);
                    let header = y <= REVEAL_ZONE;
                    let footer = y >= h - REVEAL_ZONE - 40.0;
                    if header != this.show_header || footer != this.show_footer {
                        this.show_header = header;
                        this.show_footer = footer;
                        cx.notify();
                    }
                }),
            )
            .on_hover(cx.listener(|this, inside: &bool, _, cx| {
                if !*inside && (this.show_header || this.show_footer) {
                    this.show_header = false;
                    this.show_footer = false;
                    cx.notify();
                }
            }))
            .relative()
            .child(header)
            // Minimized: the title strip only. No answer and no chat box, so the strip never
            // turns into a squeezed copy of the chat box.
            .when(!self.collapsed, |el| {
                el.child(
                    div()
                        .id("popup-scroll")
                        .flex_1()
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .child(body.pb(px(if footer_shown { 52.0 } else { 8.0 }))),
                )
                .child(footer_layer)
            })
            .with_animation(
                "popup-enter",
                Animation::new(MOTION_NORMAL).with_easing(ease_out_quint()),
                |el, t| el.opacity(t),
            )
    }
}

/// One macOS-style traffic light: a 12 px colored dot whose symbol shows while the pointer is
/// over the group.
fn traffic_light(
    id: &'static str,
    color: u32,
    symbol: &'static str,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .flex_none()
        .w(px(12.0))
        .h(px(12.0))
        .rounded_full()
        .bg(rgb(color))
        .border_1()
        .border_color(gpui_kit::hsla(0.0, 0.0, 0.0, 0.18))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .child(
            div()
                .text_size(px(10.0))
                .line_height(px(10.0))
                .font_weight(gpui_kit::FontWeight::BOLD)
                .text_color(gpui_kit::hsla(0.0, 0.0, 0.0, 0.55))
                .invisible()
                .group_hover("traffic-lights", |s| s.visible())
                .child(symbol),
        )
}

/// The native window handle (HWND on Windows), or 0.
fn native_handle(window: &Window) -> isize {
    #[cfg(target_os = "windows")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        if let Ok(RawWindowHandle::Win32(h)) =
            HasWindowHandle::window_handle(window).map(|h| h.as_raw())
        {
            return h.hwnd.get();
        }
    }
    let _ = window;
    0
}

fn context_badge(ctx: &SourceContext, has_image: bool) -> String {
    if !ctx.file_name.is_empty() {
        if ctx.location.is_empty() {
            format!("📄 {}", ctx.file_name)
        } else {
            format!("📄 {} · {}", ctx.file_name, ctx.location)
        }
    } else if !ctx.url.is_empty() {
        let label = if ctx.window_title.is_empty() {
            &ctx.url
        } else {
            &ctx.window_title
        };
        format!("🌐 {}", label.chars().take(44).collect::<String>())
    } else if has_image {
        let label = if ctx.window_title.is_empty() {
            "Screen capture"
        } else {
            &ctx.window_title
        };
        format!("🖼 {}", label.chars().take(44).collect::<String>())
    } else if !ctx.window_title.is_empty() {
        format!(
            "🪟 {}",
            ctx.window_title.chars().take(44).collect::<String>()
        )
    } else {
        "AIShot".into()
    }
}
