//! Optional embedder hooks. Only fixed error classes and status codes cross
//! the diagnostic boundary, never headers, bodies, URLs or raw error strings.
use hyper_util::client::legacy::connect::{Connected, Connection};
use net_traits::NetworkError;
use std::{
    future::Future,
    io,
    pin::Pin,
    sync::OnceLock,
    task::{Context, Poll},
    time::Duration,
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

pub trait Transport: AsyncRead + AsyncWrite + Send + Sync + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Sync + Unpin> Transport for T {}

pub type ConnectFuture = Pin<Box<dyn Future<Output = io::Result<Box<dyn Transport>>> + Send>>;
pub type Connect = fn(String, u16, Duration) -> ConnectFuture;
pub static CONNECT: OnceLock<Connect> = OnceLock::new();

pub enum Socket {
    Native(TcpStream),
    Managed(Box<dyn Transport>),
}

impl Socket {
    fn stream(&mut self) -> Pin<&mut dyn Transport> {
        match self {
            Self::Native(s) => Pin::new(s),
            Self::Managed(s) => Pin::new(&mut **s),
        }
    }
}

impl Connection for Socket {
    fn connected(&self) -> Connected {
        match self {
            Self::Native(s) => s.connected(),
            Self::Managed(_) => Connected::new(),
        }
    }
}

impl AsyncRead for Socket {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.stream().poll_read(cx, buf)
    }
}
impl AsyncWrite for Socket {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.stream().poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.stream().poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.stream().poll_shutdown(cx)
    }
}

pub type Observer = fn(bool, u16, &'static str);
pub static OBSERVER: OnceLock<Observer> = OnceLock::new();
pub fn report(navigation: bool, status: u16, kind: &'static str) {
    if let Some(callback) = OBSERVER.get() {
        callback(navigation, status, kind);
    }
}

pub(crate) fn failure(navigation: bool, error: &NetworkError) {
    use NetworkError::*;
    let class = match error {
        LoadCancelled => return,
        SslValidation(..) => "certificate",
        CorsGeneral | CorsCredentials | CorsAllowMethods | CorsAllowHeaders | CorsMethod
        | CorsAuthorization | CorsHeaders | CrossOriginResponse => "cors",
        ConnectionFailure => "connection",
        TooManyRedirects | RedirectError => "redirect",
        ContentSecurityPolicy => "csp",
        Nosniff | MimeType(_) => "mime",
        SubresourceIntegrity => "integrity",
        MixedContent => "mixed_content",
        WebsocketConnectionFailure(_) => "websocket",
        DecompressionError => "decompression",
        CacheError => "cache",
        HttpError(_) => "http_transport",
        _ => "fetch",
    };
    report(navigation, 0, class);
}
