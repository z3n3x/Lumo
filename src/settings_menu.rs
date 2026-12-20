use gpui::{Context, Div, IntoElement, Window, div, prelude::*, px, rgb};
use servo::EventLoopWaker;

use crate::{
    Preview, chrome, diagnostics,
    language::{self, LANGUAGES, translate as tr},
};

#[derive(Default)]
pub struct SettingsMenu {
    pub open: bool,
    languages: bool,
    error: Option<&'static str>,
}

fn row(id: &'static str, name: &str, detail: &str) -> gpui::Stateful<Div> {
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
        .child(div().text_color(chrome::muted()).child(detail.to_owned()))
}

impl Preview {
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
        menu.child(div().h(px(1.)).bg(chrome::border()).my_1())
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
