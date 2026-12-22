/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use crate::language::translate as tr;
use std::{rc::Rc, time::Duration};

use gpui::{Context, Entity, IntoElement, Pixels, Point, Window, div, point, prelude::*, px, rgb};
use servo::{
    ContextMenu, ContextMenuAction, ContextMenuElementInformationFlags as Flags, ContextMenuItem,
    EventLoopWaker, JSValue, WebViewId,
};

use crate::{
    Preview,
    address::search_url,
    assistant::render_reply,
    assistant_client::ask_cancellable,
    assistant_markdown::{Block, parse_markdown},
    chrome,
    controls::Control,
    navigation::AddressBar,
};

#[derive(Default)]
pub enum MenuSelection {
    #[default]
    Default,
    Checking,
    Text {
        excerpt: String,
        page: WebViewId,
        revision: u64,
    },
}

pub struct SelectionAssistant {
    token: Rc<()>,
    page: WebViewId,
    revision: u64,
    anchor: Point<Pixels>,
    excerpt: String,
    question: Entity<AddressBar>,
    status: Answer,
}

enum Answer {
    Idle,
    Working,
    Error(String),
    Ready(Rc<[Block]>),
}

pub(super) fn popup_at(
    anchor: Point<Pixels>,
    window: &Window,
    width: Pixels,
    height: Pixels,
) -> Point<Pixels> {
    let viewport = window.viewport_size();
    let margin = px(8.);
    let x = if anchor.x + width + margin < viewport.width {
        anchor.x + px(4.)
    } else {
        anchor.x - width - px(4.)
    };
    let y = if anchor.y + height + margin < viewport.height {
        anchor.y + px(6.)
    } else {
        anchor.y - height - px(6.)
    };
    point(
        x.clamp(margin, (viewport.width - width - margin).max(margin)),
        y.clamp(margin, (viewport.height - height - margin).max(margin)),
    )
}

impl Preview {
    pub(super) fn selection_pending(&self) -> bool {
        self.selection_assistant
            .as_ref()
            .is_some_and(|s| matches!(s.status, Answer::Working))
    }

    // Servo 0.8 passes point_in_frame (CSS pixels) through a DeviceIntRect.
    // GPUI layout and elementFromPoint both expect logical coordinates.
    pub(super) fn menu_anchor(&self, menu: &ContextMenu) -> Point<Pixels> {
        let p = menu.position().min;
        self.bounds.origin + point(px(p.x as f32), px(p.y as f32))
    }

    pub(super) fn show_context_selection(
        &mut self,
        menu: ContextMenu,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let flags = menu.element_info().flags;
        let check = flags.contains(Flags::Selection)
            && !flags.contains(Flags::EditableText)
            && menu.items().iter().any(|item| {
                matches!(
                    item,
                    ContextMenuItem::Item {
                        action: ContextMenuAction::Copy,
                        enabled: true,
                        ..
                    }
                )
            });
        let id = menu.id();
        let position = menu.position();
        self.selection_assistant = None;
        self.control = Some(Control::Menu(
            menu,
            if check {
                MenuSelection::Checking
            } else {
                MenuSelection::Default
            },
        ));
        if !check {
            return;
        }
        let page = self.page.id();
        let revision = self.events.document_revision(page);
        let js = format!(
            "({})({}, {})",
            include_str!("selected_text.js"),
            position.min.x,
            position.min.y
        );
        let (tx, rx) = async_channel::bounded(1);
        self.page.evaluate_javascript(js, move |value| {
            let _ = tx.try_send(match value {
                Ok(JSValue::String(text)) => text.trim().chars().take(12000).collect::<String>(),
                _ => String::new(),
            });
        });
        self.wakes.wake();

        let view = cx.entity().downgrade();
        let executor = cx.background_executor().clone();
        window
            .spawn(cx, async move |cx| {
                let text = futures_lite::future::race(
                    async { rx.recv().await.unwrap_or_default() },
                    async {
                        executor.timer(Duration::from_millis(550)).await;
                        String::new()
                    },
                )
                .await;
                let _ = cx.update(|_, cx| {
                    view.update(cx, |this, cx| {
                        if let Some(Control::Menu(menu, state @ MenuSelection::Checking)) =
                            &mut this.control
                            && menu.id() == id
                        {
                            if this.page.id() != page
                                || revision != this.events.document_revision(page)
                            {
                                this.control = None;
                            } else {
                                *state = if text.is_empty() {
                                    MenuSelection::Default
                                } else {
                                    MenuSelection::Text {
                                        excerpt: text,
                                        page,
                                        revision,
                                    }
                                };
                            }
                            cx.notify();
                        }
                    })
                });
            })
            .detach();
    }

    pub(super) fn render_selection_menu(
        &self,
        menu: &ContextMenu,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let width = px(226.);
        let enabled = self.assistant_mode.enabled();
        let at = popup_at(
            self.menu_anchor(menu),
            window,
            width,
            px(if enabled { 110. } else { 79. }),
        );
        let items = [
            tr("Скопировать"),
            tr("Спросить ассистента"),
            tr("Поиск в DuckDuckGo"),
        ];
        div()
            .id("selection-context-menu")
            .absolute()
            .left(at.x)
            .top(at.y)
            .w(width)
            .occlude()
            .rounded(px(10.))
            .p_1()
            .border_1()
            .border_color(chrome::border())
            .bg(chrome::panel_bg())
            .text_color(chrome::ink())
            .text_size(px(13.))
            .shadow_lg()
            .children(
                items
                    .into_iter()
                    .enumerate()
                    .filter(|(index, _)| enabled || *index != 1)
                    .map(|(index, label)| {
                        div()
                            .id(("selection-item", index))
                            .flex()
                            .items_center()
                            .h(px(31.))
                            .px_2()
                            .rounded_md()
                            .cursor_pointer()
                            .hover(|row| row.bg(rgb(0x333737)))
                            .child(label)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let Some(Control::Menu(
                                    menu,
                                    MenuSelection::Text {
                                        excerpt: text,
                                        page,
                                        revision,
                                    },
                                )) = this.control.take()
                                else {
                                    return;
                                };
                                if page != this.page.id()
                                    || revision != this.events.document_revision(page)
                                {
                                    menu.dismiss();
                                    this.wakes.wake();
                                    cx.notify();
                                    return;
                                }
                                match index {
                                    0 => menu.select(ContextMenuAction::Copy),
                                    1 => {
                                        let anchor = this.menu_anchor(&menu);
                                        menu.dismiss();
                                        this.open_selection_assistant(text, anchor, window, cx);
                                    }
                                    _ => {
                                        menu.dismiss();
                                        let query: String = text.chars().take(2000).collect();
                                        this.new_tab(Some(search_url(&query)), window, cx);
                                    }
                                }
                                this.wakes.wake();
                                cx.stop_propagation();
                                cx.notify();
                            }))
                    }),
            )
    }

    pub(crate) fn open_selection_assistant(
        &mut self,
        excerpt: String,
        anchor: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.assistant_mode.enabled() {
            return;
        }
        #[cfg(windows)]
        self.focus_browser_controls();
        let weak = cx.entity().downgrade();
        let question = cx.new(|cx| {
            AddressBar::field(
                "",
                "Вопрос о выделении…",
                cx.focus_handle(),
                move |text, _, cx| {
                    let _ = weak.update(cx, |view, cx| view.ask_selection(text, cx));
                },
                window,
                cx,
            )
        });
        let page = self.page.id();
        self.selection_assistant = Some(SelectionAssistant {
            page,
            revision: self.events.document_revision(page),
            token: Rc::new(()),
            anchor,
            excerpt,
            question: question.clone(),
            status: Answer::Idle,
        });
        question.update(cx, |field, cx| field.focus(window, cx));
        cx.notify();
    }

    pub(super) fn invalidate_selection_assistant(&mut self, cx: &mut Context<Self>) {
        if self.selection_assistant.as_ref().is_some_and(|state| {
            state.page != self.page.id()
                || state.revision != self.events.document_revision(state.page)
        }) {
            self.selection_assistant = None;
            cx.notify();
        }
    }

    pub(super) fn close_selection_assistant(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(windows)]
        self.cancel_selection_preparation();
        self.selection_assistant = None;
        window.focus(&self.focus);
        self.page.set_focused(true);
        self.wakes.wake();
        cx.notify();
    }

    fn ask_selection(&mut self, question: &str, cx: &mut Context<Self>) {
        let Some(cancellation) = self.assistant_mode.cancellation() else {
            return;
        };
        self.invalidate_selection_assistant(cx);
        let current_url = self.current_url();
        let Some(state) = self.selection_assistant.as_mut() else {
            return;
        };
        if matches!(state.status, Answer::Working) || question.trim().is_empty() {
            return;
        }
        let question = question.trim().to_owned();
        let text = state.excerpt.clone();
        let token = state.token.clone();
        let settings = self.assistant.request_settings();
        let title = self.tabs[self.active].title();
        let url = current_url
            .map(|url| url.origin().ascii_serialization())
            .unwrap_or_default();
        state.status = Answer::Working;
        let (tx, rx) = async_channel::bounded(1);
        let sent_question = question.clone();
        let thread = std::thread::Builder::new()
            .name("selection-assistant".into())
            .spawn(move || {
                let _ = tx.try_send(ask_cancellable(
                    &settings,
                    &title,
                    &url,
                    &text,
                    &[],
                    &sent_question,
                    Some(cancellation),
                ));
            });
        if thread.is_err() {
            state.status = Answer::Error(tr("Не удалось запустить локальный запрос.").into());
            cx.notify();
            return;
        }

        cx.spawn(async move |entity, cx| {
            let answer = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(tr("Нет ответа от сервера.").into()));
            let _ = entity.update(cx, |view, cx| {
                view.invalidate_selection_assistant(cx);
                if let Some(state) = &mut view.selection_assistant
                    && Rc::ptr_eq(&state.token, &token)
                {
                    match answer {
                        Ok(text) => {
                            let markdown: Rc<[Block]> = parse_markdown(&text).into();
                            state.status = Answer::Ready(markdown.clone());
                            view.record_assistant_reply(question, text, markdown, cx);
                        }
                        Err(error) => state.status = Answer::Error(error),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn selection_assistant_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let state = self.selection_assistant.as_ref()?;
        let width = px(342.);
        let reserve = match &state.status {
            Answer::Idle => 111.,
            Answer::Working | Answer::Error(_) => 158.,
            Answer::Ready(_) => 264.,
        };
        let at = popup_at(state.anchor, window, width, px(reserve));
        let quote = state
            .excerpt
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let status = match &state.status {
            Answer::Idle => None,
            Answer::Working => Some(
                div()
                    .text_color(chrome::muted())
                    .child(self.assistant.request_status())
                    .child(
                        crate::assistant::button("selection-stop-request", tr("Отмена"), false)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.assistant_mode.cancel_requests();
                                cx.notify();
                            })),
                    ),
            ),
            Answer::Error(message) => Some(div().text_color(rgb(0xe9a49b)).child(message.clone())),
            Answer::Ready(blocks) => Some(render_reply(blocks)),
        };
        let pending = matches!(state.status, Answer::Working);
        #[cfg(windows)]
        let browser = cx.entity();
        Some(
            div()
                .id("selection-assistant")
                .map(|panel| {
                    #[cfg(windows)]
                    let panel = panel.child(
                        gpui::canvas(
                            move |bounds, window, cx| {
                                browser.update(cx, |app, _| {
                                    if let Some(web) = app.web_mut() {
                                        web.overlay(bounds, window.scale_factor());
                                    }
                                });
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    );
                    panel
                })
                .absolute()
                .left(at.x)
                .top(at.y)
                .w(width)
                .occlude()
                .rounded(px(12.))
                .p_3()
                .border_1()
                .border_color(chrome::border())
                .bg(chrome::panel_bg())
                .text_color(chrome::ink())
                .text_size(px(13.))
                .shadow_lg()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(tr("Ассистент")),
                        )
                        .child(
                            div()
                                .id("selection-assistant-close")
                                .w(px(24.))
                                .h(px(24.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded_md()
                                .text_size(px(18.))
                                .cursor_pointer()
                                .hover(|button| button.bg(rgb(0x333737)))
                                .child(crate::icons::icon("close", px(16.), chrome::ink()))
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.close_selection_assistant(window, cx)
                                })),
                        ),
                )
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(rgb(0x2b2e2e))
                        .text_color(chrome::muted())
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(quote),
                )
                .when_some(status, |card, status| {
                    card.child(
                        div()
                            .id("selection-assistant-answer")
                            .max_h(px(145.))
                            .overflow_y_scroll()
                            .child(status),
                    )
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().min_w_0().child(state.question.clone()))
                        .child(
                            div()
                                .id("selection-assistant-send")
                                .flex_none()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .bg(rgb(0x323838))
                                .child(tr("Спросить"))
                                .when(!pending, |button| {
                                    button
                                        .cursor_pointer()
                                        .hover(|button| button.bg(rgb(0x404848)))
                                        .on_click(cx.listener(|view, _, _, cx| {
                                            if let Some(state) = &view.selection_assistant {
                                                let question =
                                                    state.question.read(cx).text().to_owned();
                                                view.ask_selection(&question, cx);
                                            }
                                        }))
                                })
                                .when(pending, |button| button.text_color(chrome::muted())),
                        ),
                ),
        )
    }
}
