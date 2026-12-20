/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Optional embedder diagnostics for HTTP navigations and page-load failures.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use net_traits::request::{Destination, RequestBuilder};
use net_traits::{BoxedFetchCallback, FetchResponseMsg, Metadata, NetworkError};
use servo_base::id::WebViewId;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Event {
    Response {
        status: u16,
        cloudflare_challenge: bool,
    },
    NetworkError {
        category: &'static str,
        during_body: bool,
    },
    ScriptError {
        unhandled_rejection: bool,
    },
    ResourceError {
        destination: &'static str,
        status: Option<u16>,
        category: &'static str,
    },
}

type Observer = fn(WebViewId, Event);
static OBSERVER: OnceLock<Observer> = OnceLock::new();
// Per content process. A broken page cannot flood the diagnostic log.
static SCRIPT_BUDGET: AtomicUsize = AtomicUsize::new(32);
static RESOURCE_BUDGET: AtomicUsize = AtomicUsize::new(64);

/// Register once per process, before starting Servo.
pub fn set_observer(observer: fn(WebViewId, Event)) {
    let _ = OBSERVER.set(observer);
}

pub(crate) fn response(view: WebViewId, metadata: &Metadata) -> bool {
    if let Some(observer) = OBSERVER.get()
        && matches!(metadata.final_url.scheme(), "http" | "https")
    {
        let status = metadata.status.raw_code();
        if !(100..=599).contains(&status) {
            return false;
        }
        let challenge = metadata
            .headers
            .as_ref()
            .and_then(|headers| headers.get("cf-mitigated").map(|value| value.as_bytes()));
        observer(view, response_event(status, challenge));
        return true;
    }
    false
}

fn response_event(status: u16, challenge: Option<&[u8]>) -> Event {
    Event::Response {
        status,
        cloudflare_challenge: challenge == Some(b"challenge"),
    }
}

pub(crate) fn error(view: WebViewId, error: &NetworkError, during_body: bool) {
    if let Some(observer) = OBSERVER.get()
        && let Some(event) = error_event(error, during_body)
    {
        observer(view, event);
    }
}

fn error_category(error: &NetworkError) -> Option<&'static str> {
    Some(match error {
        NetworkError::LoadCancelled => return None,
        NetworkError::SslValidation(..) => "tls_validation",
        NetworkError::Crash(..) => "engine_crash",
        NetworkError::ConnectionFailure => "connection",
        NetworkError::RedirectError | NetworkError::TooManyRedirects => "redirect",
        NetworkError::ResourceLoadError(..) => "resource_load",
        NetworkError::HttpError(..) => "http",
        NetworkError::DecompressionError => "decompression",
        NetworkError::ContentSecurityPolicy | NetworkError::MixedContent => "blocked_by_policy",
        _ => "other",
    })
}

fn error_event(error: &NetworkError, during_body: bool) -> Option<Event> {
    Some(Event::NetworkError {
        category: error_category(error)?,
        during_body,
    })
}

fn take_budget(budget: &AtomicUsize) -> bool {
    budget
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
            left.checked_sub(1)
        })
        .is_ok()
}

pub(crate) fn script_error(view: Option<WebViewId>, unhandled_rejection: bool) {
    if let (Some(observer), Some(view)) = (OBSERVER.get(), view)
        && take_budget(&SCRIPT_BUDGET)
    {
        observer(
            view,
            Event::ScriptError {
                unhandled_rejection,
            },
        );
    }
}

fn destination_label(destination: Destination) -> &'static str {
    match destination {
        Destination::Script => "script",
        Destination::Style => "style",
        Destination::Image => "image",
        Destination::Font => "font",
        Destination::Audio | Destination::Video | Destination::Track => "media",
        Destination::Worker | Destination::SharedWorker | Destination::ServiceWorker => "worker",
        Destination::None => "fetch",
        _ => "other",
    }
}

fn failed_status(status: u16) -> Option<u16> {
    (400..=599).contains(&status).then_some(status)
}

pub(crate) fn watch_resource(
    request: &RequestBuilder,
    mut callback: BoxedFetchCallback,
) -> BoxedFetchCallback {
    let (Some(observer), Some(view)) = (OBSERVER.get().copied(), request.target_webview_id) else {
        return callback;
    };
    if !matches!(request.url.scheme(), "http" | "https")
        || matches!(
            request.destination,
            Destination::Document | Destination::Frame | Destination::IFrame
        )
        || RESOURCE_BUDGET.load(Ordering::Relaxed) == 0
    {
        return callback;
    }
    let destination = destination_label(request.destination);
    let mut reported = false;
    Box::new(move |message| {
        if !reported {
            let failure = match &message {
                FetchResponseMsg::ProcessResponse(_, Ok(metadata)) => {
                    failed_status(metadata.metadata().status.raw_code())
                        .map(|status| (Some(status), "http"))
                }
                FetchResponseMsg::ProcessResponse(_, Err(error))
                | FetchResponseMsg::ProcessResponseEOF(_, Err(error), _) => {
                    error_category(error).map(|category| (None, category))
                }
                _ => None,
            };
            if let Some((status, category)) = failure {
                reported = true;
                if take_budget(&RESOURCE_BUDGET) {
                    observer(
                        view,
                        Event::ResourceError {
                            destination,
                            status,
                            category,
                        },
                    );
                }
            }
        }
        callback(message);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_challenge_from_error_status_and_normal_response() {
        for (status, header, detected) in [
            (200, None, false),
            (200, Some(b"challenge".as_slice()), true),
            (403, Some(b"challenge".as_slice()), true),
            (403, None, false),
            (429, None, false),
            (429, Some(b"private-header-value".as_slice()), false),
        ] {
            assert_eq!(
                response_event(status, header),
                Event::Response {
                    status,
                    cloudflare_challenge: detected,
                }
            );
        }
    }

    #[test]
    fn resource_failures_and_budget_are_bounded() {
        assert_eq!(failed_status(200), None);
        assert_eq!(failed_status(304), None);
        assert_eq!(failed_status(404), Some(404));
        assert_eq!(failed_status(503), Some(503));
        let budget = AtomicUsize::new(2);
        assert!(take_budget(&budget));
        assert!(take_budget(&budget));
        assert!(!take_budget(&budget));
    }

    #[test]
    fn drops_network_error_payloads_and_expected_cancellations() {
        let error = NetworkError::HttpError("private URL and credentials".into());
        assert_eq!(
            error_event(&error, true),
            Some(Event::NetworkError {
                category: "http",
                during_body: true,
            })
        );
        assert_eq!(
            error_event(&NetworkError::ConnectionFailure, false),
            Some(Event::NetworkError {
                category: "connection",
                during_body: false,
            })
        );
        assert_eq!(error_event(&NetworkError::LoadCancelled, false), None);
    }
}
