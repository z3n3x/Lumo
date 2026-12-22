/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Windows browser shell used when initializing Servo fails.

use std::{sync::Arc, time::Instant};

use gpui::{
    App, Bounds, Context, Entity, FocusHandle, KeyDownEvent, Pixels, RenderImage, Task,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowControlArea,
    WindowOptions, div, point, prelude::*, px, size,
};
use url::Url;

use crate::{
    BrowserWake,
    address::resolve_address_bar,
    chrome::{self, icon_button},
    compat::{self, Action, Embedded},
    diagnostics,
    language::translate as tr,
    navigation::AddressBar,
    tab_hover::{TabHover, TabHoverData, image_bytes},
};

pub fn open(url: Url, more: Vec<Url>, check: bool, started: Instant, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(1180.), px(760.)), cx);
    let result = cx.open_window(
        WindowOptions {
            show: !check,
            focus: !check,
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Lumo (WebView2)".into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            window_background: WindowBackgroundAppearance::Blurred,
            window_min_size: Some(size(px(520.), px(360.))),
            ..Default::default()
        },
        move |window, cx| cx.new(|cx| Recovery::new(url, more, window, cx)),
    );
    match result {
        Ok(host) if host.read(cx).is_ok_and(|app| !app.tabs.is_empty()) => {
            diagnostics::record(
                "window_ready",
                format_args!(
                    "main=true engine=webview2 fallback=true startup_ms={}",
                    started.elapsed().as_millis()
                ),
            );
            #[cfg(any(debug_assertions, feature = "diagnostic"))]
            if check {
                crate::load_check::observe_recovery(host, cx);
                return;
            }
            cx.activate(true);
        }
        _ => {
            diagnostics::startup_failed(tr("Не удалось запустить Servo или WebView2."));
            cx.quit();
        }
    }
}

pub struct Recovery {
    tabs: Vec<RecoveryTab>,
    active: usize,
    address: Entity<AddressBar>,
    focus: FocusHandle,
    wakes: BrowserWake,
    _pump: Task<()>,
}

const TAB_STRIP_HEIGHT: Pixels = px(36.);
const TOOLBAR_HEIGHT: Pixels = px(40.);

struct RecoveryTab {
    web: Embedded,
    thumbnail: Option<Arc<RenderImage>>,
}

impl From<Embedded> for RecoveryTab {
    fn from(web: Embedded) -> Self {
        Self {
            web,
            thumbnail: None,
        }
    }
}

impl Recovery {
    #[cfg(any(debug_assertions, feature = "diagnostic"))]
    pub(crate) fn webviews(&self) -> impl Iterator<Item = &Embedded> {
        self.tabs.iter().map(|tab| &tab.web)
    }

    fn new(url: Url, more: Vec<Url>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (send, recv) = async_channel::bounded(1);
        let wakes = BrowserWake(send);
        let mut tabs = Vec::new();
        if let Some(web) = Embedded::recovery(
            window,
            Some(&url).filter(|url| compat::allowed(url)),
            &wakes,
        ) {
            tabs.push(web.into());
            tabs.extend(more.iter().filter_map(|url| {
                Embedded::recovery(window, Some(url), &wakes).map(RecoveryTab::from)
            }));
        }

        let weak = cx.entity().downgrade();
        let address = cx.new(|cx| {
            AddressBar::new(
                &url,
                cx.focus_handle(),
                move |input, window, cx| {
                    let _ = weak.update(cx, |app, cx| app.navigate(input, window, cx));
                },
                window,
                cx,
            )
        });
        let weak = cx.entity().downgrade();
        let pump = window.spawn(cx, async move |cx| {
            while recv.recv().await.is_ok() {
                if !matches!(
                    cx.update(|window, cx| weak.update(cx, |app, cx| app.sync(window, cx))),
                    Ok(Ok(()))
                ) {
                    break;
                }
            }
        });
        let mut app = Self {
            tabs,
            active: 0,
            address,
            focus: cx.focus_handle(),
            wakes,
            _pump: pump,
        };
        if !app.tabs.is_empty() {
            app.select_tab(0, window, cx);
        }
        app
    }

    fn navigate(&mut self, input: &str, window: &mut Window, cx: &mut Context<Self>) {
        let result = resolve_address_bar(input).and_then(|url| {
            self.tabs[self.active]
                .web
                .navigate(url.clone())
                .then_some(url)
                .ok_or("Не удалось открыть страницу в WebView2.")
        });
        match result {
            Ok(url) => {
                self.address.update(cx, |bar, cx| bar.set_url(&url, cx));
                window.focus(&self.focus);
            }
            Err(message) => self
                .address
                .update(cx, |bar, cx| bar.show_error(tr(message), cx)),
        }
        cx.notify();
    }

    fn focus_address(&self, window: &mut Window, cx: &mut Context<Self>) {
        let _ = self.tabs[self.active].web.view.focus_parent();
        self.address.update(cx, |bar, cx| bar.focus(window, cx));
    }

    fn select_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        if index != self.active {
            self.tabs[self.active].web.hide();
            self.active = index;
        }
        let url = &self.tabs[index].web.url;
        let blank = !compat::allowed(url);
        self.address.update(cx, |bar, cx| {
            if blank {
                bar.clear(cx);
            } else {
                bar.set_url(url, cx);
            }
        });
        if blank {
            self.focus_address(window, cx);
        } else {
            window.focus(&self.focus);
        }
        window.set_window_title("Lumo (WebView2)");
        cx.notify();
    }

    fn new_tab(&mut self, url: Option<&Url>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(web) = Embedded::recovery(window, url, &self.wakes) {
            self.tabs.push(web.into());
            self.select_tab(self.tabs.len() - 1, window, cx);
        } else {
            self.address.update(cx, |bar, cx| {
                bar.show_error(tr("Не удалось открыть страницу в WebView2."), cx)
            });
        }
    }

    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        if self.tabs.len() == 1 {
            window.remove_window();
            return;
        }
        self.tabs.remove(index);
        if index == self.active {
            self.active = index.min(self.tabs.len() - 1);
            self.select_tab(self.active, window, cx);
        } else {
            if index < self.active {
                self.active -= 1;
            }
            cx.notify();
        }
    }

    fn key(&mut self, key: u32, shift: bool, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.tabs.len();
        match key {
            9 => self.select_tab(
                (self.active + if shift { n - 1 } else { 1 }) % n,
                window,
                cx,
            ),
            76 => self.focus_address(window, cx),
            84 => self.new_tab(None, window, cx),
            87 => self.close_tab(self.active, window, cx),
            49..=56 => self.select_tab(((key - 49) as usize).min(n - 1), window, cx),
            57 => self.select_tab(n - 1, window, cx),
            _ => {}
        }
    }

    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut actions = Vec::new();
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            let web = &mut tab.web;
            let Some(changed) = web.sync_location() else {
                continue;
            };
            if changed && index == self.active {
                self.address
                    .update(cx, |bar, cx| bar.update_url(&web.url, window, cx));
            }
            if changed && let Some(previous) = tab.thumbnail.take() {
                let _ = window.drop_image(previous);
            }
            if let Some(picture) = web.take_thumbnail()
                && let Some(previous) = tab.thumbnail.replace(chrome::render_image(picture, 360))
            {
                let _ = window.drop_image(previous);
            }
            if web.thumbnail_requested() && index == self.active {
                web.snapshot(&self.wakes);
            }
            let queued = web.take_actions();
            if index == self.active {
                actions = queued;
            }
            cx.notify();
        }
        for action in actions {
            match action {
                Action::Tab(url) => self.new_tab(Some(&url), window, cx),
                Action::Key(key, shift) => self.key(key, shift, window, cx),
                Action::Selection(..) => {}
            }
        }
    }

    fn place_tab_hover(&mut self, bounds: Bounds<gpui::Pixels>, window: &mut Window) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.web.overlay(bounds, window.scale_factor());
        }
    }
}

impl Render for Recovery {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let top = TAB_STRIP_HEIGHT + TOOLBAR_HEIGHT;
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.web.place(
                Bounds::new(
                    point(px(0.), top),
                    size(viewport.width, (viewport.height - top).max(px(0.))),
                ),
                window.scale_factor(),
                false,
                false,
                [false, false],
            );
        }
        let active = self.tabs.get(self.active).map(|tab| &tab.web);
        let back = active.is_some_and(|web| web.view.can_go_back().unwrap_or(false));
        let forward = active.is_some_and(|web| web.view.can_go_forward().unwrap_or(false));
        let tabs =
            self.tabs.iter().enumerate().map(|(index, tab)| {
                let title = tab.web.title();
                let browser = cx.entity().downgrade();
                div()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .bg(if index == self.active {
                        chrome::panel_bg()
                    } else {
                        chrome::frame_bg()
                    })
                    .child(
                        div()
                            .id(("recovery-tab", index))
                            .max_w(px(144.))
                            .truncate()
                            .px_2()
                            .cursor_pointer()
                            .hoverable_tooltip(move |_, cx| {
                                let data = browser
                                    .upgrade()
                                    .and_then(|entity| {
                                        entity.read(cx).tabs.get(index).map(|tab| TabHoverData {
                                            title: tab.web.title(),
                                            engine: "WebView2",
                                            thumbnail: tab.thumbnail.clone(),
                                            buffer_bytes: tab.thumbnail.as_deref().map(image_bytes),
                                            renderer_memory: tab.web.renderer_memory(),
                                        })
                                    })
                                    .unwrap_or_default();
                                cx.new(|cx| {
                                    TabHover::new(data, browser.clone(), Self::place_tab_hover, cx)
                                })
                                .into()
                            })
                            .child(if title.is_empty() {
                                tr("Новая вкладка").to_owned()
                            } else {
                                title
                            })
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.select_tab(index, window, cx)
                            })),
                    )
                    .child(
                        div()
                            .id(("recovery-close-tab", index))
                            .px_2()
                            .cursor_pointer()
                            .child("×")
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.close_tab(index, window, cx)
                            })),
                    )
            });
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(chrome::frame_bg())
            .text_color(chrome::ink())
            .text_size(px(13.))
            .on_key_down(cx.listener(|app, event: &KeyDownEvent, window, cx| {
                if !event.keystroke.modifiers.control || app.tabs.is_empty() {
                    return;
                }
                let key = match event.keystroke.key.as_str() {
                    "tab" => 9,
                    key if key.len() == 1 => u32::from(key.as_bytes()[0].to_ascii_uppercase()),
                    _ => return,
                };
                app.key(key, event.keystroke.modifiers.shift, window, cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .h(TAB_STRIP_HEIGHT)
                    .items_center()
                    .p_1()
                    .gap_1()
                    .child(
                        div()
                            .id("recovery-tabs")
                            .flex()
                            .min_w_0()
                            .overflow_x_scroll()
                            .children(tabs),
                    )
                    .child(
                        icon_button("recovery-new-tab", "plus", true).on_click(
                            cx.listener(|app, _, window, cx| app.new_tab(None, window, cx)),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .window_control_area(WindowControlArea::Drag),
                    )
                    .child(chrome::windows_caption_buttons()),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .h(TOOLBAR_HEIGHT)
                    .items_center()
                    .p_1()
                    .gap_1()
                    .bg(chrome::panel_bg())
                    .child(
                        icon_button("recovery-back", "back", back).on_click(cx.listener(
                            |app, _, _, _| {
                                let _ = app.tabs[app.active].web.view.go_back();
                            },
                        )),
                    )
                    .child(
                        icon_button("recovery-forward", "forward", forward).on_click(cx.listener(
                            |app, _, _, _| {
                                let _ = app.tabs[app.active].web.view.go_forward();
                            },
                        )),
                    )
                    .child(
                        icon_button("recovery-reload", "reload", active.is_some()).on_click(
                            cx.listener(|app, _, _, _| {
                                let _ = app.tabs[app.active].web.view.reload();
                            }),
                        ),
                    )
                    .child(div().flex_1().min_w_0().child(self.address.clone()))
                    .child(
                        div()
                            .px_2()
                            .text_color(chrome::muted())
                            .child(tr("Резервный режим WebView2")),
                    ),
            )
    }
}
