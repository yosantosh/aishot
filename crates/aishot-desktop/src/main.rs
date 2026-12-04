//! AIShot Desktop entry point: GPUI Kit app, system tray, global hotkeys, capture overlay, and popups.

mod app_state;
mod capture_overlay;
mod history_window;
mod math_render;
mod popup_window;
mod selection_chip;
mod settings_window;
mod svg_render;
mod theme;
mod visual_parser;
mod visual_renderer;

use std::sync::Arc;
use std::time::Duration;

use aishot_platform::hotkey::{CaptureTrigger, RegisteredHotkeys};
use aishot_platform::screen::monitor_at_point;
use aishot_platform::selection_watch::{SelectionWatcher, WatchEvent};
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
    let capture = MenuItem::new("AI Capture (PrtScr)", true, None);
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

/// Capture every monitor off the UI thread, then open the frozen overlays. The UI never blocks
/// on capture, context reading, or frame conversion.
fn trigger_capture(
    state: Arc<AppState>,
    instant_ai: bool,
    on_hist: Arc<dyn Fn(&mut App) + Send + Sync>,
    on_sett: Arc<dyn Fn(&mut App) + Send + Sync>,
    cx: &mut App,
) {
    state.begin_capture();
    let st = Arc::clone(&state);
    let t0 = std::time::Instant::now();
    let task = cx.background_executor().spawn(async move {
        // Frames first (so the screen is frozen as the user saw it), then context in parallel.
        let win = st.platform.windows.active_window();
        let cursor = st.platform.windows.cursor_position();
        let overlays = capture_overlay::prepare_overlays(&st);
        let ctx = st.resolve_with_session(win.as_ref(), "", true, || {
            st.context.resolve_window_context(win.as_ref())
        });
        (overlays, win, cursor, ctx)
    });
    cx.spawn(async move |cx| {
        let (overlays, win, cursor, ctx) = task.await;
        let overlays = match overlays {
            Ok(o) => o,
            Err(e) => {
                state.end_capture();
                tracing::error!("{e}");
                return;
            }
        };
        // The overlay with the toolbar goes where the mouse is, else where the active window is.
        let anchor = cursor.or_else(|| {
            win.as_ref().map(|w| {
                (
                    w.bounds.x + w.bounds.width / 2,
                    w.bounds.y + w.bounds.height / 2,
                )
            })
        });
        let mons: Vec<_> = overlays.iter().map(|o| o.monitor.clone()).collect();
        let main = anchor
            .and_then(|(x, y)| monitor_at_point(&mons, x, y))
            .or(mons.first())
            .map(|m| m.id)
            .unwrap_or(0);
        tracing::info!(
            ms = t0.elapsed().as_millis() as u64,
            monitors = mons.len(),
            "capture ready"
        );
        cx.update(|cx| {
            CaptureOverlay::open_all(state, overlays, main, ctx, instant_ai, on_hist, on_sett, cx)
        });
    })
    .detach();
}

/// Read the selection and its context off the UI thread (UI Automation and the clipboard can
/// block for hundreds of ms in slow apps), then open the popup.
fn trigger_selection(
    state: Arc<AppState>,
    on_hist: Arc<dyn Fn(&mut App) + Send + Sync>,
    on_sett: Arc<dyn Fn(&mut App) + Send + Sync>,
    cx: &mut App,
) {
    let st = Arc::clone(&state);
    let task = cx.background_executor().spawn(async move {
        let sel = st.platform.selection.read_selection()?;
        let ctx = st.resolve_with_session(sel.window.as_ref(), &sel.text, false, || {
            st.context
                .resolve_selection_context(&sel.text, sel.window.as_ref())
        });
        Some((sel, ctx))
    });
    cx.spawn(async move |cx| {
        let Some((sel, ctx)) = task.await else {
            return;
        };
        cx.update(|cx| {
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
            )
        });
    })
    .detach();
}

/// Quick ask: read the active window's context off the UI thread, then open the popup.
fn trigger_quick_ask(
    state: Arc<AppState>,
    on_hist: Arc<dyn Fn(&mut App) + Send + Sync>,
    on_sett: Arc<dyn Fn(&mut App) + Send + Sync>,
    cx: &mut App,
) {
    let st = Arc::clone(&state);
    let task = cx.background_executor().spawn(async move {
        st.resolve_with_session(None, "", false, || st.context.resolve_window_context(None))
    });
    cx.spawn(async move |cx| {
        let ctx = task.await;
        cx.update(|cx| {
            PopupWindow::open(
                state,
                PopupLaunch::QuickAsk {
                    context: ctx,
                    initial_prompt: None,
                },
                None,
                on_hist,
                on_sett,
                cx,
            )
        });
    })
    .detach();
}

/// True for AIShot's own windows: selecting text in our popup must not open another chip.
fn is_own_window(win: &aishot_platform::windows::WindowInfo) -> bool {
    win.pid == std::process::id()
}

/// After a release that looked like a selection (drag or double/triple click), read the
/// selection off the UI thread and show the chip near the pointer. Skips the capture overlay,
/// AIShot's own windows, protected apps, and apps the user turned off. Context is resolved
/// later, only if the chip is clicked.
#[allow(clippy::too_many_arguments)]
fn maybe_show_selection_chip(
    state: Arc<AppState>,
    x: i32,
    y: i32,
    allow_clipboard: bool,
    on_hist: Arc<dyn Fn(&mut App) + Send + Sync>,
    on_sett: Arc<dyn Fn(&mut App) + Send + Sync>,
    cx: &mut App,
) {
    let settings = state.selection_snapshot();
    if !settings.chip_enabled || state.capture_recent(Duration::from_millis(500)) {
        return;
    }
    let generation = selection_chip::begin_request();
    let delay = Duration::from_millis(settings.delay_ms);
    let timeout = settings.timeout_ms;
    let t0 = std::time::Instant::now();
    let st = Arc::clone(&state);
    let executor = cx.background_executor().clone();
    cx.spawn(async move |cx| {
        if !delay.is_zero() {
            executor.timer(delay).await;
        }
        let read = executor.spawn(async move {
            let Some(win) = st.platform.windows.active_window() else {
                tracing::debug!("chip skipped: no active window");
                return None;
            };
            if is_own_window(&win) {
                return None;
            }
            if settings.app_disabled(&win.app, &win.title) {
                tracing::debug!(app = %win.app, "chip skipped: turned off for this app");
                return None;
            }
            // Protected apps and password fields are rejected inside the reader.
            let Some(selection) = st
                .platform
                .selection
                .read_selection_for_watch(allow_clipboard)
            else {
                tracing::debug!(app = %win.app, allow_clipboard, "chip skipped: no selection read");
                return None;
            };
            let text = selection.text.trim().to_string();
            if text.is_empty() {
                tracing::debug!(app = %win.app, "chip skipped: empty selection");
                return None;
            }
            let Some(placement) = selection_chip::place_at(x, y) else {
                tracing::debug!(x, y, "chip skipped: no monitor at the release point");
                return None;
            };
            Some((text, selection.window.or(Some(win)), placement))
        });
        let Some((text, window_info, placement)) = read.await else {
            return;
        };
        tracing::debug!(ms = t0.elapsed().as_millis() as u64, "selection chip ready");
        cx.update(|cx| {
            selection_chip::open(
                generation,
                state,
                text,
                window_info,
                placement,
                timeout,
                on_hist,
                on_sett,
                cx,
            );
        });
    })
    .detach();
}

/// `system` follows the OS setting; `reduced` / `full` override it.
fn reduce_motion(pref: aishot_core::config::MotionPreference) -> bool {
    use aishot_core::config::MotionPreference;
    match pref {
        MotionPreference::Reduced => true,
        MotionPreference::Full => false,
        MotionPreference::System => aishot_platform::motion::os_prefers_reduced_motion(),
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
    // The built-in PDF reader runs as a child copy of this executable; it exits here.
    aishot_core::doc_context::pdf_helper_main();
    aishot_core::logging::init();
    let background = std::env::args().any(|a| a == aishot_platform::autostart::BACKGROUND_FLAG);

    // One AIShot per user: a second launch asks the running one to show itself and exits.
    let data_dir = aishot_core::db::data_dir();
    let instance = match aishot_platform::instance::acquire(&data_dir) {
        Ok(aishot_platform::instance::Acquire::First(guard)) => guard,
        Ok(aishot_platform::instance::Acquire::AlreadyRunning) => {
            tracing::info!("AIShot is already running; asked it to show itself");
            return;
        }
        Err(e) => {
            eprintln!("AIShot couldn't start: {e}");
            std::process::exit(1);
        }
    };

    let state = match AppState::init() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("AIShot initialization failed: {e}");
            std::process::exit(1);
        }
    };

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        // AIShot lives in the tray: closing the last window (the capture overlay, a popup) must
        // not quit the app. It quits only from the tray's Quit item.
        .with_quit_mode(gpui_kit::QuitMode::Explicit)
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
            cx.set_reduce_motion(reduce_motion(config.ui.motion));
            if config.ui.start_with_os {
                aishot_platform::autostart::ensure_default_on();
            }
            capture_overlay::register_bindings(cx);
            popup_window::register_bindings(cx);

            // A low-level mouse hook drives the "Ask AI" chip (Phase 8). It is optional: on a
            // platform without a hook, or when macOS denies Accessibility, the rest of AIShot
            // still works.
            let watcher = SelectionWatcher::start();
            if watcher.is_none() {
                tracing::warn!("the selection chip is unavailable on this platform");
            }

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

            // A normal launch shows the quick-ask popup; a sign-in launch (`--background`)
            // starts quietly in the tray; `--gallery` shows every answer block and math.
            if std::env::args().any(|a| a == "--gallery") {
                popup_window::PopupWindow::open(
                    Arc::clone(&state),
                    popup_window::PopupLaunch::Static {
                        title: "Answer gallery".into(),
                        answer: popup_window::GALLERY_ANSWER.into(),
                    },
                    None,
                    Arc::clone(&on_hist),
                    Arc::clone(&on_sett),
                    cx,
                );
            } else if !background {
                trigger_quick_ask(
                    Arc::clone(&state),
                    Arc::clone(&on_hist),
                    Arc::clone(&on_sett),
                    cx,
                );
            }

            let tray = build_tray();
            if tray.is_none() {
                tracing::warn!("the tray icon couldn't be created; use the hotkeys to open AIShot");
            }
            let mut hotkeys = match RegisteredHotkeys::register_defaults() {
                Ok(h) => Some(h),
                Err(e) => {
                    tracing::error!("{e}");
                    None
                }
            };
            let state_loop = Arc::clone(&state);
            let hist_loop = Arc::clone(&on_hist);
            let sett_loop = Arc::clone(&on_sett);

            cx.spawn(async move |cx| {
                let _tray_guard = tray.as_ref().map(|(t, _)| t);
                let _instance = instance;
                loop {
                    // Poll fast only while a Print Screen press may still become a double tap.
                    let fast = hotkeys.as_ref().is_some_and(|h| h.waiting_for_double_tap());
                    cx.background_executor()
                        .timer(Duration::from_millis(if fast { 10 } else { 30 }))
                        .await;
                    if _instance.take_show_request() {
                        cx.update(|cx| {
                            trigger_quick_ask(
                                Arc::clone(&state_loop),
                                Arc::clone(&hist_loop),
                                Arc::clone(&sett_loop),
                                cx,
                            )
                        });
                    }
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
                                    trigger_quick_ask(
                                        Arc::clone(&state_loop),
                                        Arc::clone(&hist_loop),
                                        Arc::clone(&sett_loop),
                                        cx,
                                    )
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

                    if let Some(ref watcher) = watcher {
                        while let Some(event) = watcher.try_recv() {
                            match event {
                                // Any press away from the chip closes it and cancels a
                                // selection read still in flight.
                                WatchEvent::MouseDown { x, y } => {
                                    if !selection_chip::contains_point(x, y) {
                                        cx.update(selection_chip::dismiss);
                                    }
                                }
                                WatchEvent::MouseUp {
                                    x, y, text_cursor, ..
                                } => {
                                    if !event.is_selection_gesture()
                                        || selection_chip::contains_point(x, y)
                                    {
                                        continue;
                                    }
                                    // UI Automation is tried first. The copy fallback runs after
                                    // any drag (apps like Brave and Chrome don't report their
                                    // selection to UI Automation, and their cursor isn't always
                                    // the system I-beam), and after a double click only over
                                    // text, since double clicks also open files and links.
                                    // Copying with nothing selected changes nothing: the
                                    // clipboard counter shows no copy happened.
                                    let allow_clipboard = match event {
                                        WatchEvent::MouseUp { drag, .. } => drag || text_cursor,
                                        WatchEvent::MouseDown { .. } => false,
                                    };
                                    cx.update(|cx| {
                                        maybe_show_selection_chip(
                                            Arc::clone(&state_loop),
                                            x,
                                            y,
                                            allow_clipboard,
                                            Arc::clone(&hist_loop),
                                            Arc::clone(&sett_loop),
                                            cx,
                                        );
                                    });
                                }
                            }
                        }
                    }

                    if let Some(ref mut hk) = hotkeys {
                        for trig in hk.poll() {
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
                                    trigger_quick_ask(
                                        Arc::clone(&state_loop),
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
