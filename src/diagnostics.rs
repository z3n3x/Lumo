/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Local, bounded diagnostics. Call sites deliberately log only operation
//! names, tab IDs, error classes, and code locations, never page content.

use std::{
    fmt,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{SystemTime, UNIX_EPOCH},
};

static LOG: OnceLock<Log> = OnceLock::new();
const LIMIT: u64 = 768 * 1024;

struct Log {
    path: PathBuf,
    kind: &'static str,
}

fn log_directory() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Lumo").join("logs"))
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|dir| PathBuf::from(dir).join("Library/Logs/Lumo"))
    } else {
        std::env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|dir| PathBuf::from(dir).join(".local/state")))
            .map(|dir| dir.join("Lumo").join("logs"))
    }
}

pub fn path() -> Option<&'static Path> {
    LOG.get().map(|log| log.path.as_path())
}

pub fn init(content_process: bool) {
    if let Some(directory) = log_directory()
        && fs::create_dir_all(&directory).is_ok()
    {
        let path = directory.join("lumo.log");
        if !content_process && fs::metadata(&path).is_ok_and(|meta| meta.len() >= LIMIT) {
            let old = directory.join("lumo.previous.log");
            let _ = fs::remove_file(&old);
            let _ = fs::rename(&path, old);
        }
        let _ = LOG.set(Log {
            path,
            kind: if content_process {
                "content"
            } else {
                "browser"
            },
        });
    }

    script::navigation_diagnostics::set_observer(record_navigation);

    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(location) = info.location() {
            // A panic payload may contain a URL or page text. Keep the source
            // location, not the payload, in the shareable local log.
            let file = location
                .file()
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or("unknown");
            record(
                "panic",
                format_args!("{file}:{}:{}", location.line(), location.column()),
            );
        } else {
            record("panic", format_args!("source_location=unknown"));
        }
        if std::env::var_os("LUMO_BACKTRACE").is_some() {
            record(
                "backtrace",
                format_args!("{}", std::backtrace::Backtrace::force_capture()),
            );
        }
        previous(info);
    }));

    record(
        "process_start",
        format_args!("version={}", env!("CARGO_PKG_VERSION")),
    );
}

pub fn record(event: &str, detail: fmt::Arguments<'_>) {
    let Some(log) = LOG.get() else { return };
    // Keep room for final process markers after a long browsing session.
    let cap = if matches!(
        event,
        "panic" | "backtrace" | "process_exit_observed" | "content_exit" | "app_exit"
    ) {
        LIMIT * 2
    } else {
        LIMIT
    };
    if fs::metadata(&log.path).is_ok_and(|meta| meta.len() >= cap) {
        return;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let detail: String = detail
        .to_string()
        .chars()
        .take(4_000)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line = format!(
        "{}.{:03} pid={} {} {event} {detail}\n",
        now.as_secs(),
        now.subsec_millis(),
        std::process::id(),
        log.kind
    );
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&log.path) {
        let _ = file.write_all(line.as_bytes());
    }
}

fn record_navigation(view: servo::WebViewId, event: script::navigation_diagnostics::Event) {
    use script::navigation_diagnostics::Event;

    match event {
        Event::Response {
            status,
            cloudflare_challenge,
        } => {
            let challenge = if cloudflare_challenge {
                "cloudflare"
            } else {
                "not_detected"
            };
            record(
                "navigation_http",
                format_args!("view={view:?} status={status} challenge={challenge}"),
            );
        }
        Event::ScriptError {
            unhandled_rejection,
        } => {
            let kind = if unhandled_rejection {
                "unhandled_rejection"
            } else {
                "exception"
            };
            record(
                "navigation_script_error",
                format_args!("view={view:?} kind={kind}"),
            );
        }
        Event::ResourceError {
            destination,
            status,
            category,
        } => {
            if let Some(status) = status {
                record(
                    "navigation_resource_error",
                    format_args!(
                        "view={view:?} type={destination} category={category} status={status}"
                    ),
                );
            } else {
                record(
                    "navigation_resource_error",
                    format_args!("view={view:?} type={destination} category={category}"),
                );
            }
        }
        Event::NetworkError {
            category,
            during_body,
        } => {
            let phase = if during_body { "body" } else { "response" };
            record(
                "navigation_network_error",
                format_args!("view={view:?} phase={phase} category={category}"),
            );
        }
    }
}

pub fn startup_failed(message: &str) {
    record("startup_failed", format_args!("{message}"));
    eprintln!("Lumo: {message}");
    #[cfg(windows)]
    if std::env::var_os("LUMO_NO_STARTUP_DIALOG").is_none() {
        use std::ffi::c_void;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn MessageBoxW(
                window: *mut c_void,
                text: *const u16,
                caption: *const u16,
                options: u32,
            ) -> i32;
        }
        let details = if let Some(path) = path() {
            format!(
                "{message}\n\n{}: {}",
                crate::language::translate("Журнал"),
                path.display()
            )
        } else {
            message.to_owned()
        };
        let text: Vec<_> = details.encode_utf16().chain([0]).collect();
        let caption: Vec<_> = "Lumo".encode_utf16().chain([0]).collect();
        // MessageBoxW copies display text from the valid, NUL-terminated buffers above.
        unsafe {
            MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), 0x10);
        }
    }
}

fn log_files() -> std::io::Result<[PathBuf; 2]> {
    let current = path().ok_or_else(|| std::io::Error::other("Logs unavailable"))?;
    Ok([
        current.to_owned(),
        current.with_file_name("lumo.previous.log"),
    ])
}

pub fn log_bytes() -> std::io::Result<u64> {
    total_bytes(log_files()?)
}

fn total_bytes(files: [PathBuf; 2]) -> std::io::Result<u64> {
    files
        .into_iter()
        .try_fold(0, |total, file| match fs::metadata(file) {
            Ok(info) => Ok(total + info.len()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(total),
            Err(e) => Err(e),
        })
}

pub fn clear_logs() -> std::io::Result<()> {
    truncate_logs(log_files()?)
}

fn truncate_logs(files: [PathBuf; 2]) -> std::io::Result<()> {
    for file in files {
        match OpenOptions::new().write(true).truncate(true).open(file) {
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_only_known_logs_and_allow_further_writes() {
        let dir = std::env::temp_dir().join(format!(
            "lumo-logs-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let files = [dir.join("lumo.log"), dir.join("lumo.previous.log")];
        assert_eq!(total_bytes(files.clone()).unwrap(), 0);
        fs::write(&files[0], "current").unwrap();
        fs::write(&files[1], "old").unwrap();
        let other = dir.join("other.log");
        fs::write(&other, "keep").unwrap();
        assert_eq!(total_bytes(files.clone()).unwrap(), 10);
        truncate_logs(files.clone()).unwrap();
        assert_eq!(total_bytes(files.clone()).unwrap(), 0);
        assert_eq!(fs::read_to_string(&other).unwrap(), "keep");
        OpenOptions::new()
            .append(true)
            .open(&files[0])
            .unwrap()
            .write_all(b"new")
            .unwrap();
        assert_eq!(total_bytes(files.clone()).unwrap(), 3);
        for file in files {
            fs::remove_file(file).unwrap();
        }
        fs::remove_file(other).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
