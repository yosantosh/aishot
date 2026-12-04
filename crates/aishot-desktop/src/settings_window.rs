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

use crate::app_state::{AppState, ModelsStatus};
use crate::theme::{
    ACCENT_AMBER, ACCENT_BLUE, ACCENT_GREEN, ACCENT_RED, BG_CANVAS, BG_CARD, BORDER_SUBTLE,
    TEXT_MUTED, TEXT_PRIMARY,
};

/// Delays offered for the selection chip, in ms after mouse-up.
const CHIP_DELAYS_MS: [u64; 4] = [0, 40, 100, 250];

pub struct SettingsWindow {
    state: Arc<AppState>,
    rows: Vec<ProviderRow>,
    selected_preset_idx: usize,
    api_key_input: Entity<InputState>,
    chip_apps_input: Entity<InputState>,
    status_note: SharedString,
    /// Browsers with the AIShot host registered (read on open and after Connect).
    connected_browsers: Vec<&'static str>,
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
        let disabled_apps = state.selection_snapshot().disabled_apps.join(", ");
        let chip_apps_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("App names or window titles, comma separated (e.g. code, My Bank)")
                .default_value(disabled_apps)
        });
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
            chip_apps_input,
            status_note: "".into(),
            connected_browsers: connected_browsers(),
        };
        view.refresh_rows(cx);
        // Always ask the active provider for its current model list when Settings opens.
        view.state
            .refresh_models_for(view.state.prefs_snapshot().active_provider);
        view.watch_models(cx);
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

    fn update_chip(
        &mut self,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut aishot_core::config::SelectionSettings),
    ) {
        let mut settings = self.state.selection_snapshot();
        change(&mut settings);
        self.state.save_selection_settings(settings);
        cx.notify();
    }

    fn save_chip_apps(&mut self, cx: &mut Context<Self>) {
        let apps = parse_app_list(&self.chip_apps_input.read(cx).value());
        let count = apps.len();
        self.update_chip(cx, |s| s.disabled_apps = apps);
        self.status_note = match count {
            0 => "The Ask AI chip is on in every app.".into(),
            1 => "The Ask AI chip is off in 1 app.".into(),
            n => format!("The Ask AI chip is off in {n} apps.").into(),
        };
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

impl SettingsWindow {
    /// Redraw until the active provider's model list has loaded (or failed).
    fn watch_models(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            for _ in 0..60 {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let Ok(done) = this.update(cx, |view, cx| {
                    cx.notify();
                    view.state.models_status() != ModelsStatus::Loading
                }) else {
                    return;
                };
                if done {
                    return;
                }
            }
        })
        .detach();
    }

    /// The active provider's own models, as it reports them.
    fn render_model_picker(
        &self,
        prefs: &crate::app_state::AppPreferences,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let models = self
            .state
            .cached_models
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let status = self.state.models_status();
        let mut list = h_flex().gap_1().flex_wrap();
        for m in &models {
            let id = m.id.clone();
            let label = if m.name.is_empty() { &m.id } else { &m.name };
            list = list.child(
                Button::new(SharedString::from(format!("model-{}", m.id)))
                    .xsmall()
                    .selected(m.id == prefs.active_model)
                    .label(SharedString::from(label.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.state.set_model(id.clone());
                        cx.notify();
                    })),
            );
        }
        let note: Option<SharedString> = match (&status, models.is_empty()) {
            (ModelsStatus::Loading, _) => {
                Some(format!("Asking {} for its models…", prefs.active_provider).into())
            }
            (ModelsStatus::Failed(msg), _) => Some(format!("Couldn't list models: {msg}").into()),
            (ModelsStatus::Loaded, true) => Some("This provider reported no models.".into()),
            (ModelsStatus::Loaded, false) => None,
        };
        v_flex()
            .gap_1p5()
            .p_2p5()
            .ml_4()
            .rounded(px(8.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(
                h_flex()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .child("Model"),
                    )
                    .child(
                        Button::new("models-refresh")
                            .ghost()
                            .xsmall()
                            .label("Refresh models")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let pid = this.state.prefs_snapshot().active_provider;
                                this.state.refresh_models_for(pid);
                                this.watch_models(cx);
                                cx.notify();
                            })),
                    ),
            )
            .when_some(note, |el, note| {
                el.child(div().text_xs().text_color(rgb(TEXT_MUTED)).child(note))
            })
            .child(list)
    }

    fn render_chip_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let chip = self.state.selection_snapshot();
        let mut delays = h_flex().gap_1().items_center().child(
            div()
                .text_xs()
                .text_color(rgb(TEXT_MUTED))
                .mr_1()
                .child("Delay after selecting"),
        );
        for ms in CHIP_DELAYS_MS {
            delays = delays.child(
                Button::new(SharedString::from(format!("chip-delay-{ms}")))
                    .xsmall()
                    .selected(chip.delay_ms == ms)
                    .label(if ms == 0 {
                        "None".to_string()
                    } else {
                        format!("{ms} ms")
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.update_chip(cx, |s| s.delay_ms = ms);
                    })),
            );
        }

        v_flex()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(
                Switch::new("chip-enabled")
                    .checked(chip.chip_enabled)
                    .label("Show \"Ask AI\" after selecting text")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        let on = *on;
                        this.update_chip(cx, |s| s.chip_enabled = on);
                    })),
            )
            .child(div().text_xs().text_color(rgb(TEXT_MUTED)).child(
                "Never shown in password fields, password managers, or private \
                         browsing windows.",
            ))
            .child(delays)
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child("Turn the chip off in these apps"),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.chip_apps_input)))
                    .child(
                        Button::new("chip-apps-save")
                            .small()
                            .label("Save")
                            .on_click(cx.listener(|this, _, _, cx| this.save_chip_apps(cx))),
                    ),
            )
    }
}

impl SettingsWindow {
    /// Context: the open-windows block and the browser extension link.
    fn render_context_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.state.context_settings_snapshot();
        let connected = &self.connected_browsers;
        let status = if connected.is_empty() {
            "Not connected. Connect, then install the AIShot Page Context extension in your browser."
                .to_string()
        } else {
            format!("Connected: {}", connected.join(", "))
        };
        v_flex()
            .gap_2()
            .p_3()
            .rounded(px(8.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(
                Switch::new("open-windows")
                    .checked(settings.include_open_windows)
                    .label("Include the titles of other open windows and browser tabs")
                    .on_change(cx.listener(|this, on: &bool, _, cx| {
                        let mut s = this.state.context_settings_snapshot();
                        s.include_open_windows = *on;
                        this.state.save_context_settings(s);
                        cx.notify();
                    })),
            )
            .child(div().text_xs().text_color(rgb(TEXT_MUTED)).child(
                "Password managers and private windows are listed only as \"Protected app\".",
            ))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(rgb(TEXT_MUTED))
                            .child(SharedString::from(status)),
                    )
                    .child(
                        Button::new("browser-connect")
                            .small()
                            .label(if connected.is_empty() {
                                "Connect browsers"
                            } else {
                                "Reconnect"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.status_note = match connect_browsers() {
                                    Ok(names) if names.is_empty() => {
                                        "No supported browser found.".into()
                                    }
                                    Ok(names) => format!("Connected: {}.", names.join(", ")).into(),
                                    Err(e) => format!("Couldn't connect the browsers: {e}").into(),
                                };
                                this.connected_browsers = connected_browsers();
                                cx.notify();
                            })),
                    ),
            )
    }
}

/// The AIShot program that speaks native messaging: `aishot` next to this app.
fn host_exe() -> std::path::PathBuf {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_default();
    dir.join(if cfg!(windows) {
        "aishot.exe"
    } else {
        "aishot"
    })
}

fn connected_browsers() -> Vec<&'static str> {
    aishot_platform::browser_host::status(
        aishot_context::web_store::NATIVE_HOST_NAME,
        &host_exe(),
        &aishot_core::db::data_dir(),
    )
    .into_iter()
    .filter(|s| s.registered)
    .map(|s| s.name)
    .collect()
}

fn connect_browsers() -> std::io::Result<Vec<&'static str>> {
    use aishot_context::web_store::{CHROME_EXTENSION_ORIGIN, FIREFOX_ADDON_ID, NATIVE_HOST_NAME};
    let exe = host_exe();
    let spec = aishot_platform::browser_host::HostSpec {
        name: NATIVE_HOST_NAME,
        exe: &exe,
        chrome_origin: CHROME_EXTENSION_ORIGIN,
        firefox_id: FIREFOX_ADDON_ID,
    };
    aishot_platform::browser_host::register(&spec, &aishot_core::db::data_dir())
        .map(|list| list.into_iter().map(|b| b.name()).collect())
}

/// Split the "apps where the chip is off" field: commas or new lines, trimmed, no blanks or
/// case-insensitive duplicates.
fn parse_app_list(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for entry in raw.split([',', '\n']).map(str::trim) {
        if !entry.is_empty() && !out.iter().any(|e| e.eq_ignore_ascii_case(entry)) {
            out.push(entry.to_string());
        }
    }
    out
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
                                        this.watch_models(cx);
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
            if is_default {
                provider_list = provider_list.child(self.render_model_picker(&prefs, cx));
            }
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
            .child(self.render_chip_section(cx))
            .child(self.render_context_section(cx))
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

#[cfg(test)]
mod tests {
    use super::parse_app_list;

    #[test]
    fn app_list_is_trimmed_and_deduplicated() {
        assert_eq!(
            parse_app_list(" code, My Bank ,,\nCODE\n  notepad.exe "),
            vec!["code", "My Bank", "notepad.exe"]
        );
        assert!(parse_app_list("  , \n ").is_empty());
    }
}
