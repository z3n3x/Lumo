/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! Optional embedder diagnostics for responses to top-level HTTP navigations.

use std::sync::OnceLock;

use net_traits::{Metadata, NetworkError};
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
}

type Observer = fn(WebViewId, Event);
static OBSERVER: OnceLock<Observer> = OnceLock::new();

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

fn error_event(error: &NetworkError, during_body: bool) -> Option<Event> {
    let category = match error {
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
    };
    Some(Event::NetworkError {
        category,
        during_body,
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
