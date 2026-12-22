use gpui::{Context, Div, IntoElement, Window, div, prelude::*, px, rgb};
use servo::EventLoopWaker;

use crate::{
    Preview, assistant, assistant_mode, chrome, diagnostics,
    language::{self, LANGUAGES, translate as tr},
};

#[derive(Default)]
pub struct SettingsMenu {
    pub open: bool,
    languages: bool,
    error: Option<&'static str>,
}

fn menu_row(id: &'static str, name: &str) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .h(px(33.))
        .px_2()
        .rounded_md()
        .cursor_pointer()
        .hover(|r| r.bg(rgb(0x343838)))
        .child(name.to_owned())
}

fn row(id: &'static str, name: &str, detail: &str) -> gpui::Stateful<Div> {
    menu_row(id, name).child(div().text_color(chrome::muted()).child(detail.to_owned()))
}

fn switch(enabled: bool) -> impl IntoElement {
    div()
        .flex()
        .gap(px(7.))
        .items_center()
        .text_color(chrome::muted())
        .child(if enabled {
            tr("Вкл.")
        } else {
            tr("Выкл.")
        })
        .child(
            div()
                .flex()
                .items_center()
                .w(px(30.))
                .h(px(17.))
                .px(px(2.))
                .rounded(px(9.))
                .bg(rgb(if enabled { 0x48685c } else { 0x3a3e3e }))
                .when(enabled, |track| track.justify_end())
                .child(div().size(px(13.)).rounded(px(7.)).bg(chrome::ink())),
        )
}

impl Preview {
    pub(super) fn toggle_assistant_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let enabled = !self.assistant_mode.enabled();
        let saved =
            assistant::mode_path().is_some_and(|path| assistant_mode::save(&path, enabled).is_ok());
        // Disabling works for this session even if persistence fails.
        if saved || !enabled {
            self.set_assistant_enabled(enabled, window, cx);
        }
        self.menu.error = (!saved).then_some("Не удалось сохранить режим ассистента.");
        cx.notify();
    }

    pub fn menu_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("browser-menu")
            .flex_none()
            .size(px(29.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .text_color(chrome::ink())
            .hover(|b| b.bg(rgb(0x343838)))
            .child("•••")
            .on_click(cx.listener(|this, _, _, cx| {
                this.menu = SettingsMenu {
                    open: !this.menu.open,
                    ..Default::default()
                };
                cx.notify();
            }))
    }

    pub fn settings_overlay(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let index = language::current();
        let size = match diagnostics::log_bytes() {
            Ok(n) if n < 1024 => format!("{n} {}", tr("Б")),
            Ok(n) => language::decimal(format!("{:.1} {}", n as f64 / 1024., tr("КБ"))),
            Err(_) => "—".to_string(),
        };
        #[cfg(windows)]
        let browser = cx.entity();
        let mut menu = div()
            .id("browser-settings")
            .absolute()
            .right(px(10.))
            .top(px(79.))
            .w(px(268.))
            .max_h((window.viewport_size().height - px(87.)).max(px(35.)))
            .overflow_y_scroll()
            .occlude()
            .p_1()
            .rounded(px(10.))
            .border_1()
            .border_color(chrome::border())
            .shadow_lg()
            .bg(chrome::panel_bg())
            .text_size(px(13.))
            .text_color(chrome::ink())
            .child(
                row("language", tr("Язык"), LANGUAGES[index].1).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.menu.languages = !this.menu.languages;
                        cx.notify();
                    },
                )),
            );
        #[cfg(windows)]
        {
            menu = menu.child(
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
        }
        if self.menu.languages {
            for (i, (code, name)) in LANGUAGES.into_iter().enumerate() {
                menu = menu.child(row(code, name, if index == i { "✓" } else { "" }).on_click(
                    cx.listener(move |this, _, _, cx| {
                        if language::set(i).is_err() {
                            this.menu.error = Some("Ошибка сохранения");
                        } else {
                            for tab in &this.tabs {
                                crate::navigation::localize_home(&tab.page);
                            }
                            this.wakes.wake();
                            this.menu = SettingsMenu::default();
                            cx.refresh_windows();
                        }
                        cx.notify();
                    }),
                ));
            }
        }
        #[cfg(windows)]
        if self.embedded() {
            menu = menu.child(menu_row("open-in-servo", tr("Открыть в Servo")).on_click(
                cx.listener(|this, _, window, cx| {
                    this.menu = SettingsMenu::default();
                    this.open_in_servo(window, cx);
                }),
            ));
        } else if self.can_open_in_webview2() {
            menu = menu.child(
                menu_row("open-in-webview2", tr("Открыть в WebView2")).on_click(cx.listener(
                    |this, _, window, cx| {
                        if this.open_in_webview2(window, cx) {
                            this.menu = SettingsMenu::default();
                        } else {
                            this.menu.error = Some("Не удалось открыть страницу в WebView2.");
                        }
                        cx.notify();
                    },
                )),
            );
        }
        menu.child(div().h(px(1.)).bg(chrome::border()).my_1())
            .child(
                menu_row("assistant-mode", tr("ИИ-ассистент"))
                    .child(switch(self.assistant_mode.enabled()))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_assistant_mode(window, cx);
                    })),
            )
            .child(
                row("clear-logs", tr("Очистить логи"), &size).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.menu.error = diagnostics::clear_logs().err().map(|_| "Ошибка очистки");
                        cx.notify();
                    },
                )),
            )
            .when_some(self.menu.error, |menu, msg| {
                menu.child(div().p_2().text_color(rgb(0xffc9bc)).child(tr(msg)))
            })
    }
}
