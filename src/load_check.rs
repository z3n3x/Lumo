//! Debug-only load checks. No interaction with an open
//! browser. Report counts and failure classes only.
use super::*;
use std::time::Instant;

pub const SUMMARY: &str = r#"(() => {
    const body = document.body;
    const text = (body && body.innerText || "").slice(0, 30000);
    const title = document.title || "";
    const done = new Set(performance.getEntriesByType("resource").map(r => r.name));
    const pending = Array.from(document.scripts).filter(s=>s.src && !s.async && !s.defer && !done.has(s.src));
    return JSON.stringify({
        ready: document.readyState,
        pendingScripts:pending.length,
        visible:document.visibilityState,
        parserAtPending:pending.includes(document.scripts[document.scripts.length-1]),
        protocol: [...new Set(performance.getEntriesByType("resource").map(e=>e.nextHopProtocol))],
        sameCdn:pending.length?performance.getEntriesByType("resource").filter(e=>e.name.startsWith(new URL(pending[0].src).origin+"/")).length:0,
        resources:done.size,
        nav:performance.getEntriesByType("navigation").map(n=>[n.responseStatus,Math.round(n.responseEnd),Math.round(n.domInteractive),n.nextHopProtocol]),
        pendingSameSite:pending.filter(s=>new URL(s.src).origin===location.origin).length,
        search:!!document.querySelector("input[type=search],input[name=q],form[role=search]"),
        signIn:/войти|вход|sign in/i.test(text),
        rateLimited:/requesting a lot|too many requests|слишком много запросов/i.test(text+" "+title),
        bodyHeight:body&&body.scrollHeight,
        chars: text.length, links: document.links.length,
        buttons: document.querySelectorAll("button").length,
        scripts: document.scripts.length,
        frames: document.querySelectorAll("iframe").length,
        challenge: /requesting a lot|too many requests|challenge|captcha|just a moment|verify you are human|не робот|проверка браузера/i.test(title+" "+text+" "+location.pathname),
        appError: /page couldn.t load|cannot load|client.side exception|application error|something went wrong|что-то пошло не так/i.test(text),
        loading: /loading|загрузка/i.test(text),
        images: Array.from(document.images).filter(img=>img.naturalWidth>0).length
    });
})()"#;

pub fn run(url: Url) -> Result<(), Box<dyn std::error::Error>> {
    let surface = Rc::new(
        SoftwareRenderingContext::new(PhysicalSize::new(1180, 760))
            .map_err(|_| "surface unavailable")?,
    );
    let (send, _recv) = async_channel::bounded(1);
    let wakes = BrowserWake(send);
    let servo = build_servo(&wakes);
    let events = Rc::new(PageEvents {
        diagnostics: std::env::var_os("GPU_BROWSER_DIAGNOSTICS").is_some(),
        ..Default::default()
    });
    let page = WebViewBuilder::new(&servo, surface.clone())
        .url(url)
        .delegate(events.clone())
        .build();
    page.show();
    page.set_focused(true);
    let start = Instant::now();
    let mut times = [3, 8, 15, 23].into_iter().peekable();
    while start.elapsed() < Duration::from_secs(26) {
        servo.spin_event_loop();
        if events.frame_ready.replace(false) {
            page.paint();
            surface.present();
        }
        if let Some(&t) = times.peek()
            && start.elapsed().as_secs() >= t
        {
            times.next();
            eprintln!("t={t} load={:?}", page.load_status());
            page.evaluate_javascript(SUMMARY.to_owned(), move |result| {
                if let Ok(servo::JSValue::String(value)) = result {
                    eprintln!("t={t} {value}");
                } else {
                    eprintln!("t={t} script_unavailable");
                }
            });
        }
        if events.crash_changed.get() {
            return Err("page crashed".into());
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    Ok(())
}

#[cfg(windows)]
fn sample_web(web: &compat::Embedded, i: usize, t: u64) {
    web.check_layout(i);
    let _ = web.view.evaluate_script_with_callback(SUMMARY, move |raw| {
        if let Ok(summary) = serde_json::from_str::<String>(&raw) {
            eprintln!("t={t} {summary}");
            eprintln!("sample tab={i} t={t}");
        }
    });
}

#[cfg(windows)]
pub fn observe_recovery(host: gpui::WindowHandle<recovery::Recovery>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut previous = 0;
        for t in [3, 8, 15, 23] {
            gpui::Timer::after(Duration::from_secs(t - previous)).await;
            previous = t;
            let _ = cx.update_window(host.into(), |_, window, cx| window.draw(cx).clear());
            let _ = host.update(cx, |app, window, _| {
                eprintln!("fallback viewport={:?}", window.viewport_size());
                for (i, web) in app.webviews().enumerate() {
                    sample_web(web, i, t);
                }
            });
        }
        gpui::Timer::after(Duration::from_secs(2)).await;
        let _ = cx.update(|app| app.quit());
    })
    .detach();
}

#[cfg(windows)]
pub fn observe(host: gpui::WindowHandle<Preview>, cx: &mut App) {
    if std::env::var_os("LUMO_CHECK_ASSISTANT_CYCLE").is_some() {
        observe_assistant_cycle(host, cx);
        return;
    }
    if let Some(backend) = std::env::var_os("LUMO_CHECK_LITERT_BACKEND") {
        observe_litert(host, backend, cx);
        return;
    }
    let long = std::env::var_os("LUMO_CHECK_LONG").is_some();
    let history = std::env::var_os("LUMO_CHECK_HISTORY").is_some();
    let exercise = std::env::var_os("LUMO_CHECK_TABS").is_some();
    let switch_engine = std::env::var_os("LUMO_CHECK_SWITCH_ENGINE").is_some();
    let check_tab_memory = std::env::var_os("LUMO_CHECK_TAB_MEMORY").is_some();
    let mixed_tabs = std::env::var_os("LUMO_CHECK_MIXED_TABS").is_some();
    let site_quality = std::env::var_os("LUMO_CHECK_SITE_QUALITY").is_some();
    let assistant_focus = std::env::var_os("LUMO_CHECK_ASSISTANT_FOCUS").is_some();
    let live_excerpt = std::env::var_os("LUMO_CHECK_ASSISTANT_EXCERPT").is_some();
    cx.spawn(async move |cx| {
        let mut prev = 0;
        for t in [3, 8, 15, 23, 35, 50, 65, 90, 120, 150] {
            if t > 23 && !long {
                break;
            }
            gpui::Timer::after(Duration::from_secs(t - prev)).await;
            prev = t;
            // Hidden windows do not receive normal display-link callbacks.
            let _ = cx.update_window(host.into(), |_, window, cx| window.draw(cx).clear());
            let _ = host.update(cx, |app, window, cx| {
                eprintln!(
                    "main tabs={} active={} loading={} scale={} viewport={:?}",
                    app.tabs.len(),
                    app.active,
                    app.is_loading(),
                    window.scale_factor(),
                    window.viewport_size()
                );
                let usage = app.resource_usage;
                let engine = if app.embedded() { "webview2" } else { "servo" };
                if check_tab_memory
                    && t == 3
                    && let Some(measurement) =
                        app.tab_hover_data(&app.tabs[app.active]).renderer_memory
                {
                    cx.spawn(async move |_, _| {
                        if let Ok(bytes) = measurement.recv().await {
                            eprintln!("tab_ram engine={engine} bytes={bytes}");
                        }
                    })
                    .detach();
                }
                eprintln!(
                    "browser {}",
                    serde_json::json!({
                        "t": t,
                        "engine": engine,
                        "crashed": app.page_crashed(),
                        "servoFrame": !app.embedded()
                            && app.frame_owner == Some(app.page.id()) && app.frame.is_some(),
                        "workingSetBytes": usage.map(|usage| usage.working_set_bytes),
                        "dedicatedGpuBytes": usage.and_then(|usage| usage.dedicated_gpu_bytes),
                        "incomplete": usage.map(|usage| usage.incomplete),
                    }),
                );
                for (i, tab) in app.tabs.iter().enumerate() {
                    if let Some(web) = &tab.web {
                        sample_web(web, i, t);
                    } else if i == app.active && !app.page_crashed() {
                        tab.page
                            .evaluate_javascript(SUMMARY.to_owned(), move |result| {
                                if let Ok(servo::JSValue::String(summary)) = result {
                                    eprintln!("t={t} {summary}");
                                    eprintln!("sample tab={i} t={t}");
                                }
                            });
                        app.wakes.wake();
                    }
                }
                if site_quality && !app.page_crashed() {
                    let probe = format!("({})({t})", include_str!("site_quality.js"));
                    if let Some(web) = app.web() {
                        let _ = web.view.evaluate_script_with_callback(&probe, move |raw| {
                            if let Ok(result) = serde_json::from_str::<String>(&raw) {
                                eprintln!("site_quality {result}");
                            }
                        });
                    } else {
                        app.page.evaluate_javascript(probe, move |result| {
                            if let Ok(servo::JSValue::String(result)) = result {
                                eprintln!("site_quality {result}");
                            }
                        });
                        app.wakes.wake();
                    }
                }
                if mixed_tabs {
                    match t {
                        3 => {
                            if !app.open_in_webview2(window, cx) {
                                eprintln!("mixed_tabs WebView2 unavailable");
                            }
                        }
                        8 => {
                            app.new_tab(None, window, cx);
                            eprintln!(
                                "mixed_tabs new_tab={} servo={} frame_cleared={}",
                                app.active == 1,
                                !app.embedded(),
                                app.frame.is_none()
                            );
                        }
                        15 => {
                            eprintln!(
                                "mixed_tabs home={} new_frame={}",
                                app.current_url() == Some(home_url()),
                                app.frame.is_some() && app.frame_owner == Some(app.page.id())
                            );
                            app.select_tab(0, window, cx);
                        }
                        _ => {}
                    }
                }
                if assistant_focus {
                    match t {
                        8 => {
                            if let Some(web) = app.web() {
                                let _ = web.view.evaluate_script_with_callback(
                                    "document.querySelector('video').currentTime > 0",
                                    |result| eprintln!("assistant_keyboard video={result}"),
                                );
                            }
                            app.check_keyboard_handoff(window, cx);
                        }
                        15 => {
                            eprintln!(
                                "assistant_keyboard typed={}",
                                app.assistant.diagnostic_composer(cx) == "L"
                            );
                            app.toggle_assistant(window, cx);
                            app.open_in_servo(window, cx);
                        }
                        23 => {
                            if let Some(url) = app.current_url() {
                                app.open(url, window, cx);
                                eprintln!("engine_switch servo_retained={}", !app.embedded());
                            }
                        }
                        _ => {}
                    }
                }
                if live_excerpt && t == 8 {
                    app.toggle_assistant(window, cx);
                    app.ask_about_page("What is the headline now?", window, cx);
                }
                if switch_engine && t == 3 {
                    if !app.open_in_webview2(window, cx) {
                        eprintln!("engine_switch_failed");
                    }
                }
                if history {
                    eprintln!(
                        "history t={t} back={} forward={}",
                        app.can_go_back(),
                        app.can_go_forward()
                    );
                    match t {
                        8 => app.go_back(),
                        15 => app.go_forward(),
                        _ => {}
                    }
                }
                if exercise {
                    match t {
                        3 => app.select_tab(1, window, cx),
                        8 => {
                            app.menu.open = true;
                            cx.notify();
                        }
                        15 => {
                            app.menu.open = false;
                            app.close_tab(1, window, cx);
                        }
                        _ => {}
                    }
                }
            });
            if assistant_focus && t == 8 {
                // A GPUI text input handler is registered during paint.
                gpui::Timer::after(Duration::from_millis(250)).await;
                let _ = cx.update_window(host.into(), |_, window, cx| window.draw(cx).clear());
                let _ = host.update(cx, |app, _, _| app.post_composer_key());
            }
        }
        gpui::Timer::after(Duration::from_secs(2)).await;
        let _ = cx.update(|app| app.quit());
    })
    .detach();
}

#[cfg(windows)]
fn observe_litert(host: gpui::WindowHandle<Preview>, backend: std::ffi::OsString, cx: &mut App) {
    let (Some(library), Some(model)) = (
        std::env::var_os("LUMO_CHECK_LITERT_DLL"),
        std::env::var_os("LUMO_CHECK_LITERT_MODEL"),
    ) else {
        eprintln!("LiteRT benchmark needs DLL and model paths");
        cx.quit();
        return;
    };
    cx.spawn(async move |cx| {
        let started = Instant::now();
        let (send, receive) = async_channel::bounded(1);
        let mut job = Some((library, model, backend, send));
        let mut finished = None;
        let mut last_sample = started;
        loop {
            gpui::Timer::after(Duration::from_millis(16)).await;
            if cx.update_window(host.into(), |_, window, cx| window.draw(cx).clear()).is_err() {
                break;
            }
            if last_sample.elapsed() >= Duration::from_millis(250) {
                last_sample = Instant::now();
                let _ = host.update(cx, |app, _, _| {
                    if let Some(sample) = app.resource_usage {
                        eprintln!("litert_resource {}", serde_json::json!({
                            "time_ms": litert_cpu::epoch_ms(), "ram_bytes": sample.working_set_bytes,
                            "vram_bytes": sample.dedicated_gpu_bytes, "incomplete": sample.incomplete,
                            "crashed": app.page_crashed(), "servo": !app.embedded()
                        }));
                    }
                });
            }
            if started.elapsed() >= Duration::from_secs(5)
                && let Some((library, model, backend, send)) = job.take()
            {
                let thread = std::thread::Builder::new().name("litert-benchmark".into()).spawn(move || {
                    let result = litert_cpu::benchmark(
                        std::path::Path::new(&library), std::path::Path::new(&model),
                        &backend.to_string_lossy(),
                    );
                    let _ = send.try_send(result);
                });
                if let Err(error) = thread {
                    eprintln!("LiteRT benchmark worker failed to start: {error}");
                    break;
                }
            }
            if job.is_none() && finished.is_none() {
                match receive.try_recv() {
                    Ok(result) => {
                        if let Err(error) = result {
                            eprintln!("LiteRT benchmark failed: {error}");
                        }
                        finished = Some(Instant::now());
                    }
                    Err(async_channel::TryRecvError::Closed) => break,
                    Err(async_channel::TryRecvError::Empty) => {}
                }
            }
            if finished.is_some_and(|time| time.elapsed() >= Duration::from_secs(2)) {
                break;
            }
        }
        let _ = cx.update(|app| app.quit());
    })
    .detach();
}

#[cfg(windows)]
fn observe_assistant_cycle(host: gpui::WindowHandle<Preview>, cx: &mut App) {
    use std::sync::atomic::Ordering;

    #[derive(Debug, PartialEq, Eq)]
    enum Stage {
        Page,
        Baseline,
        FirstQuestion,
        Streaming,
        Stopping,
        Disabled,
        Reenabled,
        Preparing,
        PreparationCancelled,
        Retry,
        NoticeTimeout,
        NoticeClick,
        NoticeExit,
    }

    fn mark(phase: &str) {
        eprintln!(
            "assistant_cycle {}",
            serde_json::json!({
                "phase": phase, "time_ms": litert_cpu::epoch_ms()
            })
        );
    }

    cx.spawn(async move |cx| {
        let start = Instant::now();
        let mut stage = Stage::Page;
        let mut since = start;
        let mut probe: Option<local_model::WorkerProbe> = None;
        loop {
            gpui::Timer::after(Duration::from_millis(32)).await;
            if start.elapsed() >= Duration::from_secs(180) {
                eprintln!("Assistant cycle timed out at {stage:?}");
                break;
            }
            if cx.update_window(host.into(), |_, window, cx| window.draw(cx).clear()).is_err() {
                eprintln!("Assistant cycle lost the browser window");
                break;
            }
            let step = host.update(cx, |app, window, cx| -> Result<bool, String> {
                if app.page_crashed() || app.embedded() {
                    return Err("The Servo tab failed".into());
                }
                let reply = app.assistant.diagnostic_reply().map_err(str::to_owned)?;
                let persisted = || assistant::mode_path().is_some_and(|path| assistant_mode::load(&path));
                let next = match stage {
                    Stage::Page if !app.is_loading() && app.current_url().is_some_and(|url| url.scheme() == "http") => {
                        if app.assistant_mode.enabled() || persisted() || app.assistant.worker_probe().is_some() {
                            return Err("The profile must start with the assistant disabled".into());
                        }
                        mark("baseline");
                        Stage::Baseline
                    }
                    Stage::Baseline if since.elapsed() >= Duration::from_secs(5) => {
                        app.toggle_assistant_mode(window, cx);
                        if !app.assistant_mode.enabled() || !persisted() || app.assistant.worker_probe().is_some() {
                            return Err("Enabling did not preserve lazy loading".into());
                        }
                        app.toggle_assistant(window, cx);
                        app.ask_about_page(
                            "Copy every item in the household inventory on this page. Start with item 1 and write one numbered item per line.",
                            window, cx,
                        );
                        probe = Some(app.assistant.worker_probe().ok_or("No built-in model worker")?);
                        mark("first_question");
                        Stage::FirstQuestion
                    }
                    Stage::FirstQuestion if probe.as_ref().unwrap().streaming.load(Ordering::Relaxed) => {
                        mark("streaming");
                        Stage::Streaming
                    }
                    Stage::Streaming if since.elapsed() >= Duration::from_millis(650) => {
                        if !app.assistant_pending() || !probe.as_ref().unwrap().streaming.load(Ordering::Relaxed) || reply.is_some() {
                            return Err("The answer ended before the assistant was disabled".into());
                        }
                        app.toggle_assistant_mode(window, cx);
                        if app.assistant_mode.enabled() || persisted() || app.assistant_open || app.assistant_pending()
                            || app.selection_assistant.is_some() || app.assistant.worker_probe().is_some()
                        {
                            return Err("The assistant remained accessible after disabling".into());
                        }
                        app.toggle_assistant(window, cx);
                        app.open_selection_assistant("Disabled assistant probe".into(), gpui::point(px(150.), px(160.)), window, cx);
                        app.ask_about_page("Ignored while disabled", window, cx);
                        if app.assistant_open || app.selection_assistant.is_some() || app.assistant.worker_probe().is_some() {
                            return Err("Disabled assistant accepted a request".into());
                        }
                        mark("disabled");
                        Stage::Stopping
                    }
                    Stage::Stopping => match probe.as_ref().unwrap().stopped.try_recv() {
                        Ok(true) => {
                            mark("stopped");
                            Stage::Disabled
                        }
                        Ok(false) => return Err("The native answer was not cancelled".into()),
                        Err(async_channel::TryRecvError::Empty) => return Ok(false),
                        Err(async_channel::TryRecvError::Closed) => return Err("Model worker stopped without reporting cancellation".into()),
                    },
                    Stage::Disabled if since.elapsed() >= Duration::from_secs(10) => {
                        if reply.is_some() || app.assistant_pending() || app.assistant.worker_probe().is_some() {
                            return Err("A reply or worker appeared while disabled".into());
                        }
                        app.toggle_assistant_mode(window, cx);
                        if !persisted() || !app.assistant_mode.enabled() {
                            return Err("Re-enabling did not persist".into());
                        }
                        mark("reenabled");
                        Stage::Reenabled
                    }
                    Stage::Reenabled if since.elapsed() >= Duration::from_secs(2) => {
                        if reply.is_some() || app.assistant_pending() || app.assistant.worker_probe().is_some() {
                            return Err("Re-enabling started work before a new question".into());
                        }
                        app.toggle_assistant(window, cx);
                        app.ask_about_page(
                            "What is the capital of France? Reply with only the city's name.",
                            window, cx,
                        );
                        probe = Some(app.assistant.worker_probe().ok_or("Model preparation did not start")?);
                        Stage::Preparing
                    }
                    Stage::Preparing if app.assistant.request_status() == language::translate("Проверяю файлы модели…") => {
                        app.toggle_assistant(window, cx);
                        if app.assistant_open || app.assistant_pending() || app.assistant.worker_probe().is_some() {
                            return Err("Closing the sidebar did not cancel model preparation".into());
                        }
                        Stage::PreparationCancelled
                    }
                    Stage::PreparationCancelled => match probe.as_ref().unwrap().stopped.try_recv() {
                        Ok(false) => {
                            if app.shows_reply_notice() || reply.is_some() {
                                return Err("Cancelled preparation produced a reply notification".into());
                            }
                            app.toggle_assistant(window, cx);
                            app.ask_about_page(
                                "What is the capital of France? Reply with only the city's name.",
                                window, cx,
                            );
                            mark("retry");
                            Stage::Retry
                        }
                        Err(async_channel::TryRecvError::Empty) => return Ok(false),
                        _ => return Err("The preparation worker did not cancel cleanly".into()),
                    },
                    Stage::Retry if reply.is_some() => {
                        if !reply.unwrap().to_lowercase().contains("paris") {
                            return Err("The assistant did not answer the retry correctly".into());
                        }
                        app.toggle_assistant(window, cx);
                        if app.assistant_open || !app.shows_reply_notice() {
                            return Err("The completed answer is missing its notification".into());
                        }
                        Stage::NoticeTimeout
                    }
                    Stage::NoticeTimeout if since.elapsed() >= Duration::from_millis(6500) => {
                        if app.shows_reply_notice() {
                            return Err("The notification did not close after six seconds".into());
                        }
                        app.toggle_assistant(window, cx);
                        app.ask_about_page("What is the capital of France? Reply with only the city's name.", window, cx);
                        Stage::NoticeClick
                    }
                    Stage::NoticeTimeout if since.elapsed() <= Duration::from_secs(5) && !app.shows_reply_notice() => {
                        return Err("The notification closed too early".into());
                    }
                    Stage::NoticeClick if !app.assistant_pending() && app.shows_reply_notice() => {
                        app.toggle_assistant(window, cx);
                        app.open_reply_notice(window, cx);
                        if !app.assistant_open
                            || !app.assistant.diagnostic_reply().ok().flatten().is_some_and(|text| text.to_lowercase().contains("paris"))
                        {
                            return Err("Opening the notification did not reveal the completed answer".into());
                        }
                        Stage::NoticeExit
                    }
                    Stage::NoticeExit if since.elapsed() >= Duration::from_millis(500) => {
                        if app.shows_reply_notice() {
                            return Err("The notification remained after opening the answer".into());
                        }
                        mark("passed");
                        return Ok(true);
                    }
                    _ => return Ok(false),
                };
                stage = next;
                since = Instant::now();
                Ok(false)
            });
            match step {
                Ok(Ok(false)) => {}
                Ok(Ok(true)) => break,
                Ok(Err(error)) => {
                    eprintln!("Assistant cycle failed at {stage:?}: {error}");
                    break;
                }
                Err(error) => {
                    eprintln!("Assistant cycle failed: {error}");
                    break;
                }
            }
        }
        let _ = cx.update(|app| app.quit());
    })
    .detach();
}
