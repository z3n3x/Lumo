/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Native browser controls: a horizontal tab strip, navigation toolbar and
//! Ctrl-Tab thumbnail switcher.

use crate::language::translate as tr;
use std::{sync::Arc, time::Duration};

use gpui::{
    Animation, AnimationExt, AnyElement, Context, Div, ImageSource, ObjectFit, Pixels, RenderImage,
    Rgba, Stateful, canvas, div, img, point, prelude::*, px, rgba,
};
use servo::{EventLoopWaker, WebView};

use crate::{Preview, icons::icon, tab_hover::TabHover};

/// The workspace has one border around the toolbar and viewport.
pub const FRAME: Pixels = px(4.);
pub const WORKSPACE_RADIUS: Pixels = px(8.);
// Inset by the 1 px workspace border.
pub const WORKSPACE_INNER_RADIUS: Pixels = px(7.);
const TAB_MIN_WIDTH: Pixels = px(120.);
const TAB_MAX_WIDTH: Pixels = px(200.);
const TAB_COMPACT_WIDTH: Pixels = px(50.);
const TAB_GAP: Pixels = px(2.);
const TAB_DRAG_MIN_WIDTH: Pixels = px(26.);

fn tab_strip_width(tab_count: usize, tab_width: Pixels) -> Pixels {
    tab_width * tab_count as f32 + TAB_GAP * tab_count.saturating_sub(1) as f32
}
/// Where macOS draws the traffic lights (inside the top row).
pub const TRAFFIC_LIGHTS: gpui::Point<Pixels> = point(px(16.), px(17.));

pub fn frame_bg() -> Rgba {
    rgba(0x191a1aff)
}
/// Surface color for chrome controls and the assistant panel.
pub fn panel_bg() -> Rgba {
    rgba(0x1f2121ff)
}
pub fn border() -> Rgba {
    rgba(0x3b3d3dff)
}
pub fn ink() -> Rgba {
    rgba(0xeaececff)
}
pub fn muted() -> Rgba {
    rgba(0xa6ababff)
}
fn hover_bg() -> Rgba {
    rgba(0x2c2e2eff)
}
fn pill_bg() -> Rgba {
    rgba(0x272929ff)
}
fn active_bg() -> Rgba {
    rgba(0x353838ff)
}
pub fn accent() -> Rgba {
    rgba(0x7cdbddff)
}

/// A browser tab: its page, any popups it opened (front last), and the
/// pictures the tab strip and switcher show for it.
pub struct Tab {
    #[cfg(windows)]
    pub web: Option<crate::compat::Embedded>,
    #[cfg(windows)]
    pub prefer_servo: bool,
    pub page: WebView,
    pub pending_initial_navigation: Option<url::Url>,
    pub openers: Vec<WebView>,
    pub thumbnail: Option<Arc<RenderImage>>,
    pub favicon: Option<Arc<RenderImage>>,
}

impl Tab {
    pub fn new(page: WebView) -> Self {
        Self {
            page,
            pending_initial_navigation: None,
            #[cfg(windows)]
            web: None,
            #[cfg(windows)]
            prefer_servo: false,
            openers: Vec::new(),
            thumbnail: None,
            favicon: None,
        }
    }

    pub fn title(&self) -> String {
        #[cfg(windows)]
        if let Some(web) = &self.web {
            return web.title();
        }
        let title = self.page.page_title().filter(|t| !t.trim().is_empty());
        let host = self
            .page
            .url()
            .and_then(|u| u.host_str().map(str::to_owned));
        title.or(host).unwrap_or_else(|| tr("Новая вкладка").into())
    }
}

/// Shortens a title to `max` characters with an ellipsis. GPUI's
/// `text_ellipsis` doesn't apply inside these flex rows, so titles are cut here.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let cut: String = text.chars().take(max - 1).collect();
    format!("{}…", cut.trim_end())
}

/// An RGBA picture from Servo as a GPUI image (BGRA), at most `max_width` wide.
pub fn render_image(mut rgba: image::RgbaImage, max_width: u32) -> Arc<RenderImage> {
    if rgba.width() > max_width {
        let height = (rgba.height() * max_width / rgba.width()).max(1);
        rgba = image::imageops::thumbnail(&rgba, max_width, height);
    }
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(rgba)]))
}

/// The page's favicon, when Servo has one in a format we can show.
pub fn favicon(page: &WebView) -> Option<Arc<RenderImage>> {
    let icon = page.favicon()?;
    let (w, h) = (icon.width, icon.height);
    let data = icon.data();
    let rgba: Vec<u8> = match icon.format {
        servo::PixelFormat::RGBA8 => data.to_vec(),
        servo::PixelFormat::BGRA8 => data
            .chunks_exact(4)
            .flat_map(|p| [p[2], p[1], p[0], p[3]])
            .collect(),
        _ => return None,
    };
    let image = image::RgbaImage::from_raw(w, h, rgba.get(..(w * h * 4) as usize)?.to_vec())?;
    Some(render_image(image, 64))
}

pub(super) fn icon_button(id: &'static str, symbol: &'static str, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .size(px(30.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .child(icon(
            symbol,
            px(16.),
            if enabled { ink() } else { rgba(0x8d9f9778) },
        ))
        .when(enabled, |el| {
            el.text_color(ink())
                .cursor_pointer()
                .hover(|el| el.bg(hover_bg()))
        })
        .when(!enabled, |el| el.text_color(rgba(0x8d9f9778)))
}

/// Windows GPUI maps these hit areas to genuine Win32 caption actions.
#[cfg(target_os = "windows")]
pub(super) fn windows_caption_buttons() -> Div {
    use gpui::WindowControlArea;
    let button = |id: &'static str, symbol: &'static str, area, hover: Rgba| {
        div()
            .id(id)
            .window_control_area(area)
            .w(px(42.))
            .h(px(35.))
            .flex()
            .items_center()
            .justify_center()
            .hover(move |el| el.bg(hover))
            .child(icon(symbol, px(14.), ink()))
    };
    div()
        .flex_none()
        .flex()
        .h_full()
        .items_center()
        .child(button(
            "caption-min",
            "minimize",
            WindowControlArea::Min,
            hover_bg(),
        ))
        .child(button(
            "caption-max",
            "maximize",
            WindowControlArea::Max,
            hover_bg(),
        ))
        .child(button(
            "caption-close",
            "close",
            WindowControlArea::Close,
            rgba(0xb53236ff),
        ))
}

/// A small square for the tab's favicon, or its first letter.
fn tab_icon(tab: &Tab) -> AnyElement {
    match &tab.favicon {
        Some(icon) => img(ImageSource::Render(icon.clone()))
            .size(px(16.))
            .flex_none()
            .rounded(px(4.))
            .object_fit(ObjectFit::Contain)
            .into_any_element(),
        None => {
            let letter = tab
                .title()
                .chars()
                .next()
                .unwrap_or('•')
                .to_uppercase()
                .to_string();
            div()
                .size(px(16.))
                .flex_none()
                .rounded(px(4.))
                .bg(pill_bg())
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(9.5))
                .text_color(muted())
                .child(letter)
                .into_any_element()
        }
    }
}

// One soft travelling wave, never a flashing whole-surface effect.
fn dot_alpha(progress: f32, row: usize, col: usize) -> u8 {
    let phase = (progress - col as f32 * 0.105 - row as f32 * 0.075) * std::f32::consts::TAU;
    let wave = 0.5 + 0.5 * phase.cos();
    (36. + 150. * wave * wave) as u8
}

fn assistant_activity() -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .justify_center()
        .flex_none()
        .gap(px(2.))
        .px(px(5.))
        .h(px(21.))
        .rounded(px(5.))
        .bg(rgba(0x173638ff))
        .with_animation(
            "assistant-waiting-wave",
            Animation::new(Duration::from_millis(1700)).repeat(),
            |tile, phase| {
                tile.children((0..3).map(move |row| {
                    div().flex().gap(px(2.)).children((0..12).map(move |col| {
                        div()
                            .flex_none()
                            .size(px(3.))
                            .rounded_full()
                            .bg(rgba(0x63e1e400 | u32::from(dot_alpha(phase, row, col))))
                    }))
                }))
            },
        )
}

#[cfg(test)]
mod animation_tests {
    use super::dot_alpha;

    #[test]
    fn shimmer_is_periodic_and_dots_are_offset() {
        for row in 0..3 {
            for col in 0..12 {
                assert!(dot_alpha(0., row, col).abs_diff(dot_alpha(1., row, col)) <= 1);
                for step in 0..=100 {
                    assert!((36..=186).contains(&dot_alpha(step as f32 / 100., row, col)));
                }
            }
        }
        assert_ne!(dot_alpha(0., 0, 0), dot_alpha(0., 0, 4));
    }
}

impl Preview {
    /// Keep the tab strip outside the continuous workspace frame.
    pub(crate) fn browser_chrome(&self, cx: &mut Context<Self>) -> (Div, Div) {
        let can_back = self.can_go_back();
        let can_forward = self.can_go_forward();
        let compact = self.compact_tabs;
        let mut tabs = div()
            .id("tab-strip-scroll")
            .flex_initial()
            .w(tab_strip_width(
                self.tabs.len(),
                if compact {
                    TAB_COMPACT_WIDTH
                } else {
                    TAB_MAX_WIDTH
                },
            ))
            .min_w_0()
            .h_full()
            .flex()
            .items_end()
            .gap(TAB_GAP)
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll);
        for (index, tab) in self.tabs.iter().enumerate() {
            let active = index == self.active;
            let loading = active && !self.page_crashed() && self.is_loading();
            let browser = cx.entity().downgrade();
            let page = tab.page.id();
            tabs = tabs.child(
                div()
                    .id(("tab", index))
                    .group("tab-pill")
                    .h(px(30.))
                    .mb(px(6.))
                    .when(!compact, |el| {
                        el.min_w(TAB_MIN_WIDTH)
                            .max_w(TAB_MAX_WIDTH)
                            .flex_1()
                            .px(px(8.))
                            .gap(px(8.))
                    })
                    .when(compact, |el| {
                        el.w(TAB_COMPACT_WIDTH).flex_none().px(px(5.)).gap(px(4.))
                    })
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .text_size(px(12.))
                    .text_color(if active { ink() } else { muted() })
                    .cursor_pointer()
                    .when(active, |el| el.bg(active_bg()))
                    .when(!active, |el| el.hover(|el| el.bg(hover_bg())))
                    .hoverable_tooltip(move |_, cx| {
                        let data = browser
                            .upgrade()
                            .and_then(|entity| {
                                let browser = entity.read(cx);
                                browser
                                    .tabs
                                    .iter()
                                    .find(|tab| tab.page.id() == page)
                                    .map(|tab| browser.tab_hover_data(tab))
                            })
                            .unwrap_or_default();
                        cx.new(|cx| {
                            TabHover::new(data, browser.clone(), Preview::place_tab_hover, cx)
                        })
                        .into()
                    })
                    .child(tab_icon(tab))
                    .when(!compact, |el| {
                        el.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(tab.title()),
                        )
                    })
                    .when(loading && !compact, |el| {
                        el.child(div().size(px(5.)).flex_none().rounded_full().bg(accent()))
                    })
                    .child(
                        div()
                            .id(("close-tab", index))
                            .size(px(18.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.))
                            .text_size(px(15.))
                            .text_color(muted())
                            .when(!active && !compact, |el| {
                                el.opacity(0.55).group_hover("tab-pill", |s| s.opacity(1.))
                            })
                            .hover(|el| el.bg(frame_bg()).text_color(ink()))
                            .child(icon("close", px(13.), muted()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(index, window, cx);
                            })),
                    )
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.select_tab(index, window, cx)),
                    ),
            );
        }

        // The scrolling viewport plus unused drag space gives the real tab
        // budget, including any change to the resource meter's width.
        let entity = cx.entity();
        let measure_tabs = canvas(
            move |bounds, _, cx| {
                entity.update(cx, |this, cx| {
                    let available = this.tab_scroll.bounds().size.width + bounds.size.width
                        - TAB_DRAG_MIN_WIDTH;
                    let compact = available < tab_strip_width(this.tabs.len(), TAB_MIN_WIDTH);
                    if this.compact_tabs != compact {
                        this.compact_tabs = compact;
                        this.tab_scroll.scroll_to_item(this.active);
                        cx.notify();
                    }
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let drag = div()
            .id("tab-strip-drag")
            .relative()
            .flex_1()
            .min_w(TAB_DRAG_MIN_WIDTH)
            .h_full()
            .child(measure_tabs);
        #[cfg(target_os = "windows")]
        let drag = drag.window_control_area(gpui::WindowControlArea::Drag);
        #[cfg(not(target_os = "windows"))]
        let drag = drag.on_mouse_down(gpui::MouseButton::Left, |event, window, _| {
            if event.click_count == 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        });
        let tab_strip = div()
            .h(px(42.))
            .flex_none()
            .flex()
            .items_end()
            .pl(px(if cfg!(target_os = "macos") { 78. } else { 8. }))
            .child(tabs)
            .child(
                icon_button("new-tab", "plus", true)
                    .ml(px(4.))
                    .mb(px(6.))
                    .on_click(cx.listener(|this, _, window, cx| this.new_tab(None, window, cx))),
            )
            .child(drag);
        #[cfg(target_os = "windows")]
        let tab_strip = tab_strip
            .child(self.resource_meter(cx))
            .child(windows_caption_buttons());

        let toolbar =
            div()
                .h(px(41.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(3.))
                .px(px(7.))
                .rounded_t(WORKSPACE_INNER_RADIUS)
                .bg(panel_bg())
                .border_b_1()
                .border_color(border())
                .child(icon_button("back", "back", can_back).on_click(cx.listener(
                    |this, _, _, cx| {
                        if this.can_go_back() {
                            this.clear_page_crash();
                            this.go_back();
                            this.wakes.wake();
                            cx.notify();
                        }
                    },
                )))
                .child(
                    icon_button("forward", "forward", can_forward).on_click(cx.listener(
                        |this, _, _, cx| {
                            if this.can_go_forward() {
                                this.clear_page_crash();
                                this.go_forward();
                                this.wakes.wake();
                                cx.notify();
                            }
                        },
                    )),
                )
                .child(icon_button("reload", "reload", true).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.clear_page_crash();
                        this.reload();
                        this.wakes.wake();
                        cx.notify();
                    },
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .px(px(9.))
                        .flex()
                        .items_center()
                        .text_size(px(13.))
                        .text_color(ink())
                        .child(self.address_bar.clone()),
                )
                .when(self.assistant_mode.enabled(), |toolbar| {
                    let pending = self.assistant_pending();
                    toolbar
                        .child(div().w(px(1.)).h(px(20.)).flex_none().bg(border()))
                        .child(
                            div()
                                .id("assistant-toggle")
                                .relative()
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .h(px(29.))
                                .px(px(8.))
                                .rounded(px(5.))
                                .when(self.assistant_open, |el| el.bg(hover_bg()))
                                .text_size(px(12.))
                                .text_color(if self.assistant_open { ink() } else { muted() })
                                .cursor_pointer()
                                .hover(|el| el.bg(hover_bg()).text_color(ink()))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .when(pending, |label| label.opacity(0.))
                                        .child(icon(
                                            "sparkle",
                                            px(14.),
                                            if self.assistant_open { ink() } else { muted() },
                                        ))
                                        .child(tr("Ассистент")),
                                )
                                .when(pending, |button| {
                                    button.child(
                                        div()
                                            .absolute()
                                            .left(px(0.))
                                            .top(px(0.))
                                            .size_full()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(assistant_activity()),
                                    )
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.toggle_assistant(window, cx)
                                })),
                        )
                })
                .child(self.menu_button(cx));

        (tab_strip, toolbar)
    }

    /// Ctrl-Tab: every tab as a card, the highlighted one framed.
    pub(crate) fn switcher(&self, selected: usize, cx: &mut Context<Self>) -> AnyElement {
        let mut row = div()
            .flex()
            .flex_wrap()
            .justify_center()
            .gap(px(14.))
            .max_w(px(980.))
            .px(px(24.));
        for (index, tab) in self.tabs.iter().enumerate() {
            let chosen = index == selected;
            let picture = match &tab.thumbnail {
                Some(image) => img(ImageSource::Render(image.clone()))
                    .size_full()
                    .rounded(px(9.))
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
                None => div()
                    .size_full()
                    .rounded(px(9.))
                    .bg(panel_bg())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(18.))
                            .rounded_full()
                            .border_1()
                            .border_color(muted()),
                    )
                    .into_any_element(),
            };
            row = row.child(
                div()
                    .id(("switch", index))
                    .w(px(176.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .h(px(112.))
                            .p(px(3.))
                            .rounded(px(12.))
                            .when(chosen, |el| el.bg(accent()).shadow_lg())
                            .child(
                                div()
                                    .size_full()
                                    .rounded(px(9.))
                                    .overflow_hidden()
                                    .shadow_sm()
                                    .child(picture),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .left(px(10.))
                                    .bottom(px(10.))
                                    .size(px(26.))
                                    .rounded(px(7.))
                                    .bg(frame_bg())
                                    .shadow_sm()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(tab_icon(tab)),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_center()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(11.5))
                            .text_color(if chosen { ink() } else { muted() })
                            .child(clip(&tab.title(), 27)),
                    )
                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                        if this.switcher != Some(index) {
                            this.switcher = Some(index);
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.switcher = None;
                            this.select_tab(index, window, cx);
                        }),
                    ),
            );
        }
        div()
            .id("switcher")
            .absolute()
            .inset_0()
            .bg(rgba(0x16201ff4))
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.switcher = None;
                    cx.notify();
                }),
            )
            .child(row)
            .into_any_element()
    }
}
