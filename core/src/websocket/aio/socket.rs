//! The TCP connection under the async client's WebSocket, opened here so that
//! a failed write does not end reading (#584).
//!
//! tungstenite answers a Ping from within the next read. If that Pong cannot
//! be written the read fails, and `tokio-tungstenite` reads no further: a
//! Close right behind the Ping would never be seen. So once a connection is
//! in use, its first failed write is kept here for the writer task to report,
//! and it and every later one succeed, going nowhere.

use crate::websocket::aio::{WsSink, WsStream};
use futures_util::StreamExt;
use std::io::{self, IoSlice};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{ready, Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::error::UrlError;
use tokio_tungstenite::tungstenite::handshake::client::Response;
use tokio_tungstenite::tungstenite::http::Uri;
use tokio_tungstenite::tungstenite::Error;
use tokio_tungstenite::{client_async_tls_with_config, Connector, MaybeTlsStream, WebSocketStream};

/// The WebSocket of the async client.
pub(crate) type Ws = WebSocketStream<MaybeTlsStream<Socket>>;

/// What becomes of the writes of one connection.
#[derive(Debug, Default)]
enum State {
    /// A failed write fails for whoever made it: during the handshakes.
    #[default]
    Passed,
    /// The first failed write is kept.
    Kept,
    /// It has failed; the error is there until it is taken.
    Failed(Option<io::Error>),
}

/// The writes of one connection, shared by its [`Socket`] and its writer task.
#[derive(Debug, Default)]
pub(crate) struct Writes {
    state: Mutex<State>,
    /// Notified once a write has failed.
    failed: Notify,
}

impl Writes {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// From here on a failed write is kept for [`failure`](Self::failure)
    /// instead of failing whoever made it.
    pub(crate) fn keep_failure(&self) {
        *self.state() = State::Kept;
    }

    /// Wait for a kept failure and take it. There is one per connection, and
    /// one task may wait for it. Cancel-safe.
    pub(crate) async fn failure(&self) -> io::Error {
        loop {
            if let State::Failed(error) = &mut *self.state() {
                if let Some(error) = error.take() {
                    return error;
                }
            }
            self.failed.notified().await;
        }
    }

    /// Write `len` bytes with `write`, unless a write has failed already.
    fn write(
        &self,
        len: usize,
        write: impl FnOnce() -> Poll<io::Result<usize>>,
    ) -> Poll<io::Result<usize>> {
        let mut state = self.state();
        if matches!(*state, State::Failed(_)) {
            return Poll::Ready(Ok(len));
        }
        match ready!(write()) {
            Err(error) if matches!(*state, State::Kept) => {
                *state = State::Failed(Some(error));
                self.failed.notify_one();
                Poll::Ready(Ok(len))
            }
            result => Poll::Ready(result),
        }
    }
}

/// The TCP connection, below TLS. Reads go straight to it.
#[derive(Debug)]
pub(crate) struct Socket {
    tcp: TcpStream,
    writes: Arc<Writes>,
}

impl Socket {
    pub(crate) fn new(tcp: TcpStream) -> Self {
        Self { tcp, writes: Arc::default() }
    }
}

impl AsyncRead for Socket {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_read(cx, buf)
    }
}

/// Flushing a `TcpStream` does nothing, so only writes can fail.
impl AsyncWrite for Socket {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let Self { tcp, writes } = self.get_mut();
        writes.write(buf.len(), || Pin::new(tcp).poll_write(cx, buf))
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let Self { tcp, writes } = self.get_mut();
        let len = bufs.iter().map(|buf| buf.len()).sum();
        writes.write(len, || Pin::new(tcp).poll_write_vectored(cx, bufs))
    }

    fn is_write_vectored(&self) -> bool {
        self.tcp.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.tcp).poll_shutdown(cx)
    }
}

/// The write half of a connection, with what becomes of its writes.
#[derive(Debug)]
pub(crate) struct WriteHalf {
    pub(crate) sink: WsSink,
    pub(crate) writes: Arc<Writes>,
}

/// Split a connection into its two halves.
pub(crate) fn split(ws: Ws) -> (WriteHalf, WsStream) {
    let writes = Arc::clone(&ws.get_ref().get_ref().writes);
    let (sink, stream) = ws.split();
    (WriteHalf { sink, writes }, stream)
}

/// Connect to `url`, on a [`Socket`]: otherwise exactly what
/// `tokio_tungstenite::connect_async_tls_with_config` does, which only takes
/// a `TcpStream`. A test compares the two.
pub(crate) async fn connect(url: &str, connector: Connector) -> Result<(Ws, Response), Error> {
    let request = url.into_client_request()?;
    let tcp = TcpStream::connect(address(request.uri())?).await.map_err(Error::Io)?;
    client_async_tls_with_config(request, Socket::new(tcp), None, Some(connector)).await
}

/// The host and port to look up for `uri`.
fn address(uri: &Uri) -> Result<String, Error> {
    let host = uri.host().ok_or(Error::Url(UrlError::NoHostName))?;
    // An IPv6 address is looked up without its brackets.
    let host = host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).unwrap_or(host);
    let port = uri
        .port_u16()
        .or(match uri.scheme_str() {
            Some("wss") => Some(443),
            Some("ws") => Some(80),
            _ => None,
        })
        .ok_or(Error::Url(UrlError::UnsupportedUrlScheme))?;
    Ok(format!("{host}:{port}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tls::{build_rustls_config, TlsConfig};
    use tokio::net::TcpListener;

    /// How a connection attempt ended, in full.
    fn shown<S>(
        opened: Result<(WebSocketStream<S>, Response), Error>,
        tcp: impl FnOnce(&WebSocketStream<S>) -> (std::net::SocketAddr, bool),
    ) -> String {
        match opened {
            Ok((ws, response)) => format!("{} {:?}", response.status(), tcp(&ws)),
            Err(error) => format!("{error:?}: {error}"),
        }
    }

    /// Not part of the comparison below: it would connect to whatever this
    /// machine has on these ports.
    #[test]
    fn the_port_defaults_to_the_scheme_s() {
        for (url, expected) in [
            ("ws://example.com/", "example.com:80"),
            ("wss://example.com/", "example.com:443"),
            ("wss://example.com:8443/", "example.com:8443"),
            ("ws://[::1]/", "::1:80"),
        ] {
            assert_eq!(address(&url.parse().unwrap()).unwrap(), expected, "{url}");
        }
    }

    /// Of a newer `tokio-tungstenite` as well: what it does differently has to
    /// be done here too.
    #[tokio::test]
    async fn connects_like_the_library() {
        let mut ports = Vec::new();
        for address in ["127.0.0.1:0", "[::1]:0"] {
            // A machine without IPv6 refuses both alike.
            let Ok(listener) = TcpListener::bind(address).await else { continue };
            ports.push(listener.local_addr().unwrap().port());
            tokio::spawn(async move {
                while let Ok((tcp, _)) = listener.accept().await {
                    tokio::spawn(async move {
                        let _ws = tokio_tungstenite::accept_async(tcp).await;
                    });
                }
            });
        }
        let (v4, v6) = (ports[0], ports.last().unwrap());
        let refused = {
            let unused = TcpListener::bind("127.0.0.1:0").await.unwrap();
            unused.local_addr().unwrap().port()
        };
        let urls = [
            format!("ws://127.0.0.1:{v4}"),
            format!("ws://127.0.0.1:{v4}/path?query=1"),
            format!("ws://user:secret@127.0.0.1:{v4}/"),
            format!("WS://LOCALHOST:{v4}/"),
            format!("ws://localhost:{v4}/"),
            format!("ws://localhost:{v6}/"),
            format!("ws://[::1]:{v6}/"),
            format!("ws://127.0.0.1:{refused}/"),
            // Not a TLS server.
            format!("wss://127.0.0.1:{v4}/"),
            "ws://no-such-host.invalid:1/".to_string(),
            // Refused before anything is opened.
            "http://127.0.0.1/".to_string(),
            "/no-host".to_string(),
            String::new(),
        ];
        let tls = build_rustls_config(&TlsConfig::default()).unwrap();
        let mut connected = 0;
        for url in &urls {
            let connector = || Connector::Rustls(Arc::clone(&tls));
            let library =
                tokio_tungstenite::connect_async_tls_with_config(url, None, false, Some(connector()));
            let (ours, library) = tokio::join!(connect(url, connector()), library);
            let of = |tcp: &TcpStream| (tcp.peer_addr().unwrap(), tcp.nodelay().unwrap());
            let ours = shown(ours, |ws| of(&ws.get_ref().get_ref().tcp));
            let library = shown(library, |ws| of(ws.get_ref().get_ref()));
            assert_eq!(ours, library, "{url:?}");
            connected += usize::from(ours.starts_with("101"));
        }
        assert!(connected >= 4, "only {connected} URLs led to a connection");
    }
}
