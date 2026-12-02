//! Searchable FTS5 History window built with gpui-kit.

use std::sync::Arc;

use aishot_core::db::SessionSummary;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{h_flex, v_flex, IconName, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    bounds, div, point, px, rgb, size, App, AppContext as _, Context, Entity,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, WindowBounds,
    WindowOptions,
};

use crate::app_state::AppState;
use crate::popup_window::{PopupLaunch, PopupWindow};
use crate::theme::{ACCENT_BLUE, BG_CANVAS, BG_CARD, BORDER_SUBTLE, TEXT_MUTED, TEXT_PRIMARY};

pub struct HistoryWindow {
    state: Arc<AppState>,
    search: Entity<InputState>,
    items: Vec<SessionSummary>,
    on_open_history: Arc<dyn Fn(&mut App) + Send + Sync>,
    on_open_settings: Arc<dyn Fn(&mut App) + Send + Sync>,
    _subscriptions: Vec<Subscription>,
}

impl HistoryWindow {
    pub fn open(
        state: Arc<AppState>,
        on_open_history: Arc<dyn Fn(&mut App) + Send + Sync>,
        on_open_settings: Arc<dyn Fn(&mut App) + Send + Sync>,
        cx: &mut App,
    ) {
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds(
                point(px(220.0), px(120.0)),
                size(px(680.0), px(540.0)),
            ))),
            ..Default::default()
        };
        let _ = gpui_kit::open_window(opts, cx, move |window, cx| {
            cx.new(|cx| Self::new(state, on_open_history, on_open_settings, window, cx))
        });
    }

    fn new(
        state: Arc<AppState>,
        on_open_history: Arc<dyn Fn(&mut App) + Send + Sync>,
        on_open_settings: Arc<dyn Fn(&mut App) + Send + Sync>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search history…"));
        let sub = cx.subscribe_in(&search, window, |this, input, event, _, cx| {
            if matches!(event, InputEvent::Change | InputEvent::PressEnter { .. }) {
                let q = input.read(cx).value().to_string();
                this.reload(&q);
                cx.notify();
            }
        });
        let items = state.engine.db.list_session_summaries("", 100);
        Self {
            state,
            search,
            items,
            on_open_history,
            on_open_settings,
            _subscriptions: vec![sub],
        }
    }

    fn reload(&mut self, query: &str) {
        self.items = self.state.engine.db.list_session_summaries(query, 100);
    }
}

impl Render for HistoryWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = v_flex().gap_2().w_full();
        if self.items.is_empty() {
            list = list.child(
                div()
                    .py_8()
                    .text_sm()
                    .text_color(rgb(TEXT_MUTED))
                    .child("No matching captures yet."),
            );
        } else {
            for item in &self.items {
                let sid_open = item.id.clone();
                let sid_pin = item.id.clone();
                let sid_del = item.id.clone();
                let pinned = item.pinned;
                let title = if item.title.is_empty() {
                    "Untitled capture".to_string()
                } else {
                    item.title.clone()
                };

                list = list.child(
                    v_flex()
                        .gap_1()
                        .p_3()
                        .rounded(px(10.0))
                        .bg(rgb(BG_CARD))
                        .border_1()
                        .border_color(rgb(BORDER_SUBTLE))
                        .child(
                            h_flex()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                                        .text_color(rgb(if pinned {
                                            ACCENT_BLUE
                                        } else {
                                            TEXT_PRIMARY
                                        }))
                                        .child(SharedString::from(title)),
                                )
                                .child(
                                    h_flex()
                                        .gap_1()
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "open-{sid_open}"
                                            )))
                                            .primary()
                                            .xsmall()
                                            .label("Open")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                PopupWindow::open(
                                                    Arc::clone(&this.state),
                                                    PopupLaunch::ReopenSession {
                                                        session_id: sid_open.clone(),
                                                    },
                                                    None,
                                                    Arc::clone(&this.on_open_history),
                                                    Arc::clone(&this.on_open_settings),
                                                    cx,
                                                );
                                            })),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "pin-{sid_pin}"
                                            )))
                                            .ghost()
                                            .xsmall()
                                            .selected(pinned)
                                            .label(if pinned { "Unpin" } else { "Pin" })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let _ = this
                                                    .state
                                                    .engine
                                                    .db
                                                    .set_pinned(&sid_pin, !pinned);
                                                let q = this.search.read(cx).value().to_string();
                                                this.reload(&q);
                                                cx.notify();
                                            })),
                                        )
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "del-{sid_del}"
                                            )))
                                            .danger()
                                            .xsmall()
                                            .icon(IconName::Delete)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                // Rows and screenshot files.
                                                let _ = this.state.history.delete(&sid_del);
                                                let q = this.search.read(cx).value().to_string();
                                                this.reload(&q);
                                                cx.notify();
                                            })),
                                        ),
                                ),
                        )
                        .when(!item.preview.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_xs()
                                    .text_color(rgb(TEXT_MUTED))
                                    .child(SharedString::from(item.preview.clone())),
                            )
                        })
                        .child(div().text_xs().text_color(rgb(TEXT_MUTED)).child(
                            SharedString::from(format!("{} · {}", item.provider_id, item.model_id)),
                        )),
                );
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
                            .child("AIShot History"),
                    )
                    .child(
                        Button::new("hist-refresh")
                            .ghost()
                            .small()
                            .label("Refresh")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let q = this.search.read(cx).value().to_string();
                                this.reload(&q);
                                cx.notify();
                            })),
                    ),
            )
            .child(Input::new(&self.search).cleanable(true))
            .child(
                div()
                    .id("hist-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .child(list),
            )
    }
}
