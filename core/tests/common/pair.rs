//! Runs one scenario against both `WebSocketClient`s (#570), for
//! `client_parity.rs`, `client_differences.rs` and `connection_end.rs`.
//!
//! The scenario is a plain function on one thread. It holds both ends: a
//! [`Client`], sync or async behind the same methods, and each connection the
//! [`Server`] accepted, whose frames it reads and writes itself. So a step
//! waits for the event or the frame before it, not for time to pass.

#![allow(dead_code)]

use marketdata_core::{
    aio, AuthRequest, Channel, ConnectionConfig, ConnectionEvent, ConnectionState,
    HealthCheckConfig, MarketDataError, ReconnectionConfig, StockSubscription, StreamItem,
    StreamReceiver, Symbols, WebSocketMessage, WebSocketRequest,
};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tungstenite::protocol::CloseFrame;
use tungstenite::{Message, WebSocket};

/// Bounds everything that is expected to happen.
pub const WAIT: Duration = Duration::from_secs(20);

/// Run `scenario` with each client, at the same time.
pub fn both(scenario: impl Fn(Kind) + Sync) {
    thread::scope(|scope| {
        let runs = [Kind::Sync, Kind::Async].map(|kind| {
            let scenario = &scenario;
            let run = thread::Builder::new()
                .name(format!("{kind:?} client"))
                .spawn_scoped(scope, move || scenario(kind));
            (kind, run.expect("spawn"))
        });
        let failed: Vec<Kind> =
            runs.into_iter().filter_map(|(kind, run)| run.join().is_err().then_some(kind)).collect();
        assert!(failed.is_empty(), "failed with: {failed:?}");
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Sync,
    Async,
}

impl Kind {
    pub fn client(self, server: &Server, reconnection: ReconnectionConfig) -> Client {
        self.client_with_health(server, reconnection, HealthCheckConfig::disabled())
    }

    pub fn client_with_health(
        self,
        server: &Server,
        reconnection: ReconnectionConfig,
        health: HealthCheckConfig,
    ) -> Client {
        let config = ConnectionConfig::builder(&server.url, AuthRequest::with_api_key("test-key"))
            .connect_timeout(WAIT)
            .auth_timeout(WAIT)
            .proxy_config(marketdata_core::proxy::ProxyConfig::Disabled)
            .build();
        match self {
            Kind::Sync => Client::Sync(marketdata_core::WebSocketClient::with_full_config(
                config,
                reconnection,
                health,
            )),
            Kind::Async => {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("runtime");
                let client = aio::WebSocketClient::with_full_config(config, reconnection, health);
                Client::Async(client, runtime)
            }
        }
    }
}

/// Reconnect up to `max_attempts` times, waiting at most `delay` (and at
/// least half of it) before each.
pub fn retry(max_attempts: u32, delay: Duration) -> ReconnectionConfig {
    ReconnectionConfig::new(max_attempts, delay, delay).expect("reconnection config")
}

/// [`retry`] without a wait worth noticing.
pub fn quick() -> ReconnectionConfig {
    retry(5, Duration::from_millis(100))
}

// One per scenario, never moved around.
#[allow(clippy::large_enum_variant)]
pub enum Client {
    Sync(marketdata_core::WebSocketClient),
    Async(aio::WebSocketClient, tokio::runtime::Runtime),
}

/// Call the same method on either client.
macro_rules! call {
    ($self:expr, $method:ident($($arg:expr),*)) => {
        match $self {
            Client::Sync(client) => client.$method($($arg),*),
            Client::Async(client, runtime) => runtime.block_on(client.$method($($arg),*)),
        }
    };
}

impl Client {
    pub fn connect(&self) -> Result<(), MarketDataError> {
        call!(self, connect())
    }

    pub fn reconnect(&self) -> Result<(), MarketDataError> {
        call!(self, reconnect())
    }

    pub fn shutdown_with_timeout(&self, timeout: Duration) -> Result<(), MarketDataError> {
        call!(self, shutdown_with_timeout(timeout))
    }

    pub fn force_close(&self) -> Result<(), MarketDataError> {
        call!(self, force_close())
    }

    pub fn send(&self, request: WebSocketRequest) -> Result<(), MarketDataError> {
        call!(self, send(request))
    }

    /// Subscribe to `trades` of `symbols`.
    pub fn subscribe(&self, symbols: impl Into<Symbols>) {
        let subscription = StockSubscription::new(Channel::Trades, symbols);
        call!(self, subscribe(subscription)).expect("subscribe");
    }

    pub fn unsubscribe<const N: usize>(&self, ids: [&str; N]) {
        call!(self, unsubscribe(ids)).expect("unsubscribe");
    }

    pub fn subscription_keys(&self) -> Vec<String> {
        match self {
            Client::Sync(client) => client.subscription_keys(),
            Client::Async(client, _) => client.subscription_keys(),
        }
    }

    pub fn state(&self) -> ConnectionState {
        match self {
            Client::Sync(client) => client.state(),
            Client::Async(client, _) => client.state(),
        }
    }

    fn stream(&self) -> Arc<StreamReceiver> {
        match self {
            Client::Sync(client) => client.stream_receiver(),
            Client::Async(client, _) => client.stream_receiver(),
        }
    }

    /// The items of the stream up to the first one `wanted` accepts.
    pub fn read_until(&self, wanted: impl Fn(&StreamItem) -> bool) -> Vec<StreamItem> {
        let (stream, deadline) = (self.stream(), Instant::now() + WAIT);
        let mut items = Vec::new();
        loop {
            match stream.receive_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Some(item)) => {
                    let found = wanted(&item);
                    items.push(item);
                    if found {
                        return items;
                    }
                }
                end => panic!("the stream gave {end:?} after {items:#?}"),
            }
        }
    }

    pub fn read_until_event(&self, wanted: impl Fn(&ConnectionEvent) -> bool) -> Vec<StreamItem> {
        self.read_until(|item| matches!(item, StreamItem::Event(event) if wanted(event)))
    }

    pub fn read_until_message(&self, event: &str) -> Vec<StreamItem> {
        self.read_until(|item| matches!(item, StreamItem::Message(m) if m.event == event))
    }

    /// The rest of the stream. It ends once the client is closed for good:
    /// nothing can follow.
    pub fn read_to_end(&self) -> Vec<StreamItem> {
        let (stream, deadline) = (self.stream(), Instant::now() + WAIT);
        let mut items = Vec::new();
        loop {
            match stream.receive_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Some(item)) => items.push(item),
                Ok(None) => panic!("the stream did not end after {items:#?}"),
                Err(_) => return items,
            }
        }
    }

    /// Everything the client writes to `connection` up to now, the text
    /// frames parsed. A `ping` sent here marks the end: frames leave in order.
    pub fn frames_sent(&self, connection: &mut Connection) -> Vec<Sent> {
        static MARKS: AtomicUsize = AtomicUsize::new(0);
        let mark = format!("mark-{}", MARKS.fetch_add(1, Ordering::Relaxed));
        self.send(WebSocketRequest::ping(Some(mark.clone()))).expect("send the mark");
        let mut sent = Vec::new();
        loop {
            match connection.read() {
                Sent::Text(frame) if frame["event"] == "ping" && frame["data"]["state"] == *mark => {
                    return sent
                }
                end @ Sent::Gone(_) => panic!("{end:?} after {sent:#?}"),
                frame => sent.push(frame),
            }
        }
    }
}

/// Without waiting for the server, which has nobody left to read it.
impl Drop for Client {
    fn drop(&mut self) {
        let _ = call!(self, force_close());
    }
}

/// What the server does with a connection's auth frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Auth {
    Accept,
    /// `error{1000}`, then a Close without a code.
    Reject,
    /// A Close without a code. The connection is not handed over.
    Close,
    /// Nothing: the scenario answers, or not.
    Leave,
}

/// A server on 127.0.0.1. It treats its connections as `auth` says, in
/// order, accepting any that follow, and hands each to [`Server::accept`].
pub struct Server {
    url: String,
    accepted: Arc<AtomicUsize>,
    connections: mpsc::Receiver<Connection>,
}

impl Server {
    pub fn start<const N: usize>(auth: [Auth; N]) -> Self {
        static SERVERS: AtomicUsize = AtomicUsize::new(0);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        // A client of another process may still be looking for a server that
        // had this port before (#479): it does not know the path.
        let path = format!("/{}-{}", std::process::id(), SERVERS.fetch_add(1, Ordering::Relaxed));
        let url = format!("ws://{}{path}", listener.local_addr().expect("addr"));
        let accepted = Arc::new(AtomicUsize::new(0));
        let (opened, connections) = mpsc::channel();
        let count = Arc::clone(&accepted);
        thread::spawn(move || {
            let mut auth = auth.into_iter().chain(std::iter::repeat(Auth::Accept));
            for tcp in listener.incoming() {
                let Some(mut connection) = tcp.ok().and_then(|tcp| Connection::open(tcp, &path)) else {
                    continue;
                };
                count.fetch_add(1, Ordering::SeqCst);
                match auth.next().expect("endless") {
                    Auth::Accept => connection.authenticate(),
                    Auth::Reject => {
                        connection.send(error(1000));
                        connection.close(None);
                    }
                    Auth::Close => {
                        connection.close(None);
                        continue;
                    }
                    Auth::Leave => {}
                }
                if opened.send(connection).is_err() {
                    return;
                }
            }
        });
        Self { url, accepted, connections }
    }

    /// The next connection, its auth frame read and dealt with.
    pub fn accept(&self) -> Connection {
        self.connections.recv_timeout(WAIT).expect("a connection")
    }

    /// How many connections have sent their auth frame.
    pub fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }
}

/// What a client did on a connection.
#[derive(Debug, Clone, PartialEq)]
pub enum Sent {
    Text(Value),
    Pong(Vec<u8>),
    Close,
    /// The connection ended without a Close.
    Gone(String),
}

/// The server's end of one connection.
pub struct Connection {
    socket: WebSocket<TcpStream>,
    /// The `requestId`s of the subscribes read so far.
    request_ids: HashSet<String>,
    /// Leave the `requestId` in the frames read, for a server that echoes it.
    /// Without, it is checked and taken out, so that frames compare by what
    /// they ask for.
    pub keep_request_ids: bool,
}

/// Whether `id` is `fm:<connection>:<number>`.
fn is_request_id(id: &str) -> bool {
    let number = |s: &str| s.parse::<u64>().is_ok_and(|n| n.to_string() == s);
    id.strip_prefix("fm:")
        .and_then(|rest| rest.split_once(':'))
        .is_some_and(|(connection, n)| number(connection) && number(n))
}

impl Connection {
    /// The connection of a client that knows `path`, its auth frame read.
    // The size of the error is set by tungstenite's `Callback`.
    #[allow(clippy::result_large_err)]
    fn open(tcp: TcpStream, path: &str) -> Option<Self> {
        tcp.set_read_timeout(Some(WAIT)).ok()?;
        let check = |request: &Request, response: Response| {
            if request.uri().path() == path {
                Ok(response)
            } else {
                Err(ErrorResponse::new(None))
            }
        };
        let mut ws = tungstenite::accept_hdr(tcp, check).ok()?;
        let auth = ws.read().ok()?;
        assert!(!auth.to_text().is_ok_and(|text| text.contains("requestId")), "{auth:?}");
        Some(Self { socket: ws, request_ids: HashSet::new(), keep_request_ids: false })
    }

    pub fn authenticate(&mut self) {
        self.send(json!({"event": "authenticated"}));
    }

    /// [`authenticate`](Self::authenticate) a client that may be gone.
    pub fn try_authenticate(&mut self) -> bool {
        self.socket.send(Message::Text(r#"{"event":"authenticated"}"#.into())).is_ok()
    }

    pub fn send(&mut self, frame: Value) {
        self.send_message(Message::Text(frame.to_string().into()));
    }

    pub fn send_message(&mut self, message: Message) {
        self.socket.send(message).expect("send to the client");
    }

    /// Bytes as they are, for what is not a WebSocket frame.
    pub fn send_raw(&mut self, bytes: &[u8]) {
        self.socket.get_mut().write_all(bytes).expect("write to the client");
    }

    /// Send a Close, `code` with the reason `bye`.
    pub fn close(&mut self, code: Option<u16>) {
        let frame = code.map(|code| CloseFrame { code: code.into(), reason: "bye".into() });
        self.socket.close(frame).expect("close");
        self.socket.flush().expect("flush the close");
    }

    /// End the server's half of the connection, without a Close.
    pub fn half_close(&self) {
        self.socket.get_ref().shutdown(std::net::Shutdown::Write).expect("shutdown");
    }

    /// Another handle on the socket, to write to it while this one reads.
    pub fn socket(&self) -> TcpStream {
        self.socket.get_ref().try_clone().expect("second handle")
    }

    /// Wait for what the client does next.
    pub fn read(&mut self) -> Sent {
        self.read_within(WAIT).expect("the client did nothing")
    }

    /// [`read`](Self::read); `None` if that is nothing for as long as `limit`.
    pub fn read_within(&mut self, limit: Duration) -> Option<Sent> {
        // macOS refuses this on a connection the client has reset; the read
        // then returns at once.
        let _ = self.socket.get_ref().set_read_timeout(Some(limit));
        Some(match self.socket.read() {
            Ok(Message::Text(text)) => {
                let mut frame: Value = serde_json::from_str(&text).expect("a JSON frame");
                self.check_request_id(&mut frame);
                Sent::Text(frame)
            }
            Ok(Message::Pong(payload)) => Sent::Pong(payload.to_vec()),
            Ok(Message::Close(_)) => Sent::Close,
            Ok(other) => panic!("the client sent {other:?}"),
            Err(tungstenite::Error::Io(e))
                if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                return None
            }
            Err(e) => Sent::Gone(e.to_string()),
        })
    }

    /// A subscribe has a `requestId` of the SDK's, not used before on this
    /// connection; no other frame has one.
    fn check_request_id(&mut self, frame: &mut Value) {
        if frame["event"] != "subscribe" {
            assert!(frame.get("requestId").is_none(), "{frame}");
            return;
        }
        let id = frame["requestId"].as_str().unwrap_or_else(|| panic!("no requestId: {frame}"));
        assert!(is_request_id(id), "{frame}");
        assert!(self.request_ids.insert(id.to_string()), "used before: {frame}");
        if !self.keep_request_ids {
            frame.as_object_mut().expect("object").remove("requestId");
        }
    }

    /// Whether the client closes the socket within `limit`. What it still
    /// sends is dropped, and not answered. [`Sent::Gone`] does not tell: a
    /// Close is enough for that.
    pub fn is_closed_within(&mut self, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        let socket = self.socket.get_mut();
        let mut buffer = vec![0; 64 * 1024];
        while let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
            let _ = socket.set_read_timeout(Some(left));
            match socket.read(&mut buffer) {
                Ok(0) => return true,
                Ok(_) => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
                Err(_) => return true,
            }
        }
        false
    }

    /// The next frame, a `subscribe`: its `data`.
    pub fn read_subscribe(&mut self) -> Value {
        match self.read() {
            Sent::Text(frame) if frame["event"] == "subscribe" => frame["data"].clone(),
            other => panic!("not a subscribe: {other:?}"),
        }
    }

    /// Acknowledge the `trades` subscription of `symbol` with `id`.
    pub fn ack(&mut self, symbol: &str, id: &str) {
        self.send(json!({"event": "subscribed", "data": acked(symbol, id)}));
    }
}

/// The `data` of the ack for the `trades` subscription of `symbol`.
pub fn acked(symbol: &str, id: &str) -> Value {
    json!({"id": id, "channel": "trades", "symbol": symbol})
}

pub fn error(code: i32) -> Value {
    json!({"event": "error", "code": code, "data": {"message": "test"}})
}

/// A message of `trades` to tell apart by `id`.
pub fn data(id: &str) -> Value {
    json!({"event": "data", "channel": "trades", "id": id, "data": {}})
}

pub fn subscribe(data: Value) -> Sent {
    Sent::Text(json!({"event": "subscribe", "data": data}))
}

pub fn unsubscribe(data: Value) -> Sent {
    Sent::Text(json!({"event": "unsubscribe", "data": data}))
}

/// The items in short: an event's name, with what tells it from others of
/// that name, or `m:` and a message's id or event.
pub fn names(items: &[StreamItem]) -> Vec<String> {
    items
        .iter()
        .map(|item| match item {
            StreamItem::Event(ConnectionEvent::Reconnecting { attempt, .. }) => {
                format!("Reconnecting {attempt}")
            }
            StreamItem::Event(ConnectionEvent::ReconnectFailed { attempts, .. }) => {
                format!("ReconnectFailed {attempts}")
            }
            StreamItem::Event(ConnectionEvent::Error(error)) => format!("Error {}", error.code),
            StreamItem::Event(event) => {
                let text = format!("{event:?}");
                text.split([' ', '{', '(']).next().unwrap_or_default().to_string()
            }
            StreamItem::Message(WebSocketMessage { id: Some(id), .. }) => format!("m:{id}"),
            StreamItem::Message(message) => format!("m:{}", message.event),
            other => format!("{other:?}"),
        })
        .collect()
}
