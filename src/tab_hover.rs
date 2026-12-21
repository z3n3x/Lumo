/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use std::sync::Arc;

use gpui::{
    Bounds, Context, ImageSource, ObjectFit, Pixels, RenderImage, Task, WeakEntity, Window, canvas,
    div, img, prelude::*, px,
};
#[cfg(windows)]
use servo::EventLoopWaker;

use crate::{Preview, chrome, language::translate as tr};

#[derive(Default)]
pub(crate) struct TabHoverData {
    pub(crate) title: String,
    pub(crate) engine: &'static str,
    pub(crate) thumbnail: Option<Arc<RenderImage>>,
    pub(crate) buffer_bytes: Option<u64>,
    pub(crate) renderer_memory: Option<async_channel::Receiver<u64>>,
}

pub(crate) struct TabHover<T> {
    data: TabHoverData,
    owner: WeakEntity<T>,
    overlay: fn(&mut T, Bounds<Pixels>, &mut Window),
    renderer_bytes: Option<u64>,
    _measurement: Option<Task<()>>,
}

impl<T: 'static> TabHover<T> {
    pub(crate) fn new(
        mut data: TabHoverData,
        owner: WeakEntity<T>,
        overlay: fn(&mut T, Bounds<Pixels>, &mut Window),
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|this, cx| {
            let _ = this.owner.update(cx, |_, cx| cx.notify());
        })
        .detach();
        let measurement = data.renderer_memory.take().map(|receiver| {
            cx.spawn(async move |tooltip, cx| {
                if let Ok(bytes) = receiver.recv().await {
                    let _ = tooltip.update(cx, |this, cx| {
                        this.renderer_bytes = Some(bytes);
                        cx.notify();
                    });
                }
            })
        });
        Self {
            data,
            owner,
            overlay,
            renderer_bytes: None,
            _measurement: measurement,
        }
    }
}

impl<T: 'static> Render for TabHover<T> {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let owner = self.owner.clone();
        let overlay = self.overlay;
        div()
            .relative()
            .w(px(288.))
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(9.))
            .border_1()
            .border_color(chrome::border())
            .bg(chrome::frame_bg())
            .shadow_lg()
            .text_size(px(12.))
            .text_color(chrome::ink())
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let _ = owner.update(cx, |owner, _| overlay(owner, bounds, window));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(div().truncate().child(self.data.title.clone()))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap_2()
                    .text_color(chrome::muted())
                    .child(self.data.engine)
                    .child(format!(
                        "{} · {}",
                        tr("Буферы вкладки"),
                        self.data
                            .buffer_bytes
                            .map_or_else(|| "—".into(), memory_label)
                    )),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .gap_2()
                    .text_color(chrome::muted())
                    .child(tr("RAM основного процесса страницы"))
                    .child(self.renderer_bytes.map_or_else(|| "—".into(), memory_label)),
            )
            .child(
                div()
                    .w_full()
                    .h(px(152.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .overflow_hidden()
                    .rounded(px(6.))
                    .bg(chrome::panel_bg())
                    .when_some(self.data.thumbnail.clone(), |preview, picture| {
                        preview.child(
                            img(ImageSource::Render(picture))
                                .size_full()
                                .object_fit(ObjectFit::Contain),
                        )
                    })
                    .when(self.data.thumbnail.is_none(), |preview| {
                        preview
                            .text_color(chrome::muted())
                            .child(tr("Миниатюра пока недоступна"))
                    }),
            )
    }
}

impl Preview {
    pub(crate) fn tab_hover_data(&self, tab: &chrome::Tab) -> TabHoverData {
        #[cfg(windows)]
        let (engine, renderer_memory) = match &tab.web {
            Some(web) => ("WebView2", web.renderer_memory()),
            None => ("Servo", self.servo_page_memory(&tab.page)),
        };
        #[cfg(not(windows))]
        let (engine, renderer_memory) = ("Servo", None);
        TabHoverData {
            title: tab.title(),
            engine,
            thumbnail: tab.thumbnail.clone(),
            buffer_bytes: self.tab_buffer_bytes(tab),
            renderer_memory,
        }
    }

    #[cfg(windows)]
    fn servo_page_memory(&self, page: &servo::WebView) -> Option<async_channel::Receiver<u64>> {
        if page.load_status() != servo::LoadStatus::Complete {
            return None;
        }
        let view = page.id();
        let revision = self.events.document_revision(view);
        let events = self.events.clone();
        let (send, receive) = async_channel::bounded(1);
        page.evaluate_javascript(
            script::content_process_memory::QUERY_EXCLUSIVE_PID,
            move |result| {
                if let Ok(servo::JSValue::Number(pid)) = result
                    && pid.fract() == 0.
                    && (1. ..=f64::from(u32::MAX)).contains(&pid)
                    && pid as u32 != std::process::id()
                    && events.document_revision(view) == revision
                    && let Some(bytes) = crate::resource_usage::working_set_for_pid(pid as u32)
                {
                    let _ = send.try_send(bytes);
                }
            },
        );
        self.wakes.wake();
        Some(receive)
    }

    pub(crate) fn tab_buffer_bytes(&self, tab: &chrome::Tab) -> Option<u64> {
        #[cfg(windows)]
        let frame = self
            .frame_owner
            .filter(|&owner| {
                tab.page.id() == owner || tab.openers.iter().any(|page| page.id() == owner)
            })
            .and(self.frame.as_deref());
        #[cfg(not(windows))]
        let frame = None;
        let images = [tab.favicon.as_deref(), tab.thumbnail.as_deref(), frame];
        images
            .iter()
            .any(Option::is_some)
            .then(|| images.into_iter().flatten().map(image_bytes).sum())
    }

    #[allow(unused_variables)]
    pub(crate) fn place_tab_hover(&mut self, bounds: Bounds<Pixels>, window: &mut Window) {
        #[cfg(windows)]
        if let Some(web) = self.web_mut() {
            web.overlay(bounds, window.scale_factor());
        }
    }
}

pub(crate) fn image_bytes(image: &RenderImage) -> u64 {
    (0..image.frame_count())
        .filter_map(|index| image.as_bytes(index).map(|bytes| bytes.len() as u64))
        .sum()
}

pub(crate) fn memory_label(bytes: u64) -> String {
    let (amount, unit) = match bytes {
        0 => ("0".to_owned(), "МБ"),
        1..=99_999 => ("<0.1".to_owned(), "МБ"),
        100_000..=9_999_999 => (format!("{:.1}", bytes as f64 / 1_000_000.), "МБ"),
        10_000_000..=999_999_999 => (format!("{:.0}", bytes as f64 / 1_000_000.), "МБ"),
        _ => (format!("{:.2}", bytes as f64 / 1_000_000_000.), "ГБ"),
    };
    format!("{} {}", crate::language::decimal(amount), tr(unit))
}
