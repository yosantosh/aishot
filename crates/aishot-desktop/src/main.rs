//! AIShot Desktop entry point: GPUI Kit app, system tray, global hotkeys, capture overlay, and popups.

mod app_state;
mod capture_overlay;
mod history_window;
mod popup_window;
mod settings_window;
mod svg_render;
mod theme;
mod visual_parser;
mod visual_renderer;

use std::sync::Arc;
use std::time::Duration;

use aishot_platform::hotkey::{CaptureTrigger, RegisteredHotkeys};
use aishot_platform::screen::monitor_at_point;
use gpui_kit::App;
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon as TrayIconImg, TrayIconBuilder};

use crate::app_state::AppState;
use crate::capture_overlay::CaptureOverlay;
use crate::history_window::HistoryWindow;
use crate::popup_window::{PopupLaunch, PopupWindow};
use crate::settings_window::SettingsWindow;
use crate::theme::apply_aishot_theme;

fn build_tray() -> Option<(tray_icon::TrayIcon, MenuIds)> {
    let menu = Menu::new();
    let capture = MenuItem::new("AI Capture (PrtScr or Win+Shift+A)", true, None);
    let quick = MenuItem::new("Quick Ask (Ctrl+Alt+I)", true, None);
    let explain = MenuItem::new("Explain Selection (Ctrl+Alt+E)", true, None);
    let history = MenuItem::new("History", true, None);
    let settings = MenuItem::new("Settings", true, None);
    let quit = MenuItem::new("Quit", true, None);
    let _ = menu.append_items(&[&capture, &quick, &explain, &history, &settings, &quit]);

    let ids = MenuIds {
        capture: capture.id().clone(),
        quick: quick.id().clone(),
        explain: explain.id().clone(),
        history: history.id().clone(),
        settings: settings.id().clone(),
        quit: quit.id().clone(),
    };

    // 16x16 blue/dark AIShot tray badge
    let mut rgba = vec![0u8; 16 * 16 * 4];
    for y in 0..16 {
        for x in 0..16 {
            let idx = (y * 16 + x) * 4;
            let dx = x as f32 - 7.5;
            let dy = y as f32 - 7.5;
            if dx * dx + dy * dy <= 49.0 {
                rgba[idx] = 0x6e;
                rgba[idx + 1] = 0xa8;
                rgba[idx + 2] = 0xfe;
                rgba[idx + 3] = 0xff;
            }
        }
    }
    let icon = TrayIconImg::from_rgba(rgba, 16, 16).ok()?;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("AIShot Desktop")
        .with_icon(icon)
        .build()
        .ok()?;
    Some((tray, ids))
}

#[derive(Clone)]
struct MenuIds {
    capture: tray_icon::menu::MenuId,
    quick: tray_icon::menu::MenuId,
    explain: tray_icon::menu::MenuId,
    history: tray_icon::menu::MenuId,
    settings: tray_icon::menu::MenuId,
    quit: tray_icon::menu::MenuId,
}

fn trigger_capture(
    state: Arc<AppState>,
    instant_ai: bool,
    on_hist: Arc<dyn Fn(&mut App) + Send + Sync>,
    on_sett: Arc<dyn Fn(&mut App) + Send + Sync>,
    cx: &mut App,
) {
    let win = state.platform.windows.active_window();
    let ctx = state.context.resolve_window_context(win.as_ref());
    let monitors = match state.platform.screen.capture_all() {
        Ok(m) => m,
        Err(e) => {
            tracing::error!("{e}");
            return;
        }
    };
    let anchor = win.as_ref().map(|w| {
        (
            w.bounds.x + w.bounds.width / 2,
            w.bounds.y + w.bounds.height / 2,
        )
    });
    let mon = if let Some((px, py)) = anchor {
        monitor_at_point(&monitors, px, py).cloned()
    } else {
        monitors.into_iter().next()
    };
    if let Some(m) = mon {
        CaptureOverlay::open(state, m, ctx, instant_ai, on_hist, on_sett, cx);
    }
}

fn trigger_selection(
    state: Arc<AppState>,
    on_hist: Arc<dyn Fn(&mut App) + Send + Sync>,
    on_sett: Arc<dyn Fn(&mut App) + Send + Sync>,
    cx: &mut App,
) {
    if let Some(sel) = state.platform.selection.read_selection() {
        let ctx = state
            .context
            .resolve_selection_context(&sel.text, sel.window.as_ref());
        PopupWindow::open(
            state,
            PopupLaunch::TextSelection {
                selected_text: sel.text,
                context: ctx,
            },
            None,
            on_hist,
            on_sett,
            cx,
        );
    }
}

/// Print Screen is AIShot's default capture key, but Windows 11 gives it to the Snipping Tool.
/// Ask once; if the user agrees, turn the Windows setting off and remember the old value.
fn claim_print_screen_once(config: &mut aishot_core::config::Config, path: &std::path::Path) {
    use aishot_core::config::PrintScreenChoice;
    use aishot_platform::printscreen;
    if config.ui.print_screen != PrintScreenChoice::Ask || !printscreen::snipping_owns_key() {
        return;
    }
    if printscreen::ask_permission() {
        match printscreen::claim() {
            Ok(previous) => {
                config.ui.print_screen = PrintScreenChoice::Claimed;
                config.ui.print_screen_previous = previous;
                printscreen::tell_user_done();
            }
            Err(e) => tracing::warn!("couldn't change the Print Screen setting: {e}"),
        }
    } else {
        config.ui.print_screen = PrintScreenChoice::Declined;
    }
    if let Err(e) = config.save(path) {
        tracing::warn!("{e}");
    }
}

fn main() {
    aishot_core::logging::init();

    let state = match AppState::init() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("AIShot initialization failed: {e}");
            std::process::exit(1);
        }
    };

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            apply_aishot_theme(cx);
            // `System` follows the OS setting once Phase 7 reads it; until then it means full motion.
            let config_path = aishot_core::config::Config::default_path();
            let mut config = aishot_core::config::Config::load(&config_path).unwrap_or_else(|e| {
                tracing::warn!("{e}; using default settings");
                aishot_core::config::Config::default()
            });
            claim_print_screen_once(&mut config, &config_path);
            cx.set_reduce_motion(
                config.ui.motion == aishot_core::config::MotionPreference::Reduced,
            );
            capture_overlay::register_bindings(cx);
            popup_window::register_bindings(cx);

            let state_hist = Arc::clone(&state);
            let state_sett = Arc::clone(&state);
            let on_sett: Arc<dyn Fn(&mut App) + Send + Sync> = Arc::new(move |cx| {
                SettingsWindow::open(Arc::clone(&state_sett), cx);
            });
            let on_sett_for_hist = Arc::clone(&on_sett);
            let on_hist: Arc<dyn Fn(&mut App) + Send + Sync> = Arc::new(move |cx| {
                let st = Arc::clone(&state_hist);
                let h_self = Arc::new(|_: &mut App| {});
                HistoryWindow::open(st, h_self, Arc::clone(&on_sett_for_hist), cx);
            });

            // Open quick-ask / history entry on first launch so the app has a live GPUI window.
            let win_ctx = state.context.resolve_window_context(None);
            PopupWindow::open(
                Arc::clone(&state),
                PopupLaunch::QuickAsk {
                    context: win_ctx,
                    initial_prompt: None,
                },
                None,
                Arc::clone(&on_hist),
                Arc::clone(&on_sett),
                cx,
            );

            let tray = build_tray();
            let mut hotkeys = RegisteredHotkeys::register_defaults().ok();
            let state_loop = Arc::clone(&state);
            let hist_loop = Arc::clone(&on_hist);
            let sett_loop = Arc::clone(&on_sett);

            cx.spawn(async move |cx| {
                let _tray_guard = tray.as_ref().map(|(t, _)| t);
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(35))
                        .await;
                    if let Some((_, ref ids)) = tray {
                        while let Ok(ev) = MenuEvent::receiver().try_recv() {
                            if ev.id == ids.capture {
                                cx.update(|cx| {
                                    trigger_capture(
                                        Arc::clone(&state_loop),
                                        false,
                                        Arc::clone(&hist_loop),
                                        Arc::clone(&sett_loop),
                                        cx,
                                    );
                                });
                            } else if ev.id == ids.quick {
                                cx.update(|cx| {
                                    let ctx = state_loop.context.resolve_window_context(None);
                                    PopupWindow::open(
                                        Arc::clone(&state_loop),
                                        PopupLaunch::QuickAsk {
                                            context: ctx,
                                            initial_prompt: None,
                                        },
                                        None,
                                        Arc::clone(&hist_loop),
                                        Arc::clone(&sett_loop),
                                        cx,
                                    );
                                });
                            } else if ev.id == ids.explain {
                                cx.update(|cx| {
                                    trigger_selection(
                                        Arc::clone(&state_loop),
                                        Arc::clone(&hist_loop),
                                        Arc::clone(&sett_loop),
                                        cx,
                                    );
                                });
                            } else if ev.id == ids.history {
                                cx.update(|cx| hist_loop(cx));
                            } else if ev.id == ids.settings {
                                cx.update(|cx| sett_loop(cx));
                            } else if ev.id == ids.quit {
                                cx.update(|cx| cx.quit());
                                return;
                            }
                        }
                    }

                    if let Some(ref mut hk) = hotkeys {
                        while let Some(trig) = hk.poll_event() {
                            cx.update(|cx| match trig {
                                CaptureTrigger::CaptureOverlay => {
                                    trigger_capture(
                                        Arc::clone(&state_loop),
                                        false,
                                        Arc::clone(&hist_loop),
                                        Arc::clone(&sett_loop),
                                        cx,
                                    );
                                }
                                CaptureTrigger::CaptureInstantAi => {
                                    trigger_capture(
                                        Arc::clone(&state_loop),
                                        true,
                                        Arc::clone(&hist_loop),
                                        Arc::clone(&sett_loop),
                                        cx,
                                    );
                                }
                                CaptureTrigger::QuickAsk => {
                                    let ctx = state_loop.context.resolve_window_context(None);
                                    PopupWindow::open(
                                        Arc::clone(&state_loop),
                                        PopupLaunch::QuickAsk {
                                            context: ctx,
                                            initial_prompt: None,
                                        },
                                        None,
                                        Arc::clone(&hist_loop),
                                        Arc::clone(&sett_loop),
                                        cx,
                                    );
                                }
                                CaptureTrigger::ExplainSelection => {
                                    trigger_selection(
                                        Arc::clone(&state_loop),
                                        Arc::clone(&hist_loop),
                                        Arc::clone(&sett_loop),
                                        cx,
                                    );
                                }
                                CaptureTrigger::OpenHistory => hist_loop(cx),
                            });
                        }
                    }
                }
            })
            .detach();
        });
}
