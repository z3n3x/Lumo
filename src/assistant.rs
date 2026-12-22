/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use crate::language::translate as tr;
use std::{
    fs,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    Context, Div, Entity, FontStyle, FontWeight, HighlightStyle, StrikethroughStyle, StyledText,
    Window, div, prelude::*, px, rgb,
};
use serde_json::json;
use servo::{EventLoopWaker, JSValue, WebViewId};
use unicode_segmentation::UnicodeSegmentation;
use url::Url;

use crate::{
    Preview,
    assistant_client::{AssistantSettings, ModelSource, ask_cancellable, validate_settings},
    assistant_markdown::{Block, BlockKind, parse_markdown},
    navigation::{AddressBar, demo_url},
};

// Only a bounded excerpt of displayed body text. No values from inputs,
// storage, cookies, subframes, or user-provided JavaScript.
const PANEL_PAD: f32 = 12.;
const COMPOSER_HEIGHT: f32 = 42.;
const PAGE_EXCERPT: &str = include_str!("page_excerpt.js");
const NOTICE_WIDTH: f32 = 272.;
const NOTICE_INSET: f32 = 12.;
const NOTICE_RADIUS: f32 = 12.;
const NOTICE_LIFETIME: Duration = Duration::from_secs(6);
const NOTICE_SLIDE: Duration = Duration::from_millis(210);

#[derive(Clone, PartialEq, Eq)]
struct PageScope {
    id: WebViewId,
    url: Url,
    revision: u64,
}

struct Turn {
    question: String,
    answer: String,
    markdown: Rc<[Block]>,
}

struct ReplyNotice {
    scope: PageScope,
    preview: String,
    token: Rc<()>,
    presented: Option<Instant>,
    closing: Option<(Instant, f32)>,
    animate: bool,
}

impl ReplyNotice {
    fn progress(&self, now: Instant) -> f32 {
        if self.animate {
            notice_progress(now, self.presented, self.closing)
        } else {
            1.
        }
    }
}

fn notice_progress(
    now: Instant,
    presented: Option<Instant>,
    closing: Option<(Instant, f32)>,
) -> f32 {
    let slide = |start: Instant| {
        sidebar_ease((now.duration_since(start).as_secs_f32() / NOTICE_SLIDE.as_secs_f32()).min(1.))
    };
    if let Some((start, from)) = closing {
        from * (1. - slide(start))
    } else {
        presented.map_or(0., slide)
    }
}
pub(super) struct Assistant {
    settings: AssistantSettings,
    draft_source: ModelSource,
    composer: Entity<AddressBar>,
    endpoint: Entity<AddressBar>,
    model: Entity<AddressBar>,
    key: Entity<AddressBar>,
    editing: bool,
    scope: Option<PageScope>,
    turns: Vec<Turn>,
    notice: Option<ReplyNotice>,
    history_scroll: gpui::ScrollHandle,
    pending: bool,
    generation: u64,
    motion: Option<(Instant, f32)>,
    progress: f32,
    error: Option<String>,
}

pub(crate) fn settings_path() -> Option<PathBuf> {
    let base = if cfg!(target_os = "windows") {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
    }?;
    Some(base.join("FastBrowser").join("assistant.json"))
}

pub(super) fn mode_path() -> Option<PathBuf> {
    settings_path().map(|path| path.with_file_name("assistant-mode.txt"))
}

fn load_settings() -> AssistantSettings {
    let mut settings = AssistantSettings::default();
    if let Some(value) = settings_path()
        .and_then(|path| fs::read_to_string(path).ok())
        .filter(|text| text.len() <= 8192)
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
    {
        settings.source =
            ModelSource::from_preference(value["source"].as_str().unwrap_or("external"));
        if let Some(base_url) = value["base_url"].as_str() {
            settings.base_url = base_url.into();
        }
        if let Some(model) = value["model"].as_str() {
            settings.model = model.into();
        }
    } else {
        settings.source = ModelSource::from_preference("cpu");
    }
    if validate_settings(&settings).is_err() {
        return AssistantSettings::default();
    }
    settings
}

fn persist_settings(settings: &AssistantSettings) -> Result<(), String> {
    let path = settings_path().ok_or(tr("Папка настроек недоступна."))?;
    let payload = json!({
        "base_url": settings.base_url,
        "model": settings.model,
        "source": settings.source.preference()
    });
    fs::create_dir_all(path.parent().ok_or(tr("Папка настроек недоступна."))?)
        .and_then(|_| fs::write(path, payload.to_string()))
        .map_err(|_| tr("Не удалось сохранить адрес и модель.").into())
}

impl Assistant {
    pub(super) fn request_settings(&mut self) -> AssistantSettings {
        #[cfg(windows)]
        if let ModelSource::BuiltIn(backend) = self.settings.source
            && self.settings.local.is_none()
        {
            match crate::local_model::LocalModel::start(backend) {
                Ok(worker) => self.settings.local = Some(worker),
                Err(error) => log::error!("Could not start the built-in assistant: {error}"),
            }
        }
        self.settings.clone()
    }

    pub(super) fn request_status(&self) -> String {
        #[cfg(windows)]
        if let Some(worker) = &self.settings.local {
            return worker.status();
        }
        tr("Готовлю ответ…").into()
    }

    #[cfg(all(windows, any(debug_assertions, feature = "diagnostic")))]
    pub(super) fn worker_probe(&self) -> Option<crate::local_model::WorkerProbe> {
        self.settings.local.as_ref().map(|worker| worker.probe())
    }

    #[cfg(all(windows, any(debug_assertions, feature = "diagnostic")))]
    pub(super) fn diagnostic_reply(&self) -> Result<Option<&str>, &str> {
        match &self.error {
            Some(error) => Err(error),
            None => Ok(self.turns.last().map(|turn| turn.answer.as_str())),
        }
    }

    #[cfg(all(windows, any(debug_assertions, feature = "diagnostic")))]
    pub(super) fn diagnostic_composer<'a>(&'a self, cx: &'a gpui::App) -> &'a str {
        self.composer.read(cx).text()
    }

    pub(super) fn new(window: &mut Window, cx: &mut Context<Preview>) -> Self {
        let settings = load_settings();
        let weak = cx.entity().downgrade();
        let composer = cx.new(|cx| {
            AddressBar::field(
                "",
                "Спросить об этой странице…",
                cx.focus_handle(),
                move |question, window, cx| {
                    let _ = weak.update(cx, |view, cx| view.ask_about_page(question, window, cx));
                },
                window,
                cx,
            )
            .with_metrics(px(COMPOSER_HEIGHT), px(PANEL_PAD))
        });
        let mut create_field = |text: &str, placeholder, secret| {
            cx.new(|cx| {
                let mut field = AddressBar::field(
                    text,
                    placeholder,
                    cx.focus_handle(),
                    |_, _, _| {},
                    window,
                    cx,
                );
                if secret {
                    field.mask();
                }
                field
            })
        };
        let endpoint = create_field(&settings.base_url, "http://127.0.0.1:1234", false);
        let model = create_field(&settings.model, "Идентификатор модели", false);
        let key = create_field("", "Необязательно, только на этот сеанс", true);
        Self {
            draft_source: settings.source,
            settings,
            composer,
            endpoint,
            model,
            key,
            editing: false,
            scope: None,
            turns: Vec::new(),
            notice: None,
            history_scroll: gpui::ScrollHandle::new(),
            pending: false,
            generation: 0,
            motion: None,
            progress: 0.,
            error: None,
        }
    }

    fn reset_conversation(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.pending = false;
        self.turns.clear();
        self.notice = None;
        self.error = None;
    }

    #[cfg(windows)]
    fn preparing_model(&self) -> bool {
        self.settings
            .local
            .as_ref()
            .is_some_and(|model| !model.is_ready())
    }
}

impl Preview {
    pub(super) fn set_assistant_enabled(
        &mut self,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.assistant_mode.set_enabled(enabled);
        if !enabled {
            #[cfg(windows)]
            {
                self.assistant.settings.local = None;
            }
            let restore_page_focus = self.assistant_open || self.selection_assistant.is_some();
            self.assistant_open = false;
            self.selection_assistant = None;
            self.assistant.scope = None;
            self.assistant.motion = None;
            self.assistant.editing = false;
            self.assistant.reset_conversation();
            self.assistant
                .composer
                .update(cx, |field, cx| field.clear(cx));
            if restore_page_focus {
                window.focus(&self.focus);
                self.page.set_focused(true);
                self.wakes.wake();
            }
        }
        cx.notify();
    }

    pub(super) fn toggle_assistant(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.assistant_mode.enabled() {
            return;
        }
        self.assistant_open = !self.assistant_open;
        self.assistant.motion =
            sidebar_motion_enabled().then(|| (Instant::now(), self.assistant.progress));
        if self.assistant_open {
            #[cfg(windows)]
            self.focus_browser_controls();
            self.sync_assistant_page(cx);
            let field = if self.assistant.editing {
                &self.assistant.endpoint
            } else {
                &self.assistant.composer
            };
            field.update(cx, |field, cx| field.focus(window, cx));
        } else {
            #[cfg(windows)]
            if self.assistant.pending
                && !self.selection_pending()
                && self.cancel_model_preparation()
            {
                self.assistant.generation = self.assistant.generation.wrapping_add(1);
                self.assistant.pending = false;
            }
            window.focus(&self.focus);
            self.page.set_focused(true);
            self.wakes.wake();
        }
        cx.notify();
    }

    #[cfg(windows)]
    fn cancel_model_preparation(&mut self) -> bool {
        if !self.assistant.preparing_model() {
            return false;
        }
        self.assistant_mode.cancel_requests();
        self.assistant.settings.local = None;
        true
    }

    #[cfg(windows)]
    pub(super) fn cancel_selection_preparation(&mut self) {
        if self.selection_pending() && !self.assistant.pending {
            self.cancel_model_preparation();
        }
    }

    fn page_scope(&self) -> Option<PageScope> {
        let url = self.current_url()?;
        if !matches!(url.scheme(), "http" | "https") && url != demo_url() {
            return None;
        }
        Some(PageScope {
            id: self.page.id(),
            url,
            revision: self.events.document_revision(self.page.id()),
        })
    }

    pub(super) fn sync_assistant_page(&mut self, cx: &mut Context<Self>) {
        let scope = self.page_scope();
        if self.assistant.scope != scope {
            self.assistant.scope = scope;
            self.assistant.reset_conversation();
            self.assistant
                .composer
                .update(cx, |field, cx| field.clear(cx));
            cx.notify();
        }
    }

    pub(super) fn record_assistant_reply(
        &mut self,
        question: String,
        answer: String,
        markdown: Rc<[Block]>,
        cx: &mut Context<Self>,
    ) {
        self.sync_assistant_page(cx);
        let Some(scope) = self.assistant.scope.clone() else {
            return;
        };
        let preview = reply_preview(&markdown);
        self.assistant.notice = (!preview.is_empty()).then(|| ReplyNotice {
            scope,
            preview,
            token: Rc::new(()),
            presented: None,
            closing: None,
            animate: sidebar_motion_enabled(),
        });
        self.assistant.turns.push(Turn {
            question,
            answer,
            markdown,
        });
        self.assistant.history_scroll.scroll_to_bottom();
        if self.assistant.turns.len() > 6 {
            self.assistant.turns.remove(0);
        }
    }

    fn active_reply_notice(&self) -> Option<&ReplyNotice> {
        let notice = self.assistant.notice.as_ref()?;
        (self.assistant_mode.enabled() && self.page_scope().as_ref() == Some(&notice.scope))
            .then_some(notice)
    }

    pub(super) fn shows_reply_notice(&self) -> bool {
        !self.menu.open && self.switcher.is_none() && self.active_reply_notice().is_some()
    }

    pub(super) fn open_reply_notice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .active_reply_notice()
            .is_none_or(|notice| notice.closing.is_some())
        {
            return;
        }
        self.dismiss_reply_notice(cx);
        if !self.selection_pending() {
            self.selection_assistant = None;
        }
        if !self.assistant_open {
            self.toggle_assistant(window, cx);
        }
        if self.assistant.editing {
            self.leave_assistant_settings(window, cx);
        }
        self.assistant.history_scroll.scroll_to_bottom();
        cx.notify();
    }

    fn dismiss_reply_notice(&mut self, cx: &mut Context<Self>) {
        let Some(notice) = &mut self.assistant.notice else {
            return;
        };
        if notice.closing.is_some() {
            return;
        }
        if !notice.animate {
            self.assistant.notice = None;
            cx.notify();
            return;
        }
        let now = Instant::now();
        notice.closing = Some((now, notice.progress(now)));
        let token = notice.token.clone();
        cx.spawn(async move |entity, cx| {
            gpui::Timer::after(NOTICE_SLIDE).await;
            let _ = entity.update(cx, |view, cx| {
                if view
                    .assistant
                    .notice
                    .as_ref()
                    .is_some_and(|notice| Rc::ptr_eq(&notice.token, &token))
                {
                    view.assistant.notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn reply_notice(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        if !self.shows_reply_notice() {
            return None;
        }
        let notice = self.assistant.notice.as_mut()?;
        let now = Instant::now();
        if notice.presented.is_none() {
            notice.presented = Some(now);
            let token = notice.token.clone();
            #[cfg(windows)]
            cx.background_executor()
                .spawn(async { play_reply_sound() })
                .detach();
            cx.spawn(async move |entity, cx| {
                gpui::Timer::after(NOTICE_LIFETIME).await;
                let _ = entity.update(cx, |view, cx| {
                    if view
                        .assistant
                        .notice
                        .as_ref()
                        .is_some_and(|notice| Rc::ptr_eq(&notice.token, &token))
                    {
                        view.dismiss_reply_notice(cx);
                    }
                });
            })
            .detach();
        }
        let progress = notice.progress(now);
        if notice.animate && progress < 1. && (notice.closing.is_none() || progress > 0.) {
            window.request_animation_frame();
        }
        let offset = (1. - progress) * (NOTICE_WIDTH + NOTICE_INSET);
        #[cfg(windows)]
        let browser = cx.entity();
        Some(
            div()
                .absolute()
                .top(px(NOTICE_INSET))
                .right(px(NOTICE_INSET - offset))
                .w(px(NOTICE_WIDTH))
                .rounded(px(NOTICE_RADIUS))
                .border_1()
                .border_color(crate::chrome::border())
                .bg(crate::chrome::panel_bg())
                .shadow_md()
                .overflow_hidden()
                .occlude()
                .map(|card| {
                    #[cfg(windows)]
                    let card = card.child(
                        gpui::canvas(
                            move |bounds, window, cx| {
                                browser.update(cx, |view, _| {
                                    if let Some(web) = view.web_mut() {
                                        web.notification_overlay(
                                            bounds,
                                            window.scale_factor(),
                                            px(NOTICE_RADIUS),
                                        );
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
                    card
                })
                .child(
                    div()
                        .id("assistant-reply-notice")
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .px_3()
                        .py_2()
                        .rounded(px(NOTICE_RADIUS))
                        .cursor_pointer()
                        .hover(|body| body.bg(rgb(0x2b2e2e)))
                        .child(
                            div()
                                .pr(px(30.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(13.))
                                .child(tr("Ассистент")),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(crate::chrome::muted())
                                .line_clamp(2)
                                .child(notice.preview.clone()),
                        )
                        .on_click(
                            cx.listener(|view, _, window, cx| view.open_reply_notice(window, cx)),
                        ),
                )
                .child(
                    header_icon("assistant-notice-dismiss", "close", tr("Закрыть"))
                        .absolute()
                        .top(px(4.))
                        .right(px(4.))
                        .size(px(24.))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.dismiss_reply_notice(cx);
                        })),
                ),
        )
    }

    pub(super) fn ask_about_page(
        &mut self,
        question: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.assistant_open || self.assistant.pending || self.assistant.editing {
            return;
        }
        let Some(cancellation) = self.assistant_mode.cancellation() else {
            return;
        };
        let question = question.trim();
        if question.is_empty() {
            return;
        }
        self.sync_assistant_page(cx);
        let Some(scope) = self.assistant.scope.clone() else {
            self.assistant.error =
                Some(tr("Откройте веб-страницу, о которой хотите спросить.").into());
            cx.notify();
            return;
        };
        if self.page_crashed() {
            self.assistant.error =
                Some(tr("Дождитесь загрузки страницы или обновите вкладку.").into());
            cx.notify();
            return;
        }
        if question.chars().take(2001).count() > 2000 {
            self.assistant.error = Some(tr("Сократите вопрос до 2000 символов.").into());
            cx.notify();
            return;
        }

        let question = question.to_owned();
        let settings = self.assistant.request_settings();
        let history: Vec<_> = self
            .assistant
            .turns
            .iter()
            .map(|turn| (turn.question.clone(), turn.answer.clone()))
            .collect();
        let generation = self.assistant.generation;
        let title = self.tabs[self.active].title();
        // The model needs the source site, not URL credentials, paths, query
        // strings, fragments, or an entire demo data URL.
        let site = if scope.url.scheme() == "data" {
            tr("Встроенная демо-страница").into()
        } else {
            scope.url.origin().ascii_serialization()
        };

        // Read the live DOM on each Send. During navigation a controller can
        // report the destination URL before JavaScript targets that document.
        let expected_url = json!(scope.url.as_str());
        let excerpt_script =
            format!("(() => location.href === {expected_url} ? {PAGE_EXCERPT} : '')()");
        let (send, receive) = async_channel::bounded(1);
        #[cfg(windows)]
        if let Some(web) = self.web() {
            let tx = send.clone();
            let _ = web
                .view
                .evaluate_script_with_callback(&excerpt_script, move |s| {
                    let _ = tx.try_send(
                        serde_json::from_str::<String>(&s)
                            .ok()
                            .filter(|text| !text.trim().is_empty())
                            .ok_or_else(|| {
                                tr("Не удалось получить видимый текст этой страницы.").to_owned()
                            }),
                    );
                });
        }
        if !self.embedded() {
            self.page
                .evaluate_javascript(excerpt_script, move |result| {
                    let _ = send.try_send(match result {
                        Ok(JSValue::String(text)) if !text.trim().is_empty() => Ok(text),
                        _ => Err(tr("Не удалось получить видимый текст этой страницы.").to_owned()),
                    });
                });
        }
        self.wakes.wake();
        self.assistant.pending = true;
        self.assistant.history_scroll.scroll_to_bottom();
        self.assistant.error = None;
        cx.notify();

        let weak = cx.entity().downgrade();
        let executor = cx.background_executor().clone();
        window
            .spawn(cx, async move |cx| {
                let extracted = futures_lite::future::race(
                    async {
                        receive
                            .recv()
                            .await
                            .unwrap_or_else(|_| Err(tr("Не удалось прочитать страницу.").into()))
                    },
                    async {
                        executor.timer(Duration::from_secs(8)).await;
                        Err(tr("Страница не ответила на запрос текста.").into())
                    },
                )
                .await;

                let current = cx
                    .update(|_, cx| {
                        weak.update(cx, |view, _| {
                            view.assistant.generation == generation
                                && view.assistant_mode.enabled()
                                && view.page_scope().as_ref() == Some(&scope)
                        })
                    })
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or(false);

                let reply = if !current {
                    Err(tr("Страница сменилась.").into())
                } else if let Ok(text) = extracted {
                    let q = question.clone();
                    let (tx, rx) = async_channel::bounded(1);
                    match std::thread::Builder::new()
                        .name("local-assistant".into())
                        .spawn(move || {
                            let result = ask_cancellable(
                                &settings,
                                &title,
                                &site,
                                &text,
                                &history,
                                &q,
                                Some(cancellation),
                            );
                            let _ = tx.try_send(result);
                        }) {
                        Ok(_) => rx.recv().await.unwrap_or_else(|_| {
                            Err(tr("Локальный ассистент не завершил запрос.").into())
                        }),
                        Err(_) => Err(tr("Не удалось отправить запрос ассистенту.").into()),
                    }
                } else {
                    extracted
                };

                let _ = cx.update(|_, cx| {
                    weak.update(cx, |view, cx| {
                        if view.assistant.generation == generation {
                            view.assistant.pending = false;
                        }
                        if view.assistant.generation == generation
                            && view.assistant_mode.enabled()
                            && view.page_scope().as_ref() == Some(&scope)
                        {
                            match reply {
                                Ok(answer) => {
                                    if view.assistant.composer.read(cx).text().trim() == question {
                                        view.assistant
                                            .composer
                                            .update(cx, |field, cx| field.clear(cx));
                                    }
                                    let markdown = parse_markdown(&answer).into();
                                    view.record_assistant_reply(question, answer, markdown, cx);
                                }
                                Err(error) => view.assistant.error = Some(error),
                            }
                        }
                        cx.notify();
                    })
                });
            })
            .detach();
    }

    fn open_assistant_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        self.focus_browser_controls();
        let state = &mut self.assistant;
        state.editing = true;
        state.draft_source = state.settings.source;
        state.error = None;
        state.endpoint.update(cx, |field, cx| {
            field.replace_field(&state.settings.base_url, cx)
        });
        state.model.update(cx, |field, cx| {
            field.replace_field(&state.settings.model, cx)
        });
        state.key.update(cx, |field, cx| {
            field.replace_field(&state.settings.api_key, cx)
        });
        if state.draft_source == ModelSource::External {
            state
                .endpoint
                .update(cx, |field, cx| field.focus(window, cx));
        }
        cx.notify();
    }

    fn leave_assistant_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(windows)]
        self.focus_browser_controls();
        self.assistant.editing = false;
        self.assistant.error = None;
        self.assistant.key.update(cx, |field, cx| field.clear(cx));
        self.assistant
            .composer
            .update(cx, |field, cx| field.focus(window, cx));
        cx.notify();
    }

    fn apply_assistant_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = &mut self.assistant;
        let requested = AssistantSettings {
            base_url: state.endpoint.read(cx).text().trim().into(),
            model: state.model.read(cx).text().trim().into(),
            api_key: state.key.read(cx).text().trim().into(),
            source: state.draft_source,
            #[cfg(windows)]
            local: None,
        };
        match validate_settings(&requested).and_then(|_| persist_settings(&requested)) {
            Ok(()) => {
                self.assistant_mode.cancel_requests();
                state.settings = requested;
                state.reset_conversation();
                self.leave_assistant_settings(window, cx);
            }
            Err(error) => state.error = Some(error),
        }
        cx.notify();
    }

    pub(super) fn assistant_pending(&self) -> bool {
        self.assistant.pending || self.selection_pending()
    }

    pub(super) fn animated_assistant(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let target = if self.assistant_open { 1.0 } else { 0.0 };
        let state = &mut self.assistant;
        state.progress = if let Some((start, from)) = state.motion {
            let t = (start.elapsed().as_secs_f32() / 0.205).min(1.);
            if t < 1. {
                window.request_animation_frame();
            } else {
                state.motion = None;
            }
            from + (target - from) * sidebar_ease(t)
        } else {
            target
        };
        (self.assistant_open || state.motion.is_some()).then(|| self.assistant_panel(cx))
    }

    fn assistant_panel(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.assistant;
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(32.))
            .gap(px(6.))
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(crate::chrome::ink())
                    .text_size(px(15.))
                    .child(tr("Ассистент")),
            )
            .child(
                header_icon(
                    "assistant-settings",
                    "settings",
                    if state.editing {
                        tr("Вернуться в чат")
                    } else {
                        tr("Настройки")
                    },
                )
                .on_click(cx.listener(|view, _, window, cx| {
                    if view.assistant.editing {
                        view.leave_assistant_settings(window, cx);
                    } else {
                        view.open_assistant_settings(window, cx);
                    }
                })),
            )
            .child(
                header_icon("assistant-close", "close", tr("Закрыть"))
                    .on_click(cx.listener(|view, _, window, cx| view.toggle_assistant(window, cx))),
            );

        let error = state.error.as_ref().map(|error| {
            div()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(rgb(0x3e2926))
                .text_color(rgb(0xffc9bc))
                .child(error.clone())
        });

        let content = if state.editing {
            div()
                .id("assistant-settings-content")
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .gap_3()
                .map(|form| {
                    #[cfg(windows)]
                    let form = form.child(
                        div().flex().flex_wrap().gap_2().children(
                            [
                                ("assistant-mode-cpu", "Gemma 4 E2B · CPU", "cpu"),
                                ("assistant-mode-gpu", "Gemma 4 E2B · GPU", "gpu"),
                                (
                                    "assistant-mode-external",
                                    tr("OpenAI-совместимый провайдер"),
                                    "external",
                                ),
                            ]
                            .map(|(id, label, value)| {
                                let source = ModelSource::from_preference(value);
                                button(id, label, state.draft_source == source).on_click(
                                    cx.listener(move |view, _, _, cx| {
                                        view.assistant.draft_source = source;
                                        view.assistant.error = None;
                                        cx.notify();
                                    }),
                                )
                            }),
                        ),
                    );
                    form
                })
                .when(state.draft_source == ModelSource::External, |form| {
                    form.child(setting(tr("Адрес сервера"), state.endpoint.clone()))
                        .child(setting(tr("Модель"), state.model.clone()))
                        .child(setting(tr("API-ключ"), state.key.clone()))
                        .child(
                            div()
                                .text_color(crate::chrome::muted())
                                .child(tr("Ключ хранится до закрытия браузера.")),
                        )
                })
                .when(state.draft_source != ModelSource::External, |form| {
                    form.child(
                        div()
                            .text_color(crate::chrome::muted())
                            .child(tr("Модель (2,48 ГБ) скачивается при первом запросе.")),
                    )
                })
                .children(error)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(button("assistant-save", tr("Сохранить"), true).on_click(
                            cx.listener(|view, _, window, cx| {
                                view.apply_assistant_settings(window, cx)
                            }),
                        ))
                        .child(button("assistant-cancel", tr("Отмена"), false).on_click(
                            cx.listener(|view, _, window, cx| {
                                view.leave_assistant_settings(window, cx)
                            }),
                        ))
                        .when(!state.turns.is_empty(), |row| {
                            row.child(
                                button("assistant-reset", tr("Очистить чат"), false).on_click(
                                    cx.listener(|view, _, _, cx| {
                                        view.assistant.reset_conversation();
                                        cx.notify();
                                    }),
                                ),
                            )
                        }),
                )
                .into_any_element()
        } else {
            let send_enabled = !state.pending && state.scope.is_some();
            let send = button("assistant-send", tr("Спросить"), send_enabled)
                .h(px(COMPOSER_HEIGHT))
                .px(px(PANEL_PAD))
                .when(send_enabled, |button| {
                    button.on_click(cx.listener(|view, _, window, cx| {
                        let question = view.assistant.composer.read(cx).text().to_owned();
                        view.ask_about_page(&question, window, cx);
                    }))
                })
                .when(!send_enabled, |button| {
                    button
                        .cursor(gpui::CursorStyle::OperationNotAllowed)
                        .text_color(crate::chrome::muted())
                });

            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .gap(px(10.))
                .child(
                    div()
                        .id("assistant-turns")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&state.history_scroll)
                        .flex()
                        .flex_col()
                        .gap_3()
                        .when(state.turns.is_empty() && !state.pending, |el| {
                            el.child(
                                div()
                                    .pt_1()
                                    .text_color(crate::chrome::muted())
                                    .child(tr("Спросите о содержании страницы.")),
                            )
                        })
                        .children(state.turns.iter().map(|turn| {
                            div()
                                .flex()
                                .flex_col()
                                .gap_2()
                                .pb_3()
                                .child(
                                    div()
                                        .p_2()
                                        .rounded_md()
                                        .bg(rgb(0x2c3030))
                                        .child(turn.question.clone()),
                                )
                                .child(render_reply(&turn.markdown))
                        }))
                        .when(state.pending, |el| {
                            el.child(
                                div()
                                    .p_2()
                                    .text_color(crate::chrome::accent())
                                    .child(state.request_status())
                                    .child(
                                        button("assistant-stop-request", tr("Отмена"), false)
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                view.assistant_mode.cancel_requests();
                                                cx.notify();
                                            })),
                                    ),
                            )
                        })
                        .children(error),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(8.))
                        .child(state.composer.clone())
                        .child(send),
                )
                .into_any_element()
        };

        // Reserve the sidebar width once. Animating its contents does not
        // resize Servo on every frame.
        let inner = div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .flex_col()
            .min_h_0()
            .gap(px(10.))
            .p(px(PANEL_PAD))
            .text_color(rgb(0xe0e4e4))
            .text_size(px(13.))
            .border_l_1()
            .border_color(crate::chrome::border())
            .child(header)
            .child(content)
            .map(|panel| {
                #[cfg(windows)]
                let panel = panel.capture_any_mouse_down(
                    cx.listener(|view, _, _, _| view.focus_browser_controls()),
                );
                panel
            });
        div()
            .relative()
            .flex_none()
            .min_h_0()
            .h_full()
            .w(px(330.))
            .max_w(gpui::relative(0.48))
            .rounded_br(crate::chrome::WORKSPACE_INNER_RADIUS)
            .overflow_hidden()
            .bg(crate::chrome::panel_bg())
            .child(
                inner
                    .left(px(32. * (1. - state.progress)))
                    .opacity(state.progress),
            )
            .when(!self.assistant_open, |panel| {
                // Resize the page once behind the graphite panel. Keep it
                // covered during the initial reflow, then reveal it gradually.
                panel
                    .absolute()
                    .right_0()
                    .top_0()
                    .opacity((state.progress * 4.).min(1.))
                    .child(div().absolute().top_0().left_0().size_full().occlude())
            })
    }
}

#[cfg(windows)]
fn play_reply_sound() {
    static SOUND: &[u8] = include_bytes!("../assets/assistant-reply.wav");
    const SND_ASYNC: u32 = 0x0001;
    const SND_NODEFAULT: u32 = 0x0002;
    const SND_MEMORY: u32 = 0x0004;
    #[link(name = "winmm")]
    unsafe extern "system" {
        fn PlaySoundA(sound: *const u8, module: *mut std::ffi::c_void, flags: u32) -> i32;
    }
    // PlaySound reads the embedded PCM asynchronously from static storage.
    let played = unsafe {
        PlaySoundA(
            SOUND.as_ptr(),
            std::ptr::null_mut(),
            SND_ASYNC | SND_NODEFAULT | SND_MEMORY,
        ) != 0
    };
    #[cfg(any(debug_assertions, feature = "diagnostic"))]
    if std::env::var_os("LUMO_CHECK_ASSISTANT_CYCLE").is_some() {
        eprintln!("assistant_notice_audio started={played}");
    }
    if !played {
        log::debug!("Assistant notification sound could not be played");
    }
}

fn reply_preview(blocks: &[Block]) -> String {
    const LIMIT: usize = 96;
    let text = blocks
        .iter()
        .flat_map(|block| block.text.split_whitespace())
        .collect::<Vec<_>>()
        .join(" ");
    let Some((end, _)) = text.grapheme_indices(true).nth(LIMIT) else {
        return text;
    };
    format!("{}…", text[..end].trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notice_preview_uses_plain_text_and_preserves_graphemes() {
        let short = parse_markdown("**Первый** абзац.\n\n[Второй](https://example.test/).");
        assert_eq!(reply_preview(&short), "Первый абзац. Второй.");
        let grapheme = "👩‍💻";
        let long = parse_markdown(&grapheme.repeat(120));
        assert_eq!(reply_preview(&long), format!("{}…", grapheme.repeat(96)));
    }

    #[test]
    fn notice_slides_in_and_retreats_from_its_current_position() {
        let start = Instant::now();
        let progress = |now, closing| notice_progress(now, Some(start), closing);
        let mid = start + NOTICE_SLIDE / 2;
        assert_eq!(progress(start, None), 0.);
        assert_eq!(progress(start + NOTICE_SLIDE, None), 1.);
        let from = progress(mid, None);
        assert!(from > 0. && from < 1.);
        let closing = Some((mid, from));
        assert_eq!(progress(mid, closing), from);
        assert_eq!(progress(mid + NOTICE_SLIDE, closing), 0.);
    }
}

fn sidebar_ease(t: f32) -> f32 {
    1. - (1. - t).powi(3)
}

#[cfg(windows)]
fn sidebar_motion_enabled() -> bool {
    use std::ffi::c_void;
    #[link(name = "user32")]
    unsafe extern "system" {
        fn SystemParametersInfoW(action: u32, parameter: u32, out: *mut c_void, flags: u32) -> i32;
    }
    const SPI_GETCLIENTAREAANIMATION: u32 = 0x1042;
    let mut value: i32 = 1;
    // This action writes a Win32 BOOL to the provided pointer.
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut value as *mut i32).cast(),
            0,
        );
    }
    value != 0
}

#[cfg(not(windows))]
fn sidebar_motion_enabled() -> bool {
    true
}

struct HeaderHint(String);
impl Render for HeaderHint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded_md()
            .bg(rgb(0x272929))
            .border_1()
            .border_color(crate::chrome::border())
            .font_family("Arimo")
            .text_size(px(11.))
            .text_color(crate::chrome::ink())
            .child(self.0.clone())
    }
}

fn header_icon(id: &'static str, icon: &'static str, hint: &'static str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .size(px(28.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded_md()
        .bg(rgb(0x2b2e2e))
        .cursor_pointer()
        .hover(|el| el.bg(rgb(0x383c3c)))
        .child(crate::icons::icon(icon, px(16.), crate::chrome::ink()))
        .tooltip(move |_, cx| cx.new(|_| HeaderHint(hint.to_owned())).into())
}

fn setting(label: &'static str, field: Entity<AddressBar>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_color(rgb(0xbec4c4)).child(label))
        .child(div().flex().min_w_0().child(field))
}

pub(super) fn button(id: &'static str, label: &'static str, primary: bool) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .h(px(27.))
        .px_2()
        .rounded_md()
        .cursor_pointer()
        .bg(rgb(if primary { 0x7cdbdd } else { 0x2b2e2e }))
        .text_color(rgb(if primary { 0x142222 } else { 0xe2e6e6 }))
        .text_size(px(11.))
        .hover(move |style| style.bg(rgb(if primary { 0x9fe6e8 } else { 0x383c3c })))
        .child(label)
}

/// All assistant output is native text/shapes, never executable page content.
pub(super) fn render_reply(blocks: &[Block]) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(7.))
        .px_2()
        .py_1()
        .min_w_0()
        .w_full()
        .children(blocks.iter().map(|block| {
            if matches!(block.kind, BlockKind::Rule) {
                return div().h(px(1.)).w_full().bg(crate::chrome::border());
            }
            let text = StyledText::new(block.text.clone()).with_highlights(block.spans.iter().map(
                |(range, style)| {
                    let mut highlight = HighlightStyle::default();
                    if style.bold {
                        highlight.font_weight = Some(FontWeight::BOLD);
                    }
                    if style.italic {
                        highlight.font_style = Some(FontStyle::Italic);
                    }
                    if style.code {
                        highlight.color = Some(rgb(0xa6e1e2).into());
                        highlight.background_color = Some(rgb(0x2e3737).into());
                    }
                    if style.strike {
                        highlight.strikethrough = Some(StrikethroughStyle {
                            thickness: px(1.),
                            color: None,
                        });
                    }
                    (range.clone(), highlight)
                },
            ));
            let content = div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .text_color(crate::chrome::ink())
                .child(text);
            match &block.kind {
                BlockKind::Heading(level) => {
                    let n = *level as u8;
                    content
                        .text_size(px(if n <= 2 { 16. } else { 14. }))
                        .font_weight(FontWeight::SEMIBOLD)
                }
                BlockKind::Item { depth, marker } => div()
                    .flex()
                    .items_start()
                    .gap(px(5.))
                    .min_w_0()
                    .pl(px((depth.saturating_sub(1).min(6) * 12) as f32))
                    .child(
                        div()
                            .min_w(px(14.))
                            .flex_none()
                            .text_color(crate::chrome::muted())
                            .child(marker.clone().unwrap_or_default()),
                    )
                    .child(content),
                BlockKind::Quote => content
                    .pl_2()
                    .border_l_1()
                    .border_color(crate::chrome::border()),
                BlockKind::Code => content
                    .p_2()
                    .rounded_md()
                    .bg(rgb(0x262929))
                    .font_family("Consolas")
                    .text_size(px(12.)),
                _ => content,
            }
        }))
}
