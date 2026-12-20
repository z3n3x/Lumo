/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use crate::language::translate as tr;
use std::time::Duration;

use gpui::{
    AnyView, Context, Div, Entity, RenderImage, Task, WeakEntity, Window, div, prelude::*, px, rgb,
};

use crate::{
    Preview, chrome,
    resource_usage::{Sampler, Usage},
};

impl Preview {
    pub(super) fn track_resource_usage(window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        let weak = cx.entity().downgrade();
        let executor = cx.background_executor().clone();
        window.spawn(cx, async move |cx| {
            let mut sampler = Sampler::default();
            loop {
                let (next, reading) = executor
                    .spawn(async move {
                        let reading = sampler.sample();
                        (sampler, reading)
                    })
                    .await;
                sampler = next;
                if !matches!(
                    cx.update(|_, cx| weak.update(cx, |view, cx| {
                        view.resource_usage = reading;
                        cx.notify();
                    })),
                    Ok(Ok(()))
                ) {
                    break;
                }
                executor.timer(Duration::from_millis(1600)).await;
            }
        })
    }

    /// Fits between the draggable tab strip and the actual caption buttons.
    pub(super) fn resource_meter(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let browser = cx.entity().downgrade();
        let reading = self.resource_usage.as_ref();
        let cpu = percent_label(reading.and_then(|r| r.cpu_percent));
        let gpu = percent_label(reading.and_then(|r| r.gpu_percent));
        let ram = percent_label(reading.and_then(ram_percent));
        div()
            .id("resource-meter")
            .flex()
            .items_center()
            .flex_none()
            .mb(px(9.))
            .gap(px(6.))
            .h(px(24.))
            .px(px(8.))
            .mr(px(5.))
            .rounded_full()
            .border_1()
            .border_color(chrome::border())
            .bg(rgb(0x272929))
            .text_size(px(11.))
            .text_color(chrome::muted())
            .hover(|style| style.bg(rgb(0x303333)).text_color(chrome::ink()))
            .child(meter_value("CPU", cpu))
            .child(div().w(px(1.)).h(px(10.)).bg(chrome::border()))
            .child(meter_value("GPU", gpu))
            .child(div().w(px(1.)).h(px(10.)).bg(chrome::border()))
            .child(meter_value("RAM", ram))
            .hoverable_tooltip(move |_, cx| -> AnyView {
                let browser = browser.clone();
                cx.new(|cx| ResourceTooltip::new(browser, cx)).into()
            })
    }

    fn tab_buffer_bytes(&self, tab: &chrome::Tab) -> Option<u64> {
        let mut buffers: Vec<&RenderImage> = Vec::with_capacity(3);
        if let Some(icon) = tab.favicon.as_deref() {
            buffers.push(icon);
        }
        if let Some(thumb) = tab.thumbnail.as_deref() {
            buffers.push(thumb);
        }
        if self.frame_owner.is_some_and(|owner| {
            owner == tab.page.id() || tab.openers.iter().any(|page| page.id() == owner)
        }) && let Some(frame) = self.frame.as_deref()
        {
            buffers.push(frame);
        }
        (!buffers.is_empty()).then(|| {
            buffers
                .into_iter()
                .flat_map(|image| {
                    (0..image.frame_count())
                        .filter_map(move |i| image.as_bytes(i).map(|bytes| bytes.len() as u64))
                })
                .sum()
        })
    }
}

struct ResourceTooltip {
    browser: WeakEntity<Preview>,
    _refresh: Option<gpui::Subscription>,
}

impl ResourceTooltip {
    fn new(browser: WeakEntity<Preview>, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| {
            let _ = this.browser.update(cx, |_, cx| cx.notify());
        })
        .detach();
        let refresh = browser
            .upgrade()
            .map(|entity: Entity<Preview>| cx.observe(&entity, |_, _, cx| cx.notify()));
        Self {
            browser,
            _refresh: refresh,
        }
    }
}

impl Render for ResourceTooltip {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let browser = self.browser.upgrade();
        let browser = browser.as_ref().map(|entity| entity.read(cx));
        let reading = browser.and_then(|view| view.resource_usage.as_ref());
        let host = self.browser.clone();
        let mut tooltip = div()
            .relative()
            .child(
                gpui::canvas(
                    move |bounds, window, cx| {
                        let _ = host.update(cx, |app, _| {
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
            )
            .w(px(320.))
            .p_3()
            .gap_2()
            .flex()
            .flex_col()
            .rounded(px(10.))
            .border_1()
            .border_color(chrome::border())
            .bg(rgb(0x242626))
            .shadow_lg()
            .text_size(px(12.))
            .font_family("Arimo")
            .text_color(chrome::ink())
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(tr("Ресурсы браузера")),
            );
        let ram = reading.map_or_else(
            || "—".into(),
            |r| {
                let sign = if r.incomplete { "≥" } else { "" };
                format!(
                    "{sign}{} · {} {}",
                    memory_label(r.working_set_bytes),
                    r.process_count,
                    process_label(r.process_count)
                )
            },
        );
        tooltip = tooltip
            .child(stat_row(
                "CPU",
                percent_label(reading.and_then(|r| r.cpu_percent)),
            ))
            .child(stat_row(
                tr("GPU · пик по движкам"),
                percent_label(reading.and_then(|r| r.gpu_percent)),
            ))
            .child(stat_row(tr("RAM процессов"), ram));

        let mut rows = div()
            .id("resource-tab-rows")
            .flex()
            .flex_col()
            .gap(px(5.))
            .max_h(px(170.))
            .overflow_y_scroll()
            .pr(px(4.));
        if let Some(browser) = browser {
            rows = rows.children(browser.tabs.iter().enumerate().map(|(index, tab)| {
                let label = browser
                    .tab_buffer_bytes(tab)
                    .map(memory_label)
                    .unwrap_or_else(|| "—".to_owned());
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .w_full()
                    .min_w_0()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(if index == browser.active {
                                chrome::ink()
                            } else {
                                chrome::muted()
                            })
                            .child(tab.title()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .min_w(px(60.))
                            .whitespace_nowrap()
                            .text_right()
                            .child(label),
                    )
            }));
        }
        tooltip
            .child(div().h(px(1.)).bg(chrome::border()))
            .child(
                div()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(tr("Буферы вкладок")),
            )
            .child(rows)
    }
}

fn meter_value(label: &'static str, value: String) -> Div {
    div()
        .flex()
        .gap(px(3.))
        .child(label)
        .child(div().min_w(px(24.)).text_color(chrome::ink()).child(value))
}

fn stat_row(label: &'static str, value: String) -> Div {
    div()
        .flex()
        .justify_between()
        .gap(px(6.))
        .items_center()
        .child(div().text_color(chrome::muted()).child(label))
        .child(div().flex_none().child(value))
}

fn ram_percent(usage: &Usage) -> Option<f32> {
    let total = usage.total_physical_bytes.filter(|&total| total > 0)?;
    Some((100. * usage.working_set_bytes as f64 / total as f64) as f32)
}

fn percent_label(percent: Option<f32>) -> String {
    match percent.filter(|value| value.is_finite() && *value >= 0.) {
        None => "—".into(),
        Some(0.) => "0%".into(),
        Some(value) if value < 0.1 => crate::language::decimal("<0.1%".into()),
        Some(value) if value < 10. => crate::language::decimal(format!("{value:.1}%")),
        Some(value) => format!("{value:.0}%"),
    }
}

fn memory_label(bytes: u64) -> String {
    let (amount, unit) = match bytes {
        0 => ("0".to_owned(), "МБ"),
        1..=99_999 => ("<0.1".to_owned(), "МБ"),
        100_000..=9_999_999 => (format!("{:.1}", bytes as f64 / 1_000_000.), "МБ"),
        10_000_000..=999_999_999 => (format!("{:.0}", bytes as f64 / 1_000_000.), "МБ"),
        _ => (format!("{:.2}", bytes as f64 / 1_000_000_000.), "ГБ"),
    };
    format!("{} {}", crate::language::decimal(amount), tr(unit))
}

fn process_label(count: usize) -> &'static str {
    match crate::language::current() {
        1 => return if count == 1 { "process" } else { "processes" },
        2 => return if count == 1 { "proceso" } else { "procesos" },
        _ => (),
    }
    match (count % 100, count % 10) {
        (11..=14, _) => "процессов",
        (_, 1) => "процесс",
        (_, 2..=4) => "процесса",
        _ => "процессов",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_readings_without_turning_small_values_into_zero() {
        assert_eq!(percent_label(None), "—");
        assert_eq!(percent_label(Some(0.)), "0%");
        assert_eq!(percent_label(Some(0.034)), "<0,1%");
        assert_eq!(percent_label(Some(3.2)), "3,2%");
        assert_eq!(memory_label(54_000), "<0,1 МБ");
        assert_eq!(memory_label(1_260_000_000), "1,26 ГБ");
        assert_eq!(process_label(12), "процессов");
        assert_eq!(process_label(22), "процесса");
    }
}
