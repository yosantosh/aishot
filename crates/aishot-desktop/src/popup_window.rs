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
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};

use crate::app_state::AppState;
use gpui_kit::{ease_out_quint, Animation, AnimationExt as _};

use crate::theme::{
    Glass, GlassExt as _, ACCENT_BLUE, ACCENT_GREEN, ACCENT_RED, BG_CARD, MOTION_NORMAL,
    TEXT_MUTED, TEXT_PRIMARY,
};
use crate::visual_renderer::render_visual_response;

actions!(aishot_popup, [ClosePopup]);

const POPUP_CONTEXT: &str = "AIShotPopup";
pub const POPUP_WIDTH: f32 = 520.0;
pub const POPUP_HEIGHT: f32 = 460.0;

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
}

impl PopupWindow {
    pub fn open(
        state: Arc<AppState>,
        launch: PopupLaunch,
        anchor: Option<(f32, f32)>,
        on_open_history: Arc<dyn Fn(&mut App) + Send + Sync>,
        on_open_settings: Arc<dyn Fn(&mut App) + Send + Sync>,
        cx: &mut App,
    ) {
        let origin = anchor
            .map(|(x, y)| point(px((x + 14.0).max(16.0)), px((y + 14.0).max(16.0))))
            .unwrap_or_else(|| point(px(180.0), px(120.0)));
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds(
                origin,
                size(px(POPUP_WIDTH), px(POPUP_HEIGHT)),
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
            cx.new(|cx| Self::new(state, launch, on_open_history, on_open_settings, window, cx))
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

        let mut view = Self {
            state,
            session_id: uuid::Uuid::new_v4().to_string(),
            badge: "AIShot".into(),
            turns: Vec::new(),
            streaming: false,
            status_line: "".into(),
            pinned: true,
            images: Vec::new(),
            source_context: SourceContext::default(),
            cancel_tx: None,
            followup,
            focus_handle,
            on_open_history,
            on_open_settings,
            _subscriptions: vec![sub],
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let prefs = self.state.prefs_snapshot();
        let on_hist = Arc::clone(&self.on_open_history);
        let on_sett = Arc::clone(&self.on_open_settings);

        let header =
            h_flex()
                .id("popup-header")
                .px_3()
                .py_2()
                .gap_2()
                .justify_between()
                .border_b_1()
                .border_color(Glass::Window.border())
                .on_mouse_down(MouseButton::Left, |_, window, _| {
                    window.start_window_move();
                })
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .min_w_0()
                        .child(div().w(px(8.0)).h(px(8.0)).rounded_full().bg(rgb(
                            if self.streaming {
                                ACCENT_GREEN
                            } else {
                                ACCENT_BLUE
                            },
                        )))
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
                        .gap_1()
                        .child(
                            Button::new("copy-ans")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Copy)
                                .tooltip("Copy latest answer")
                                .on_click(cx.listener(|this, _, _, _| this.copy_latest_answer())),
                        )
                        .child(
                            Button::new("pin-btn")
                                .ghost()
                                .xsmall()
                                .selected(self.pinned)
                                .label(if self.pinned { "Pinned" } else { "Pin" })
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
                        )
                        .child(
                            Button::new("close-btn")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .on_click(|_, window, _| window.remove_window()),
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

        let footer = v_flex()
            .gap_1p5()
            .p_2p5()
            .border_t_1()
            .border_color(Glass::Window.border())
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.followup)))
                    .child(if self.streaming {
                        Button::new("stop-turn")
                            .danger()
                            .small()
                            .label("Stop")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_turn(cx)))
                    } else {
                        Button::new("send-turn")
                            .primary()
                            .small()
                            .label("Send")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let text = this.followup.read(cx).value().trim().to_string();
                                if !text.is_empty() {
                                    this.followup
                                        .update(cx, |s, cx| s.set_value("", window, cx));
                                    this.send_followup(text, cx);
                                }
                            }))
                    }),
            )
            .child(
                h_flex()
                    .justify_between()
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child(SharedString::from(format!(
                        "{}{}",
                        prefs.active_provider,
                        if prefs.active_model.is_empty() {
                            String::new()
                        } else {
                            format!(" · {}", prefs.active_model)
                        }
                    )))
                    .child("Esc to close"),
            );

        v_flex()
            .size_full()
            .glass(Glass::Window)
            .text_color(rgb(TEXT_PRIMARY))
            .overflow_hidden()
            .key_context(POPUP_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(|_: &ClosePopup, window, _| window.remove_window())
            .child(header)
            .child(
                div()
                    .id("popup-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .child(body),
            )
            .child(footer)
            .with_animation(
                "popup-enter",
                Animation::new(MOTION_NORMAL).with_easing(ease_out_quint()),
                |el, t| el.opacity(t),
            )
    }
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
