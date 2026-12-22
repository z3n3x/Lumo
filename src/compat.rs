//! WebView2 is a child of the main GPUI window. A tab owns its controller.
//! COM callbacks only enqueue changes. GPUI drains them outside the callback.
use crate::{BrowserWake, Preview, diagnostics};
use gpui::{Bounds, Context, Pixels, Window, px};
use servo::EventLoopWaker;
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use url::Url;
use webview2_com::{
    AcceleratorKeyPressedEventHandler, HistoryChangedEventHandler,
    Microsoft::Web::WebView2::Win32::*, SourceChangedEventHandler,
};
use wry::{
    PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows,
    WebViewExtWindows,
    dpi::{PhysicalPosition, PhysicalSize},
};

pub fn allowed(url: &Url) -> bool {
    matches!(url.scheme(), "https" | "http")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
}

pub fn available() -> bool {
    std::env::var_os("LUMO_SERVO_ONLY").is_none()
}

pub enum Action {
    Selection(String, i32, i32),
    Tab(Url),
    Key(u32, bool),
}

#[derive(Default)]
struct Events {
    icon: RefCell<Option<image::RgbaImage>>,
    thumbnail: RefCell<Option<image::RgbaImage>>,
    need_thumbnail: Cell<bool>,
    revision: Cell<u64>,
    assistant: Cell<bool>,
    changed: Cell<bool>,
    started: Cell<bool>,
    loading: Cell<bool>,
    title: RefCell<String>,
    actions: RefCell<Vec<Action>>,
}
#[derive(Clone, Copy, PartialEq, Debug)]
struct Layout {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    r: i32,
    docked: bool,
}
impl Layout {
    fn new(b: Bounds<Pixels>, scale: f32, docked: bool) -> Self {
        let pixel = |n: Pixels| (f32::from(n) * scale).round() as i32;
        let x = pixel(b.origin.x);
        let y = pixel(b.origin.y);
        Self {
            x,
            y,
            w: pixel(b.origin.x + b.size.width) - x,
            h: pixel(b.origin.y + b.size.height) - y,
            r: pixel(crate::chrome::WORKSPACE_INNER_RADIUS),
            docked,
        }
    }
    fn rect(self) -> Rect {
        Rect {
            position: PhysicalPosition::new(self.x, self.y).into(),
            size: PhysicalSize::new(self.w as u32, self.h as u32).into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cutout {
    edges: (i32, i32, i32, i32),
    corner_diameter: i32,
}

impl Cutout {
    fn region(self) -> windows::Win32::Graphics::Gdi::HRGN {
        use windows::Win32::Graphics::Gdi::{CreateRectRgn, CreateRoundRectRgn};
        let (x, y, right, bottom) = self.edges;
        // All coordinates are relative to the WebView2 child HWND.
        unsafe {
            if self.corner_diameter > 0 {
                CreateRoundRectRgn(
                    x,
                    y,
                    right,
                    bottom,
                    self.corner_diameter,
                    self.corner_diameter,
                )
            } else {
                CreateRectRgn(x, y, right, bottom)
            }
        }
    }
}

pub struct Embedded {
    pub view: WebView,
    pub url: Url,
    events: Rc<Events>,
    layout: Option<Layout>,
    shown: bool,
    cutouts: [Option<Cutout>; 2],
}

impl Embedded {
    pub fn new(window: &Window, url: &Url, wakes: &BrowserWake) -> Option<Self> {
        if !allowed(url) || !available() {
            return None;
        }
        match Self::build(window, Some(url), wakes) {
            Ok(web) => Some(web),
            Err(_) => {
                diagnostics::record("webview2", format_args!("init_failed=true fallback=servo"));
                None
            }
        }
    }

    pub fn recovery(window: &Window, url: Option<&Url>, wakes: &BrowserWake) -> Option<Self> {
        debug_assert!(url.is_none_or(allowed));
        match Self::build(window, url, wakes) {
            Ok(web) => Some(web),
            Err(_) => {
                diagnostics::record("webview2", format_args!("init_failed=true recovery=true"));
                None
            }
        }
    }

    fn build(
        window: &Window,
        url: Option<&Url>,
        wakes: &BrowserWake,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("no profile")?)
            .join("Lumo")
            .join("WebView2");
        std::fs::create_dir_all(&dir)?;
        let mut context = WebContext::new(Some(dir));
        let events = Rc::new(Events::default());
        events.loading.set(url.is_some());
        let update = {
            let events = events.clone();
            let wakes = wakes.clone();
            move || {
                events.changed.set(true);
                wakes.wake();
            }
        };
        let view = WebViewBuilder::new_with_web_context(&mut context)
            // Keep the runtime's security defaults, including SmartScreen.
            .with_additional_browser_args("")
            .with_visible(false)
            .with_focused(false)
            .with_background_color((30, 32, 32, 255))
            .with_navigation_handler(|target| Url::parse(&target).is_ok_and(|u| allowed(&u)))
            .with_download_started_handler(|_, _| false)
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_document_title_changed_handler({
                let events = events.clone();
                let update = update.clone();
                move |title| {
                    events.title.replace(title.chars().take(512).collect());
                    update();
                }
            })
            .with_on_page_load_handler({
                let events = events.clone();
                let update = update.clone();
                move |event, _| {
                    let started = matches!(event, PageLoadEvent::Started);
                    events.loading.set(started);
                    if started {
                        events.started.set(true);
                        events.revision.set(events.revision.get().wrapping_add(1));
                        events.icon.take();
                        events.thumbnail.take();
                    }
                    events.need_thumbnail.set(!started);
                    update();
                }
            })
            .build_as_child(window)?;
        observe_navigation(&view);
        // The handlers live with the controller. Neither owns a WebView reference.
        unsafe {
            let mut token = 0;
            use windows_core::Interface;
            if let (Ok(wv), Ok(env)) = (
                view.webview().cast::<ICoreWebView2_11>(),
                view.environment().cast::<ICoreWebView2Environment9>(),
            ) {
                let state = events.clone();
                let wake = update.clone();
                let _ = wv.add_ContextMenuRequested(
                    &webview2_com::ContextMenuRequestedEventHandler::create(Box::new(
                        move |_, args| {
                            let Some(args) = args else { return Ok(()) };
                            if !state.assistant.get() {
                                return Ok(());
                            }
                            let target = args.ContextMenuTarget()?;
                            let mut selected = windows_core::BOOL::default();
                            let mut editable = windows_core::BOOL::default();
                            target.HasSelection(&mut selected)?;
                            target.IsEditable(&mut editable)?;
                            if !selected.as_bool() || editable.as_bool() {
                                return Ok(());
                            }
                            let mut at = windows::Win32::Foundation::POINT::default();
                            args.Location(&mut at)?;
                            let label = windows_core::HSTRING::from(crate::language::translate(
                                "Спросить ассистента",
                            ));
                            let item = env.CreateContextMenuItem(
                                &label,
                                None,
                                COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND,
                            )?;
                            let state = state.clone();
                            let wake = wake.clone();
                            let mut raw = windows_core::PWSTR::null();
                            target.SelectionText(&mut raw)?;
                            let text: String = webview2_com::take_pwstr(raw)
                                .trim()
                                .chars()
                                .take(4000)
                                .collect();
                            if text.is_empty() {
                                return Ok(());
                            }
                            let mut id = 0;
                            item.add_CustomItemSelected(
                                &webview2_com::CustomItemSelectedEventHandler::create(Box::new(
                                    move |_, _| {
                                        state.actions.borrow_mut().push(Action::Selection(
                                            text.clone(),
                                            at.x,
                                            at.y,
                                        ));
                                        wake();
                                        Ok(())
                                    },
                                )),
                                &mut id,
                            )?;
                            args.MenuItems()?.InsertValueAtIndex(0, &item)?;
                            Ok(())
                        },
                    )),
                    &mut token,
                );
            }
            if let Ok(wv) = view.webview().cast::<ICoreWebView2_15>() {
                let state = events.clone();
                let wake = update.clone();
                let _ = wv.add_FaviconChanged(
                    &webview2_com::FaviconChangedEventHandler::create(Box::new(
                        move |sender, _| {
                            if let Some(sender) = sender {
                                let state = state.clone();
                                let wake = wake.clone();
                                let revision = state.revision.get();
                                let _ = sender.cast::<ICoreWebView2_15>()?.GetFavicon(
                                    COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG,
                                    &webview2_com::GetFaviconCompletedHandler::create(Box::new(
                                        move |result, stream| {
                                            if result.is_ok()
                                                && state.revision.get() == revision
                                                && let Some(stream) = stream
                                            {
                                                state.icon.replace(png(&stream, 1024));
                                                wake();
                                            }
                                            Ok(())
                                        },
                                    )),
                                );
                            }
                            Ok(())
                        },
                    )),
                    &mut token,
                );
            }
            let popup = events.clone();
            let wake = update.clone();
            view.webview().add_NewWindowRequested(
                &webview2_com::NewWindowRequestedEventHandler::create(Box::new(move |_, args| {
                    if let Some(args) = args {
                        let mut user = windows_core::BOOL::default();
                        args.IsUserInitiated(&mut user)?;
                        if user.as_bool() {
                            let mut uri = windows_core::PWSTR::null();
                            args.Uri(&mut uri)?;
                            if let Ok(url) = Url::parse(&webview2_com::take_pwstr(uri))
                                && allowed(&url)
                            {
                                popup.actions.borrow_mut().push(Action::Tab(url));
                                wake();
                            }
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
            let source = update.clone();
            view.webview().add_SourceChanged(
                &SourceChangedEventHandler::create(Box::new(move |_, _| {
                    source();
                    Ok(())
                })),
                &mut token,
            )?;
            let history = update.clone();
            view.webview().add_HistoryChanged(
                &HistoryChangedEventHandler::create(Box::new(move |_, _| {
                    history();
                    Ok(())
                })),
                &mut token,
            )?;
            let state = events.clone();
            view.controller().add_AcceleratorKeyPressed(
                &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                    use windows::Win32::UI::Input::KeyboardAndMouse::{
                        GetKeyState, VK_CONTROL, VK_SHIFT,
                    };
                    if let Some(args) = args {
                        let mut key = 0;
                        let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
                        args.KeyEventKind(&mut kind)?;
                        args.VirtualKey(&mut key)?;
                        let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
                        if kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                            && GetKeyState(VK_CONTROL.0 as i32) < 0
                            && (matches!(key, 9 | 49..=57 | 76 | 84 | 87) || (key == 74 && shift))
                        {
                            args.SetHandled(true)?;
                            state.actions.borrow_mut().push(Action::Key(key, shift));
                            update();
                        }
                    }
                    Ok(())
                })),
                &mut token,
            )?;
        }
        if let Some(url) = url {
            view.load_url(url.as_str())?;
        }
        diagnostics::record("tab_engine", format_args!("engine=webview2"));
        Ok(Self {
            view,
            url: url
                .cloned()
                .unwrap_or_else(|| Url::parse("about:blank").unwrap()),
            events,
            layout: None,
            shown: false,
            cutouts: [None, None],
        })
    }
    pub fn title(&self) -> String {
        let title = self.events.title.borrow();
        if title.trim().is_empty() {
            self.url.host_str().unwrap_or_default().to_owned()
        } else {
            title.clone()
        }
    }
    pub fn set_assistant(&self, on: bool) {
        self.events.assistant.set(on);
    }
    pub fn loading(&self) -> bool {
        self.events.loading.get()
    }
    pub fn navigate(&mut self, url: Url) -> bool {
        if !allowed(&url) || self.view.load_url(url.as_str()).is_err() {
            return false;
        }
        self.events.loading.set(true);
        self.events.title.borrow_mut().clear();
        self.url = url;
        true
    }

    // Returns whether the URL changed, or None when no controller event is pending.
    pub fn sync_location(&mut self) -> Option<bool> {
        if !self.events.changed.replace(false) {
            return None;
        }
        if let Ok(raw) = self.view.url()
            && let Ok(url) = Url::parse(&raw)
            && allowed(&url)
            && self.url != url
        {
            self.url = url;
            return Some(true);
        }
        Some(false)
    }

    pub fn take_actions(&self) -> Vec<Action> {
        self.events.actions.take()
    }

    pub fn take_thumbnail(&self) -> Option<image::RgbaImage> {
        self.events.thumbnail.take()
    }

    pub fn thumbnail_requested(&self) -> bool {
        self.events.need_thumbnail.replace(false)
    }

    pub fn renderer_memory(&self) -> Option<async_channel::Receiver<u64>> {
        use windows_core::Interface;

        let web = self.view.webview().cast::<ICoreWebView2_20>().ok()?;
        let environment = self
            .view
            .environment()
            .cast::<ICoreWebView2Environment13>()
            .ok()?;
        let mut frame_id = 0;
        // The frame ID is the same identifier returned by the process snapshot.
        unsafe { web.FrameId(&mut frame_id) }.ok()?;
        if frame_id == 0 || !allowed(&self.url) || self.loading() {
            return None;
        }
        let revision = self.events.revision.get();
        let events = self.events.clone();
        let (send, receive) = async_channel::bounded(1);
        let callback = webview2_com::GetProcessExtendedInfosCompletedHandler::create(Box::new(
            move |result, processes| {
                if result.is_ok()
                    && events.revision.get() == revision
                    && let Some(bytes) = processes.and_then(|list| renderer_bytes(&list, frame_id))
                {
                    let _ = send.try_send(bytes);
                }
                Ok(())
            },
        ));
        unsafe { environment.GetProcessExtendedInfos(&callback) }.ok()?;
        Some(receive)
    }
    pub fn snapshot(&self, wakes: &BrowserWake) {
        if !self.shown || self.loading() {
            return;
        }
        let state = self.events.clone();
        let revision = state.revision.get();
        let wakes = wakes.clone();
        // WebView2 renders into memory. No desktop or other window is sampled.
        unsafe {
            let Some(stream) = windows::Win32::UI::Shell::SHCreateMemStream(None) else {
                return;
            };
            let output = stream.clone();
            let _ = self.view.webview().CapturePreview(
                COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG,
                &stream,
                &webview2_com::CapturePreviewCompletedHandler::create(Box::new(move |result| {
                    if result.is_ok() && state.revision.get() == revision {
                        state.thumbnail.replace(png(&output, 8192));
                        state.changed.set(true);
                        wakes.wake();
                    }
                    Ok(())
                })),
            );
        }
    }
    pub fn hide(&mut self) {
        if self.shown {
            let _ = self.view.set_visible(false);
            self.shown = false;
        }
    }
    pub fn place(
        &mut self,
        b: Bounds<Pixels>,
        scale: f32,
        docked: bool,
        covered: bool,
        overlays: [bool; 2],
    ) {
        let next = Layout::new(b, scale, docked);
        if next.w < 1 || next.h < 1 || covered {
            self.hide();
            return;
        }
        if self.layout != Some(next) {
            if let Err(error) = self.view.set_bounds(next.rect()) {
                log::warn!("WebView2 viewport could not be resized: {error}");
                self.hide();
                return;
            }
            self.layout = Some(next);
            self.clip([None, None]);
        } else {
            let mut cutouts = self.cutouts;
            for (cut, visible) in cutouts.iter_mut().zip(overlays) {
                if !visible {
                    *cut = None;
                }
            }
            if cutouts != self.cutouts {
                self.clip(cutouts);
            }
        }
        if !self.shown {
            self.shown = self.view.set_visible(true).is_ok();
        }
    }
    pub fn overlay(&mut self, b: Bounds<Pixels>, scale: f32) {
        self.set_overlay(b, scale, 0, px(0.));
    }

    pub fn notification_overlay(&mut self, b: Bounds<Pixels>, scale: f32, radius: Pixels) {
        self.set_overlay(b, scale, 1, radius);
    }

    fn set_overlay(&mut self, b: Bounds<Pixels>, scale: f32, index: usize, radius: Pixels) {
        if let Some(l) = self.layout {
            let m = Layout::new(b, scale, false);
            let cut = Cutout {
                edges: (m.x - l.x, m.y - l.y, m.x + m.w - l.x, m.y + m.h - l.y),
                corner_diameter: (2. * f32::from(radius) * scale).round() as i32,
            };
            if self.cutouts[index] != Some(cut) {
                let mut cutouts = self.cutouts;
                cutouts[index] = Some(cut);
                self.clip(cutouts);
            }
        }
    }
    fn clip(&mut self, cutouts: [Option<Cutout>; 2]) {
        use windows::Win32::Graphics::Gdi::*;
        let Some(Layout {
            w, h, r, docked, ..
        }) = self.layout
        else {
            return;
        };
        // GPUI overlays cannot draw over an HWND. Exclude only the measured
        // overlay region. Windows takes ownership of a successful region.
        unsafe {
            let region = CreateRoundRectRgn(0, -r, w + 1, h + 1, 2 * r, 2 * r);
            if region.is_invalid() {
                return;
            }
            let combine = |part: HRGN, op| {
                if !part.is_invalid() {
                    let _ = CombineRgn(Some(region), Some(region), Some(part), op);
                    let _ = DeleteObject(part.into());
                }
            };
            if docked {
                combine(CreateRectRgn(w / 2, 0, w, h), RGN_OR);
            }
            for cutout in cutouts.into_iter().flatten() {
                combine(cutout.region(), RGN_DIFF);
            }
            if SetWindowRgn(self.view.hwnd(), Some(region), true) == 0 {
                let _ = DeleteObject(region.into());
            } else {
                self.cutouts = cutouts;
            }
        }
    }
}
fn observe_navigation(view: &WebView) {
    use webview2_com::{
        Microsoft::Web::WebView2::Win32::ICoreWebView2NavigationCompletedEventArgs2,
        NavigationCompletedEventHandler,
    };
    use windows_core::Interface;
    use wry::WebViewExtWindows;
    let handler = NavigationCompletedEventHandler::create(Box::new(|_, args| {
        if let Some(args) = args {
            let mut success = windows_core::BOOL::default();
            let mut status = 0;
            let mut error = COREWEBVIEW2_WEB_ERROR_STATUS_UNKNOWN;
            // Read scalar results on WebView2's own STA callback thread.
            unsafe {
                args.IsSuccess(&mut success)?;
                if !success.as_bool() {
                    let _ = args.WebErrorStatus(&mut error);
                }
                if let Ok(extra) = args.cast::<ICoreWebView2NavigationCompletedEventArgs2>() {
                    let _ = extra.HttpStatusCode(&mut status);
                }
            }
            diagnostics::record(
                "compat_navigation",
                format_args!(
                    "status={status} success={} error={}",
                    success.as_bool(),
                    error.0
                ),
            );
        }
        Ok(())
    }));
    let mut token = 0;
    // Subresource HTTP failures can be hidden by a successful document.
    // Only record the status class. Throttle repeats like Servo diagnostics.
    if let Ok(core) = view.webview().cast::<ICoreWebView2_2>() {
        let observer =
            webview2_com::WebResourceResponseReceivedEventHandler::create(Box::new(|_, args| {
                if let Some(args) = args {
                    let mut status = 0;
                    unsafe {
                        if let Ok(response) = args.Response() {
                            let _ = response.StatusCode(&mut status);
                        }
                    }
                    if (400..600).contains(&status) {
                        crate::network::report(false, status as u16, "webview2_response");
                    }
                }
                Ok(())
            }));
        unsafe {
            let _ = core.add_WebResourceResponseReceived(&observer, &mut token);
        }
    }
    // The handler has no back-reference to the control and lives with it.
    if unsafe { view.webview().add_NavigationCompleted(&handler, &mut token) }.is_err() {
        diagnostics::record("compat_observer", format_args!("installed=false"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_edges_stay_aligned_at_fractional_scale() {
        use gpui::{point, px, size};
        let b = Bounds::new(point(px(5.), px(84.)), size(px(1180.), px(660.)));
        let l = Layout::new(b, 1.5, true);
        assert_eq!((l.x, l.y, l.x + l.w, l.y + l.h), (8, 126, 1778, 1116));
        assert!(l.docked);
    }
    #[test]
    fn only_web_pages_without_credentials() {
        for s in [
            "file:///C:/",
            "data:text/html,hello",
            "javascript:alert(1)",
            "https://login:secret@example.org/",
            "about:blank",
        ] {
            assert!(!allowed(&Url::parse(s).unwrap()));
        }
        assert!(allowed(&Url::parse("https://example.org/path").unwrap()));
    }

    #[test]
    fn notification_cutout_keeps_the_webview_pixels_at_the_card_corners() {
        use windows::Win32::Graphics::Gdi::{DeleteObject, PtInRegion};
        let region = Cutout {
            edges: (20, 20, 220, 80),
            corner_diameter: 24,
        }
        .region();
        assert!(!region.is_invalid());
        unsafe {
            let corner = PtInRegion(region, 20, 20);
            let inset = PtInRegion(region, 32, 32);
            let _ = DeleteObject(region.into());
            assert!(!corner.as_bool());
            assert!(inset.as_bool());
        }
    }
}
impl Preview {
    pub(super) fn focus_browser_controls(&self) {
        if let Some(web) = self.web() {
            let _ = web.view.focus_parent();
        }
    }

    #[cfg(any(debug_assertions, feature = "diagnostic"))]
    pub(super) fn check_keyboard_handoff(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetParent, IsChild};

        let Some(web) = self.web() else { return };
        let start = web.view.focus().is_ok();
        let child = web.view.hwnd().0;
        // The checks run on the native window's UI thread.
        let focused = unsafe { GetFocus() }.0;
        let web_had_focus = start && (focused == child || unsafe { IsChild(child, focused) != 0 });
        self.toggle_assistant(window, cx);
        let parent = unsafe { GetParent(child) };
        let moved = !parent.is_null() && unsafe { GetFocus() }.0 == parent;
        eprintln!("assistant_keyboard web={web_had_focus} parent={moved}");
    }

    #[cfg(any(debug_assertions, feature = "diagnostic"))]
    pub(super) fn post_composer_key(&self) {
        use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetParent, PostMessageW, WM_CHAR};

        let Some(web) = self.web() else { return };
        let parent = unsafe { GetParent(web.view.hwnd().0) };
        let moved = !parent.is_null() && unsafe { GetFocus() }.0 == parent;
        let sent = moved && unsafe { PostMessageW(parent, WM_CHAR, b'L' as usize, 1) != 0 };
        eprintln!("assistant_keyboard posted={sent}");
    }

    pub fn sync_web(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut actions = Vec::new();
        for (i, tab) in self.tabs.iter_mut().enumerate() {
            let Some(web) = tab.web.as_mut() else {
                continue;
            };
            let Some(url_changed) = web.sync_location() else {
                continue;
            };
            let started = web.events.started.replace(false);
            if started || url_changed {
                self.events.bump_document(tab.page.id());
            }
            if started {
                tab.favicon = None;
                tab.thumbnail = None;
            }
            if let Some(img) = web.events.icon.take() {
                tab.favicon = Some(crate::chrome::render_image(img, 32));
            }
            if let Some(img) = web.take_thumbnail() {
                if let Some(old) = tab.thumbnail.replace(crate::chrome::render_image(img, 360)) {
                    let _ = window.drop_image(old);
                }
            }
            if web.thumbnail_requested() && i == self.active {
                web.snapshot(&self.wakes);
            }
            let queued = web.take_actions();
            if i == self.active {
                if url_changed {
                    self.address_bar
                        .update(cx, |bar, cx| bar.update_url(&web.url, window, cx));
                }
                actions = queued;
                window.set_window_title(&web.title());
            }
            cx.notify();
        }
        for action in actions {
            let n = self.tabs.len();
            match action {
                Action::Selection(text, x, y) => {
                    if let Some(web) = self.web() {
                        let _ = web.view.focus_parent();
                    }
                    let scale = window.scale_factor();
                    let at = self.bounds.origin
                        + gpui::point(gpui::px(x as f32 / scale), gpui::px(y as f32 / scale));
                    self.open_selection_assistant(text, at, window, cx);
                }
                Action::Tab(url) => self.new_tab(Some(url), window, cx),
                Action::Key(9, shift) => self.select_tab(
                    (self.active + if shift { n - 1 } else { 1 }) % n,
                    window,
                    cx,
                ),
                Action::Key(76, _) => {
                    if let Some(web) = self.web() {
                        let _ = web.view.focus_parent();
                    }
                    self.focus_address(window, cx)
                }
                Action::Key(74, true) => self.toggle_assistant(window, cx),
                Action::Key(84, _) => {
                    if let Some(web) = self.web() {
                        let _ = web.view.focus_parent();
                    }
                    self.new_tab(None, window, cx)
                }
                Action::Key(87, _) => self.close_tab(self.active, window, cx),
                Action::Key(k, _) if (49..=57).contains(&k) => self.select_tab(
                    if k == 57 {
                        n - 1
                    } else {
                        (k as usize - 49).min(n - 1)
                    },
                    window,
                    cx,
                ),
                _ => {}
            }
        }
    }
    pub fn web(&self) -> Option<&Embedded> {
        self.tabs.get(self.active)?.web.as_ref()
    }
    pub fn web_mut(&mut self) -> Option<&mut Embedded> {
        self.tabs.get_mut(self.active)?.web.as_mut()
    }
}

#[cfg(any(debug_assertions, feature = "diagnostic"))]
impl Embedded {
    pub fn check_layout(&self, index: usize) {
        let actual = self.view.bounds().ok();
        let matches = self.layout.is_some_and(|l| {
            actual.is_some_and(|r| {
                r.position.to_physical::<i32>(1.) == PhysicalPosition::new(l.x, l.y)
                    && r.size.to_physical::<u32>(1.) == PhysicalSize::new(l.w as u32, l.h as u32)
            })
        });
        let intact = self.layout.is_some_and(|layout| {
            use windows::Win32::Graphics::Gdi::*;
            // Read the actual Win32 clip on this WebView, including changes
            // applied by the runtime after GPUI layout.
            unsafe {
                let r = CreateRectRgn(0, 0, 0, 0);
                if r.is_invalid() {
                    return false;
                }
                let cutout_regions = self.cutouts.map(|cut| cut.map(Cutout::region));
                let ok = GetWindowRgn(self.view.hwnd(), r).0 != 0
                    && [
                        1,
                        layout.w / 4,
                        layout.w / 2,
                        layout.w * 3 / 4,
                        layout.w - 2,
                    ]
                    .into_iter()
                    .all(|x| {
                        [1, layout.h / 2, layout.h - 10].into_iter().all(|y| {
                            let excluded = cutout_regions
                                .into_iter()
                                .flatten()
                                .any(|region| PtInRegion(region, x, y).as_bool());
                            PtInRegion(r, x, y).as_bool() != excluded
                        })
                    });
                let _ = DeleteObject(r.into());
                for region in cutout_regions.into_iter().flatten() {
                    if !region.is_invalid() {
                        let _ = DeleteObject(region.into());
                    }
                }
                ok
            }
        });
        eprintln!(
            "layout tab={index} shown={} match={matches} intact={intact} clip={:?} expected={:?} actual={actual:?}",
            self.shown,
            self.cutouts[0].or(self.cutouts[1]),
            self.layout
        );
    }
}

fn renderer_bytes(
    processes: &ICoreWebView2ProcessExtendedInfoCollection,
    frame_id: u32,
) -> Option<u64> {
    let mut count = 0;
    // The snapshot includes shared and non-renderer processes. Only attribute
    // the main frame's renderer if all its frames belong to this tab.
    unsafe {
        processes.Count(&mut count).ok()?;
        for index in 0..count {
            let process = processes.GetValueAtIndex(index).ok()?;
            let frames = process.AssociatedFrameInfos().ok()?.GetIterator().ok()?;
            let mut current = windows_core::BOOL::default();
            frames.HasCurrent(&mut current).ok()?;
            let mut exclusive = true;
            let mut contains_main = false;
            while current.as_bool() {
                match frames.GetCurrent().ok().and_then(main_frame_id) {
                    Some((id, is_main)) if id == frame_id => contains_main |= is_main,
                    _ => {
                        exclusive = false;
                        break;
                    }
                }
                frames.MoveNext(&mut current).ok()?;
            }
            if exclusive && contains_main {
                let mut pid = 0;
                process.ProcessInfo().ok()?.ProcessId(&mut pid).ok()?;
                return crate::resource_usage::working_set_for_pid(u32::try_from(pid).ok()?);
            }
        }
    }
    None
}

fn main_frame_id(mut frame: ICoreWebView2FrameInfo) -> Option<(u32, bool)> {
    use windows_core::Interface;

    // Bound the walk if the snapshot contains unexpected parent information.
    for depth in 0..64 {
        let frame_info = frame.cast::<ICoreWebView2FrameInfo2>().ok()?;
        unsafe {
            let mut kind = COREWEBVIEW2_FRAME_KIND_UNKNOWN;
            frame_info.FrameKind(&mut kind).ok()?;
            if kind == COREWEBVIEW2_FRAME_KIND_MAIN_FRAME {
                let mut id = 0;
                frame_info.FrameId(&mut id).ok()?;
                return (id != 0).then_some((id, depth == 0));
            }
            frame = frame_info.ParentFrameInfo().ok()?;
        }
    }
    None
}

fn png(stream: &windows::Win32::System::Com::IStream, limit: u32) -> Option<image::RgbaImage> {
    use windows::Win32::System::Com::{STREAM_SEEK_END, STREAM_SEEK_SET};
    let mut len = 0;
    // Read only bounded WebView2-generated PNG streams on their COM thread.
    let bytes = unsafe {
        stream.Seek(0, STREAM_SEEK_END, Some(&mut len)).ok()?;
        if len == 0 || len > 32 * 1024 * 1024 {
            return None;
        }
        stream.Seek(0, STREAM_SEEK_SET, None).ok()?;
        let mut bytes = vec![0u8; len as usize];
        let mut count = 0;
        stream
            .Read(bytes.as_mut_ptr().cast(), len as u32, Some(&mut count))
            .ok()
            .ok()?;
        bytes.truncate(count as usize);
        bytes
    };
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(limit);
    limits.max_image_height = Some(limit);
    reader.limits(limits);
    Some(reader.decode().ok()?.into_rgba8())
}
