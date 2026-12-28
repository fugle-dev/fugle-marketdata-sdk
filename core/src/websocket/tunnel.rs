//! WebSocket connections through an HTTP proxy: the `CONNECT` exchange for
//! the async and the sync client, after which tungstenite runs TLS and the
//! upgrade on the tunnel as it would on a direct connection.

use crate::proxy::{parse_connect_response, resolve, ConnectReject, ProxyEndpoint};
use crate::websocket::ConnectionConfig;
use crate::{MarketDataError, WebSocketErrorKind};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often a blocking `CONNECT` looks for a `disconnect()`.
const ABORT_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// The time a blocking connect has left, and the flag that aborts it.
pub(crate) struct Deadline<'a> {
    at: Option<Instant>,
    stop: &'a AtomicBool,
}

impl<'a> Deadline<'a> {
    pub(crate) fn new(timeout: Duration, stop: &'a AtomicBool) -> Self {
        Self { at: Instant::now().checked_add(timeout), stop }
    }

    pub(crate) fn timed_out() -> MarketDataError {
        MarketDataError::TimeoutError { operation: "WebSocket connect".to_string() }
    }

    /// Time left, `Err` once there is none or the connect is aborted.
    pub(crate) fn remaining(&self) -> Result<Duration, MarketDataError> {
        if self.stop.load(Ordering::SeqCst) {
            return Err(MarketDataError::ConnectionAborted);
        }
        // Capped: a socket rejects a timeout of centuries.
        let left = self
            .at
            .map_or(Duration::MAX, |at| at.saturating_duration_since(Instant::now()))
            .min(Duration::from_secs(86_400));
        if left.is_zero() {
            Err(Self::timed_out())
        } else {
            Ok(left)
        }
    }

    /// Connect to the first of `addrs` that accepts, in order. They share the
    /// time left, and an abort is noticed between two of them. If none does,
    /// the error is the last one's, reported by `io_error`.
    pub(crate) fn connect(
        &self,
        addrs: impl IntoIterator<Item = SocketAddr>,
        io_error: impl Fn(io::Error) -> MarketDataError,
    ) -> Result<TcpStream, MarketDataError> {
        let mut failure = None;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, self.remaining()?) {
                Ok(tcp) => return Ok(tcp),
                Err(e) if e.kind() == ErrorKind::TimedOut => failure = Some(Self::timed_out()),
                Err(e) => failure = Some(io_error(e)),
            }
        }
        Err(failure.unwrap_or_else(|| {
            io_error(io::Error::new(ErrorKind::NotFound, "DNS returned no addresses"))
        }))
    }
}

/// A connection to make through a proxy.
pub(crate) struct Tunnel {
    proxy: Arc<ProxyEndpoint>,
    host: String,
    port: u16,
}

impl Tunnel {
    /// The tunnel `config` calls for, or `None` for a direct connection. A
    /// URL this cannot take apart is left to the direct path to report.
    pub(crate) fn for_config(config: &ConnectionConfig) -> Result<Option<Self>, MarketDataError> {
        let Ok(url) = url::Url::parse(&config.url) else { return Ok(None) };
        let secure = match url.scheme() {
            "wss" | "https" => true,
            "ws" | "http" => false,
            _ => return Ok(None),
        };
        let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else {
            return Ok(None);
        };
        Ok(resolve(&config.proxy, secure, host, port)?.map(|proxy| Self {
            proxy,
            host: host.to_string(),
            port,
        }))
    }

    fn target(&self) -> String {
        format!(
            "{} via {}",
            crate::proxy::authority(&self.host, self.port),
            self.proxy.display()
        )
    }

    /// A transport failure on the way to or through the proxy, reported like
    /// a direct connection's.
    fn io_error(&self, kind: ErrorKind, what: impl std::fmt::Display) -> MarketDataError {
        MarketDataError::from_tungstenite(tungstenite::Error::Io(std::io::Error::new(
            kind,
            format!("proxy CONNECT to {} failed: {what}", self.target()),
        )))
    }

    fn reject(&self, reject: ConnectReject) -> MarketDataError {
        match reject {
            ConnectReject::Status(status) => {
                // The standard phrase: text from the proxy is not repeated.
                let reason = tungstenite::http::StatusCode::from_u16(status)
                    .ok()
                    .and_then(|s| s.canonical_reason())
                    .map_or_else(String::new, |reason| format!(" {reason}"));
                MarketDataError::WebSocketError {
                    kind: WebSocketErrorKind::Http(status),
                    msg: format!("proxy CONNECT to {} rejected: {status}{reason}", self.target()),
                }
            }
            ConnectReject::Malformed(what) => self.io_error(ErrorKind::InvalidData, what),
        }
    }

    /// Open the tunnel. The caller bounds the time and may drop the future at
    /// any point.
    #[cfg(feature = "tokio-comp")]
    pub(crate) async fn open(&self) -> Result<tokio::net::TcpStream, MarketDataError> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let mut tcp = tokio::net::TcpStream::connect((self.proxy.host(), self.proxy.port()))
            .await
            .map_err(|e| self.io_error(e.kind(), e))?;
        tcp.write_all(&self.proxy.connect_request(&self.host, self.port))
            .await
            .map_err(|e| self.io_error(e.kind(), e))?;
        let mut response = Vec::new();
        let mut chunk = [0; 1024];
        loop {
            let read = tcp.read(&mut chunk).await.map_err(|e| self.io_error(e.kind(), e))?;
            if read == 0 {
                return Err(self.io_error(ErrorKind::UnexpectedEof, "the proxy closed the connection"));
            }
            response.extend_from_slice(&chunk[..read]);
            if parse_connect_response(&response).map_err(|r| self.reject(r))?.is_some() {
                return Ok(tcp);
            }
        }
    }

    /// [`open`](Self::open) on a blocking socket, giving up at `deadline`,
    /// or with `ConnectionAborted` soon after it is aborted. The socket is
    /// returned with its read and write timeouts still set.
    pub(crate) fn open_blocking(&self, deadline: &Deadline<'_>) -> Result<TcpStream, MarketDataError> {
        let addrs = (self.proxy.host(), self.proxy.port())
            .to_socket_addrs()
            .map_err(|e| self.io_error(e.kind(), format!("DNS lookup failed: {e}")))?;
        let mut tcp = deadline.connect(addrs, |e| self.io_error(e.kind(), e))?;

        tcp.set_write_timeout(Some(deadline.remaining()?))
            .map_err(|e| self.io_error(e.kind(), e))?;
        tcp.write_all(&self.proxy.connect_request(&self.host, self.port))
            .map_err(|e| self.io_error(e.kind(), e))?;
        let mut response = Vec::new();
        let mut chunk = [0; 1024];
        loop {
            let slice = deadline.remaining()?.min(ABORT_POLL_INTERVAL).max(Duration::from_millis(1));
            tcp.set_read_timeout(Some(slice))
                .map_err(|e| self.io_error(e.kind(), e))?;
            match tcp.read(&mut chunk) {
                Ok(0) => {
                    return Err(self.io_error(ErrorKind::UnexpectedEof, "the proxy closed the connection"))
                }
                Ok(read) => response.extend_from_slice(&chunk[..read]),
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) =>
                {
                    continue
                }
                Err(e) => return Err(self.io_error(e.kind(), e)),
            }
            if parse_connect_response(&response).map_err(|r| self.reject(r))?.is_some() {
                break;
            }
        }
        Ok(tcp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    const LONG: Duration = Duration::from_secs(10);

    fn io_error(e: io::Error) -> MarketDataError {
        MarketDataError::from_tungstenite(e.into())
    }

    /// An address nothing listens on: port 1 is below the range handed out to
    /// other tests.
    fn refusing() -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], 1))
    }

    #[test]
    fn an_address_that_refuses_is_followed_by_the_next() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let accepting = listener.local_addr().unwrap();
        let stop = AtomicBool::new(false);

        let tcp = Deadline::new(LONG, &stop).connect([refusing(), accepting], io_error).unwrap();

        assert_eq!(tcp.peer_addr().unwrap(), accepting);
    }

    #[test]
    fn no_address_left_is_the_last_error() {
        let stop = AtomicBool::new(false);
        let deadline = Deadline::new(LONG, &stop);
        for addrs in [vec![refusing(), refusing()], vec![]] {
            let err = deadline.connect(addrs, io_error).unwrap_err();
            assert!(
                matches!(err, MarketDataError::WebSocketError { kind: WebSocketErrorKind::Io, .. }),
                "{err:?}"
            );
        }
    }

    /// Neither a deadline that has passed nor an abort lets the next address
    /// be tried, even one that would accept.
    #[test]
    fn the_deadline_and_an_abort_cover_every_address() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let accepting = [listener.local_addr().unwrap()];

        let stop = AtomicBool::new(false);
        let err = Deadline::new(Duration::ZERO, &stop).connect(accepting, io_error).unwrap_err();
        assert!(matches!(err, MarketDataError::TimeoutError { .. }), "{err:?}");

        let stop = AtomicBool::new(true);
        let err = Deadline::new(LONG, &stop).connect(accepting, io_error).unwrap_err();
        assert!(matches!(err, MarketDataError::ConnectionAborted), "{err:?}");
    }
}
