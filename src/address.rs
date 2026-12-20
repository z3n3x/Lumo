/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

use crate::language::translate as tr;
use std::net::Ipv4Addr;

use url::{Host, Url};

const INVALID_ADDRESS: &str = "Введите корректный адрес HTTP или HTTPS";
const EMPTY_INPUT: &str = "Введите адрес или поисковый запрос";
const SEARCH_HOME: &str = "https://duckduckgo.com/";

fn valid_web_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
}

pub fn parse_address(input: &str) -> Result<Url, &'static str> {
    let input = input.trim();
    let error = tr(INVALID_ADDRESS);
    if input.is_empty()
        || input
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
        || input.contains('\\')
    {
        return Err(error);
    }
    if let Some((scheme, rest)) = input.split_once("://")
        && !scheme.contains(['/', '?', '#'])
    {
        if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
            || rest.starts_with(['/', '?', '#', '\\'])
        {
            return Err(error);
        }
        return Url::parse(input).ok().filter(valid_web_url).ok_or(error);
    }

    let authority = input.split(['/', '?', '#']).next().unwrap_or_default();
    if !authority.starts_with('[')
        && let Some((_, port)) = authority.split_once(':')
        && (port.is_empty() || !port.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Err(error);
    }
    let url = Url::parse(&format!("https://{input}")).map_err(|_| error)?;
    if !valid_web_url(&url) {
        return Err(error);
    }
    let local = match url.host() {
        Some(Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    if local {
        // Parse again to retain explicit ports such as 443 on HTTP.
        return Url::parse(&format!("http://{input}")).map_err(|_| error);
    }
    Ok(url)
}

/// Resolve an entry from the address bar without making a network request.
/// Preserve explicit addresses and local hosts. Free text goes to search only
/// after submission; unsupported schemes and malformed explicit addresses do
/// not leak into a search URL.
pub fn resolve_address_bar(input: &str) -> Result<Url, &'static str> {
    let input = input.trim();
    if input.is_empty() {
        return Err(tr(EMPTY_INPUT));
    }
    if input.chars().any(char::is_control) {
        return Err(tr(INVALID_ADDRESS));
    }

    let authority = input.split(['/', '?', '#']).next().unwrap_or_default();
    let prefix = input.split_once(':').map(|(head, _)| head);
    let explicit_web = prefix.is_some_and(|head| {
        head.eq_ignore_ascii_case("http") || head.eq_ignore_ascii_case("https")
    });
    let non_web_or_path = input.starts_with(['/', '\\'])
        || prefix.is_some_and(|head| {
            matches!(
                head.to_ascii_lowercase().as_str(),
                "file"
                    | "data"
                    | "javascript"
                    | "vbscript"
                    | "about"
                    | "blob"
                    | "view-source"
                    | "mailto"
                    | "ftp"
                    | "ws"
                    | "wss"
            )
        })
        || prefix.is_some_and(|head| head.len() == 1 && input.contains('\\'))
        || authority.contains('@') && authority.contains(':');
    let other_explicit_scheme = input.split_once("://").is_some_and(|(head, _)| {
        !head.is_empty()
            && head
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
    });
    if non_web_or_path {
        return Err(tr(INVALID_ADDRESS));
    }
    if explicit_web
        || other_explicit_scheme
        || (!input.chars().any(char::is_whitespace) && looks_like_authority(authority))
    {
        return parse_address(input);
    }
    Ok(search_url(input))
}

/// Force search rather than navigation, even for a URL-looking selection.
pub fn search_url(query: &str) -> Url {
    let mut url = Url::parse(SEARCH_HOME).expect("static DuckDuckGo URL");
    url.query_pairs_mut().append_pair("q", query);
    url
}

fn looks_like_authority(authority: &str) -> bool {
    if authority.contains('@') {
        return false;
    }
    if authority.starts_with('[') {
        return true;
    }
    let host = authority
        .split_once(':')
        .map_or(authority, |(host, _)| host);
    let host = host.trim_end_matches('.');
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<Ipv4Addr>().is_ok()
        || host.rsplit_once('.').is_some_and(|(stem, suffix)| {
            !stem.is_empty() && suffix.chars().any(char::is_alphabetic)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_public_and_loopback_addresses() {
        for (input, expected) in [
            ("example.com", "https://example.com/"),
            (
                "example.com/?from=https://example.org",
                "https://example.com/?from=https://example.org",
            ),
            (
                "https://example.com/page?q=a#b",
                "https://example.com/page?q=a#b",
            ),
            ("localhost:3000", "http://localhost:3000/"),
            ("127.0.0.1:443", "http://127.0.0.1:443/"),
            ("[::1]:8080", "http://[::1]:8080/"),
            ("http://devbox:8080", "http://devbox:8080/"),
        ] {
            assert_eq!(parse_address(input).unwrap().as_str(), expected);
        }
    }

    #[test]
    fn reports_invalid_addresses() {
        for input in [
            "",
            "two words",
            "file:///etc/hosts",
            "javascript:alert(1)",
            "https://",
        ] {
            assert!(parse_address(input).is_err(), "{input}");
        }
    }

    #[test]
    fn address_bar_opens_hosts_without_web_search() {
        for (input, expected) in [
            ("example.com", "https://example.com/"),
            ("  https://example.com/a?q=x  ", "https://example.com/a?q=x"),
            ("https://intranet", "https://intranet/"),
            ("localhost:1234", "http://localhost:1234/"),
            ("[::1]:1234", "http://[::1]:1234/"),
            ("127.0.0.1", "http://127.0.0.1/"),
            ("пример.рф", "https://xn--e1afmkfd.xn--p1ai/"),
        ] {
            assert_eq!(resolve_address_bar(input).unwrap().as_str(), expected);
        }
    }

    #[test]
    fn search_is_a_single_duckduckgo_query() {
        for query in [
            "погода завтра",
            "DuckDuckGo",
            "site:example.org",
            "3.14",
            "C++ & Rust #2026",
            "google.com alternatives",
            "https best practices",
            "Rust % encoding",
        ] {
            let url = resolve_address_bar(query).unwrap();
            assert_eq!(url.host_str(), Some("duckduckgo.com"));
            assert_eq!(url.scheme(), "https");
            assert_eq!(url.path(), "/");
            assert!(url.fragment().is_none());
            let pairs: Vec<_> = url.query_pairs().collect();
            assert_eq!(pairs.len(), 1);
            assert_eq!(pairs[0].0, "q");
            assert_eq!(pairs[0].1, query);
        }
    }

    #[test]
    fn unsupported_or_malformed_explicit_addresses_are_not_searched() {
        for input in [
            " ",
            "https://",
            "https://example.com:abc",
            "google.com:abc",
            "https:example.com",
            "file:///C:/private",
            "javascript:alert(1)",
            "ftp://example.com",
            "C:\\private\\notes",
            "https://user:secret@example.com",
            "user:secret@example.com",
            "http://[]",
            "//example.com",
            "example.com\\private",
        ] {
            assert!(resolve_address_bar(input).is_err(), "{input}");
        }
    }
}
