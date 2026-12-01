//! Settings window: CLI provider auto-detect/install/sign-in, API key presets, style, and defaults.

use std::sync::Arc;

use aishot_core::cli_manager::{self, CliState};
use aishot_core::cli_registry::CliId;
use aishot_core::engine::ProviderRow;
use aishot_core::prompt::AnswerStyle;
use aishot_core::providers::openai_compat::PRESETS;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{h_flex, v_flex, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    bounds, div, point, px, rgb, size, App, AppContext as _, Context, Entity,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, WindowBounds, WindowOptions,
};

use crate::app_state::AppState;
use crate::theme::{
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_GREEN, ACCENT_RED, BG_CANVAS, BG_CARD, BORDER_SUBTLE,
    TEXT_MUTED, TEXT_PRIMARY,
};

pub struct SettingsWindow {
    state: Arc<AppState>,
    rows: Vec<ProviderRow>,
    selected_preset_idx: usize,
    api_key_input: Entity<InputState>,
    status_note: SharedString,
}

impl SettingsWindow {
    pub fn open(state: Arc<AppState>, cx: &mut App) {
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds(
                point(px(260.0), px(140.0)),
                size(px(700.0), px(580.0)),
            ))),
            ..Default::default()
        };
        let _ = gpui_kit::open_window(opts, cx, move |window, cx| {
            cx.new(|cx| Self::new(state, window, cx))
        });
    }

    fn new(state: Arc<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let api_key_input = cx.new(|cx| InputState::new(window, cx).placeholder("Paste API key…"));
        let rows = state
            .cached_providers
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let mut view = Self {
            state,
            rows,
            selected_preset_idx: 0,
            api_key_input,
            status_note: "".into(),
        };
        view.refresh_rows(cx);
        view
    }

    fn refresh_rows(&mut self, cx: &mut Context<Self>) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let engine = Arc::clone(&self.state.engine);
        self.state.runtime.spawn(async move {
            let rows = engine.provider_rows().await;
            let _ = tx.send(rows);
        });
        let state = Arc::clone(&self.state);
        cx.spawn(async move |this, cx| {
            if let Ok(rows) = rx.await {
                *state
                    .cached_providers
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = rows.clone();
                let _ = this.update(cx, |view, cx| {
                    view.rows = rows;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn trigger_cli_action(&mut self, id: CliId, action: String, cx: &mut Context<Self>) {
        self.status_note = format!("Running {action} for {}…", id.key()).into();
        cx.notify();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.state.runtime.spawn(async move {
            let res = if action == "install" {
                cli_manager::install(id)
                    .await
                    .map(|_| "Installed.".to_string())
            } else {
                cli_manager::sign_in_background(id, std::time::Duration::from_secs(180))
                    .await
                    .map(|_| "Signed in.".to_string())
            };
            let _ = tx.send(res);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(res) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    view.status_note = match res {
                        Ok(msg) => msg.into(),
                        Err(e) => e.message.into(),
                    };
                    view.refresh_rows(cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn save_api_preset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let preset = &PRESETS[self.selected_preset_idx % PRESETS.len()];
        let key = self.api_key_input.read(cx).value().trim().to_string();
        match self.state.engine.add_api_provider(preset.key, &key) {
            Ok(id) => {
                self.state
                    .set_provider_model(id, preset.default_model.to_string());
                self.api_key_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.status_note = format!("Saved {} to OS Keychain.", preset.name).into();
                self.refresh_rows(cx);
            }
            Err(e) => {
                self.status_note = e.message.into();
            }
        }
        cx.notify();
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let prefs = self.state.prefs_snapshot();
        let preset = &PRESETS[self.selected_preset_idx % PRESETS.len()];

        let mut provider_list = v_flex().gap_2().w_full();
        for row in &self.rows {
            let is_default = row.id == prefs.active_provider;
            let row_id = row.id.clone();
            let row_model = row.default_model.clone();
            let state_color = match row.state {
                CliState::Ready => ACCENT_GREEN,
                CliState::NotSignedIn => ACCENT_AMBER,
                CliState::NotInstalled | CliState::Error => ACCENT_RED,
            };
            let state_label = match row.state {
                CliState::Ready => "Ready",
                CliState::NotSignedIn => "Sign in needed",
                CliState::NotInstalled => "Not installed",
                CliState::Error => "Error",
            };
            let cli_id = CliId::from_key(&row.id);
            let action = row.action.clone();

            provider_list = provider_list.child(
                h_flex()
                    .justify_between()
                    .p_2p5()
                    .rounded(px(8.0))
                    .bg(rgb(BG_CARD))
                    .border_1()
                    .border_color(rgb(if is_default {
                        ACCENT_BLUE
                    } else {
                        BORDER_SUBTLE
                    }))
                    .child(
                        v_flex()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        div()
                                            .w(px(8.0))
                                            .h(px(8.0))
                                            .rounded_full()
                                            .bg(rgb(state_color)),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                            .child(SharedString::from(row.display_name.clone())),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(rgb(state_color))
                                            .child(SharedString::from(state_label)),
                                    ),
                            )
                            .when(!row.version.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(rgb(TEXT_MUTED))
                                        .child(SharedString::from(row.version.clone())),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .when(cli_id.is_some() && !action.is_empty(), |el| {
                                let cid = cli_id.unwrap();
                                let act_lbl = if action == "install" {
                                    "Install"
                                } else {
                                    "Sign In"
                                };
                                el.child(
                                    Button::new(SharedString::from(format!("act-{}", row.id)))
                                        .small()
                                        .label(act_lbl)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.trigger_cli_action(cid, action.clone(), cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new(SharedString::from(format!("def-{}", row.id)))
                                    .small()
                                    .selected(is_default)
                                    .label(if is_default { "Active" } else { "Use" })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.state
                                            .set_provider_model(row_id.clone(), row_model.clone());
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }

        v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .bg(rgb(BG_CANVAS))
            .text_color(rgb(TEXT_PRIMARY))
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .text_base()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .child("AIShot Settings"),
                    )
                    .child(
                        Button::new("sett-refresh")
                            .ghost()
                            .small()
                            .label("Refresh Providers")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_rows(cx))),
                    ),
            )
            .child(
                h_flex()
                    .gap_4()
                    .p_3()
                    .rounded(px(8.0))
                    .bg(rgb(BG_CARD))
                    .border_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(
                        Switch::new("rich-mode")
                            .checked(prefs.style == AnswerStyle::Rich)
                            .label("Detailed answers (Rich mode)")
                            .on_change(cx.listener(|this, rich, _, cx| {
                                this.state.set_style(if *rich {
                                    AnswerStyle::Rich
                                } else {
                                    AnswerStyle::Fast
                                });
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("auto-send-pref")
                            .checked(prefs.auto_send)
                            .label("Instant auto-send on capture")
                            .on_change(cx.listener(|this, _, _, cx| {
                                this.state.toggle_auto_send();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .p_3()
                    .rounded(px(8.0))
                    .bg(rgb(BG_CARD))
                    .border_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("Add OpenAI-Compatible API Key"),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("cycle-preset")
                                    .small()
                                    .label(SharedString::from(format!("{} ▾", preset.name)))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.selected_preset_idx =
                                            (this.selected_preset_idx + 1) % PRESETS.len();
                                        cx.notify();
                                    })),
                            )
                            .child(div().flex_1().child(Input::new(&self.api_key_input)))
                            .child(
                                Button::new("save-api")
                                    .primary()
                                    .small()
                                    .label("Save")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_api_preset(window, cx)
                                    })),
                            ),
                    ),
            )
            .when(!self.status_note.is_empty(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .text_color(rgb(ACCENT_BLUE))
                        .child(self.status_note.clone()),
                )
            })
            .child(
                div()
                    .id("sett-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .child(provider_list),
            )
    }
}
