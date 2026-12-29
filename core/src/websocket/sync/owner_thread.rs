//! Owner-thread + reconnect supervisor for the sync WebSocket client.
//!
//! Single thread per connected client: owns the `tungstenite::WebSocket`,
//! drains the outbound write queue, and parses inbound frames.
//! On disconnect, optionally runs the reconnect loop and rebuilds the
//! WebSocket+queue+state in place.

use crate::websocket::connection_event::{
    peer_close_disconnect, will_reconnect_after, ConnectionClose,
};
use crate::websocket::liveness::{
    probe_frame, FailWaitersOnDrop, LatencyWaiters, Liveness, LivenessAction,
};
use crate::websocket::tunnel::{Deadline, Tunnel};
use crate::websocket::stream_queue::{rejected_reason, StreamSender, MAX_ATTEMPTS_REASON};
use crate::websocket::protocol::{
    classify_auth_response, closed_during_auth, frame_auth, frame_resubscribe, parse_binary_frame,
    parse_text_frame, AuthHandshake, AuthOutcome, ResubscribeFrame, AUTH_FAILED_CLOSE_TIMEOUT,
};
use crate::websocket::{
    ConnectionConfig, ConnectionEvent, ConnectionState, DisconnectIntent, HealthCheckConfig,
    ReconnectionManager, SubscriptionManager,
};
use crate::models::{AuthRequest, WebSocketMessage};
use crate::websocket::credentials::CredentialsSlot;
use crate::MarketDataError;
use crate::tracing_compat::{debug, warn};
use std::collections::VecDeque;
use std::io::{self, ErrorKind, IoSlice, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, RwLock, PoisonError};
use std::time::{Duration, Instant};
use tungstenite::stream::{MaybeTlsStream, Mode};
use tungstenite::{Message, WebSocket};

/// Short read-timeout used as the polling interval on the owner thread.
/// The owner cycles between blocking reads (bounded by this duration) and
/// draining the outbound write queue. Keeping it small (200ms) caps the
/// worst-case outbound write latency under low inbound traffic.
const READ_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Longest wait between two looks at a handshake in progress.
const HANDSHAKE_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Longest wait of one socket read while authenticating, and so how late the
/// end of `auth_timeout` may be noticed when a frame arrives in pieces.
const AUTH_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Write timeout of the socket while the health check's probe is enabled.
///
/// Writes here block the owner thread, so a stuck socket would also stop
/// the liveness check that is meant to notice it. The value is fixed rather
/// than tied to `probe_timeout`, so a short probe timeout never fails an
/// ordinary write such as a large batch of subscriptions; the probe's own
/// write is bounded by its deadline instead (see [`write_probe`]).
const PROBE_MODE_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Outbound queue capacity. Matches the async path (`aio::writer` uses 64).
pub(crate) const WRITE_QUEUE_CAPACITY: usize = 64;

/// Bounded wait for the server's Close acknowledgement after the local
/// Close frame is sent. Caps the worst-case latency of `disconnect()` /
/// `shutdown_with_timeout()` on the sync side; the supervisor thread
/// returns even if the peer never replies.
pub(crate) const CLOSE_ACK_DEADLINE: Duration = Duration::from_secs(2);

/// Longest a supervisor told to stop may go without finishing the write of a
/// frame before its socket is shut down under it (#426).
const WRITE_STALL_LIMIT: Duration = Duration::from_secs(5);

/// Most frames read after a failed write before it is reported, as on the
/// async client.
const WRITE_FAILURE_DRAIN_LIMIT: usize = 256;

/// Longest those frames are read for: a few large ones would otherwise take
/// long to get through.
const WRITE_FAILURE_DRAIN_TIME: Duration = Duration::from_millis(500);

pub(crate) type SyncWs = WebSocket<MaybeTlsStream<Socket>>;

/// The TCP connection under a [`SyncWs`], whose reads can be made to stop.
///
/// `ws.read()` returns only with a whole frame, or when one read of the socket
/// times out. A peer sending a large frame a few bytes at a time never lets
/// one time out, so a limit on the whole call has to be checked down here,
/// below TLS (#478). Past it, a read fails like one that timed out; what
/// arrived of the frame is kept for the next.
#[derive(Debug)]
pub(crate) struct Socket {
    tcp: TcpStream,
    /// Reads fail from this instant on.
    read_until: Option<Instant>,
    /// Reads fail while this is set.
    interrupt: Option<Arc<AtomicBool>>,
    /// Writes go nowhere, and succeed; see [`read_only_what_arrived`].
    discard_writes: bool,
}

impl Socket {
    pub(crate) fn new(tcp: TcpStream) -> Self {
        Self { tcp, read_until: None, interrupt: None, discard_writes: false }
    }
}

impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.read_until.is_some_and(|until| Instant::now() >= until)
            || self.interrupt.as_ref().is_some_and(|flag| flag.load(Ordering::SeqCst))
        {
            return Err(ErrorKind::TimedOut.into());
        }
        self.tcp.read(buf)
    }
}

impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.discard_writes {
            return Ok(buf.len());
        }
        self.tcp.write(buf)
    }

    fn write_vectored(&mut self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        if self.discard_writes {
            return Ok(bufs.iter().map(|buf| buf.len()).sum());
        }
        self.tcp.write_vectored(bufs)
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.discard_writes {
            return Ok(());
        }
        self.tcp.flush()
    }
}

/// How long the queue may stay empty while a caller still holds a sender:
/// one that waited for room and is about to use it. Ample for its thread to
/// get to run.
const LATE_CALLER_WAIT: Duration = Duration::from_millis(100);

/// Drain pending outbound JSON frames from `write_rx` synchronously, those
/// of callers still waiting for room included. Best-effort: write failures
/// are ignored (the connection is shutting down anyway). Takes the receiver,
/// so that a caller too late to be sent gets an error.
fn drain_write_queue(ws: &mut SyncWs, write_rx: mpsc::Receiver<String>, shared: &OwnerShared) {
    while let Ok(json) = write_rx.recv_timeout(LATE_CALLER_WAIT) {
        if shared.abort.load(Ordering::SeqCst) {
            return;
        }
        if ws.send(Message::Text(json.into())).is_err() {
            return;
        }
        shared.note_write();
    }
}

/// Bounded wait for the peer's Close acknowledgement.
///
/// After we issue our Close frame, RFC 6455 requires reading until the
/// peer also closes (manifesting as `Message::Close` or
/// `tungstenite::Error::ConnectionClosed`/`AlreadyClosed`). This gives up
/// after `deadline`, in the middle of a frame too, so a wedged peer cannot
/// block `disconnect()` for longer.
fn await_close_ack(ws: &mut SyncWs, deadline: Duration) {
    let stop_at = Instant::now() + deadline;
    if let Some(socket) = socket(ws) {
        socket.interrupt = None;
        socket.read_until = Some(stop_at);
    }
    // A read may also write: what is left of our Close.
    set_read_timeout(ws, Some(Duration::from_millis(50)));
    set_write_timeout(ws, Some(Duration::from_millis(50)));
    while Instant::now() < stop_at {
        match ws.read() {
            Ok(Message::Close(_)) => return,
            Err(tungstenite::Error::ConnectionClosed)
            | Err(tungstenite::Error::AlreadyClosed) => return,
            Err(tungstenite::Error::Io(e))
                if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut =>
            {
                continue;
            }
            // Any other variant — peer already gone; stop reading.
            Err(_) => return,
            // Drain remaining frames quietly during shutdown.
            Ok(_) => continue,
        }
    }
}

/// Shared state owned by the `WebSocketClient` and updated by the owner thread.
pub(crate) struct OwnerShared {
    pub config: ConnectionConfig,
    /// The credential each connection attempt sends (#322).
    pub credentials: CredentialsSlot,
    pub tls_config: Arc<rustls::ClientConfig>,
    pub health: HealthCheckConfig,
    /// Pending `measure_latency()` calls, answered by the owner loop.
    pub latency: LatencyWaiters,
    pub reconnection: Mutex<ReconnectionManager>,
    pub state: Arc<RwLock<ConnectionState>>,
    pub subscriptions: Arc<SubscriptionManager>,
    /// The client's ordered stream of messages and events.
    pub stream: StreamSender,
    /// Current outbound sender. Replaced on every reconnect so live `subscribe`
    /// callers pick up the new channel via `.lock().clone()`.
    pub write_tx_slot: Mutex<Option<mpsc::SyncSender<String>>>,
    /// Held while a new connection takes over the stored subscriptions, and
    /// while `subscribe()` / `unsubscribe()` record one and pick the sender
    /// (#407, #409). Taken before `write_tx_slot`, the stream's lock and
    /// `state`.
    pub handoff: Mutex<()>,
    pub should_stop: Arc<AtomicBool>,
    /// Set by `disconnect()`, `force_close()` and drop before `should_stop`,
    /// and never cleared: the client is being closed for good.
    pub closing: AtomicBool,
    /// Set while `reconnect()` stops the supervisor to open another
    /// connection, so that the stop is not taken for a close (#409).
    pub replacing: AtomicBool,
    /// Set by `force_close()` before `should_stop`: the owner loop then
    /// drops the socket without draining writes or sending Close, like the
    /// async client's abort.
    pub abort: AtomicBool,
    /// A second handle on the socket the owner loop is using, to shut it
    /// down from another thread: the owner thread has no other way out of a
    /// write to a peer that is not reading (#426).
    pub socket: Mutex<Option<TcpStream>>,
    /// When a queued frame was last written: whether a supervisor that was
    /// told to stop is still getting through them.
    pub last_write: Mutex<Instant>,
    /// Whether the supervisor thread is running, for every caller that stops
    /// it to wait on; see [`running`](Self::running).
    pub supervisor: (Mutex<bool>, Condvar),
    /// Drop counter for the inbound message queue (drop-newest backpressure).
    /// Exposed via `WebSocketClient::messages_dropped_total`. Mirrors to
    /// `metrics_compat::COUNTER_MESSAGES_DROPPED` when the `metrics` feature
    /// is enabled.
    pub messages_dropped: crate::metrics_compat::DropCounter,
    /// Drop counter for the stream's event allowance (drop-newest backpressure).
    /// Exposed via `WebSocketClient::events_dropped_total`. Mirrors to
    /// `metrics_compat::COUNTER_EVENTS_DROPPED` when the `metrics` feature
    /// is enabled.
    pub events_dropped: crate::metrics_compat::DropCounter,
    /// Test hook: an automatic reconnect that authenticated, before it
    /// hands the stored subscriptions over to its new connection.
    #[cfg(test)]
    pub replay_hold: TestPause,
    /// Test hook: a new connection about to queue the stored subscriptions.
    #[cfg(test)]
    pub before_replay: TestPause,
    /// Test hook: a `reconnect()` whose old supervisor has ended.
    #[cfg(test)]
    pub supervisor_stopped: TestPause,
    /// Test hook: a `reconnect()` about to leave the state `Connected`.
    #[cfg(test)]
    pub leaving_connected: TestPause,
    /// Test hook: a `connect()` authenticated, its supervisor not started.
    #[cfg(test)]
    pub before_supervisor: TestPause,
    /// Test hook: a `subscribe()` or `unsubscribe()` that has read the state
    /// and the sender, before it checks whether the client is closing.
    #[cfg(test)]
    pub sender_read: TestPause,
    /// Test hook: a write has failed, and what arrived before is about to be
    /// read.
    #[cfg(test)]
    pub write_failed: TestPause,
}

impl OwnerShared {
    /// `should_stop` for a `reconnect()` only: another connection follows.
    pub(crate) fn replacing(&self) -> bool {
        self.replacing.load(Ordering::SeqCst) && !self.closing.load(Ordering::SeqCst)
    }

    /// Fail the owner thread's socket reads and writes, a blocked one
    /// included. The owner loop then ends, dropping the outbound queue's
    /// receiver, which releases callers waiting for a place in it. Set
    /// `should_stop` first, so that this is not reported as a lost
    /// connection.
    pub(crate) fn shutdown_socket(&self) {
        if let Some(socket) = self.socket.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
            let _ = socket.shutdown(Shutdown::Both);
            #[cfg(windows)]
            cancel_pending_io(socket);
        }
    }

    fn note_write(&self) {
        *self.last_write.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    /// Mark the supervisor as running until the guard is dropped, by the
    /// thread as it ends, unwinding included.
    pub(crate) fn running(self: &Arc<Self>) -> Running {
        *self.supervisor.0.lock().unwrap_or_else(PoisonError::into_inner) = true;
        Running(Arc::clone(self))
    }

    pub(crate) fn supervisor_running(&self) -> bool {
        *self.supervisor.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wait up to `limit` for the supervisor to end; `true` if it has, or
    /// none was started.
    pub(crate) fn wait_ended(&self, limit: Duration) -> bool {
        let (running, ended) = &self.supervisor;
        let running = running.lock().unwrap_or_else(PoisonError::into_inner);
        let (running, _) = ended
            .wait_timeout_while(running, limit, |running| *running)
            .unwrap_or_else(PoisonError::into_inner);
        !*running
    }

    /// Wait for a supervisor told to stop at `stopped_at`, shutting its
    /// socket down once [`WRITE_STALL_LIMIT`] passes without a whole frame
    /// written. A peer that takes each frame within that keeps all of them.
    pub(crate) fn wait_unless_stalled(&self, stopped_at: Instant) {
        loop {
            let last_write = *self.last_write.lock().unwrap_or_else(PoisonError::into_inner);
            let mut wait = (last_write.max(stopped_at) + WRITE_STALL_LIMIT)
                .saturating_duration_since(Instant::now());
            if wait.is_zero() {
                self.shutdown_socket();
                wait = READ_POLL_INTERVAL;
            }
            if self.wait_ended(wait) {
                return;
            }
        }
    }

    /// Wait up to `limit` for a supervisor told to stop, then shut its
    /// socket down until it ends, whatever it still had to write. A client
    /// being closed meanwhile keeps to the close's own rule,
    /// [`wait_unless_stalled`](Self::wait_unless_stalled).
    pub(crate) fn wait_at_most(&self, limit: Duration) {
        let mut wait = limit;
        while !self.wait_ended(wait) {
            if self.closing.load(Ordering::SeqCst) {
                return self.wait_unless_stalled(Instant::now());
            }
            self.shutdown_socket();
            wait = READ_POLL_INTERVAL;
        }
    }
}

/// See [`OwnerShared::running`].
pub(crate) struct Running(Arc<OwnerShared>);

impl Drop for Running {
    fn drop(&mut self) {
        let (running, ended) = &self.0.supervisor;
        *running.lock().unwrap_or_else(PoisonError::into_inner) = false;
        ended.notify_all();
    }
}

/// End a read or write another thread is blocked in. On Windows `shutdown`
/// fails the ones that follow but leaves a blocked `send` waiting. Call it
/// after `shutdown`, so that a write begun in between fails too.
#[cfg(windows)]
fn cancel_pending_io(socket: &TcpStream) {
    use std::os::windows::io::AsRawSocket;
    // SAFETY: `socket` is open for the whole call, and a null `OVERLAPPED`
    // asks for every operation pending on it; nothing is dereferenced.
    unsafe {
        windows_sys::Win32::System::IO::CancelIoEx(socket.as_raw_socket() as _, std::ptr::null());
    }
}

/// Sleep for `delay`, or until told to stop: the delay can be a minute, and
/// `reconnect()` and drop join this thread (#426).
fn backoff(shared: &OwnerShared, delay: Duration) {
    let until = Instant::now() + delay;
    while !shared.should_stop.load(Ordering::SeqCst) {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return;
        }
        std::thread::sleep(left.min(READ_POLL_INTERVAL));
    }
}

/// Keeps [`OwnerShared::socket`] filled while a connection authenticates or
/// its owner loop runs. Emptied afterwards, as the second handle would keep
/// the connection open.
struct RegisteredSocket<'a>(&'a OwnerShared);

impl<'a> RegisteredSocket<'a> {
    fn new(ws: &mut SyncWs, shared: &'a OwnerShared) -> Self {
        let socket = tcp_stream(ws).and_then(|tcp| match tcp.try_clone() {
            Ok(socket) => Some(socket),
            Err(_e) => {
                warn!(
                    target: "fugle_marketdata::ws",
                    error = %_e,
                    "socket not cloned: a stalled write cannot be interrupted"
                );
                None
            }
        });
        *shared.socket.lock().unwrap_or_else(PoisonError::into_inner) = socket;
        Self(shared)
    }
}

impl Drop for RegisteredSocket<'_> {
    fn drop(&mut self) {
        *self.0.socket.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

/// Test hook: once armed, holds the first caller to reach it until the test
/// lets it go on; later callers pass.
#[cfg(test)]
#[derive(Debug, Default)]
pub(crate) struct TestPause(Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>);

#[cfg(test)]
impl TestPause {
    /// Arm the hook. The receiver fires when a caller is held; sending on
    /// the sender lets it go on.
    pub(crate) fn arm(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (reached_tx, reached_rx) = mpsc::channel();
        let (resume_tx, resume_rx) = mpsc::channel();
        *self.0.lock().expect("test pause") = Some((reached_tx, resume_rx));
        (reached_rx, resume_tx)
    }

    pub(crate) fn reached(&self) {
        let armed = self.0.lock().expect("test pause").take();
        if let Some((reached, resume)) = armed {
            let _ = reached.send(());
            let _ = resume.recv();
        }
    }
}

/// Open a fresh WebSocket, with TLS for `wss`. Every address of the host is
/// tried in turn (#526).
///
/// Transport failures — DNS, TCP, TLS and the HTTP upgrade — are reported
/// through `MarketDataError::from_tungstenite` like the async client's, so both
/// clients give a refused connection the same `WebSocketError` (code 3002,
/// kind `Io`), a rejected server certificate the same `TlsCertificate`
/// (code 2013, #456), a rejected upgrade the same `Http(status)` and a
/// connect that runs out of `connect_timeout` the same `TimeoutError` (#201).
/// Only a URL the client cannot take apart is a `ConnectionError`.
///
/// `connect_timeout` covers the whole connect. Setting `stop` aborts it with
/// `ConnectionAborted`, except while the TCP connection is being opened.
pub(crate) fn do_blocking_connect(
    config: &ConnectionConfig,
    tls_config: Arc<rustls::ClientConfig>,
    stop: &AtomicBool,
) -> Result<SyncWs, MarketDataError> {
    let url: url::Url = config.url.parse().map_err(|e: url::ParseError| {
        MarketDataError::ConnectionError {
            msg: format!("Invalid URL: {e}"),
        }
    })?;
    let host = url.host().ok_or_else(|| MarketDataError::ConnectionError {
        msg: "URL missing host".to_string(),
    })?;
    if url.port_or_known_default().is_none() {
        return Err(MarketDataError::ConnectionError {
            msg: "URL missing port".to_string(),
        });
    }

    let tunnel = Tunnel::for_config(config)?;
    let deadline = Deadline::new(config.connect_timeout, stop);
    let tcp = if let Some(tunnel) = tunnel {
        tunnel.open_blocking(&deadline)?
    } else {
        // Reported as tungstenite's `Io` error, like the async client's.
        let io_error = |e: std::io::Error, what: &str| {
            tungstenite::Error::Io(std::io::Error::new(e.kind(), format!("{what}: {e}")))
        };
        // Takes an IPv6 address out of its brackets, which a lookup of
        // `host_str()` would not (#564).
        let addrs = url
            .socket_addrs(|| None)
            .map_err(|e| MarketDataError::from_tungstenite(io_error(e, "DNS lookup failed")))?;
        // One that runs out of `connect_timeout` is a `TimeoutError`, as on
        // the async client.
        deadline.connect(addrs, |e| {
            MarketDataError::from_tungstenite(io_error(e, "TCP connect failed"))
        })?
    };
    tcp.set_nodelay(true).ok();

    // TLS and the upgrade run on a non-blocking socket, so that neither a
    // silent peer nor one sending a byte at a time outlasts the deadline.
    // (A read timeout would surface as `TimedOut` on Windows, which
    // tungstenite does not resume from.)
    let socket_error = |e: std::io::Error| MarketDataError::from_tungstenite(e.into());
    tcp.set_read_timeout(None).map_err(socket_error)?;
    tcp.set_write_timeout(None).map_err(socket_error)?;
    tcp.set_nonblocking(true).map_err(socket_error)?;
    let stream = wrap_tls(&config.url, &host, Socket::new(tcp), tls_config)
        .map_err(MarketDataError::from_tungstenite)?;
    let mut attempt = tungstenite::client::client_with_config(config.url.as_str(), stream, None);
    let mut pause = Duration::from_millis(1);
    let mut ws = loop {
        match attempt {
            Ok((ws, _response)) => break ws,
            Err(tungstenite::HandshakeError::Failure(e)) => {
                return Err(MarketDataError::from_tungstenite(e))
            }
            Err(tungstenite::HandshakeError::Interrupted(handshake)) => {
                std::thread::sleep(pause.min(deadline.remaining()?));
                pause = (pause * 2).min(HANDSHAKE_POLL_INTERVAL);
                attempt = handshake.handshake();
            }
        }
    };
    if let Some(tcp) = tcp_stream(&mut ws) {
        tcp.set_nonblocking(false).map_err(socket_error)?;
    }

    Ok(ws)
}

/// The stream for `url` on `socket`: with TLS for `wss`, handshaken by the
/// first write. tungstenite's own wrapper takes the name to verify from the
/// URL with an IPv6 address still in its brackets, which is not a valid one
/// (#564).
fn wrap_tls(
    url: &str,
    host: &url::Host<&str>,
    socket: Socket,
    tls_config: Arc<rustls::ClientConfig>,
) -> tungstenite::Result<MaybeTlsStream<Socket>> {
    use rustls::pki_types::ServerName;
    use tungstenite::client::{uri_mode, IntoClientRequest};
    use tungstenite::error::TlsError;

    match uri_mode(url.into_client_request()?.uri())? {
        Mode::Plain => Ok(MaybeTlsStream::Plain(socket)),
        Mode::Tls => {
            let name = match *host {
                url::Host::Domain(name) => ServerName::try_from(name.to_owned())
                    .map_err(|_| TlsError::InvalidDnsName)?,
                url::Host::Ipv4(ip) => ServerName::from(std::net::IpAddr::from(ip)),
                url::Host::Ipv6(ip) => ServerName::from(std::net::IpAddr::from(ip)),
            };
            let session =
                rustls::ClientConnection::new(tls_config, name).map_err(TlsError::from)?;
            Ok(MaybeTlsStream::Rustls(rustls::StreamOwned::new(session, socket)))
        }
    }
}

/// Apply `set_read_timeout` to the underlying `TcpStream`, going through the
/// `MaybeTlsStream::Rustls` wrapper. Without the explicit downcast,
/// `set_read_timeout` is unreachable through the WebSocket facade.
pub(crate) fn set_read_timeout(ws: &mut SyncWs, t: Option<Duration>) {
    if let Some(tcp) = tcp_stream(ws) {
        let _ = tcp.set_read_timeout(t);
    }
}

/// Apply `set_write_timeout` to the underlying `TcpStream`; see
/// [`set_read_timeout`].
fn set_write_timeout(ws: &mut SyncWs, t: Option<Duration>) {
    if let Some(tcp) = tcp_stream(ws) {
        let _ = tcp.set_write_timeout(t);
    }
}

/// Make reads of the socket fail from `until` on; see [`Socket`].
fn set_read_until(ws: &mut SyncWs, until: Option<Instant>) {
    if let Some(socket) = socket(ws) {
        socket.read_until = until;
    }
}

fn tcp_stream(ws: &mut SyncWs) -> Option<&mut TcpStream> {
    socket(ws).map(|socket| &mut socket.tcp)
}

fn socket(ws: &mut SyncWs) -> Option<&mut Socket> {
    match ws.get_mut() {
        MaybeTlsStream::Plain(s) => Some(s),
        MaybeTlsStream::Rustls(s) => Some(&mut s.sock),
        _ => {
            // NativeTls variant not enabled by our feature flags. The catch-all
            // here is intentional but should be made exhaustive if we add
            // native-tls support in the future.
            None
        }
    }
}

/// Whether a read or write only ran out of time: the connection is still up.
fn timed_out(e: &tungstenite::Error) -> bool {
    matches!(e, tungstenite::Error::Io(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut))
}

/// Any inbound frame proves the connection alive.
fn on_inbound(liveness: &mut Option<Liveness<Instant>>) {
    if let Some(liveness) = liveness.as_mut() {
        liveness.on_inbound(Instant::now());
    }
}

/// Prepare a connection whose write failed for reading what has already
/// arrived, before it is dropped: reads do not wait, and end after
/// [`WRITE_FAILURE_DRAIN_TIME`].
///
/// Nothing is written to it from here on. A read would otherwise first try to
/// write what is left of the failed frame (TLS) or the Pong for a Ping, and
/// fail again instead of getting to a Close.
fn read_only_what_arrived(ws: &mut SyncWs) {
    if let Some(socket) = socket(ws) {
        socket.discard_writes = true;
        socket.read_until = Some(Instant::now() + WRITE_FAILURE_DRAIN_TIME);
        let _ = socket.tcp.set_nonblocking(true);
    }
}

/// A write that ends the connection, not reported yet.
enum FailedWrite {
    Failed(tungstenite::Error),
    /// A probe that could not be written before its deadline, and the window
    /// of the health check.
    ProbeTimedOut(Duration),
}

/// What became of a probe written by the owner thread.
enum ProbeWrite {
    Sent,
    /// It could not be written before its deadline: no answer can come.
    TimedOut,
    Failed(tungstenite::Error),
}

/// Write a probe, bounded by `deadline` so a stuck socket cannot hold the
/// verdict back, then restore the connection's write timeout.
fn write_probe(ws: &mut SyncWs, deadline: Instant) -> ProbeWrite {
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(1));
    set_write_timeout(ws, Some(remaining));
    let result = ws.send(Message::Text(probe_frame().into()));
    set_write_timeout(ws, Some(PROBE_MODE_WRITE_TIMEOUT));
    match result {
        Ok(()) => ProbeWrite::Sent,
        Err(e) if timed_out(&e) => ProbeWrite::TimedOut,
        Err(e) => ProbeWrite::Failed(e),
    }
}

/// Run the full auth handshake on a freshly-connected WebSocket. The text
/// frames read are returned with the outcome, to be queued after the
/// matching event (#68).
///
/// On a handshake that failed or was rejected the connection is closed
/// before it is given up: a server that sent a Close gets its reply, any
/// other gets a Close of ours, rather than a dropped socket (#292), as on the
/// async client. [`AUTH_FAILED_CLOSE_TIMEOUT`] bounds each write syscall of
/// that close, not the close as a whole; a Close frame is small enough to go
/// out in one.
pub(crate) fn do_auth_handshake(
    ws: &mut SyncWs,
    auth: AuthRequest,
    config: &ConnectionConfig,
    stream: &StreamSender,
) -> AuthHandshake {
    // The drop count restarts with each connection attempt.
    stream.start_connection();
    // Send auth frame
    let auth_json = match frame_auth(auth) {
        Ok(json) => json,
        Err(e) => return AuthHandshake::Failed(e),
    };
    if let Err(e) = ws.send(Message::Text(auth_json.into())) {
        return AuthHandshake::Failed(MarketDataError::from_tungstenite(e));
    }

    let handshake = await_auth_response(ws, config.auth_timeout);
    if !matches!(handshake, AuthHandshake::Authenticated { .. }) {
        // After a received Close, `close` only flushes the queued reply.
        set_write_timeout(ws, Some(AUTH_FAILED_CLOSE_TIMEOUT));
        let _ = ws.close(None);
    }
    handshake
}

/// Read frames off `ws` until a terminal auth outcome arrives or
/// `auth_timeout` elapses, in the middle of a frame too (#564). A failed read
/// is reported like the async client's.
fn await_auth_response(ws: &mut SyncWs, auth_timeout: Duration) -> AuthHandshake {
    let deadline = Instant::now().checked_add(auth_timeout);
    set_read_until(ws, deadline);
    let handshake = read_auth_response(ws, deadline);
    // The connection outlives the handshake.
    set_read_until(ws, None);
    set_write_timeout(ws, None);
    handshake
}

/// The loop of [`await_auth_response`]; no `deadline` is one too far off to
/// tell.
fn read_auth_response(ws: &mut SyncWs, deadline: Option<Instant>) -> AuthHandshake {
    let mut frames = Vec::new();
    loop {
        let left = deadline.map_or(AUTH_POLL_INTERVAL, |at| at.saturating_duration_since(Instant::now()));
        if left.is_zero() {
            return AuthHandshake::Failed(MarketDataError::TimeoutError {
                operation: "WebSocket authentication".to_string(),
            });
        }
        // A read may also write: the answer to a ping.
        let slice = left.min(AUTH_POLL_INTERVAL).max(Duration::from_millis(1));
        set_read_timeout(ws, Some(slice));
        set_write_timeout(ws, Some(slice));

        match ws.read() {
            Ok(Message::Text(text)) => {
                let parsed = parse_text_frame(&text);
                if let Ok(ws_msg) = parsed {
                    let outcome = classify_auth_response(&ws_msg);
                    frames.push(ws_msg);
                    match outcome {
                        AuthOutcome::Authenticated(data) => {
                            return AuthHandshake::Authenticated { data, frames };
                        }
                        AuthOutcome::Rejected { message, data } => {
                            return AuthHandshake::Rejected { message, data, frames };
                        }
                        AuthOutcome::Failed(e) => return AuthHandshake::Failed(e),
                        AuthOutcome::Pending => continue,
                    }
                }
            }
            Ok(Message::Close(frame)) => {
                return AuthHandshake::Failed(closed_during_auth(frame.as_ref()));
            }
            Ok(_) => continue,
            Err(tungstenite::Error::Io(e))
                if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut =>
            {
                // Timed-out poll. Loop to re-check overall deadline.
                continue;
            }
            Err(e) => return AuthHandshake::Failed(MarketDataError::from_tungstenite(e)),
        }
    }
}

/// The `will_reconnect` for a close observed by the owner thread.
fn will_reconnect(shared: &OwnerShared, intent: DisconnectIntent, close: ConnectionClose) -> bool {
    let mgr = shared.reconnection.lock().expect("reconnection lock poisoned");
    // A loss racing `reconnect()` is not recorded as final: it would refuse
    // the connection `reconnect()` is about to open.
    let stopping = shared.should_stop.load(Ordering::SeqCst) && !shared.replacing();
    will_reconnect_after(&mgr, intent, close, stopping)
}

/// End the connection of a client told to stop.
///
/// Unless it is a `force_close()`:
///   a) drain any queued writes so subscribe/unsubscribe acks that the caller
///      already enqueued reach the wire,
///   b) send the WebSocket Close frame,
///   c) bounded read until the server's Close ack arrives (RFC 6455 close
///      handshake). A socket closed with data unread resets the connection,
///      and the server may then lose what it had not read yet, the frames of
///      a) included (#478).
fn stop_connection(
    ws: &mut SyncWs,
    write_rx: mpsc::Receiver<String>,
    shared: &OwnerShared,
    last_error_code: Option<i32>,
) -> ConnectionClose {
    // `force_close()`: dropping `ws` closes the TCP socket as is.
    if shared.abort.load(Ordering::SeqCst) {
        return ConnectionClose { code: None, last_error_code };
    }
    drain_write_queue(ws, write_rx, shared);
    let _ = ws.close(None);
    let _ = ws.flush();
    await_close_ack(ws, CLOSE_ACK_DEADLINE);
    ConnectionClose { code: Some(1000), last_error_code }
}

/// The owner loop. Reads frames + drains outbound queue + emits events.
/// Returns how the connection ended: the close code observed (`Some` on a
/// clean close, `None` on error/heartbeat-timeout/stream-end) and the code
/// of the last `error` frame it delivered, which the supervisor's reconnect
/// decision takes into account (#201). On `should_stop` returns code
/// `Some(1000)` after sending a close frame, or `None` without one when
/// `abort` is also set or a write has failed.
fn owner_loop(
    mut ws: SyncWs,
    write_rx: mpsc::Receiver<String>,
    shared: &OwnerShared,
) -> ConnectionClose {
    set_read_timeout(&mut ws, Some(READ_POLL_INTERVAL));
    let _fail_waiters = FailWaitersOnDrop(&shared.latency);
    // Before `should_stop` and `abort` are first read: whoever sets them and
    // finds no socket to shut down is seen here.
    let _socket = RegisteredSocket::new(&mut ws, shared);
    // Told to stop, the loop leaves a frame that is still arriving.
    if let Some(socket) = socket(&mut ws) {
        socket.interrupt = Some(Arc::clone(&shared.should_stop));
    }
    let mut liveness = Liveness::new(&shared.health, Instant::now());
    if liveness.as_ref().is_some_and(Liveness::probes) {
        set_write_timeout(&mut ws, Some(PROBE_MODE_WRITE_TIMEOUT));
    }
    // Unsubscribe frames for subscriptions unsubscribed before their ack
    // arrived (#136); written ahead of the outbound queue.
    let mut cancel_frames: VecDeque<String> = VecDeque::new();
    // The code of the last `error` frame this connection delivered: `1000`
    // is the server rejecting the credentials before it closes (#201).
    let mut last_error_code: Option<i32> = None;
    // The close this loop returns when no Close frame carried a code.
    let no_code = |last_error_code: Option<i32>| ConnectionClose { code: None, last_error_code };
    // A failed write waiting for the frames that arrived before it, with how
    // many more of them are read. Nothing is written from then on.
    let mut failed_write: Option<(FailedWrite, usize)> = None;

    loop {
        if shared.should_stop.load(Ordering::SeqCst) {
            if failed_write.is_some() {
                return no_code(last_error_code);
            }
            return stop_connection(&mut ws, write_rx, shared, last_error_code);
        }

        // 1. Try a bounded read. After a failed write, only of what has
        // arrived: a Close among it decides the report and the reconnect, not
        // the write (#574).
        let read = match failed_write.take() {
            None => ws.read(),
            Some((failure, frames_left)) => {
                #[cfg(test)]
                shared.write_failed.reached();
                match (frames_left > 0).then(|| ws.read()) {
                    Some(Ok(message)) => {
                        failed_write = Some((failure, frames_left - 1));
                        Ok(message)
                    }
                    Some(Err(_)) | None => {
                        match failure {
                            FailedWrite::Failed(e) => report_write_error(shared, e, last_error_code),
                            FailedWrite::ProbeTimedOut(_)
                                if shared.should_stop.load(Ordering::SeqCst) => {}
                            FailedWrite::ProbeTimedOut(window) => {
                                report_heartbeat_timeout(shared, window, last_error_code);
                            }
                        }
                        return no_code(last_error_code);
                    }
                }
            }
        };
        match read {
            Ok(Message::Text(text)) => {
                on_inbound(&mut liveness);
                debug!(
                    target: "fugle_marketdata::ws",
                    bytes = text.len(),
                    kind = "text",
                    "ws frame received"
                );
                match parse_text_frame(&text) {
                    Ok(ws_msg) if shared.latency.intercept_pong(&ws_msg, Instant::now()) => {}
                    Ok(ws_msg) => {
                        if let Some(code) = ws_msg.error_code() {
                            last_error_code = Some(code);
                        }
                        queue_cancels(
                            &mut cancel_frames,
                            crate::websocket::protocol::handle_subscribed_event(
                                &shared.subscriptions,
                                &ws_msg,
                            ),
                        );
                        shared.stream.push_message(ws_msg);
                    }
                    Err(e) => {
                        // Not after the client's close has been reported (#159).
                        shared.stream.emit_unless_closed(ConnectionEvent::error_with_message(
                            &e,
                            format!("Failed to deserialize message: {e}"),
                        ));
                    }
                }
            }
            Ok(Message::Binary(data)) => {
                on_inbound(&mut liveness);
                debug!(
                    target: "fugle_marketdata::ws",
                    bytes = data.len(),
                    kind = "binary",
                    "ws frame received"
                );
                match parse_binary_frame(&data) {
                    Ok(ws_msg) if shared.latency.intercept_pong(&ws_msg, Instant::now()) => {}
                    Ok(ws_msg) => {
                        if let Some(code) = ws_msg.error_code() {
                            last_error_code = Some(code);
                        }
                        queue_cancels(
                            &mut cancel_frames,
                            crate::websocket::protocol::handle_subscribed_event(
                                &shared.subscriptions,
                                &ws_msg,
                            ),
                        );
                        shared.stream.push_message(ws_msg);
                    }
                    Err(e) => {
                        // Not after the client's close has been reported (#159).
                        shared.stream.emit_unless_closed(ConnectionEvent::error_with_message(
                            &e,
                            format!("Failed to deserialize binary message: {e}"),
                        ));
                    }
                }
            }
            Ok(Message::Ping(payload)) => {
                on_inbound(&mut liveness);
                // tungstenite does not auto-pong in blocking mode — respond manually.
                if let Err(e) = ws.send(Message::Pong(payload)) {
                    // One that found no room in time is sent with a later
                    // write. Any other failure ends the connection, as on the
                    // async client. Over TLS it would fail the next read too,
                    // which writes what is left of the Pong first, and hide a
                    // Close (#584).
                    if !timed_out(&e) {
                        failed_write = Some((FailedWrite::Failed(e), WRITE_FAILURE_DRAIN_LIMIT));
                        read_only_what_arrived(&mut ws);
                    }
                }
            }
            Ok(Message::Pong(_)) => {
                on_inbound(&mut liveness);
            }
            Ok(Message::Close(frame)) => {
                let code = frame.as_ref().map(|cf| u16::from(cf.code));
                let close = ConnectionClose { code, last_error_code };
                // `should_stop` is checked before the read, so a caller's
                // `disconnect()` can land while this read is blocked; the
                // shutdown path then reports the close as `Client` (#22).
                // The check and the emit are not atomic, so the latch keeps
                // both sides from reporting it (#41).
                if let Some((code, reason, intent)) = peer_close_disconnect(
                    code,
                    frame.as_ref().map(|cf| cf.reason.to_string()),
                    shared.should_stop.load(Ordering::SeqCst),
                ) {
                    shared.stream.connection_lost(
                        &shared.state,
                        code,
                        reason,
                        intent,
                        will_reconnect(shared, intent, close),
                    );
                }
                // Unlike the graceful path at the loop top, there is no
                // write-queue drain here even when `should_stop` is set: the
                // peer closed first, so tungstenite is in `ClosedByPeer` and
                // rejects further data frames with `SendAfterClosing`.
                // `close` only flushes the Close reply it already queued.
                let _ = ws.close(None);
                return close;
            }
            Ok(Message::Frame(_)) => {
                on_inbound(&mut liveness);
            }
            Err(tungstenite::Error::Io(e))
                if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut =>
            {
                // Polling interval elapsed — fall through to write drain + heartbeat check
            }
            Err(tungstenite::Error::ConnectionClosed)
            | Err(tungstenite::Error::AlreadyClosed) => {
                // Suppress when caller initiated shutdown — the
                // shutdown path emits the canonical
                // `Disconnected { intent: Client }` itself, mirroring
                // the async `dispatch.rs` short-circuit.
                if !shared.should_stop.load(Ordering::SeqCst) {
                    shared.stream.connection_lost(
                        &shared.state,
                        None,
                        "Connection closed".to_string(),
                        DisconnectIntent::Network,
                        will_reconnect(shared, DisconnectIntent::Network, no_code(last_error_code)),
                    );
                }
                return no_code(last_error_code);
            }
            Err(e) => {
                // WebSocket transport error — emit both `Error`
                // (preserves diagnostic surface) and
                // `Disconnected { intent: Network }` so consumers
                // pattern-matching on `ConnectionEvent::Disconnected`
                // observe abnormal closes the same way they observe
                // clean closes. Mirrors the async `dispatch.rs` Err
                // arm. Suppressed when caller initiated shutdown, and
                // held back once the close was reported (#159).
                if shared.should_stop.load(Ordering::SeqCst) {
                    return no_code(last_error_code);
                }
                let err_msg = format!("WebSocket read error: {e}");
                shared.stream.connection_failed(
                    &shared.state,
                    ConnectionEvent::error_with_message(&MarketDataError::from_tungstenite(e), err_msg.clone()),
                    err_msg,
                    will_reconnect(shared, DisconnectIntent::Network, no_code(last_error_code)),
                );
                return no_code(last_error_code);
            }
        }

        if failed_write.is_some() {
            continue;
        }

        // 2. Liveness check: send the probe when it is due, or declare the
        // connection dead. Not once told to stop: the queue is still to be
        // sent, and the wait for the server has its own limit (#478). A
        // `force_close()` sends nothing further.
        let stopping = || shared.should_stop.load(Ordering::SeqCst);
        if let Some(liveness) = liveness.as_mut().filter(|_| !stopping()) {
            loop {
                match liveness.poll(Instant::now()) {
                    LivenessAction::Wait(_) => break,
                    LivenessAction::SendProbe => {
                        if shared.abort.load(Ordering::SeqCst) {
                            return no_code(last_error_code);
                        }
                        let deadline =
                            liveness.probe_deadline().expect("a probe was just sent");
                        debug!(target: "fugle_marketdata::ws", "liveness probe sent");
                        match write_probe(&mut ws, deadline) {
                            ProbeWrite::Sent => {}
                            ProbeWrite::TimedOut => {
                                if stopping() {
                                    break;
                                }
                                let failure = FailedWrite::ProbeTimedOut(liveness.window());
                                failed_write = Some((failure, WRITE_FAILURE_DRAIN_LIMIT));
                                break;
                            }
                            ProbeWrite::Failed(e) => {
                                failed_write =
                                    Some((FailedWrite::Failed(e), WRITE_FAILURE_DRAIN_LIMIT));
                                break;
                            }
                        }
                    }
                    LivenessAction::Dead(elapsed) => {
                        if stopping() {
                            break;
                        }
                        report_heartbeat_timeout(shared, elapsed, last_error_code);
                        return no_code(last_error_code);
                    }
                }
            }
        }

        if failed_write.is_some() {
            read_only_what_arrived(&mut ws);
            continue;
        }

        // 3. Drain outbound queue (non-blocking). A `force_close()` that
        // landed during the read sends nothing further, not even the Close
        // of the `Disconnected` arm below.
        if shared.abort.load(Ordering::SeqCst) {
            return no_code(last_error_code);
        }
        loop {
            let json = match cancel_frames.pop_front() {
                Some(json) => json,
                None => match write_rx.try_recv() {
                    Ok(json) => json,
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        // The client dropped its sender: `should_stop` was
                        // set during the read above.
                        return stop_connection(&mut ws, write_rx, shared, last_error_code);
                    }
                },
            };
            if let Err(e) = ws.send(Message::Text(json.into())) {
                failed_write = Some((FailedWrite::Failed(e), WRITE_FAILURE_DRAIN_LIMIT));
                read_only_what_arrived(&mut ws);
                break;
            }
            shared.note_write();
        }
    }
}

/// Report a connection declared dead by the liveness check:
/// `HeartbeatTimeout`, then `Disconnected { intent: Network }`.
fn report_heartbeat_timeout(shared: &OwnerShared, elapsed: Duration, last_error_code: Option<i32>) {
    let elapsed_ms = elapsed.as_millis() as u64;
    warn!(
        target: "fugle_marketdata::ws",
        elapsed_ms,
        "heartbeat timeout: no inbound frame in window"
    );
    // Through the latch, so a racing `disconnect()` cannot report this
    // connection's close a second time (#47), and under one lock, so a
    // `disconnect()` that reported the close first is not followed by the
    // timeout (#159).
    shared.stream.connection_failed(
        &shared.state,
        ConnectionEvent::HeartbeatTimeout { elapsed },
        format!("Heartbeat timeout after {elapsed_ms}ms"),
        will_reconnect(
            shared,
            DisconnectIntent::Network,
            ConnectionClose { code: None, last_error_code },
        ),
    );
}

/// A failed write ends the connection just like a failed read: report
/// `Error`, then `Disconnected`, unless the caller is shutting down or
/// has reported the close already (#159).
fn report_write_error(shared: &OwnerShared, e: tungstenite::Error, last_error_code: Option<i32>) {
    if shared.should_stop.load(Ordering::SeqCst) {
        return;
    }
    let err_msg = format!("WebSocket write error: {e}");
    shared.stream.connection_failed(
        &shared.state,
        ConnectionEvent::error_with_message(&MarketDataError::from_tungstenite(e), err_msg.clone()),
        err_msg,
        will_reconnect(
            shared,
            DisconnectIntent::Network,
            ConnectionClose { code: None, last_error_code },
        ),
    );
}

/// Queue each of `frames` (see [`frame_resubscribe`]), in order. A frame
/// that could not be built or queued is reported as an `Error` naming its
/// label, and the rest are still sent. Returns the first failure.
///
/// The two halves in one step, for the tests; the client reports the
/// failures only after `Authenticated`, so it calls them separately.
#[cfg(test)]
fn replay_subscriptions(
    frames: Vec<ResubscribeFrame>,
    stream: &StreamSender,
    write_tx: &mpsc::SyncSender<String>,
) -> Result<(), MarketDataError> {
    report_resubscribe_failures(stream, queue_subscriptions(frames, write_tx))
}

/// A resubscribe frame that could not be built or queued: its label and
/// why, for [`report_resubscribe_failures`].
pub(crate) type ResubscribeFailure = (String, MarketDataError);

/// The queueing half of a replay: queue each of `frames` (see
/// [`frame_resubscribe`]), in order, skipping the ones that cannot be, and
/// return those failures unreported.
pub(crate) fn queue_subscriptions(
    frames: Vec<ResubscribeFrame>,
    write_tx: &mpsc::SyncSender<String>,
) -> Vec<ResubscribeFailure> {
    let mut failures = Vec::new();
    for ResubscribeFrame { label, frame } in frames {
        let sent = frame.and_then(|json| {
            write_tx.send(json).map_err(|_| MarketDataError::ConnectionError {
                msg: "Writer queue closed (supervisor exited)".to_string(),
            })
        });
        if let Err(e) = sent {
            failures.push((label, e));
        }
    }
    failures
}

/// The reporting half of a replay: an `Error` per failure, naming its
/// label, in order, unless the client's close has been reported (#145).
/// Returns the first failure.
pub(crate) fn report_resubscribe_failures(
    stream: &StreamSender,
    failures: Vec<ResubscribeFailure>,
) -> Result<(), MarketDataError> {
    let mut first_err = None;
    for (label, e) in failures {
        stream.emit_unless_closed(ConnectionEvent::resubscribe_failed(&label, &e));
        first_err.get_or_insert(e);
    }
    first_err.map_or(Ok(()), Err)
}

/// Run the auth handshake on a freshly-reconnected stream and emit lifecycle events.
///
/// If `should_stop` is set while connecting, or the client's close has been
/// reported (#145), the new connection is dropped without emitting further
/// events and `ClientClosed` is returned. Any other error leaves the state
/// `Disconnected`, as on the async client: a transport or handshake failure
/// is the caller's to report (#200); rejected credentials are reported here
/// as `Unauthenticated` and returned as `AuthError`, on which the caller
/// stops (#201).
fn reconnect_and_authenticate(
    shared: &Arc<OwnerShared>,
) -> Result<(SyncWs, mpsc::Receiver<String>), MarketDataError> {
    let stopping = || shared.should_stop.load(Ordering::SeqCst);
    // A failed attempt leaves the state `Disconnected` until the next
    // `Reconnecting`, unless the client's close has been reported (#145).
    let failed = |e: MarketDataError| {
        if !shared.stream.connect_step(&shared.state, ConnectionState::Disconnected, None) {
            return MarketDataError::ClientClosed;
        }
        e
    };

    // Each step is reported only if the client's close has not been (#145).
    if !shared.stream.connect_step(
        &shared.state,
        ConnectionState::Connecting,
        Some(ConnectionEvent::Connecting {}),
    ) {
        return Err(MarketDataError::ClientClosed);
    }

    let mut ws = do_blocking_connect(
        &shared.config,
        Arc::clone(&shared.tls_config),
        &shared.should_stop,
    )
    .map_err(failed)?;
    // For a caller stopping the client while the server does not answer.
    // Before `stopping()` is read: whoever sets it and finds no socket to
    // shut down is seen there. The owner loop registers it again.
    let _socket = RegisteredSocket::new(&mut ws, shared);
    if stopping() {
        return Err(MarketDataError::ClientClosed);
    }
    crate::tracing_compat::info!(target: "fugle_marketdata::ws", "ws reconnected");
    if !shared.stream.connect_step(
        &shared.state,
        ConnectionState::Authenticating,
        Some(ConnectionEvent::Connected {}),
    ) {
        return Err(MarketDataError::ClientClosed);
    }
    // Read per attempt: a credential set during the backoff is the one
    // sent (#322).
    let handshake = do_auth_handshake(&mut ws, shared.credentials.current(), &shared.config, &shared.stream);
    if stopping() {
        return Err(MarketDataError::ClientClosed);
    }
    let (data, frames) = match handshake {
        AuthHandshake::Authenticated { data, frames } => (data, frames),
        AuthHandshake::Rejected { message, data, frames } => {
            if !shared.stream.connect_step(&shared.state, ConnectionState::Disconnected, None)
                || !shared.stream.unauthenticated(message.clone(), data, frames)
            {
                return Err(MarketDataError::ClientClosed);
            }
            return Err(MarketDataError::AuthError { msg: message, http: None });
        }
        AuthHandshake::Failed(e) => return Err(failed(e)),
    };

    #[cfg(test)]
    shared.replay_hold.reached();
    let write_rx = open_reconnected(shared, data, frames, || {
        // Before the replay is read: the old ids are stale, and a cancel
        // whose key this leaves unsubscribed can be dropped with them (#136).
        shared.subscriptions.clear_server_ids();
        frame_resubscribe(shared.subscriptions.get_all())
    })?;
    crate::tracing_compat::info!(target: "fugle_marketdata::ws", "ws re-authenticated");
    Ok((ws, write_rx))
}

/// Install the write channel of a connection whose auth handshake just
/// succeeded, report it `Authenticated` and replay the frames of
/// `resubscribe` on it, which is called under `handoff` (#409).
/// Returns the channel's receiver for the owner loop to drain, or
/// `ClientClosed` if the client's close was reported meanwhile (#145).
///
/// Event order (#174, the `connection_event` module's guarantee 2): the
/// `Error` for a frame that could not be replayed follows this connection's
/// `Authenticated` and reads the state `Connected`, as on the async client
/// and on this client's own `reconnect()` (which replays after `connect()`
/// returns), so it is not mistaken for a failure of the handshake.
///
/// The frames are still *queued* before `Authenticated` is reported; only
/// their failures are reported after it. Moving the whole replay after
/// `reconnect_authenticated` would look simpler but can deadlock: the write
/// slot is installed before `Authenticated` (a consumer must be able to
/// `subscribe()` as soon as it sees the event), `enqueue_write` blocks on a
/// full channel, and this thread — the only one draining it — does not start
/// until this function returns. A consumer filling the channel between the
/// event and the replay would block the replay's `send` here, forever.
///
/// For the same reason the slot is installed only once every replay frame is
/// on the channel: `send()` reads the slot alone, whatever the state, so it
/// could otherwise fill the channel first (#587). Until then it finds the lost
/// connection's sender and returns a `ConnectionError`, as between attempts.
/// The slot is installed before the state becomes `Connected`, so `send()` and
/// `subscribe()` work as soon as `Authenticated` is read.
fn open_reconnected(
    shared: &OwnerShared,
    data: serde_json::Value,
    frames: Vec<WebSocketMessage>,
    resubscribe: impl FnOnce() -> Vec<ResubscribeFrame>,
) -> Result<mpsc::Receiver<String>, MarketDataError> {
    // Reset reconnection counter
    {
        let mut mgr = shared.reconnection.lock().expect("reconnection lock poisoned");
        mgr.reset();
    }

    let (write_rx, failures, open) = {
        let _handoff = shared.handoff.lock().unwrap_or_else(PoisonError::into_inner);
        let resubscribe = resubscribe();
        #[cfg(test)]
        let resubscribe = shared.subscriptions.with_unbuildable(resubscribe);
        // The replay queues every resubscribe frame before this thread starts
        // draining, so the channel must hold them all, and nothing else may
        // get on it first, or `send` would block forever (#587).
        let (write_tx, write_rx) =
            mpsc::sync_channel::<String>(WRITE_QUEUE_CAPACITY + resubscribe.len());
        #[cfg(test)]
        shared.before_replay.reached();
        let failures = queue_subscriptions(resubscribe, &write_tx);
        *shared.write_tx_slot.lock().expect("write_tx_slot lock poisoned") = Some(write_tx);
        let open =
            shared.stream.connect_step(&shared.state, ConnectionState::Connected, None);
        (write_rx, failures, open)
    };

    // Before this thread reads the new connection; it may report its own
    // close. A close reported meanwhile keeps it from reopening (#145).
    // Outside `handoff`: queuing the event wakes the consumer.
    if !open || !shared.stream.reconnect_authenticated(&shared.state, data, frames) {
        return Err(MarketDataError::ClientClosed);
    }
    let _ = report_resubscribe_failures(&shared.stream, failures);
    Ok(write_rx)
}

/// Queue the unsubscribe frame for `cancels`, the ids of subscriptions
/// unsubscribed before their ack arrived.
fn queue_cancels(cancel_frames: &mut VecDeque<String>, cancels: Vec<String>) {
    if cancels.is_empty() {
        return;
    }
    if let Ok(frame) = crate::websocket::protocol::frame_unsubscribe(cancels) {
        cancel_frames.push_back(frame);
    }
}

/// Entry point for the owner+supervisor thread.
///
/// Runs the owner loop. On disconnect, consults the reconnect policy and
/// either rebuilds the WebSocket+queue+state in place or exits cleanly.
pub(crate) fn run_supervisor(
    initial_ws: SyncWs,
    initial_write_rx: mpsc::Receiver<String>,
    shared: Arc<OwnerShared>,
) {
    let mut connection = Some((initial_ws, initial_write_rx));

    loop {
        let (ws, write_rx) = match connection.take() {
            Some(c) => c,
            None => return,
        };

        let close = owner_loop(ws, write_rx, &shared);

        if shared.should_stop.load(Ordering::SeqCst) {
            // A `Closed` recorded with this connection's `Disconnected` (a
            // server Close racing the stop) keeps agreeing with it (#93).
            // A stop for `reconnect()` is not a close: a client reading
            // `Closed` meanwhile would refuse `subscribe()` (#409).
            let mut st = shared.state.write().expect("state lock poisoned");
            if matches!(*st, ConnectionState::Closed { .. }) {
            } else if shared.replacing() {
                *st = ConnectionState::Disconnected;
            } else {
                *st = ConnectionState::Closed {
                    code: Some(1000),
                    reason: "Client disconnected".to_string(),
                    intent: DisconnectIntent::Client,
                };
            }
            return;
        }

        let should_reconnect = {
            let mgr = shared.reconnection.lock().expect("reconnection lock poisoned");
            mgr.should_reconnect(close.code, close.last_error_code)
        };
        if !should_reconnect {
            // Already reported as `Disconnected { will_reconnect: false }`,
            // which recorded the matching `Closed` state (#86); no attempt
            // was made, so there is no `ReconnectFailed`.
            return;
        }

        // Backoff + reconnect inner loop
        let new_conn = loop {
            if shared.should_stop.load(Ordering::SeqCst) {
                return;
            }

            let delay = {
                let mut mgr = shared.reconnection.lock().expect("reconnection lock poisoned");
                mgr.next_delay()
            };
            let Some(d) = delay else {
                let attempts = {
                    let mgr = shared.reconnection.lock().expect("reconnection lock poisoned");
                    mgr.current_attempt()
                };
                // Unless a racing `disconnect()` reported the close first.
                shared.stream.reconnect_failed(
                    &shared.state,
                    close.code,
                    attempts,
                    MAX_ATTEMPTS_REASON.to_string(),
                    DisconnectIntent::Network,
                );
                return;
            };

            let attempt = {
                let mgr = shared.reconnection.lock().expect("reconnection lock poisoned");
                mgr.current_attempt()
            };
            // A close reported since the check above ends the loop here,
            // so nothing follows the final event (#145).
            if !shared.stream.connect_step(
                &shared.state,
                ConnectionState::Reconnecting { attempt },
                Some(ConnectionEvent::Reconnecting { attempt }),
            ) {
                return;
            }
            warn!(
                target: "fugle_marketdata::ws",
                attempt,
                delay_ms = d.as_millis() as u64,
                "ws reconnect attempt"
            );

            backoff(&shared, d);
            // `disconnect()` during the backoff: it reports the final
            // `Disconnected` itself (#98); nothing further from here.
            if shared.should_stop.load(Ordering::SeqCst) {
                return;
            }

            match reconnect_and_authenticate(&shared) {
                Ok(pair) => break Some(pair),
                // Stopped mid-attempt, or the close was reported meanwhile
                // (#145); the shutdown path owns the close.
                Err(MarketDataError::ClientClosed) => return,
                Err(_) if shared.should_stop.load(Ordering::SeqCst) => return,
                // The server rejected the credentials (reported as
                // `Unauthenticated` by `reconnect_and_authenticate`): the
                // same ones would be rejected again, so the loop stops here
                // with `ReconnectFailed`, the state `Closed` (#201).
                Err(MarketDataError::AuthError { msg, .. }) => {
                    let attempts = {
                        let mgr = shared.reconnection.lock().expect("reconnection lock poisoned");
                        mgr.current_attempt()
                    };
                    // Unless a racing `disconnect()` reported the close first.
                    shared.stream.reconnect_failed(
                        &shared.state,
                        close.code,
                        attempts,
                        rejected_reason(&msg),
                        DisconnectIntent::Server,
                    );
                    return;
                }
                Err(e) => {
                    // Report why this attempt failed before the next
                    // `Reconnecting` (#200).
                    if !shared.stream.emit_unless_closed(ConnectionEvent::error(&e)) {
                        return;
                    }
                    continue;
                }
            }
        };
        connection = new_conn;
    }
}

// Suppress warning: AtomicBool re-export is only used through shared.should_stop.
#[allow(dead_code)]
fn _atomic_bool_used(_: &AtomicBool) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::error_code;
    use crate::metrics_compat::DropCounter;
    use crate::models::{Channel, SubscribeRequest};
    use crate::websocket::stream_queue::stream;
    use crate::websocket::StreamItem;
    use crate::AuthRequest;
    use std::sync::atomic::AtomicUsize;

    /// Two trades rows fold into one frame; books stays on its own.
    fn frames() -> Vec<ResubscribeFrame> {
        frame_resubscribe(vec![
            SubscribeRequest::new(Channel::Trades, "2330"),
            SubscribeRequest::new(Channel::Books, "2317"),
            SubscribeRequest::new(Channel::Trades, "2454"),
        ])
    }

    fn event_stream() -> (StreamSender, crate::websocket::stream_queue::QueueReceiver) {
        let config = ConnectionConfig::new("ws://localhost", AuthRequest::with_api_key("k"));
        let counter = || DropCounter::new("test", "localhost", "test");
        stream(&config, counter(), counter())
    }

    /// A caller that waited for room may put its frame on the queue a moment
    /// after the queue ran empty: it is sent. One that is later still gets an
    /// error, not an `Ok` for a frame nobody sends (#478).
    #[test]
    fn stopping_sends_the_frame_of_a_caller_that_just_got_room() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let tcp = TcpStream::connect(listener.local_addr().expect("addr")).expect("connect");
        let (peer, _) = listener.accept().expect("accept");
        let server = std::thread::spawn(move || {
            let mut ws = WebSocket::from_raw_socket(peer, tungstenite::protocol::Role::Server, None);
            let mut frames = Vec::new();
            while let Ok(message) = ws.read() {
                if let Message::Text(text) = message {
                    frames.push(text.to_string());
                }
            }
            frames
        });
        let mut ws = WebSocket::from_raw_socket(
            MaybeTlsStream::Plain(Socket::new(tcp)),
            tungstenite::protocol::Role::Client,
            None,
        );
        let client = crate::WebSocketClient::new(ConnectionConfig::new(
            "ws://localhost",
            AuthRequest::with_api_key("k"),
        ));
        let (write_tx, write_rx) = mpsc::sync_channel(8);
        write_tx.send("queued".to_string()).expect("queued");
        let caller = std::thread::spawn(move || {
            std::thread::sleep(LATE_CALLER_WAIT / 5);
            let sent = write_tx.send("late".to_string());
            std::thread::sleep(LATE_CALLER_WAIT * 5);
            (sent, write_tx.send("too late".to_string()))
        });

        let close = stop_connection(&mut ws, write_rx, &client.shared, None);
        assert_eq!(close.code, Some(1000));
        drop(ws);
        let (late, too_late) = caller.join().expect("caller");
        late.expect("the queue is still there");
        too_late.expect_err("nobody would send it");
        assert_eq!(server.join().expect("server"), ["queued", "late"]);
    }

    #[test]
    fn replay_queues_one_frame_per_batch_in_order() {
        let (tx, rx) = event_stream();
        let (write_tx, write_rx) = mpsc::sync_channel(8);

        replay_subscriptions(frames(), &tx, &write_tx).expect("replay succeeds");

        let sent: Vec<String> = write_rx.try_iter().collect();
        assert_eq!(sent.len(), 2, "one frame per batch");
        assert!(sent[0].contains(r#""symbols":["2330","2454"]"#), "{}", sent[0]);
        assert!(sent[1].contains(r#""symbol":"2317""#), "{}", sent[1]);
        assert!(rx.try_recv().is_err(), "no events on success");
    }

    #[test]
    fn replay_reports_each_failed_batch_and_keeps_going() {
        let (tx, rx) = event_stream();
        let (write_tx, write_rx) = mpsc::sync_channel(8);
        drop(write_rx);

        let err = replay_subscriptions(frames(), &tx, &write_tx).expect_err("replay fails");
        assert!(matches!(err, MarketDataError::ConnectionError { .. }));

        let errors: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .map(|item| match item {
                StreamItem::Event(ConnectionEvent::Error(info)) => info,
                other => panic!("expected Error, got {other:?}"),
            })
            .collect();
        assert_eq!(errors.len(), 2, "one Error per batch");
        assert!(errors.iter().all(|info| info.code == error_code::CONNECTION));
        assert!(errors[0].message.contains("trades (2 symbols)"), "{}", errors[0].message);
        assert!(errors[1].message.contains("books:2317"), "{}", errors[1].message);
    }

    /// [`frames`] with the books frame unbuildable. The real replay failures
    /// cannot be reached deterministically: a stored subscription always
    /// serializes, and the write channel's receiver is created inside
    /// `open_reconnected` and not dropped before the owner loop drains it.
    /// So the order tests below inject the failure; the report path is the
    /// one `replay_subscriptions` takes.
    fn frames_with_books_unbuildable() -> Vec<ResubscribeFrame> {
        let mut frames = frames();
        frames[1].frame = Err(MarketDataError::ConnectionError { msg: "injected".to_string() });
        frames
    }

    /// The `Error` for a subscription that could not be replayed follows
    /// the connection's `Authenticated` and is read in the state
    /// `Connected`, as on the async client (#174) — not in `Authenticating`,
    /// where it reads as a failure of the handshake. The frames that could
    /// be built are still queued ahead of anything else.
    #[test]
    fn resubscribe_failure_is_reported_after_authenticated_in_state_connected() {
        let (stream, rx) = event_stream();
        let shared = owner_shared(stream, HealthCheckConfig::disabled());
        *shared.state.write().unwrap() = ConnectionState::Authenticating;

        let write_rx = open_reconnected(
            &shared,
            serde_json::json!({"k": 1}),
            Vec::new(),
            frames_with_books_unbuildable,
        )
        .expect("the connection opens");

        assert_eq!(*shared.state.read().unwrap(), ConnectionState::Connected);
        let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        match events.as_slice() {
            [
                StreamItem::Event(ConnectionEvent::Authenticated { data, .. }),
                StreamItem::Event(ConnectionEvent::Error(info)),
            ] => {
                assert_eq!(*data, serde_json::json!({"k": 1}));
                assert!(info.message.contains("Failed to resubscribe books:2317"), "{}", info.message);
                assert!(info.message.contains("injected"), "{}", info.message);
            }
            other => panic!("expected Authenticated then Error, got {other:?}"),
        }
        let queued: Vec<String> = write_rx.try_iter().collect();
        assert_eq!(queued.len(), 1, "the buildable frame is queued: {queued:?}");
        assert!(queued[0].contains(r#""symbols":["2330","2454"]"#), "{}", queued[0]);
        assert!(
            shared.write_tx_slot.lock().unwrap().is_some(),
            "the write slot is installed for the consumer of Authenticated"
        );
    }

    /// A close reported before the handshake's result is installed drops
    /// the connection: neither `Authenticated` nor the replay's `Error`
    /// follows the client's `Disconnected` (#145).
    #[test]
    fn resubscribe_failure_after_the_client_s_close_is_reported_is_not_reported() {
        let (stream, rx) = event_stream();
        let shared = owner_shared(stream, HealthCheckConfig::disabled());
        shared.stream.client_closed(&shared.state, 1006, "Force closed".into());
        let closed = shared.state.read().unwrap().clone();

        let result = open_reconnected(
            &shared,
            serde_json::Value::Null,
            Vec::new(),
            frames_with_books_unbuildable,
        );

        assert!(matches!(result, Err(MarketDataError::ClientClosed)), "{result:?}");
        let events: Vec<String> = std::iter::from_fn(|| rx.try_recv().ok())
            .map(|item| format!("{item:?}"))
            .collect();
        assert_eq!(events.len(), 1, "nothing follows the client's close: {events:?}");
        assert!(events[0].contains("Disconnected") && events[0].contains("Client"), "{events:?}");
        assert_eq!(*shared.state.read().unwrap(), closed);
    }

    /// A loss reported while `reconnect()` stops the supervisor is one that
    /// is followed by another connection; during `disconnect()` it is not.
    #[test]
    fn a_loss_racing_reconnect_is_not_final() {
        let (stream, _rx) = event_stream();
        let mut shared = owner_shared(stream, HealthCheckConfig::disabled());
        shared.reconnection =
            Mutex::new(ReconnectionManager::new(crate::websocket::ReconnectionConfig::default()));
        let close = ConnectionClose { code: None, last_error_code: None };
        let lost = |shared: &OwnerShared| will_reconnect(shared, DisconnectIntent::Network, close);

        shared.should_stop.store(true, Ordering::SeqCst);
        assert!(!lost(&shared), "a stop on its own");
        shared.replacing.store(true, Ordering::SeqCst);
        assert!(lost(&shared), "a stop for reconnect()");
        shared.closing.store(true, Ordering::SeqCst);
        assert!(!lost(&shared), "disconnect() got in");
    }

    /// The owner loop's shared state for a connected client with `health`
    /// and reconnection disabled.
    fn owner_shared(stream: StreamSender, health: HealthCheckConfig) -> OwnerShared {
        let config = ConnectionConfig::new("ws://127.0.0.1", AuthRequest::with_api_key("k"));
        let counter = || DropCounter::new("test", "localhost", "test");
        OwnerShared {
            credentials: CredentialsSlot::new(config.auth.clone()),
            tls_config: crate::tls::build_rustls_config(&config.tls).expect("tls"),
            config,
            health,
            latency: LatencyWaiters::default(),
            reconnection: Mutex::new(ReconnectionManager::new(
                crate::websocket::ReconnectionConfig::disabled(),
            )),
            state: Arc::new(RwLock::new(ConnectionState::Connected)),
            subscriptions: Arc::new(SubscriptionManager::new()),
            stream,
            handoff: Mutex::new(()),
            write_tx_slot: Mutex::new(None),
            should_stop: Arc::new(AtomicBool::new(false)),
            closing: AtomicBool::new(false),
            replacing: AtomicBool::new(false),
            abort: AtomicBool::new(false),
            socket: Mutex::new(None),
            last_write: Mutex::new(Instant::now()),
            supervisor: Default::default(),
            messages_dropped: counter(),
            events_dropped: counter(),
            supervisor_stopped: TestPause::default(),
            leaving_connected: TestPause::default(),
            replay_hold: TestPause::default(),
            before_replay: TestPause::default(),
            before_supervisor: TestPause::default(),
            sender_read: TestPause::default(),
            write_failed: TestPause::default(),
        }
    }

    /// A `ws://` URL nothing listens on: the port of a listener that was
    /// just closed.
    fn refusing_url() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        drop(listener);
        url
    }

    /// A `ws://` URL of a server that answers the first frame it reads (the
    /// auth frame) with `answer` and then waits for the client to go away.
    fn answering_url(answer: &'static str) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        std::thread::spawn(move || {
            let (tcp, _) = listener.accept().expect("accept");
            let mut ws = tungstenite::accept(tcp).expect("handshake");
            ws.read().expect("auth");
            ws.send(Message::Text(answer.into())).expect("answer");
            while ws.read().is_ok() {}
        });
        url
    }

    /// `owner_shared` mid-reconnect: `url` as the server, the state
    /// `Reconnecting { 1 }`.
    fn reconnecting_shared(url: String) -> (Arc<OwnerShared>, crate::websocket::stream_queue::QueueReceiver) {
        let (stream, rx) = event_stream();
        let mut shared = owner_shared(stream, HealthCheckConfig::disabled());
        shared.config = ConnectionConfig::new(url, AuthRequest::with_api_key("k"));
        *shared.state.write().unwrap() = ConnectionState::Reconnecting { attempt: 1 };
        (Arc::new(shared), rx)
    }

    fn events(rx: &crate::websocket::stream_queue::QueueReceiver) -> Vec<String> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(|item| match item {
                StreamItem::Event(event) => format!("{event:?}"),
                StreamItem::Message(message) => format!("m:{}", message.event),
            })
            .collect()
    }

    /// A reconnect attempt the transport refuses ends in the state
    /// `Disconnected`, as on the async client (#201): not `Connecting`,
    /// where it failed. The refusal is tungstenite's error (3002, `Io`),
    /// also as on the async client, and the caller's to report (#200).
    #[test]
    fn refused_reconnect_attempt_leaves_state_disconnected() {
        let (shared, rx) = reconnecting_shared(refusing_url());

        let err = reconnect_and_authenticate(&shared).expect_err("refused");

        assert_eq!(err.info().code, error_code::WEBSOCKET, "{err:?}");
        assert_eq!(*shared.state.read().unwrap(), ConnectionState::Disconnected);
        assert_eq!(events(&rx), ["Connecting"]);
    }

    /// A reconnect attempt the server answers with an `error` other than
    /// `1000` fails (`ConnectionError`, for the caller to report) and ends in
    /// the state `Disconnected`, with no `Unauthenticated` (#201).
    #[test]
    fn reconnect_attempt_with_auth_service_down_leaves_state_disconnected() {
        let (shared, rx) = reconnecting_shared(answering_url(
            r#"{"event":"error","code":1011,"data":{"message":"Auth service unavailable"}}"#,
        ));

        let err = reconnect_and_authenticate(&shared).expect_err("failed");

        assert!(
            matches!(&err, MarketDataError::ConnectionError { msg }
                if msg == "Authentication failed (server error 1011): Auth service unavailable"),
            "{err:?}"
        );
        assert_eq!(*shared.state.read().unwrap(), ConnectionState::Disconnected);
        assert_eq!(events(&rx), ["Connecting", "Connected"]);
    }

    /// A reconnect attempt whose credentials are rejected reports
    /// `Unauthenticated` itself, returns `AuthError` for the supervisor to
    /// stop on, and ends in the state `Disconnected` (the supervisor's
    /// `reconnect_failed` then records `Closed`, #201).
    #[test]
    fn rejected_reconnect_attempt_reports_unauthenticated_and_returns_auth_error() {
        let (shared, rx) = reconnecting_shared(answering_url(
            r#"{"event":"error","code":1000,"data":{"message":"Invalid token"}}"#,
        ));

        let err = reconnect_and_authenticate(&shared).expect_err("rejected");

        assert!(matches!(&err, MarketDataError::AuthError { msg, .. } if msg == "Invalid token"), "{err:?}");
        assert_eq!(*shared.state.read().unwrap(), ConnectionState::Disconnected);
        // The rejection frame follows `Unauthenticated` (guarantee 4).
        let events = events(&rx);
        assert_eq!(events.len(), 4, "{events:?}");
        assert_eq!(&events[..2], ["Connecting", "Connected"]);
        assert!(events[2].starts_with("Unauthenticated"), "{events:?}");
        assert_eq!(events[3], "m:error");
    }

    /// A plain WebSocket to a peer that completes the handshake and then
    /// runs `peer` with its end of the connection.
    fn socket_to(peer: impl FnOnce(WebSocket<TcpStream>) + Send + 'static) -> SyncWs {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        std::thread::spawn(move || {
            let (tcp, _) = listener.accept().expect("accept");
            peer(tungstenite::accept(tcp).expect("handshake"));
        });
        let tcp = TcpStream::connect(addr).expect("connect");
        let (ws, _) = tungstenite::client(
            format!("ws://{addr}/"),
            MaybeTlsStream::Plain(Socket::new(tcp)),
        )
        .expect("client handshake");
        ws
    }

    /// An auth frame that cannot be sent is a `WebSocketError`, as on the
    /// async client (#564).
    #[test]
    fn auth_frame_that_cannot_be_sent_is_a_websocket_error() {
        let (stream, _rx) = event_stream();
        let config = ConnectionConfig::new("ws://127.0.0.1", AuthRequest::with_api_key("k"));
        let mut ws = socket_to(|mut peer| while peer.read().is_ok() {});
        tcp_stream(&mut ws).expect("plain tcp").shutdown(Shutdown::Write).expect("shutdown");

        let AuthHandshake::Failed(err) =
            do_auth_handshake(&mut ws, config.auth.clone(), &config, &stream)
        else {
            panic!("the auth frame was sent")
        };

        assert_eq!(err.info().code, error_code::WEBSOCKET, "{err:?}");
        assert_eq!(err.source_kind(), crate::ErrorKind::Network, "{err:?}");
    }

    /// A frame that cannot be written ends the connection: `Error`, then
    /// `Disconnected`, as `failed_write_without_reconnect_closes_the_connection`
    /// has it for the async client (#570).
    #[test]
    fn a_failed_write_is_an_error_and_a_disconnect() {
        let (stream, rx) = event_stream();
        let shared = owner_shared(stream, HealthCheckConfig::disabled());
        // Never reads: it would see the end of our half, and close.
        let (_release, released) = mpsc::channel::<()>();
        let mut ws = socket_to(move |_peer| {
            let _ = released.recv();
        });
        tcp_stream(&mut ws).expect("plain tcp").shutdown(Shutdown::Write).expect("shutdown");
        let (write_tx, write_rx) = mpsc::sync_channel(1);
        write_tx.send("frame".to_string()).expect("queue");

        let close = owner_loop(ws, write_rx, &shared);

        assert_eq!(close, ConnectionClose::default());
        let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        let [StreamItem::Event(ConnectionEvent::Error(error)), StreamItem::Event(ConnectionEvent::Disconnected {
            code: None,
            reason,
            intent: DisconnectIntent::Network,
            will_reconnect: false,
        })] = events.as_slice()
        else {
            panic!("{events:?}")
        };
        assert_eq!(error.code, error_code::WEBSOCKET);
        assert!(error.message.starts_with("WebSocket write error: "), "{error:?}");
        assert_eq!(&error.message, reason);
        assert_eq!(
            *shared.state.read().unwrap(),
            ConnectionState::Closed {
                code: None,
                reason: reason.clone(),
                intent: DisconnectIntent::Network,
            }
        );
    }

    /// A plain WebSocket to a peer that completes the handshake and then
    /// never reads, its send buffers filled so the next write blocks. The
    /// returned sender releases the peer.
    fn stuck_socket() -> (SyncWs, mpsc::Sender<()>) {
        let (release, released) = mpsc::channel::<()>();
        let mut ws = socket_to(move |_peer| {
            let _ = released.recv();
        });
        fill(&mut ws);
        (ws, release)
    }

    /// Fill the send buffers of a connection whose peer does not read.
    fn fill(ws: &mut SyncWs) {
        let tcp = tcp_stream(ws).expect("plain tcp");
        tcp.set_nonblocking(true).expect("nonblocking");
        // Fill until not even one byte has fit for a while: the kernel can
        // free a little room after the first `WouldBlock`.
        let chunk = [0u8; 64 * 1024];
        let mut full_since: Option<Instant> = None;
        while full_since.is_none_or(|since| since.elapsed() < Duration::from_millis(300)) {
            // With little room left macOS refuses the large write, while one as
            // short as a probe would still fit.
            match tcp.write(&chunk).or_else(|_| tcp.write(&chunk[..1])) {
                Ok(_) => full_since = None,
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    full_since.get_or_insert_with(Instant::now);
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("filling the socket: {e}"),
            }
        }
        tcp.set_nonblocking(false).expect("blocking");
    }

    /// How the owner loop ended, what it put on the stream, and when.
    struct Ended {
        close: ConnectionClose,
        items: Vec<StreamItem>,
        after: Duration,
    }

    /// Run the owner loop on `ws` with a frame to write.
    fn run_with_a_frame_queued(ws: SyncWs, health: HealthCheckConfig) -> Ended {
        let (stream, rx) = event_stream();
        // Messages are accepted from here on.
        assert!(stream.authenticated(serde_json::Value::Null, Vec::new()));
        rx.try_recv().expect("Authenticated");
        let shared = owner_shared(stream, health);
        let (write_tx, write_rx) = mpsc::sync_channel(1);
        write_tx.send("frame".to_string()).expect("queue");
        let started = Instant::now();
        let close = owner_loop(ws, write_rx, &shared);
        let after = started.elapsed();
        Ended { close, items: std::iter::from_fn(|| rx.try_recv().ok()).collect(), after }
    }

    const DATA: &str = r#"{"event":"data"}"#;

    /// A data frame for the owner loop to read, so that it goes on to write,
    /// with `rest` right behind it in the same write to the socket. The peer
    /// then does nothing more, and does not read. Returns once all of it has
    /// arrived.
    fn socket_with(rest: impl FnOnce(&mut WebSocket<TcpStream>) + Send + 'static) -> SyncWs {
        let (connected, handshaken) = mpsc::channel::<()>();
        let mut ws = socket_to(move |mut peer| {
            // Not together with the end of the handshake, which is read by now.
            handshaken.recv().expect("connected");
            peer.write(Message::Text(DATA.into())).expect("data");
            rest(&mut peer);
            let _ = peer.flush();
            // Until the client is gone, without reading.
            std::thread::sleep(Duration::from_secs(5));
        });
        connected.send(()).expect("peer");
        wait_for_data(&mut ws);
        ws
    }

    fn wait_for_data(ws: &mut SyncWs) {
        tcp_stream(ws).expect("tcp").peek(&mut [0]).expect("peek");
    }

    fn close_1000(peer: &mut WebSocket<TcpStream>) {
        let frame = tungstenite::protocol::CloseFrame { code: 1000.into(), reason: "bye".into() };
        peer.close(Some(frame)).expect("close");
    }

    fn shut_writes(ws: &mut SyncWs) {
        tcp_stream(ws).expect("tcp").shutdown(Shutdown::Write).expect("shutdown");
    }

    /// A probe is due as soon as a frame has been read.
    fn probe_at_once() -> HealthCheckConfig {
        HealthCheckConfig {
            probe_enabled: true,
            idle_probe_after: Some(Duration::from_nanos(1)),
            probe_timeout: Some(Duration::from_millis(300)),
            ..HealthCheckConfig::default()
        }
    }

    /// The stream's items: `messages` messages, then these events.
    fn split(ended: &Ended, messages: usize) -> &[StreamItem] {
        let (read, events) = ended.items.split_at(messages);
        assert!(read.iter().all(|item| matches!(item, StreamItem::Message(_))), "{read:?}");
        events
    }

    fn assert_closed_by_the_server(ended: &Ended) {
        let events = split(ended, 1);
        assert!(
            matches!(
                events,
                [StreamItem::Event(ConnectionEvent::Disconnected {
                    code: Some(1000),
                    reason,
                    intent: DisconnectIntent::Server,
                    will_reconnect: false,
                })] if reason == "bye"
            ),
            "{events:?}"
        );
        assert_eq!(ended.close, ConnectionClose { code: Some(1000), last_error_code: None });
    }

    /// After `messages` messages, exactly what a failed write is reported as.
    fn assert_write_error(ended: &Ended, messages: usize) {
        let events = split(ended, messages);
        let [StreamItem::Event(ConnectionEvent::Error(error)), StreamItem::Event(ConnectionEvent::Disconnected {
            code: None,
            reason,
            intent: DisconnectIntent::Network,
            will_reconnect: false,
        })] = events
        else {
            panic!("{events:?}")
        };
        assert_eq!(error.code, error_code::WEBSOCKET);
        assert!(error.message.starts_with("WebSocket write error: "), "{error:?}");
        assert_eq!(&error.message, reason);
        assert_eq!(ended.close, ConnectionClose::default());
    }

    /// Without waiting for more to arrive.
    fn assert_at_once(ended: &Ended) {
        assert!(ended.after < WRITE_FAILURE_DRAIN_TIME, "{:?}", ended.after);
    }

    /// As `failed_write_does_not_hide_a_close_already_received` has it for the
    /// async client (#574).
    #[test]
    fn a_failed_write_does_not_hide_a_close_already_received() {
        let mut ws = socket_with(close_1000);
        shut_writes(&mut ws);
        let ended = run_with_a_frame_queued(ws, HealthCheckConfig::disabled());
        assert_closed_by_the_server(&ended);
        assert_at_once(&ended);
    }

    #[test]
    fn a_failed_write_does_not_hide_a_close_behind_a_ping() {
        let mut ws = socket_with(|peer| {
            peer.write(Message::Ping("p".into())).expect("ping");
            close_1000(peer);
        });
        shut_writes(&mut ws);
        assert_closed_by_the_server(&run_with_a_frame_queued(ws, HealthCheckConfig::disabled()));
    }

    trait Stream: Read + Write + Send {}
    impl<S: Read + Write + Send> Stream for S {}
    type Peer = WebSocket<Box<dyn Stream>>;

    /// Counts the bytes written to a socket.
    struct Counted {
        tcp: TcpStream,
        written: Arc<AtomicUsize>,
    }

    impl Read for Counted {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.tcp.read(buf)
        }
    }

    impl Write for Counted {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let n = self.tcp.write(buf)?;
            self.written.fetch_add(n, Ordering::SeqCst);
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.tcp.flush()
        }
    }

    /// Wait until `sent` bytes can be read: written by the peer is not yet
    /// arrived, and after a failed write only what has arrived is read. No more
    /// than the receive buffer holds ever arrives, on Linux at most the default
    /// in `tcp_rmem`: usually 128 KB.
    fn wait_for_arrival(ws: &mut SyncWs, sent: usize) {
        let tcp = tcp_stream(ws).expect("tcp");
        tcp.set_nonblocking(true).expect("nonblocking");
        let mut buf = vec![0; sent];
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let arrived = match tcp.peek(&mut buf) {
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => 0,
                Err(e) => panic!("peek: {e}"),
            };
            if arrived >= sent {
                break;
            }
            assert!(Instant::now() < deadline, "{arrived} of {sent} bytes arrived");
            std::thread::sleep(Duration::from_millis(1));
        }
        tcp.set_nonblocking(false).expect("blocking");
    }

    /// A connection, with TLS or without, whose server has sent what `before`
    /// does, all of which has arrived, and goes on with `meanwhile`.
    fn connection(
        tls: bool,
        before: impl FnOnce(&mut Peer) + Send + 'static,
        meanwhile: impl FnOnce(Peer) + Send + 'static,
    ) -> SyncWs {
        let (server_tls, client_tls) = crate::tls::localhost_configs();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let (connected, handshaken) = mpsc::channel::<()>();
        let (sent, received) = mpsc::channel();
        std::thread::spawn(move || {
            let tcp = listener.accept().expect("accept").0;
            tcp.set_nodelay(true).expect("nodelay");
            let written = Arc::new(AtomicUsize::new(0));
            let tcp = Counted { tcp, written: Arc::clone(&written) };
            let stream: Box<dyn Stream> = if tls {
                let session = rustls::ServerConnection::new(server_tls).expect("session");
                Box::new(rustls::StreamOwned::new(session, tcp))
            } else {
                Box::new(tcp)
            };
            let mut peer = tungstenite::accept(stream).expect("handshake");
            // Not together with the end of the handshake, which is read by now.
            handshaken.recv().expect("connected");
            let handshake = written.load(Ordering::SeqCst);
            before(&mut peer);
            peer.flush().expect("flush");
            sent.send(written.load(Ordering::SeqCst) - handshake).expect("sent");
            meanwhile(peer);
        });
        let url = format!("{}://localhost:{}/", if tls { "wss" } else { "ws" }, addr.port());
        let socket = Socket::new(TcpStream::connect(addr).expect("connect"));
        let stream =
            wrap_tls(&url, &url::Host::Domain("localhost"), socket, client_tls).expect("wrap");
        let mut ws = tungstenite::client(url, stream).expect("client handshake").0;
        connected.send(()).expect("peer");
        wait_for_arrival(&mut ws, received.recv().expect("sent"));
        ws
    }

    fn ping(peer: &mut Peer) {
        peer.write(Message::Ping("p".into())).expect("ping");
    }

    fn close_1000_of(peer: &mut Peer) {
        let frame = tungstenite::protocol::CloseFrame { code: 1000.into(), reason: "bye".into() };
        peer.close(Some(frame)).expect("close");
    }

    /// Until the client is gone, without reading.
    fn stay(peer: Peer) {
        std::thread::sleep(Duration::from_secs(5));
        drop(peer);
    }

    /// Run the owner loop on `ws` with nothing to write.
    fn run_with_nothing_queued(ws: SyncWs) -> Ended {
        let (stream, rx) = event_stream();
        // Messages are accepted from here on.
        assert!(stream.authenticated(serde_json::Value::Null, Vec::new()));
        rx.try_recv().expect("Authenticated");
        let shared = owner_shared(stream, HealthCheckConfig::disabled());
        let (_write_tx, write_rx) = mpsc::sync_channel(1);
        let started = Instant::now();
        let close = owner_loop(ws, write_rx, &shared);
        let after = started.elapsed();
        Ended { close, items: std::iter::from_fn(|| rx.try_recv().ok()).collect(), after }
    }

    /// The Pong is the first write to fail (#584). Over TLS the next read tried
    /// to write it again, unless the Close was read together with the Ping:
    /// hence the large frame in between, which still has to arrive in full
    /// (#601).
    #[test]
    fn a_failed_pong_does_not_hide_a_close() {
        for tls in [false, true] {
            let before = |peer: &mut Peer| {
                ping(peer);
                let text = format!(r#"{{"event":"data","data":"{}"}}"#, "x".repeat(32 * 1024));
                peer.write(Message::Text(text.into())).expect("data");
                close_1000_of(peer);
            };
            let mut ws = connection(tls, before, stay);
            shut_writes(&mut ws);
            assert_closed_by_the_server(&run_with_nothing_queued(ws));
        }
    }

    #[test]
    fn a_failed_pong_with_nothing_behind_it_is_reported_at_once() {
        for tls in [false, true] {
            let mut ws = connection(tls, ping, stay);
            shut_writes(&mut ws);
            let ended = run_with_nothing_queued(ws);
            assert_write_error(&ended, 0);
            assert_at_once(&ended);
        }
    }

    /// There is a frame to read every time.
    #[test]
    fn a_server_that_keeps_sending_does_not_hide_a_failed_pong() {
        for tls in [false, true] {
            let (gone, was_gone) = mpsc::channel();
            let mut ws = connection(tls, ping, move |mut peer| {
                let until = Instant::now() + Duration::from_secs(5);
                let mut sending = true;
                // Written many at a time: faster than they are read.
                while sending && Instant::now() < until {
                    sending = peer.write(Message::Text(DATA.into())).is_ok();
                }
                gone.send(!sending).expect("test");
            });
            shut_writes(&mut ws);
            let ended = run_with_nothing_queued(ws);
            assert_write_error(&ended, ended.items.len() - 2);
            let limit = READ_POLL_INTERVAL + WRITE_FAILURE_DRAIN_TIME + Duration::from_secs(1);
            assert!(ended.after < limit, "{:?}", ended.after);
            assert!(was_gone.recv().expect("peer"), "the server had stopped sending");
        }
    }

    /// The server is not reading, but what it sends still arrives.
    #[test]
    fn a_pong_that_cannot_be_written_in_time_does_not_end_the_connection() {
        for tls in [false, true] {
            let (close, told_to_close) = mpsc::channel::<()>();
            let before = |peer: &mut Peer| {
                ping(peer);
                peer.write(Message::Text(DATA.into())).expect("data");
            };
            let mut ws = connection(tls, before, move |mut peer| {
                told_to_close.recv().expect("test");
                close_1000_of(&mut peer);
                stay(peer);
            });
            fill(&mut ws);
            set_write_timeout(&mut ws, Some(Duration::from_millis(50)));

            // Longer than a connection given up on is still read.
            let closing = std::thread::spawn(move || {
                std::thread::sleep(WRITE_FAILURE_DRAIN_TIME * 2);
                close.send(()).expect("peer");
            });
            let ended = run_with_nothing_queued(ws);
            closing.join().expect("closing");
            assert_closed_by_the_server(&ended);
        }
    }

    #[test]
    fn a_failed_probe_does_not_hide_a_close_already_received() {
        let mut ws = socket_with(close_1000);
        shut_writes(&mut ws);
        assert_closed_by_the_server(&run_with_a_frame_queued(ws, probe_at_once()));
    }

    #[test]
    fn a_probe_that_cannot_be_written_in_time_does_not_hide_a_close_already_received() {
        let mut ws = socket_with(close_1000);
        fill(&mut ws);
        assert_closed_by_the_server(&run_with_a_frame_queued(ws, probe_at_once()));
    }

    #[test]
    fn a_failed_write_or_probe_with_nothing_behind_it_is_reported_at_once() {
        for health in [HealthCheckConfig::disabled(), probe_at_once()] {
            let mut ws = socket_with(|_| {});
            shut_writes(&mut ws);
            let ended = run_with_a_frame_queued(ws, health);
            assert_write_error(&ended, 1);
            assert_at_once(&ended);
        }
    }

    #[test]
    fn a_probe_that_cannot_be_written_in_time_with_nothing_behind_it_is_a_heartbeat_timeout() {
        let mut ws = socket_with(|_| {});
        fill(&mut ws);
        let ended = run_with_a_frame_queued(ws, probe_at_once());
        let events = split(&ended, 1);
        assert!(
            matches!(
                events,
                [
                    StreamItem::Event(ConnectionEvent::HeartbeatTimeout { .. }),
                    StreamItem::Event(ConnectionEvent::Disconnected {
                        code: None,
                        reason,
                        intent: DisconnectIntent::Network,
                        will_reconnect: false,
                    }),
                ] if reason == "Heartbeat timeout after 300ms"
            ),
            "{events:?}"
        );
        assert_eq!(ended.close, ConnectionClose::default());
    }

    #[test]
    fn a_failed_write_is_reported_after_a_limited_number_of_frames() {
        let mut ws = socket_with(|peer| {
            for _ in 0..WRITE_FAILURE_DRAIN_LIMIT + 50 {
                peer.write(Message::Text(DATA.into())).expect("data");
            }
            close_1000(peer);
        });
        shut_writes(&mut ws);
        let ended = run_with_a_frame_queued(ws, HealthCheckConfig::disabled());
        assert_write_error(&ended, 1 + WRITE_FAILURE_DRAIN_LIMIT);
    }

    /// The whole of it does not take long. Whether the time limit ends it or a
    /// moment with nothing to read is up to the two ends' speed; for the limit
    /// itself see `what_arrived_is_read_for_a_limited_time`.
    #[test]
    fn a_failed_write_is_reported_in_time_while_large_frames_keep_arriving() {
        let mut ws = socket_to(|mut peer| {
            peer.send(Message::Text(DATA.into())).expect("data");
            let text = format!(r#"{{"event":"data","data":"{}"}}"#, "x".repeat(8 << 20));
            let large = Message::Text(text.into());
            while peer.send(large.clone()).is_ok() {}
        });
        shut_writes(&mut ws);
        let ended = run_with_a_frame_queued(ws, HealthCheckConfig::disabled());
        assert_write_error(&ended, ended.items.len() - 2);
        let limit = READ_POLL_INTERVAL + WRITE_FAILURE_DRAIN_TIME + Duration::from_secs(1);
        assert!(ended.after < limit, "{:?}", ended.after);
    }

    /// Even with a frame there to be read.
    #[test]
    fn what_arrived_is_read_for_a_limited_time() {
        let mut ws = socket_with(|_| {});
        read_only_what_arrived(&mut ws);
        std::thread::sleep(WRITE_FAILURE_DRAIN_TIME);
        let read = ws.read();
        assert!(
            matches!(&read, Err(tungstenite::Error::Io(e)) if e.kind() == ErrorKind::TimedOut),
            "{read:?}"
        );
    }

    /// Told to stop once a write has failed, the loop ends without a report
    /// and without the closing handshake: with a frame it has already
    /// received, and with none; for a write and for a probe.
    #[test]
    fn told_to_stop_after_a_failed_write_nothing_is_reported() {
        for frame_behind in [true, false] {
            for (health, break_writes) in [
                (HealthCheckConfig::disabled(), shut_writes as fn(&mut SyncWs)),
                (probe_at_once(), fill),
            ] {
                let mut ws = socket_with(move |peer| {
                    if frame_behind {
                        peer.write(Message::Text(DATA.into())).expect("data");
                    }
                });
                break_writes(&mut ws);
                let (stream, rx) = event_stream();
                let shared = owner_shared(stream, health);
                let (write_tx, write_rx) = mpsc::sync_channel(1);
                write_tx.send("frame".to_string()).expect("queue");
                let (reached, resume) = shared.write_failed.arm();

                let (close, after) = std::thread::scope(|scope| {
                    let running = scope.spawn(|| owner_loop(ws, write_rx, &shared));
                    reached.recv_timeout(Duration::from_secs(10)).expect("the write failed");
                    shared.should_stop.store(true, Ordering::SeqCst);
                    let resumed = Instant::now();
                    resume.send(()).expect("resume");
                    (running.join().expect("owner loop"), resumed.elapsed())
                });

                assert_eq!(close, ConnectionClose::default(), "{frame_behind}");
                assert!(rx.try_recv().is_err(), "{frame_behind}");
                assert!(after < Duration::from_secs(1), "{after:?}");
            }
        }
    }

    /// A `wss` connection whose server sends a data frame and the first
    /// `part` of the record with its Close, in one write.
    fn tls_socket_with_part_of_a_close(part: fn(usize) -> usize) -> SyncWs {
        let (server, tls) = crate::tls::localhost_configs();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let (connected, handshaken) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let (tcp, _) = listener.accept().expect("accept");
            let session = rustls::ServerConnection::new(server).expect("session");
            let mut peer =
                tungstenite::accept(rustls::StreamOwned::new(session, tcp)).expect("handshake");
            handshaken.recv().expect("connected");
            let rustls::StreamOwned { conn, sock } = peer.get_mut();
            let mut record = |frame: &[u8]| {
                let mut record = Vec::new();
                conn.writer().write_all(frame).expect("frame");
                conn.write_tls(&mut record).expect("record");
                record
            };
            let mut bytes = record(&[&[0x81, DATA.len() as u8], DATA.as_bytes()].concat());
            let close = record(b"\x88\x05\x03\xe8bye");
            bytes.extend(&close[..part(close.len())]);
            sock.write_all(&bytes).expect("write");
            std::thread::sleep(Duration::from_secs(5));
        });

        let url = format!("wss://localhost:{}/", addr.port());
        let stream = wrap_tls(
            &url,
            &url::Host::Domain("localhost"),
            Socket::new(TcpStream::connect(addr).expect("connect")),
            tls,
        )
        .expect("wrap");
        let mut ws = tungstenite::client(url, stream).expect("client handshake").0;
        connected.send(()).expect("peer");
        wait_for_data(&mut ws);
        ws
    }

    #[test]
    fn a_failed_write_does_not_wait_for_the_rest_of_a_tls_record() {
        let mut whole = tls_socket_with_part_of_a_close(|len| len);
        shut_writes(&mut whole);
        assert_closed_by_the_server(&run_with_a_frame_queued(whole, HealthCheckConfig::disabled()));

        let mut half = tls_socket_with_part_of_a_close(|len| len / 2);
        shut_writes(&mut half);
        let ended = run_with_a_frame_queued(half, HealthCheckConfig::disabled());
        assert_write_error(&ended, 1);
        assert_at_once(&ended);
    }

    /// A probe that cannot be written gets its verdict at its own deadline,
    /// not after the fixed write timeout of probe mode (#150).
    #[test]
    fn stuck_socket_does_not_hold_the_probe_verdict_back() {
        const IDLE: Duration = Duration::from_millis(200);
        const PROBE_TIMEOUT: Duration = Duration::from_millis(300);
        let (stream, rx) = event_stream();
        let shared = owner_shared(
            stream,
            HealthCheckConfig {
                probe_enabled: true,
                idle_probe_after: Some(IDLE),
                probe_timeout: Some(PROBE_TIMEOUT),
                ..HealthCheckConfig::default()
            },
        );
        let (ws, _release) = stuck_socket();
        let (_write_tx, write_rx) = mpsc::sync_channel(1);

        let started = Instant::now();
        let close = owner_loop(ws, write_rx, &shared);
        let elapsed = started.elapsed();

        assert_eq!(close, ConnectionClose::default());
        // Well short of the fixed write timeout of probe mode (5s).
        assert!(
            elapsed < IDLE + PROBE_TIMEOUT + Duration::from_secs(1),
            "the verdict waited for the write timeout: {elapsed:?}"
        );
        assert!(elapsed >= IDLE + PROBE_TIMEOUT, "{elapsed:?}");
        let events: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(
            matches!(
                events.as_slice(),
                [
                    StreamItem::Event(ConnectionEvent::HeartbeatTimeout { elapsed }),
                    StreamItem::Event(ConnectionEvent::Disconnected {
                        intent: DisconnectIntent::Network,
                        ..
                    }),
                ] if *elapsed == IDLE + PROBE_TIMEOUT
            ),
            "{events:?}"
        );
    }

    /// Told to stop during a read that has lasted for longer than the health
    /// check allows: the queue is sent all the same, and then the Close
    /// (#478). The peer sends a large frame a byte at a time, so that the read
    /// lasts until the client is told to stop, whenever that is.
    #[test]
    fn the_health_check_does_not_cut_off_a_client_told_to_stop() {
        const TIMEOUT: Duration = Duration::from_millis(400);
        let (stream, rx) = event_stream();
        let health =
            HealthCheckConfig { heartbeat_timeout: TIMEOUT, ..HealthCheckConfig::default() };
        let shared = owner_shared(stream, health);
        let (tx, received) = mpsc::channel();
        let ws = socket_to(move |mut peer| {
            let mut tcp = peer.get_ref().try_clone().expect("clone");
            let trickle = std::thread::spawn(move || {
                let mut bytes = vec![0x81, 127];
                bytes.extend_from_slice(&10_000_000_u64.to_be_bytes());
                while tcp.write_all(&bytes).is_ok() {
                    bytes = vec![b'x'];
                    std::thread::sleep(Duration::from_millis(5));
                }
            });
            while let Ok(message) = peer.read() {
                let _ = tx.send(message);
            }
            let _ = peer.get_ref().shutdown(Shutdown::Both);
            trickle.join().expect("trickle");
        });
        let (write_tx, write_rx) = mpsc::sync_channel(1);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(TIMEOUT * 3 / 2);
                write_tx.send("queued".to_string()).expect("queued");
                shared.should_stop.store(true, Ordering::SeqCst);
                drop(write_tx);
            });
            assert_eq!(owner_loop(ws, write_rx, &shared).code, Some(1000));
        });
        let received: Vec<_> = received.iter().collect();
        assert!(
            matches!(received.as_slice(), [Message::Text(text), Message::Close(_)] if text.as_str() == "queued"),
            "{received:?}"
        );
        assert!(rx.try_recv().is_err(), "the close is the caller's to report");
    }

    /// `force_close()` sets `should_stop` and then reports the client's
    /// close; the owner loop can read the flag before and report after. The
    /// loop's report must then be held back (#159). Reporting the close
    /// without the flag replays that interleaving: what the loop sees is
    /// exactly the flag unset and the close reported.
    fn assert_nothing_follows_the_client_s_close(
        health: HealthCheckConfig,
        peer: impl FnOnce(WebSocket<TcpStream>) + Send + 'static,
    ) {
        let (stream, rx) = event_stream();
        let shared = owner_shared(stream, health);
        let ws = socket_to(peer);
        let (_write_tx, write_rx) = mpsc::sync_channel(1);
        shared.stream.client_closed(&shared.state, 1006, "Force closed".into());
        let closed = shared.state.read().unwrap().clone();

        let close = owner_loop(ws, write_rx, &shared);

        assert_eq!(close, ConnectionClose::default());
        let events: Vec<String> = std::iter::from_fn(|| rx.try_recv().ok())
            .map(|item| format!("{item:?}"))
            .collect();
        assert_eq!(events.len(), 1, "nothing follows the client's close: {events:?}");
        assert!(events[0].contains("Disconnected") && events[0].contains("Client"), "{events:?}");
        assert_eq!(*shared.state.read().unwrap(), closed);
    }

    #[test]
    fn heartbeat_timeout_after_the_client_s_close_is_reported_is_not_reported() {
        assert_nothing_follows_the_client_s_close(
            HealthCheckConfig {
                heartbeat_timeout: Duration::from_millis(300),
                ..HealthCheckConfig::default()
            },
            |_peer| std::thread::sleep(Duration::from_secs(5)),
        );
    }

    #[test]
    fn read_error_after_the_client_s_close_is_reported_is_not_reported() {
        // The peer drops the connection without a Close: a transport error
        // (`ResetWithoutClosingHandshake`, the read's `Err(e)` arm).
        assert_nothing_follows_the_client_s_close(HealthCheckConfig::disabled(), drop);
    }

    #[test]
    fn deserialize_error_after_the_client_s_close_is_reported_is_not_reported() {
        assert_nothing_follows_the_client_s_close(HealthCheckConfig::disabled(), |mut peer| {
            peer.send(Message::Text("not json".into())).expect("send");
            // Then the transport error above ends the loop.
        });
    }
}
