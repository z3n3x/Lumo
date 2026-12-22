/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

#![cfg_attr(
    all(
        target_os = "windows",
        not(any(debug_assertions, feature = "diagnostic"))
    ),
    windows_subsystem = "windows"
)]

mod address;
mod assistant;
mod assistant_client;
mod assistant_markdown;
mod assistant_mode;
mod chrome;
#[cfg(windows)]
mod compat;
mod controls;
mod diagnostics;
#[cfg(all(windows, not(feature = "windows-angle")))]
mod driver;
#[cfg(target_os = "macos")]
mod gpu_surface;
#[cfg(any(windows, test))]
mod gpu_usage;
mod icons;
mod language;
#[cfg(windows)]
mod litert_cpu;
#[cfg(any(debug_assertions, feature = "diagnostic"))]
mod load_check;
#[cfg(windows)]
mod local_model;
mod navigation;
mod network;
mod page_text;
#[cfg(windows)]
mod recovery;
#[cfg(target_os = "windows")]
mod resource_panel;
#[cfg(any(windows, test))]
mod resource_usage;
mod selection_menu;
mod settings_menu;
mod tab_events;
mod tab_hover;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use chrome::{FRAME, Tab, WORKSPACE_INNER_RADIUS, WORKSPACE_RADIUS};
use controls::{Control, Request, Requests};

use address::{parse_address, resolve_address_bar};
use navigation::{AddressBar, demo_url, home_url};

use async_channel::{Receiver, Sender};
use dpi::PhysicalSize;
use gpui::{
    App, Application, Bounds, FocusHandle, ImageSource, ObjectFit, Pixels, Point, RenderImage,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowOptions, canvas, div,
    img, prelude::*, px, rgb, size,
};
use servo::{
    ClipboardAction, Code, CreateNewWebViewRequest, Cursor, DeviceIntPoint, DeviceIntRect,
    DevicePoint, EmbedderControl, EmbedderControlId, EventLoopWaker, InputEvent, Key, KeyState,
    KeyboardEvent, LoadStatus, Location, Modifiers, MouseButton, MouseButtonAction,
    MouseButtonEvent, MouseLeftViewportEvent, MouseMoveEvent, NamedKey, PermissionRequest,
    RenderingContext, RgbaImage, Servo, ServoBuilder, SoftwareRenderingContext, WebView,
    WebViewBuilder, WebViewDelegate, WebViewId, WheelDelta, WheelEvent, WheelMode,
};
use url::Url;

#[derive(Clone)]
struct BrowserWake(Sender<()>);

impl EventLoopWaker for BrowserWake {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }

    fn wake(&self) {
        let _ = self.0.try_send(());
    }
}

#[derive(Default)]
struct PageEvents {
    frame_ready: Cell<bool>,
    diagnostics: bool,
    tabs: RefCell<tab_events::TabEvents<WebViewId>>,
    crash_changed: Cell<bool>,
    document_revisions: RefCell<HashMap<WebViewId, u64>>,
    cursor: Cell<Cursor>,
    title: RefCell<Option<Option<String>>>,
    favicon_changed: Cell<bool>,
    requests: Requests,
}

impl PageEvents {
    fn bump_document(&self, page: WebViewId) {
        let mut revisions = self.document_revisions.borrow_mut();
        let rev = revisions.entry(page).or_default();
        *rev = rev.wrapping_add(1);
    }
    fn document_revision(&self, page: WebViewId) -> u64 {
        self.document_revisions
            .borrow()
            .get(&page)
            .copied()
            .unwrap_or_default()
    }
}

impl WebViewDelegate for PageEvents {
    fn show_console_message(&self, page: WebView, level: servo::ConsoleLogLevel, message: String) {
        if matches!(level, servo::ConsoleLogLevel::Error) {
            network::report(false, 0, network::console_class(&message));
        }
        if self.diagnostics
            && matches!(
                level,
                servo::ConsoleLogLevel::Error | servo::ConsoleLogLevel::Warn
            )
        {
            let host = page.url().and_then(|url| url.host_str().map(str::to_owned));
            eprintln!(
                "[Servo {level:?} {}] {message}",
                host.as_deref().unwrap_or("page")
            );
        }
    }

    fn notify_crashed(&self, page: WebView, reason: String, _: Option<String>) {
        eprintln!("Servo page failed: {reason}");
        self.tabs.borrow_mut().crashed.insert(page.id());
        self.crash_changed.set(true);
        diagnostics::record("webview_crash", format_args!("view={:?}", page.id()));
        self.bump_document(page.id());
    }

    fn notify_new_frame_ready(&self, _: WebView) {
        self.frame_ready.set(true);
    }

    fn notify_history_changed(&self, page: WebView, _: Vec<Url>, _: usize) {
        self.tabs.borrow_mut().navigated.insert(page.id());
        diagnostics::record("history_changed", format_args!("view={:?}", page.id()));
        self.bump_document(page.id());
    }

    fn notify_favicon_changed(&self, _: WebView) {
        self.favicon_changed.set(true);
    }

    fn notify_cursor_changed(&self, _: WebView, cursor: Cursor) {
        self.cursor.set(cursor);
    }

    fn notify_page_title_changed(&self, _: WebView, title: Option<String>) {
        *self.title.borrow_mut() = Some(title);
    }

    fn notify_load_status_changed(&self, page: WebView, status: LoadStatus) {
        let id = page.id();
        let mut tabs = self.tabs.borrow_mut();
        tabs.load_changed.insert(id);
        if matches!(status, LoadStatus::Complete) {
            tabs.completed.insert(id);
            navigation::localize_home(&page);
        } else {
            tabs.completed.remove(&id);
            self.bump_document(id);
        }
        diagnostics::record("load", format_args!("view={id:?} state={status:?}"));
    }

    fn show_embedder_control(&self, page: WebView, control: EmbedderControl) {
        self.requests.push(Request::Control(page.id(), control));
    }

    fn hide_embedder_control(&self, _: WebView, id: EmbedderControlId) {
        self.requests.push(Request::Hide(id));
    }

    fn request_create_new(&self, _: WebView, request: CreateNewWebViewRequest) {
        self.requests.push(Request::Popup(request));
    }

    fn notify_closed(&self, page: WebView) {
        self.requests.push(Request::Closed(page));
    }

    fn request_permission(&self, _: WebView, request: PermissionRequest) {
        self.requests.push(Request::Permission(request));
    }
}

struct Preview {
    page: WebView,
    servo: Servo,
    surface: Rc<dyn RenderingContext>,
    /// The zero-copy path: Servo draws into IOSurfaces GPUI samples directly.
    #[cfg(target_os = "macos")]
    gpu: Option<Rc<gpu_surface::IoSurfaceRenderingContext>>,
    #[cfg(target_os = "macos")]
    gpu_frame: Option<core_video::pixel_buffer::CVPixelBuffer>,
    stats: Option<FrameStats>,
    events: Rc<PageEvents>,
    wakes: BrowserWake,
    bounds: Bounds<Pixels>,
    scale: f32,
    frame: Option<Arc<RenderImage>>,
    #[cfg(target_os = "windows")]
    frame_owner: Option<WebViewId>,
    #[cfg(target_os = "windows")]
    resource_usage: Option<resource_usage::Usage>,
    #[cfg(target_os = "windows")]
    _resource_task: gpui::Task<()>,
    composition: Option<String>,
    /// Every tab; `page` is always `tabs[active].page`.
    tabs: Vec<Tab>,
    active: usize,
    menu: settings_menu::SettingsMenu,
    assistant_open: bool,
    assistant_mode: assistant_mode::AssistantMode,
    #[cfg(windows)]
    prefer_webview2: bool,
    assistant: assistant::Assistant,
    tab_scroll: gpui::ScrollHandle,
    compact_tabs: bool,
    /// The Ctrl-Tab switcher, with the tab it would switch to.
    switcher: Option<usize>,
    /// Page pictures Servo finished taking, for tab thumbnails.
    shots: Rc<RefCell<Vec<(WebViewId, RgbaImage)>>>,
    /// `GPU_BROWSER_UI=switcher`: tabs still to show once each before opening it.
    debug_tour: Option<Vec<usize>>,
    /// When a picture of the tab in front was last asked for and hasn't come.
    picture_asked: Cell<Option<std::time::Instant>>,
    control: Option<Control>,
    selection_assistant: Option<selection_menu::SelectionAssistant>,
    permission: Option<PermissionRequest>,
    /// The focused text field, for placing IME candidates.
    ime: Option<(EmbedderControlId, DeviceIntRect)>,
    probe: Option<String>,
    focus: FocusHandle,
    address_bar: gpui::Entity<AddressBar>,
    _pump: gpui::Task<()>,
    _page_blur: gpui::Subscription,
}

impl Preview {
    fn new(
        url: Url,
        startup: ServoStartup,
        #[cfg(windows)] prefer_webview2: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let ServoStartup {
            frames,
            servo,
            wakes,
            recv,
        } = startup;
        let diagnostics = std::env::var_os("GPU_BROWSER_DIAGNOSTICS").is_some();
        if diagnostics {
            servo.setup_logging();
        }
        let events = Rc::new(PageEvents {
            diagnostics,
            ..Default::default()
        });
        let scale = window.scale_factor();
        let surface: Rc<dyn RenderingContext> = match &frames {
            Frames::Copy(surface) => surface.clone(),
            #[cfg(target_os = "macos")]
            Frames::Gpu(surface) => surface.clone(),
        };
        #[cfg(windows)]
        let web = prefer_webview2
            .then(|| compat::Embedded::new(window, &url, &wakes))
            .flatten();
        let initial = url.clone();
        #[cfg(windows)]
        let initial = if web.is_some() {
            Url::parse("about:blank").unwrap()
        } else {
            initial
        };
        let page = WebViewBuilder::new(&servo, surface.clone())
            .url(initial)
            .hidpi_scale_factor(euclid::Scale::new(scale))
            .delegate(events.clone())
            .build();
        page.show();

        let weak = cx.entity().downgrade();
        let timer = cx.background_executor().clone();
        let pump = window.spawn(cx, async move |cx| {
            let mut animating = false;
            while wait_for_servo(&recv, &timer, animating).await {
                let result =
                    cx.update(|window, cx| weak.update(cx, |preview, cx| preview.pump(window, cx)));
                match result {
                    Ok(Ok(active)) => animating = active,
                    // WebView2 can dispatch UI work while its creation is on
                    // the stack and GPUI is borrowed. Keep the pending pump.
                    Err(error) if error.is::<std::cell::BorrowMutError>() => {
                        animating = true;
                    }
                    _ => break,
                }
            }
        });
        wakes.wake();

        let weak = cx.entity().downgrade();
        let address_bar = cx.new(|cx| {
            AddressBar::new(
                &url,
                cx.focus_handle(),
                move |input, window, cx| {
                    let _ = weak.update(cx, |preview, cx| preview.navigate(input, window, cx));
                },
                window,
                cx,
            )
        });
        let focus = cx.focus_handle();
        window.focus(&focus);
        page.set_focused(true);
        let page_blur = cx.on_blur(&focus, window, |this, _, _| {
            this.cancel_composition();
            this.page.set_focused(false);
            this.wakes.wake();
        });

        Self {
            page: page.clone(),
            servo,
            surface,
            #[cfg(target_os = "macos")]
            gpu: match frames {
                Frames::Gpu(gpu) => Some(gpu),
                Frames::Copy(_) => None,
            },
            #[cfg(target_os = "macos")]
            gpu_frame: None,
            stats: std::env::var_os("GPU_BROWSER_STATS").map(|_| FrameStats::default()),
            events,
            wakes,
            bounds: Bounds::default(),
            scale,
            frame: None,
            #[cfg(target_os = "windows")]
            frame_owner: None,
            #[cfg(target_os = "windows")]
            resource_usage: None,
            #[cfg(target_os = "windows")]
            _resource_task: Self::track_resource_usage(window, cx),
            composition: None,
            tabs: vec![Tab {
                #[cfg(windows)]
                web,
                ..Tab::new(page.clone())
            }],
            active: 0,
            menu: Default::default(),
            assistant_open: false,
            assistant_mode: assistant_mode::AssistantMode::new(
                assistant::mode_path().is_none_or(|path| assistant_mode::load(&path)),
            ),
            #[cfg(windows)]
            prefer_webview2,
            assistant: assistant::Assistant::new(window, cx),
            tab_scroll: gpui::ScrollHandle::new(),
            compact_tabs: false,
            switcher: None,
            shots: Rc::default(),
            debug_tour: None,
            picture_asked: Cell::new(None),
            control: None,
            selection_assistant: None,
            permission: None,
            ime: None,
            probe: std::env::var("GPU_BROWSER_EVAL").ok(),
            focus,
            address_bar,
            _pump: pump,
            _page_blur: page_blur,
        }
    }

    fn pump(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.servo.spin_event_loop();
        let mut active_navigation_started = false;
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            if tab.pending_initial_navigation.is_some()
                && tab.page.url().is_some()
                && let Some(url) = tab.pending_initial_navigation.take()
            {
                tab.page.load(url);
                self.wakes.wake();
                active_navigation_started |= index == self.active;
            }
        }
        #[cfg(windows)]
        self.sync_web(window, cx);
        self.invalidate_selection_assistant(cx);
        if self.assistant_open {
            self.sync_assistant_page(cx);
        }
        let (navigated, loaded, load_changed) =
            self.events.tabs.borrow_mut().take_active(self.page.id());
        if self.events.crash_changed.replace(false) || load_changed {
            cx.notify();
        }
        if navigated && !self.embedded() && !active_navigation_started {
            if let Some(url) = self.page.url() {
                self.address_bar
                    .update(cx, |bar, cx| bar.update_url(&url, window, cx));
            }
            cx.notify();
        }
        if self.events.title.take().is_some() {
            window.set_window_title(&self.tabs[self.active].title());
            cx.notify();
        }
        if loaded && !self.embedded() && !active_navigation_started {
            self.run_probe();
            self.capture_thumbnail();
            cx.notify();
        }
        // Servo can drop a picture asked for while a tab is just coming to
        // the front; ask again if none came within a second.
        if self
            .picture_asked
            .get()
            .is_some_and(|asked| asked.elapsed() > Duration::from_millis(1000))
        {
            self.capture_thumbnail();
        }
        if self.tabs[self.active].thumbnail.is_some()
            && self.picture_asked.get().is_none()
            && let Some(tour) = &mut self.debug_tour
        {
            match tour.pop() {
                Some(next) => self.select_tab(next, window, cx),
                None => {
                    self.debug_tour = None;
                    self.switcher = Some((self.active + 1) % self.tabs.len());
                    cx.notify();
                }
            }
        }
        if self.events.favicon_changed.replace(false) {
            for tab in &mut self.tabs {
                #[cfg(windows)]
                if tab.web.is_some() {
                    continue;
                }
                tab.favicon = chrome::favicon(&tab.page);
            }
            cx.notify();
        }
        for (id, picture) in self.shots.take() {
            // Servo pictures whatever is on screen, so a picture only belongs
            // to the tab that is still in front when it arrives.
            if id != self.page.id() || self.embedded() {
                continue;
            }
            self.picture_asked.set(None);
            if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.page.id() == id) {
                if let Some(old) = tab.thumbnail.replace(chrome::render_image(picture, 360)) {
                    let _ = window.drop_image(old);
                }
                cx.notify();
            }
        }
        self.handle_requests(window, cx);
        let exists = |id| {
            self.tabs
                .iter()
                .any(|tab| tab.page.id() == id || tab.openers.iter().any(|page| page.id() == id))
        };
        self.events
            .document_revisions
            .borrow_mut()
            .retain(|id, _| exists(*id));
        self.events
            .tabs
            .borrow_mut()
            .crashed
            .retain(|id| exists(*id));
        if self.assistant_open {
            self.sync_assistant_page(cx);
        }
        if self.events.frame_ready.replace(false) && !self.embedded() {
            let started = std::time::Instant::now();
            self.page.paint();
            // Painting drives Servo's refresh driver even while a new
            // browsing context is coming up. Only expose pixels once its
            // initial document has been assigned to the active WebView.
            if self.page.url().is_none() {
                self.surface.present();
                return self.page.animating();
            }
            #[cfg(target_os = "macos")]
            if let Some(gpu) = &self.gpu {
                self.surface.present();
                self.gpu_frame = gpu.frame();
                let surfaces = gpu.allocated.get();
                if let Some(stats) = &mut self.stats {
                    stats.record(started.elapsed(), "gpu", surfaces);
                }
                cx.notify();
                return self.page.animating();
            }
            // Copy the pixels before presenting, which swaps the software buffers.
            let rect = DeviceIntRect::from_origin_and_size(
                DeviceIntPoint::zero(),
                self.surface.size2d().to_i32(),
            );
            if let Some(mut pixels) = self.surface.read_to_image(rect) {
                for pixel in pixels.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
                let image = Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]));
                #[cfg(target_os = "windows")]
                {
                    self.frame_owner = Some(self.page.id());
                }
                if let Some(old) = self.frame.replace(image) {
                    let _ = window.drop_image(old);
                }
                cx.notify();
            }
            self.surface.present();
            if let Some(stats) = &mut self.stats {
                stats.record(started.elapsed(), "copy", 0);
            }
        }
        self.page.animating()
    }

    /// `GPU_BROWSER_EVAL=<script>` runs a script once the first page loads and
    /// prints its result, for checking the engine without clicking around.
    fn run_probe(&mut self) {
        let Some(script) = self.probe.take() else {
            return;
        };
        self.page
            .evaluate_javascript(script, |result| eprintln!("[probe] {result:?}"));
        self.wakes.wake();
    }

    fn navigate(&mut self, input: &str, window: &mut Window, cx: &mut Context<Self>) {
        match resolve_address_bar(input) {
            Ok(url) => self.open(url, window, cx),
            Err(error) => self
                .address_bar
                .update(cx, |bar, cx| bar.show_error(error, cx)),
        }
    }

    fn page_crashed(&self) -> bool {
        !self.embedded() && self.events.tabs.borrow().crashed.contains(&self.page.id())
    }

    fn clear_page_crash(&self) {
        self.events.tabs.borrow_mut().clear_crash(self.page.id());
    }

    fn clear_servo_frame(&mut self, window: &mut Window) {
        if let Some(frame) = self.frame.take() {
            let _ = window.drop_image(frame);
        }
        #[cfg(windows)]
        {
            self.frame_owner = None;
        }
        #[cfg(target_os = "macos")]
        {
            self.gpu_frame = None;
        }
    }

    fn open(&mut self, url: Url, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_page_crash();
        diagnostics::record(
            "navigate",
            format_args!("view={:?} scheme={}", self.page.id(), url.scheme()),
        );
        window.focus(&self.focus);
        self.page.set_focused(true);
        self.address_bar.update(cx, |bar, cx| bar.set_url(&url, cx));
        self.tabs[self.active].pending_initial_navigation = None;
        #[cfg(windows)]
        {
            let was_embedded = self.embedded();
            let prefer_webview2 =
                !self.tabs[self.active].prefer_servo && (self.prefer_webview2 || was_embedded);
            let reuse = self.web_mut().is_some_and(|w| w.navigate(url.clone()));
            if !reuse {
                self.tabs[self.active].web = prefer_webview2
                    .then(|| compat::Embedded::new(window, &url, &self.wakes))
                    .flatten();
                if self.embedded() {
                    self.page.load(Url::parse("about:blank").unwrap());
                }
            }
            if self.embedded() != was_embedded {
                self.clear_servo_frame(window);
            }
            self.events.bump_document(self.page.id());
        }
        if !self.embedded() {
            // Servo drops LoadUrl while the initial browsing context is pending.
            if self.page.url().is_some() {
                self.page.load(url);
            } else {
                self.tabs[self.active].pending_initial_navigation = Some(url);
            }
        }
        self.wakes.wake();
        cx.notify();
    }

    #[cfg(windows)]
    fn can_open_in_webview2(&self) -> bool {
        !self.embedded()
            && compat::available()
            && self.current_url().as_ref().is_some_and(compat::allowed)
    }

    #[cfg(windows)]
    fn open_in_webview2(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.can_open_in_webview2() {
            return false;
        }
        let Some(url) = self.current_url() else {
            return false;
        };
        let Some(web) = compat::Embedded::new(window, &url, &self.wakes) else {
            return false;
        };
        self.control = None;
        self.selection_assistant = None;
        self.permission = None;
        self.cancel_composition();
        self.ime = None;
        self.clear_page_crash();
        self.clear_servo_frame(window);
        self.page.set_focused(false);
        self.page.load(Url::parse("about:blank").unwrap());
        self.tabs[self.active].pending_initial_navigation = None;
        self.tabs[self.active].prefer_servo = false;
        self.tabs[self.active].web = Some(web);
        self.events.bump_document(self.page.id());
        window.focus(&self.focus);
        self.wakes.wake();
        cx.notify();
        true
    }

    #[cfg(windows)]
    fn open_in_servo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut web) = self.tabs[self.active].web.take() else {
            return;
        };
        let _ = web.view.focus_parent();
        web.hide();
        let url = web.url.clone();
        drop(web);
        self.tabs[self.active].prefer_servo = true;
        self.control = None;
        self.selection_assistant = None;
        self.permission = None;
        self.clear_servo_frame(window);
        self.open(url, window, cx);
    }

    fn build_page(&self, url: Url) -> WebView {
        let page = WebViewBuilder::new(&self.servo, self.surface.clone())
            .url(url)
            .hidpi_scale_factor(euclid::Scale::new(self.scale))
            .delegate(self.events.clone())
            .build();
        page.resize(self.surface.size());
        page
    }

    /// Opens a tab and switches to it. Without an address, the address field
    /// takes the keyboard so one can be typed.
    fn new_tab(&mut self, url: Option<Url>, window: &mut Window, cx: &mut Context<Self>) {
        let blank = url.is_none();
        let target = url.unwrap_or_else(home_url);
        #[cfg(windows)]
        let web = (self.prefer_webview2 || (!blank && self.embedded()))
            .then(|| compat::Embedded::new(window, &target, &self.wakes))
            .flatten();
        #[cfg(windows)]
        let target = if web.is_some() {
            Url::parse("about:blank").unwrap()
        } else {
            target
        };
        let page = self.build_page(target);
        self.tabs.push(Tab {
            #[cfg(windows)]
            web,
            ..Tab::new(page)
        });
        self.select_tab(self.tabs.len() - 1, window, cx);
        if blank {
            self.address_bar.update(cx, |bar, cx| bar.clear(cx));
            self.focus_address(window, cx);
        }
    }

    fn select_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        if index != self.active {
            #[cfg(windows)]
            if let Some(web) = self.web_mut() {
                web.hide();
            }
            self.clear_servo_frame(window);
            self.control = None;
            self.selection_assistant = None;
            self.permission = None;
            self.ime = None;
            self.page.hide();
            self.page.set_focused(false);
            self.active = index;
            self.page = self.tabs[index].page.clone();
            self.page.show();
            self.page.resize(self.surface.size());
            diagnostics::record(
                "tab_switch",
                format_args!("view={:?} index={index}", self.page.id()),
            );
            window.set_window_title(&self.tabs[index].title());
            // A fresh picture of the tab now in front, for the switcher.
            self.capture_thumbnail();
        }
        window.focus(&self.focus);
        self.page.set_focused(true);
        let address = self.tabs[index]
            .pending_initial_navigation
            .clone()
            .or_else(|| self.current_url());
        match address {
            Some(url) if url.scheme() != "about" => {
                self.address_bar.update(cx, |bar, cx| bar.set_url(&url, cx))
            }
            _ => self.address_bar.update(cx, |bar, cx| bar.clear(cx)),
        }
        self.wakes.wake();
        self.tab_scroll.scroll_to_item(index);
        if self.assistant_open {
            self.sync_assistant_page(cx);
        }
        cx.notify();
    }

    fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        if self.tabs.len() == 1 {
            // The last tab becomes a fresh one rather than an empty window.
            self.new_tab(None, window, cx);
        }
        let closing_active = index == self.active;
        let tab = self.tabs.remove(index);
        if index < self.active || (closing_active && self.active == self.tabs.len()) {
            self.active = self.active.saturating_sub(1);
        }
        if closing_active {
            tab.page.hide();
            let next = self.active;
            // Make select_tab switch even though `active` already points there.
            self.active = usize::MAX;
            self.page = tab.page.clone();
            self.active_after_close(next, window, cx);
        }
        // Dropping the tab's last handles closes its pages in Servo.
        drop(tab);
        cx.notify();
    }

    fn active_after_close(&mut self, next: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_servo_frame(window);
        self.active = next;
        self.page = self.tabs[next].page.clone();
        self.page.show();
        self.page.resize(self.surface.size());
        self.control = None;
        self.selection_assistant = None;
        self.permission = None;
        self.ime = None;
        window.set_window_title(&self.tabs[next].title());
        self.select_tab(next, window, cx);
    }

    fn focus_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.address_bar.update(cx, |bar, cx| bar.focus(window, cx));
        cx.notify();
    }

    /// Optional startup state for UI screenshots.
    fn debug_ui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(states) = std::env::var("GPU_BROWSER_UI") else {
            return;
        };
        for state in states.split(',') {
            match state.trim() {
                "assistant" => self.toggle_assistant(window, cx),
                "address" => self.focus_address(window, cx),
                "switcher" => {
                    // Visit each tab first so the switcher has their pictures.
                    self.debug_tour = Some(
                        (0..self.tabs.len())
                            .filter(|&i| i != self.active)
                            .rev()
                            .collect(),
                    );
                }
                _ => {}
            }
        }
    }

    /// Asks Servo for a picture of the tab in front, for the switcher.
    fn capture_thumbnail(&self) {
        #[cfg(windows)]
        if let Some(web) = self.web() {
            web.snapshot(&self.wakes);
            return;
        }
        self.picture_asked.set(Some(std::time::Instant::now()));
        // Make sure the pump runs again to check on it.
        let wakes = self.wakes.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(1100));
            wakes.wake();
        });
        let shots = self.shots.clone();
        let wakes = self.wakes.clone();
        let id = self.page.id();
        self.page.take_screenshot(None, move |result| match result {
            Ok(picture) => {
                shots.borrow_mut().push((id, picture));
                wakes.wake();
            }
            Err(error) => log::warn!("No tab picture: {error:?}"),
        });
        self.wakes.wake();
    }

    /// Browser shortcuts, taken before the page or address field sees them.
    fn shortcut(
        &mut self,
        keys: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let command = navigation::shortcut(keys.modifiers);
        let count = self.tabs.len();
        match keys.key.as_str() {
            "tab" if keys.modifiers.control => {
                let from = self.switcher.unwrap_or(self.active);
                if self.switcher.is_none() {
                    self.capture_thumbnail();
                }
                let to = if keys.modifiers.shift {
                    (from + count - 1) % count
                } else {
                    (from + 1) % count
                };
                self.switcher = Some(to);
                cx.notify();
            }
            "escape" if self.menu.open => {
                self.menu.open = false;
                cx.notify();
            }
            "escape" if self.switcher.is_some() => {
                self.switcher = None;
                cx.notify();
            }
            "escape" if self.selection_assistant.is_some() => {
                self.close_selection_assistant(window, cx)
            }
            "enter" if self.switcher.is_some() => {
                let to = self.switcher.take().unwrap_or(self.active);
                self.select_tab(to, window, cx);
            }
            "t" if command => self.new_tab(None, window, cx),
            "w" if command => self.close_tab(self.active, window, cx),
            "j" if command && keys.modifiers.shift => self.toggle_assistant(window, cx),
            "l" if command => self.focus_address(window, cx),
            "r" if command => {
                self.clear_page_crash();
                diagnostics::record("reload", format_args!("view={:?}", self.page.id()));
                self.reload();
                self.wakes.wake();
            }
            "[" if command && self.can_go_back() => {
                self.clear_page_crash();
                self.go_back();
                self.wakes.wake();
            }
            "]" if command && self.can_go_forward() => {
                self.clear_page_crash();
                self.go_forward();
                self.wakes.wake();
            }
            digit
                if command
                    && digit.len() == 1
                    && ('1'..='9').contains(&digit.chars().next().unwrap()) =>
            {
                let n: usize = digit.parse().unwrap();
                // ⌘9 is the last tab, as in other browsers.
                let index = if n == 9 {
                    count - 1
                } else {
                    (n - 1).min(count - 1)
                };
                self.select_tab(index, window, cx);
            }
            _ => return false,
        }
        true
    }

    fn resize(&mut self, bounds: Bounds<Pixels>, scale: f32) {
        self.bounds = bounds;
        if self.scale != scale {
            self.scale = scale;
            self.page.set_hidpi_scale_factor(euclid::Scale::new(scale));
            self.wakes.wake();
        }
        let physical_size = PhysicalSize::new(
            (f32::from(bounds.size.width) * scale).round().max(1.) as u32,
            (f32::from(bounds.size.height) * scale).round().max(1.) as u32,
        );
        if self.surface.size() != physical_size {
            self.page.resize(physical_size);
            self.wakes.wake();
        }
    }

    fn point(&self, position: Point<Pixels>) -> DevicePoint {
        let local = position - self.bounds.origin;
        DevicePoint::new(
            f32::from(local.x) * self.scale,
            f32::from(local.y) * self.scale,
        )
    }

    fn mouse_button(
        &mut self,
        action: MouseButtonAction,
        button: gpui::MouseButton,
        position: Point<Pixels>,
        window: &mut Window,
    ) {
        let button = match button {
            gpui::MouseButton::Left => MouseButton::Primary,
            gpui::MouseButton::Right => MouseButton::Secondary,
            gpui::MouseButton::Middle => MouseButton::Auxiliary,
            // Like other browsers, the side buttons go back and forward.
            gpui::MouseButton::Navigate(direction) => {
                if action == MouseButtonAction::Up {
                    match direction {
                        gpui::NavigationDirection::Back if self.can_go_back() => self.go_back(),
                        gpui::NavigationDirection::Forward if self.can_go_forward() => {
                            self.go_forward()
                        }
                        _ => return,
                    };
                    self.wakes.wake();
                }
                return;
            }
        };
        if action == MouseButtonAction::Down {
            window.focus(&self.focus);
            self.page.set_focused(true);
        }
        self.input(InputEvent::MouseButton(MouseButtonEvent::new(
            action,
            button,
            self.point(position).into(),
        )));
    }

    fn input(&self, event: InputEvent) {
        self.page.notify_input_event(event);
        self.wakes.wake();
    }

    fn key(&self, keystroke: &gpui::Keystroke, state: KeyState, repeat: bool) {
        let key = match keystroke.key.as_str() {
            "backspace" => Key::Named(NamedKey::Backspace),
            "delete" => Key::Named(NamedKey::Delete),
            "enter" => Key::Named(NamedKey::Enter),
            "escape" => Key::Named(NamedKey::Escape),
            "tab" => Key::Named(NamedKey::Tab),
            "left" => Key::Named(NamedKey::ArrowLeft),
            "right" => Key::Named(NamedKey::ArrowRight),
            "up" => Key::Named(NamedKey::ArrowUp),
            "down" => Key::Named(NamedKey::ArrowDown),
            "pageup" => Key::Named(NamedKey::PageUp),
            "pagedown" => Key::Named(NamedKey::PageDown),
            "home" => Key::Named(NamedKey::Home),
            "end" => Key::Named(NamedKey::End),
            "space" => Key::Character(" ".into()),
            f if f.len() > 1 && f.starts_with('f') && f[1..].parse::<u8>().is_ok() => {
                match f.to_ascii_uppercase().parse() {
                    Ok(named) => Key::Named(named),
                    Err(_) => return,
                }
            }
            fallback => match keystroke.key_char.as_deref() {
                Some(text) => Key::Character(text.into()),
                None if fallback.chars().count() == 1 => Key::Character(fallback.into()),
                None => return,
            },
        };
        self.input(InputEvent::Keyboard(KeyboardEvent::new_without_event(
            state,
            key,
            code(&keystroke.key),
            Location::Standard,
            modifiers(keystroke.modifiers),
            repeat,
            false,
        )));
    }
}

/// The physical key, for pages that read `KeyboardEvent.code`. GPUI reports
/// keys by their unshifted US-layout name.
fn code(key: &str) -> Code {
    let name = match key {
        "backspace" => "Backspace",
        "delete" => "Delete",
        "enter" => "Enter",
        "escape" => "Escape",
        "tab" => "Tab",
        "space" => "Space",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "home" => "Home",
        "end" => "End",
        "-" => "Minus",
        "=" => "Equal",
        "[" => "BracketLeft",
        "]" => "BracketRight",
        "\\" => "Backslash",
        ";" => "Semicolon",
        "'" => "Quote",
        "`" => "Backquote",
        "," => "Comma",
        "." => "Period",
        "/" => "Slash",
        k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphabetic() => {
            return format!("Key{}", k.to_ascii_uppercase())
                .parse()
                .unwrap_or(Code::Unidentified);
        }
        k if k.len() == 1 && k.as_bytes()[0].is_ascii_digit() => {
            return format!("Digit{k}").parse().unwrap_or(Code::Unidentified);
        }
        f if f.len() > 1 && f.starts_with('f') => {
            return f.to_ascii_uppercase().parse().unwrap_or(Code::Unidentified);
        }
        _ => return Code::Unidentified,
    };
    name.parse().unwrap_or(Code::Unidentified)
}

/// How Servo's frames reach GPUI.
enum Frames {
    /// Software rendering, read back and uploaded as an image each frame.
    Copy(Rc<SoftwareRenderingContext>),
    /// GPU rendering into IOSurfaces that GPUI draws directly.
    #[cfg(target_os = "macos")]
    Gpu(Rc<gpu_surface::IoSurfaceRenderingContext>),
}

struct ServoStartup {
    frames: Frames,
    servo: Servo,
    wakes: BrowserWake,
    recv: Receiver<()>,
}

impl ServoStartup {
    fn new() -> Result<Self, String> {
        let frames = Frames::new()?;
        let (send, recv) = async_channel::bounded(1);
        let wakes = BrowserWake(send);
        let servo = build_servo(&wakes);
        Ok(Self {
            frames,
            servo,
            wakes,
            recv,
        })
    }
}

impl Frames {
    fn new() -> Result<Self, String> {
        #[cfg(all(windows, feature = "windows-angle"))]
        {
            let executable = std::env::current_exe().map_err(|error| error.to_string())?;
            if executable.parent().is_none_or(|directory| {
                ["libEGL.dll", "libGLESv2.dll"]
                    .iter()
                    .any(|name| !directory.join(name).is_file())
            }) {
                return Err(language::translate(
                    "Для сборки ANGLE нужны libEGL.dll и libGLESv2.dll рядом с Lumo.exe.",
                )
                .to_owned());
            }
        }
        #[cfg(target_os = "macos")]
        if std::env::var_os("GPU_BROWSER_COPY").is_none() {
            match gpu_surface::IoSurfaceRenderingContext::new(PhysicalSize::new(1, 1)) {
                Ok(gpu) => return Ok(Frames::Gpu(Rc::new(gpu))),
                Err(error) => {
                    eprintln!("GPU frames unavailable ({error:?}); copying frames instead")
                }
            }
        }
        let surface = SoftwareRenderingContext::new(PhysicalSize::new(1, 1))
            .map_err(|error| format!("{} {error:?}",language::translate("Не удалось запустить графическую подсистему Servo. Проверьте поддержку графики или обновите драйвер.")))?;
        diagnostics::record(
            "renderer_ready",
            format_args!(
                "software_surface=true angle={}",
                cfg!(all(windows, feature = "windows-angle"))
            ),
        );
        Ok(Frames::Copy(Rc::new(surface)))
    }
}

/// `GPU_BROWSER_STATS=1` prints how long each frame took to get from Servo to
/// GPUI (painting plus handing over), averaged over 60 frames.
#[derive(Default)]
struct FrameStats {
    frames: u32,
    total: Duration,
    worst: Duration,
}

impl FrameStats {
    fn record(&mut self, took: Duration, path: &str, surfaces: u64) {
        self.frames += 1;
        self.total += took;
        self.worst = self.worst.max(took);
        if self.frames == 60 {
            eprintln!(
                "[frames] {path}: avg {:.2} ms, worst {:.2} ms over 60 frames{}",
                self.total.as_secs_f64() * 1000. / 60.,
                self.worst.as_secs_f64() * 1000.,
                if surfaces > 0 {
                    format!(", {surfaces} IOSurfaces made so far")
                } else {
                    String::new()
                },
            );
            *self = Self::default();
        }
    }
}

async fn wait_for_servo(
    recv: &Receiver<()>,
    executor: &gpui::BackgroundExecutor,
    animating: bool,
) -> bool {
    if animating {
        futures_lite::future::race(async { recv.recv().await.is_ok() }, async {
            executor.timer(Duration::from_millis(16)).await;
            true
        })
        .await
    } else {
        recv.recv().await.is_ok()
    }
}

fn modifiers(keys: gpui::Modifiers) -> Modifiers {
    let mut flags = Modifiers::empty();
    flags.set(Modifiers::SHIFT, keys.shift);
    flags.set(Modifiers::CONTROL, keys.control);
    flags.set(Modifiers::ALT, keys.alt);
    flags.set(Modifiers::META, keys.platform);
    flags
}

impl Render for Preview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let input_view = entity.clone();
        let focus = self.focus.clone();
        #[cfg(target_os = "macos")]
        let gpu_frame = self.gpu_frame.clone();
        #[cfg(target_os = "macos")]
        let has_frame = self.frame.is_some() || self.gpu_frame.is_some();
        #[cfg(not(target_os = "macos"))]
        let has_frame = self.frame.is_some();
        let surface = canvas(
            move |bounds, window, cx| {
                entity.update(cx, |this, _| {
                    #[cfg(windows)]
                    {
                        let docked = this.assistant_open;
                        let covered = this.switcher.is_some();
                        let menu = this.menu.open || this.selection_assistant.is_some();
                        let notice = this.shows_reply_notice();
                        let assistant = this.assistant_mode.enabled();
                        if let Some(web) = this.web_mut() {
                            web.set_assistant(assistant);
                            web.place(
                                bounds,
                                window.scale_factor(),
                                docked,
                                covered,
                                [menu, notice],
                            );
                            this.bounds = bounds;
                            return;
                        }
                    }
                    this.resize(bounds, window.scale_factor());
                });
            },
            move |bounds, _, window, cx| {
                #[cfg(target_os = "macos")]
                if let Some(frame) = gpu_frame.clone() {
                    window.paint_rounded_surface(bounds, px(0.), frame);
                }
                window.handle_input(
                    &focus,
                    gpui::ElementInputHandler::new(bounds, input_view),
                    cx,
                );
            },
        )
        .absolute()
        .size_full();

        // The workspace's overflow clip is rectangular. Round the frame image
        // itself, and leave its assistant-side edge square when docked.
        let right_radius = if self.assistant_open {
            px(0.)
        } else {
            WORKSPACE_INNER_RADIUS
        };
        let page = div()
            .id("servo-page")
            .track_focus(&self.focus)
            .relative()
            .size_full()
            .overflow_hidden()
            .text_color(chrome::ink())
            .child(surface)
            .when_some(
                self.frame.clone().filter(|_| !self.embedded()),
                |view, frame| {
                    view.child(
                        img(ImageSource::Render(frame))
                            .size_full()
                            .rounded_bl(WORKSPACE_INNER_RADIUS)
                            .rounded_br(right_radius)
                            .object_fit(ObjectFit::Fill),
                    )
                },
            )
            .when(self.page_crashed(), |view| {
                view.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .bg(rgb(0x403031))
                        .p_3()
                        .child(crate::language::translate(
                            "Страница закрылась с ошибкой. Обновите её или введите другой адрес.",
                        )),
                )
            })
            .when(
                !self.embedded() && !has_frame && !self.page_crashed(),
                |view| {
                    view.child(
                        div()
                            .p_4()
                            .text_color(chrome::muted())
                            .child(crate::language::translate("Запуск Servo…")),
                    )
                },
            )
            .when(!self.page_crashed() && self.is_loading(), |view| {
                view.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(2.))
                        .rounded_full()
                        .bg(chrome::accent()),
                )
            })
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, _| {
                this.input(InputEvent::MouseMove(MouseMoveEvent::new(
                    this.point(event.position).into(),
                )));
            }))
            .cursor(controls::cursor_style(self.events.cursor.get()))
            .on_hover(cx.listener(|this, hovered: &bool, _, _| {
                if !hovered {
                    this.input(InputEvent::MouseLeftViewport(MouseLeftViewportEvent {
                        focus_moving_to_another_iframe: false,
                    }));
                }
            }))
            .on_scroll_wheel(cx.listener(|this, event: &gpui::ScrollWheelEvent, _, _| {
                let delta = event.delta.pixel_delta(px(40.)) * this.scale;
                if delta.x == px(0.) && delta.y == px(0.) {
                    return;
                }
                // Both GPUI and Servo use positive deltas for scrolling up/left.
                // Servo's compositor applies them in device pixels.
                this.input(InputEvent::Wheel(WheelEvent::new(
                    WheelDelta {
                        x: f64::from(delta.x),
                        y: f64::from(delta.y),
                        z: 0.,
                        mode: WheelMode::DeltaPixel,
                    },
                    this.point(event.position).into(),
                )));
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                let keys = &event.keystroke;
                if this.control_key(&keys.key, cx) {
                    cx.stop_propagation();
                } else if let Some(action) = navigation::shortcut(keys.modifiers)
                    .then(|| match keys.key.as_str() {
                        "c" => Some(ClipboardAction::Copy),
                        "x" => Some(ClipboardAction::Cut),
                        "v" => Some(ClipboardAction::Paste),
                        _ => None,
                    })
                    .flatten()
                {
                    // Servo's clipboard delegate does the copying, and the page
                    // sees real copy/cut/paste events.
                    this.input(InputEvent::EditingAction(action));
                    cx.stop_propagation();
                } else {
                    this.key(keys, KeyState::Down, event.is_held);
                    // Servo already handles printable key events. Avoid a second
                    // insertion through the platform input handler.
                    if keys.key_char.is_some() {
                        cx.stop_propagation();
                    }
                }
            }))
            .on_key_up(cx.listener(|this, event: &gpui::KeyUpEvent, _, _| {
                this.key(&event.keystroke, KeyState::Up, false);
            }));
        let mut page = page;
        for button in [
            gpui::MouseButton::Left,
            gpui::MouseButton::Right,
            gpui::MouseButton::Middle,
            gpui::MouseButton::Navigate(gpui::NavigationDirection::Back),
            gpui::MouseButton::Navigate(gpui::NavigationDirection::Forward),
        ] {
            page = page
                .on_mouse_down(
                    button,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                        if this.selection_assistant.take().is_some() {
                            cx.notify();
                        }
                        this.mouse_button(MouseButtonAction::Down, button, event.position, window);
                    }),
                )
                .on_mouse_up(
                    button,
                    cx.listener(move |this, event: &gpui::MouseUpEvent, window, _| {
                        this.mouse_button(MouseButtonAction::Up, button, event.position, window);
                    }),
                );
        }
        let (tabs, toolbar) = self.browser_chrome(cx);
        let assistant = self.animated_assistant(window, cx);
        let overlays = self.overlays(window, cx);
        let selection_assistant = self.selection_assistant_overlay(window, cx);
        let reply_notice = self.reply_notice(window, cx);
        let switcher = self.switcher.map(|selected| self.switcher(selected, cx));
        div()
            .id("window")
            .relative()
            .size_full()
            .bg(chrome::frame_bg())
            .font_family("Arimo")
            .text_color(chrome::ink())
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if this.shortcut(&event.keystroke, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_modifiers_changed(cx.listener(
                |this, event: &gpui::ModifiersChangedEvent, window, cx| {
                    // Letting go of Ctrl picks the highlighted tab, as in other browsers.
                    if !event.modifiers.control
                        && let Some(to) = this.switcher.take()
                    {
                        this.select_tab(to, window, cx);
                    }
                },
            ))
            .flex()
            .flex_col()
            .child(tabs)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .mx(FRAME)
                    .mb(FRAME)
                    .rounded(WORKSPACE_RADIUS)
                    .border_1()
                    .border_color(chrome::border())
                    .overflow_hidden()
                    .bg(chrome::panel_bg())
                    .child(toolbar)
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_1()
                            .min_h_0()
                            .child(div().flex_1().min_w_0().h_full().child(page))
                            .children(assistant)
                            .children(reply_notice),
                    ),
            )
            .children(selection_assistant)
            .children(overlays)
            .children(switcher)
            .when(self.menu.open, |root| {
                let mut backdrop = div()
                    .id("settings-backdrop")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .occlude();
                for button in [gpui::MouseButton::Left, gpui::MouseButton::Right] {
                    backdrop = backdrop.on_mouse_down(
                        button,
                        cx.listener(|this, _, _, cx| {
                            this.menu.open = false;
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    );
                }
                root.child(backdrop)
                    .child(self.settings_overlay(window, cx))
            })
    }
}

fn build_servo(wakes: &BrowserWake) -> Servo {
    network::install();
    let mut prefs = servo::Preferences::default();
    // Sites use IntersectionObserver to initialize and lazy-load visible content.
    prefs.dom_intersection_observer_enabled = true;
    #[cfg(all(windows, not(feature = "windows-angle")))]
    driver::configure(&mut prefs);
    // A/B test the JavaScript engine without changing default behavior.
    let no_jit = std::env::var_os("LUMO_DIAG_NO_JIT").as_deref() == Some(std::ffi::OsStr::new("1"));
    prefs.js_disable_jit = no_jit;
    diagnostics::record("js_engine", format_args!("jit_disabled={no_jit}"));
    ServoBuilder::default()
        .preferences(prefs)
        .opts(servo::Opts {
            multiprocess: true,
            hard_fail: false,
            ..Default::default()
        })
        .event_loop_waker(Box::new(wakes.clone()))
        .build()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let started = std::time::Instant::now();
    let mut args = std::env::args().skip(1);
    let address = args.next();
    let content_process = address.as_deref() == Some("--content-process");
    diagnostics::init(content_process);
    if !content_process {
        language::init();
    }
    rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .map_err(|_| "Could not install the TLS crypto provider")?;

    if content_process {
        let token = args.next().ok_or("Missing Servo content process token")?;
        let report = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // Servo forwards errors logged during a script panic to the parent process.
            log::error!("{info}");
            report(info);
        }));
        #[cfg(windows)]
        resource_usage::watch_browser_exit();
        servo::run_content_process(token);
        diagnostics::record(
            "content_exit",
            format_args!("reason=returned code=0x00000000"),
        );
        return Ok(());
    }
    #[cfg(any(debug_assertions, feature = "diagnostic"))]
    if address.as_deref() == Some("--check-load") {
        return load_check::run(parse_address(&args.next().ok_or("missing URL")?)?);
    }
    #[cfg(all(windows, any(debug_assertions, feature = "diagnostic")))]
    if address.as_deref() == Some("--check-litert") {
        let library = args.next().ok_or("missing LiteRT-LM DLL path")?;
        let model = args.next().ok_or("missing .litertlm model path")?;
        return litert_cpu::check(std::path::Path::new(&library), std::path::Path::new(&model))
            .map_err(Into::into);
    }
    #[cfg(all(windows, any(debug_assertions, feature = "diagnostic")))]
    if address.as_deref() == Some("--check-embedded-model") {
        return local_model::check(&args.next().ok_or("missing CPU/GPU backend")?)
            .map_err(Into::into);
    }
    #[cfg(all(windows, any(debug_assertions, feature = "diagnostic")))]
    if matches!(
        address.as_deref(),
        Some("--check-browser" | "--check-compat" | "--check-fallback" | "--check-default")
    ) {
        let url = parse_address(&args.next().ok_or("missing URL")?)?;
        let more = args.map(|s| parse_address(&s)).collect::<Result<_, _>>()?;
        return run_browser(url, more, address.as_deref(), started);
    }
    let url = match address {
        Some(address) if address == "--demo" => demo_url(),
        Some(address) => parse_address(&address)?,
        None => home_url(),
    };
    // Further addresses open as more tabs.
    let more: Vec<Url> = args.map(|a| parse_address(&a)).collect::<Result<_, _>>()?;

    run_browser(url, more, None, started)
}

fn run_browser(
    url: Url,
    more: Vec<Url>,
    check_mode: Option<&str>,
    started: std::time::Instant,
) -> Result<(), Box<dyn std::error::Error>> {
    let check = check_mode.is_some();
    #[cfg(windows)]
    let check_fallback = check_mode == Some("--check-fallback");
    #[cfg(windows)]
    let prefer_webview2 = match check_mode {
        Some("--check-compat") => true,
        Some("--check-default") | None => compat::available(),
        Some(_) => false,
    };
    Application::new()
        .with_assets(icons::Icons)
        .run(move |cx: &mut App| {
            let arimo: [&'static [u8]; 4] = [
                include_bytes!("../assets/arimo/Arimo-Regular.ttf"),
                include_bytes!("../assets/arimo/Arimo-Bold.ttf"),
                include_bytes!("../assets/arimo/Arimo-Italic.ttf"),
                include_bytes!("../assets/arimo/Arimo-BoldItalic.ttf"),
            ];
            if let Err(err) = cx
                .text_system()
                .add_fonts(arimo.into_iter().map(std::borrow::Cow::Borrowed).collect())
            {
                eprintln!("Could not register Arimo: {err:#}");
            }

            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    diagnostics::record("last_window_closed", format_args!(""));
                    cx.quit();
                }
            })
            .detach();
            cx.on_app_quit(|_| {
                diagnostics::record("app_quit", format_args!(""));
                std::future::ready(())
            })
            .detach();

            #[cfg(windows)]
            let startup = if check_fallback {
                Err("diagnostic: forced Servo startup failure".to_owned())
            } else {
                // Only catch unwinding during Servo setup, before GPUI creates its view.
                std::panic::catch_unwind(ServoStartup::new).unwrap_or_else(|_| {
                    Err(language::translate("Не удалось запустить Servo.").to_owned())
                })
            };
            #[cfg(not(windows))]
            let startup = ServoStartup::new();
            let startup = match startup {
                Ok(startup) => startup,
                Err(error) => {
                    #[cfg(windows)]
                    if compat::available() {
                        diagnostics::record("servo_startup_failed", format_args!("{error}"));
                        recovery::open(url, more, check, started, cx);
                        return;
                    }
                    diagnostics::startup_failed(&error);
                    cx.quit();
                    return;
                }
            };
            let bounds = Bounds::centered(None, size(px(1180.), px(760.)), cx);
            let result = cx.open_window(
                WindowOptions {
                    show: !check,
                    focus: !check,
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("Lumo".into()),
                        appears_transparent: cfg!(any(target_os = "macos", target_os = "windows")),
                        traffic_light_position: Some(chrome::TRAFFIC_LIGHTS),
                    }),
                    window_background: WindowBackgroundAppearance::Blurred,
                    window_min_size: Some(size(px(520.), px(360.))),
                    ..Default::default()
                },
                move |window, cx| {
                    cx.new(|cx| {
                        let mut preview = Preview::new(
                            if check { home_url() } else { url.clone() },
                            startup,
                            #[cfg(windows)]
                            prefer_webview2,
                            window,
                            cx,
                        );
                        if check {
                            preview.navigate(url.as_str(), window, cx);
                        }
                        for url in more {
                            preview.new_tab(Some(url), window, cx);
                        }
                        if !preview.tabs.is_empty() {
                            preview.select_tab(0, window, cx);
                        }
                        preview.debug_ui(window, cx);
                        preview
                    })
                },
            );
            match result {
                Ok(_host) => {
                    diagnostics::record(
                        "window_ready",
                        format_args!("main=true startup_ms={}", started.elapsed().as_millis()),
                    );
                    #[cfg(all(windows, any(debug_assertions, feature = "diagnostic")))]
                    if check {
                        load_check::observe(_host, cx);
                        return;
                    }
                    cx.activate(true);
                }
                Err(error) => {
                    diagnostics::record("window_error", format_args!("operation=open_window"));
                    eprintln!("Could not open the preview: {error:#}");
                    cx.quit();
                }
            }
        });
    diagnostics::record("app_exit", format_args!("reason=returned code=0x00000000"));
    Ok(())
}

impl Preview {
    fn embedded(&self) -> bool {
        #[cfg(windows)]
        {
            self.web().is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
    fn current_url(&self) -> Option<Url> {
        #[cfg(windows)]
        if let Some(web) = self.web() {
            return Some(web.url.clone());
        }
        self.page.url()
    }
    fn is_loading(&self) -> bool {
        #[cfg(windows)]
        if let Some(web) = self.web() {
            return web.loading();
        }
        self.page.load_status() != LoadStatus::Complete
    }
    fn can_go_back(&self) -> bool {
        #[cfg(windows)]
        if let Some(web) = self.web() {
            return web.view.can_go_back().unwrap_or(false);
        }
        self.page.can_go_back()
    }
    fn can_go_forward(&self) -> bool {
        #[cfg(windows)]
        if let Some(web) = self.web() {
            return web.view.can_go_forward().unwrap_or(false);
        }
        self.page.can_go_forward()
    }
    fn go_back(&self) {
        #[cfg(windows)]
        if let Some(web) = self.web() {
            let _ = web.view.go_back();
            return;
        }
        self.page.go_back(1);
    }
    fn go_forward(&self) {
        #[cfg(windows)]
        if let Some(web) = self.web() {
            let _ = web.view.go_forward();
            return;
        }
        self.page.go_forward(1);
    }
    fn reload(&self) {
        #[cfg(windows)]
        if let Some(web) = self.web() {
            let _ = web.view.reload();
            return;
        }
        self.page.reload();
    }
}
