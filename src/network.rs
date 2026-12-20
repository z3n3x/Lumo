//! In-process TCP transport. Servo keeps its proxy policy, certificate
//! verification, ALPN and HTTP connection pool. No local listener is needed.
use net::browser_net::{self, ConnectFuture, Transport};
use pingora_core::{connectors::TransportConnector, upstreams::peer::BasicPeer};
use std::{
    io,
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

pub fn install() {
    let direct = std::env::var_os("LUMO_NATIVE_TCP").is_some();
    if !direct {
        let _ = browser_net::CONNECT.set(connect);
    }
    let _ = browser_net::OBSERVER.set(report);
    crate::diagnostics::record("transport", format_args!("pingora={}", !direct));
}

fn connect(host: String, port: u16, deadline: Duration) -> ConnectFuture {
    Box::pin(async move {
        let attempt = async {
            static DIALER: OnceLock<TransportConnector> = OnceLock::new();
            let connector = DIALER.get_or_init(|| TransportConnector::new(None));
            let addresses = tokio::net::lookup_host((host.as_str(), port))
                .await
                .inspect_err(|_| report(false, 0, "dns"))?;
            let mut last = io::ErrorKind::AddrNotAvailable;
            for address in addresses {
                // BasicPeer accepts a numeric socket address. Never give
                // its infallible constructor a site-supplied hostname.
                let mut peer = BasicPeer::new(&address.to_string());
                peer.options.connection_timeout = Some(deadline.min(Duration::from_secs(5)));
                match connector.new_stream(&peer).await {
                    Ok(stream) => return Ok(Box::new(stream) as Box<dyn Transport>),
                    Err(_) => last = io::ErrorKind::NotConnected,
                }
            }
            report(false, 0, "tcp_connect");
            Err(io::Error::from(last))
        };
        tokio::time::timeout(deadline, attempt).await.map_err(|_| {
            report(false, 0, "connect_timeout");
            io::Error::from(io::ErrorKind::TimedOut)
        })?
    })
}

pub fn report(navigation: bool, status: u16, kind: &'static str) {
    // A page may generate thousands of identical failures. Keep space for
    // new errors and navigation events without retaining any browsing data.
    static RECENT: Mutex<Vec<(bool, u16, &'static str, Instant)>> = Mutex::new(Vec::new());
    let Ok(mut recent) = RECENT.lock() else {
        return;
    };
    recent.retain(|entry| entry.3.elapsed() < Duration::from_secs(2));
    if recent.len() >= 64
        || recent
            .iter()
            .any(|e| (e.0, e.1, e.2) == (navigation, status, kind))
    {
        return;
    }
    recent.push((navigation, status, kind, Instant::now()));
    drop(recent);
    crate::diagnostics::record(
        "network",
        format_args!("navigation={navigation} status={status} kind={kind}"),
    );
}

pub fn console_class(message: &str) -> &'static str {
    let msg = message
        .get(..message.floor_char_boundary(1024))
        .unwrap_or_default()
        .to_ascii_lowercase();
    for (needle, kind) in [
        ("typeerror", "js_type"),
        ("referenceerror", "js_reference"),
        ("syntaxerror", "js_syntax"),
        ("websocket", "websocket"),
        ("webgl", "webgl"),
        ("cors", "cors"),
        ("content security policy", "csp"),
        ("failed to fetch", "fetch"),
    ] {
        if msg.contains(needle) {
            return kind;
        }
    }
    "console_error"
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn transport_preserves_payload_and_eof() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let task = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0u8; 4];
                socket.read_exact(&mut request).await.unwrap();
                assert_eq!(&request, b"ping");
                socket.write_all(b"pong").await.unwrap();
            });
            let mut stream = connect(addr.ip().to_string(), addr.port(), Duration::from_secs(3))
                .await
                .unwrap();
            stream.write_all(b"ping").await.unwrap();
            stream.flush().await.unwrap();
            let mut response = Vec::new();
            tokio::time::timeout(Duration::from_secs(3), stream.read_to_end(&mut response))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(response, b"pong");
            task.await.unwrap();
        });
    }

    #[test]
    fn diagnostic_labels_never_echo_messages() {
        assert_eq!(console_class("TypeError: private content"), "js_type");
        assert_eq!(console_class("token=secret"), "console_error");
        assert_eq!(console_class(&"界".repeat(500)), "console_error");
    }
}
