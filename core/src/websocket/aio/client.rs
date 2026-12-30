//! Async WebSocket client (tokio-tungstenite).

use crate::models::{Channel, SubscribeRequest, WebSocketRequest};
use crate::websocket::aio::closing::{
    close_lost, close_replaced, notified_when, DispatchTask, Stop, WriteSide,
};
use crate::websocket::aio::connect_wait::{ConnectWaiters, Opening};
use crate::websocket::aio::dispatch::{dispatch_messages, Ended};
use crate::websocket::inbound::After;
use crate::websocket::aio::reconnect::{queue_frame, tls_connector_for, try_reconnect};
use crate::websocket::aio::writer::{
    holding, retire_writer, start_writer_with, write_queue, WriteFailure, Writers,
};
use crate::websocket::aio::socket::{split, WriteHalf};
use crate::websocket::aio::{read_state, write_state, SharedState, WsSink, WsStream};
use crate::websocket::connect_gate::ConnectGate;
use crate::websocket::credentials::CredentialsSlot;
use crate::websocket::handoff::{
    change_subscriptions, queue_frames, report_resubscribe_failures, sent_later, stored_frames,
};
use crate::websocket::liveness::{
    latency_connection_lost, latency_frame, latency_timeout, latency_timeout_or_default,
    LatencyWaiters,
};
use crate::websocket::stream_queue::{QueueReceiver, ReconnectConflictHandle, StreamSender};
use crate::websocket::protocol::{
    frame_request, AuthHandshake, frame_subscribe, frame_subscribe_futopt, frame_subscribe_request,
    frame_unsubscribe, unsubscribe_wire_ids,
};
use crate::websocket::{
    ConnectionConfig, ConnectionEvent, ConnectionState, ConnectionStateHandle, CredentialsHandle,
    HealthCheckConfig, ConnectionStream, MessagesDroppedHandle, ReconnectionConfig, ReconnectionManager, StreamReceiver,
    SubscriptionManager,
};
use crate::MarketDataError;
use futures_util::future::BoxFuture;
use futures_util::{FutureExt, SinkExt};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, PoisonError};
use std::task::{ready, Context, Poll};
use tokio::runtime::Handle;
use tokio::sync::mpsc::error::{SendError, TrySendError};
use tokio::sync::mpsc as tokio_mpsc;
use tokio::sync::{oneshot, watch, Mutex, Notify};
use tokio::task::JoinHandle;
use tokio::time::{timeout, Duration};

/// What the write slot holds: the current connection's outbound sender.
type WriteSlot = Option<tokio_mpsc::Sender<String>>;

/// WebSocket client for real-time market data
pub struct WebSocketClient {
    config: ConnectionConfig,
    state: SharedState,
    /// Write half of the WebSocket stream (held by the writer task during
    /// normal operation; close/force_close paths may also touch it).
    ws_sink: Arc<Mutex<Option<WsSink>>>,
    /// Outbound write channel. All `subscribe`/`unsubscribe`/`send`/health-check
    /// pings push pre-serialized JSON strings here; a single writer task drains
    /// it into `ws_sink`. This eliminates lock contention on `ws_sink` between
    /// concurrent senders.
    write_tx: Arc<Mutex<Option<tokio_mpsc::Sender<String>>>>,
    reconnection: Arc<Mutex<ReconnectionManager>>,
    subscriptions: Arc<SubscriptionManager>,
    /// Health check / liveness configuration. The dispatch loop bounds each
    /// `ws_read.next()` by the liveness deadline it derives from this and
    /// queues the probe itself; no background polling task is needed.
    health_check_config: HealthCheckConfig,
    /// Pending [`measure_latency`](Self::measure_latency) calls, answered by
    /// the dispatch loop.
    latency: Arc<LatencyWaiters>,
    /// The client's ordered stream of messages and events. The client keeps
    /// a sender so the stream stays open until it is closed for good; the
    /// dispatch, writer and reconnect tasks report through clones. The
    /// receiver is taken by either `stream()` or `stream_receiver()` — see
    /// method docs.
    stream: StreamSender,
    stream_rx: Arc<std::sync::Mutex<Option<QueueReceiver>>>,
    /// Cached `StreamReceiver`, created by the first `stream_receiver()` call.
    stream_receiver: Arc<std::sync::Mutex<Option<Arc<StreamReceiver>>>>,
    /// Counter incremented every time a message is dropped because the
    /// consumer fell behind (`message_overflow`, `message_max_age`).
    /// Exposed via [`Self::messages_dropped_total`]. Mirrors to the
    /// `metrics` recorder under counter
    /// [`crate::metrics_compat::COUNTER_MESSAGES_DROPPED`] when the
    /// `metrics` feature is enabled.
    messages_dropped: crate::metrics_compat::DropCounter,
    /// Monotonic counter incremented every time a [`ConnectionEvent`] is
    /// dropped because the stream's event allowance was full. Drop-newest
    /// policy mirrors the message allowance; the connection state events are
    /// never dropped (see [`ConnectionConfig::event_buffer`]). Exposed via
    /// [`Self::events_dropped_total`]. Mirrors to the `metrics` recorder
    /// under counter [`crate::metrics_compat::COUNTER_EVENTS_DROPPED`]
    /// when the `metrics` feature is enabled.
    events_dropped: crate::metrics_compat::DropCounter,
    /// Set by [`Self::disconnect`] / [`Self::shutdown_with_timeout`] to
    /// instruct the spawned dispatch task to exit cleanly instead of
    /// looping back into the reconnect path after the next dispatch
    /// return. Cleared on construction.
    shutdown_requested: Arc<std::sync::atomic::AtomicBool>,
    /// Notified right after `shutdown_requested` is set, to wake an
    /// auto-reconnect waiting on its backoff or handshake (#110).
    shutdown_notify: Arc<Notify>,
    /// Set, for good, by the first close that stops waiting for the server:
    /// `force_close()`, or a `shutdown_with_timeout()` whose timeout elapsed.
    /// Every other close in progress stops waiting too, and with that
    /// releases the sink (#458).
    cut: watch::Sender<bool>,
    /// The dispatch task, which owns the socket's read half, holds a receiver
    /// for as long as it exists: `closed()` waits until it is gone. Unlike
    /// its `JoinHandle`, this can be waited on by several closes at once and
    /// keeps nothing of the runtime the task ran on (#458).
    dispatching: watch::Sender<()>,
    /// The dispatch task. It stays here until it is gone, so that every close
    /// can abort it.
    dispatch_handle: Arc<Mutex<Option<DispatchTask>>>,
    writer_handle: Arc<Mutex<Option<JoinHandle<()>>>>,
    /// See [`Writers`].
    writers: Arc<Writers>,
    /// Held for the duration of each `connect()`, so a concurrent one is
    /// refused rather than opening a second connection (#119).
    connect_gate: ConnectGate,
    /// Held while `subscribe()` / `unsubscribe()` change the stored
    /// subscriptions and read whether to send the frame, and while a new
    /// connection, `connect()`'s or a reconnect's, reads them and becomes
    /// `Connected`: each row is sent by exactly one of the two (#407, #409).
    /// Taken after `write_tx`, before the stream's lock and `state`.
    handoff: Arc<std::sync::Mutex<()>>,
    /// Held by `connect()` from its first shutdown check until it has either
    /// installed the connection or given it up. `disconnect()` and
    /// `force_close()` wait for it after setting `shutdown_requested`, so an
    /// aborted `connect()` never writes state or events after their
    /// `Disconnected` (#121). Never held across network I/O once shutdown is
    /// requested: `connect()` releases it before closing a given-up socket,
    /// so the wait stays within a small `shutdown_with_timeout()` budget.
    connecting: Mutex<()>,
    /// What a `connect()` / [`wait_connected`](Self::wait_connected) waiting
    /// on an automatic reconnect checks and is woken by (#230).
    waiters: Arc<ConnectWaiters>,
    /// The credential each connection attempt sends (#322).
    credentials: Arc<CredentialsSlot>,
}

/// How long a `connect()` aborted by `disconnect()` waits for the Close frame
/// of the connection it gives up to be sent (#121).
const ABORTED_CLOSE_TIMEOUT: Duration = Duration::from_millis(500);

/// The least time `shutdown_with_timeout()` gives the Close frame.
const MIN_CLOSE_TIMEOUT: Duration = Duration::from_millis(50);

/// How long a close waits for an aborted dispatch task to be gone. It takes
/// no time unless the runtime the task is on is busy, or not running at all.
const ABORT_TIMEOUT: Duration = Duration::from_secs(1);

/// Default drain timeout for [`WebSocketClient::disconnect`] when no
/// explicit value is supplied.
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

impl WebSocketClient {
    /// Create a new WebSocket client with default reconnection config
    ///
    /// # Example
    ///
    /// ```rust
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::aio::WebSocketClient;
    /// use fugle_marketdata::websocket::ConnectionConfig;
    /// use fugle_marketdata::AuthRequest;
    ///
    /// let config = ConnectionConfig::fugle_stock(
    ///     AuthRequest::with_api_key("my-api-key")
    /// );
    /// let client = WebSocketClient::new(config);
    /// ```
    pub fn new(config: ConnectionConfig) -> Self {
        Self::with_reconnection_config(config, ReconnectionConfig::default())
    }

    /// Create a new WebSocket client with custom reconnection config
    pub fn with_reconnection_config(
        config: ConnectionConfig,
        reconnection_config: ReconnectionConfig,
    ) -> Self {
        Self::with_full_config(
            config,
            reconnection_config,
            HealthCheckConfig::default(),
        )
    }

    /// Create a new WebSocket client with custom health check config
    pub fn with_health_check_config(
        config: ConnectionConfig,
        health_check_config: HealthCheckConfig,
    ) -> Self {
        Self::with_full_config(
            config,
            ReconnectionConfig::default(),
            health_check_config,
        )
    }

    /// Create a new WebSocket client with full custom config
    pub fn with_full_config(
        config: ConnectionConfig,
        reconnection_config: ReconnectionConfig,
        health_check_config: HealthCheckConfig,
    ) -> Self {
        // `metrics` feature integration: register counter descriptions and
        // build per-client counters labelled with endpoint + client_id.
        // No-op without `feature = "metrics"`.
        let (messages_dropped, events_dropped) =
            crate::metrics_compat::build_drop_counters(&config);
        let (stream, stream_rx) = crate::websocket::stream_queue::stream(
            &config,
            messages_dropped.clone(),
            events_dropped.clone(),
        );

        Self {
            credentials: Arc::new(CredentialsSlot::new(config.auth.clone())),
            config,
            state: Arc::new(std::sync::RwLock::new(ConnectionState::Disconnected)),
            ws_sink: Arc::new(Mutex::new(None)),
            write_tx: Arc::new(Mutex::new(None)),
            reconnection: Arc::new(Mutex::new(ReconnectionManager::new(reconnection_config))),
            subscriptions: Arc::new(SubscriptionManager::new()),
            health_check_config,
            latency: Arc::default(),
            stream,
            stream_rx: Arc::new(std::sync::Mutex::new(Some(stream_rx))),
            stream_receiver: Arc::new(std::sync::Mutex::new(None)),
            messages_dropped,
            events_dropped,
            shutdown_requested: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            shutdown_notify: Arc::new(Notify::new()),
            cut: watch::Sender::new(false),
            dispatching: watch::Sender::new(()),
            dispatch_handle: Arc::new(Mutex::new(None)),
            writer_handle: Arc::new(Mutex::new(None)),
            writers: Arc::default(),
            connect_gate: ConnectGate::default(),
            handoff: Arc::default(),
            connecting: Mutex::new(()),
            waiters: Arc::default(),
        }
    }

    /// Number of inbound messages dropped because the consumer fell behind,
    /// counted from the start of the current connection.
    ///
    /// Frames are dropped rather than blocking the network read loop: when
    /// `message_buffer` is full, new arrivals are discarded under
    /// `MessageOverflow::DropNewest` (the default) and the oldest unread
    /// ones under `MessageOverflow::DropOldest`; with `message_max_age` set,
    /// unread messages older than that are discarded too. A non-zero value here usually
    /// indicates the downstream consumer (your `stream()` /
    /// `stream_receiver()` reader) is too slow or stalled.
    ///
    /// Thread-safe. Restarts from zero when `connect()` or a reconnect
    /// attempt opens a new connection; after `disconnect()` it still reads the last
    /// connection's count. With the `metrics` feature the exported counter
    /// is not reset and keeps counting across connections.
    pub fn messages_dropped_total(&self) -> u64 {
        self.messages_dropped.load()
    }

    /// A handle reading [`messages_dropped_total`](Self::messages_dropped_total)
    /// that stays readable after this client is dropped.
    pub fn messages_dropped_handle(&self) -> MessagesDroppedHandle {
        MessagesDroppedHandle::new(self.messages_dropped.clone())
    }

    /// Total number of lifecycle [`ConnectionEvent`]s dropped because the
    /// stream already held `event_buffer` unread events, since this client
    /// was constructed.
    ///
    /// Mirrors [`Self::messages_dropped_total`] for events. The event
    /// allowance (default 1024) is separate from the message allowance and
    /// uses the same drop-newest policy: when full, new events are
    /// discarded rather than blocking the producer. `Authenticated`,
    /// `Unauthenticated`, `Disconnected` and `ReconnectFailed` are the
    /// exception: they are always queued.
    ///
    /// A non-zero value indicates the consumer of `stream()` /
    /// `stream_receiver()` is too slow or stuck. Event volume is typically
    /// much lower than message volume (one event per heartbeat plus
    /// reconnect/error bursts), so a saturated event channel is almost
    /// always a sign of a stalled consumer.
    ///
    /// Counter is monotonic and thread-safe (`AtomicU64`). Reset only by
    /// constructing a new client.
    #[must_use]
    pub fn events_dropped_total(&self) -> u64 {
        self.events_dropped.load()
    }

    /// The record behind the reconnect-conflict warning (code
    /// [`RECONNECT_CONFLICT`](crate::error_code::RECONNECT_CONFLICT)): a
    /// `disconnect()` / `force_close()` soon after an automatic reconnect,
    /// followed by a `connect()` (#226, #242). A closed client cannot
    /// connect again, so code that builds a new client for each connection
    /// hands this to the next one with
    /// [`use_reconnect_conflict_handle`](Self::use_reconnect_conflict_handle).
    #[doc(hidden)]
    pub fn reconnect_conflict_handle(&self) -> ReconnectConflictHandle {
        self.stream.reconnect_conflict_handle()
    }

    /// Use `handle`, taken from an earlier client, as this client's
    /// reconnect-conflict record. Call it before [`connect`](Self::connect):
    /// that `connect()` then warns about the earlier client's close, and the
    /// warning is given once across all clients sharing the handle.
    #[doc(hidden)]
    pub fn use_reconnect_conflict_handle(&self, handle: &ReconnectConflictHandle) {
        self.stream.use_reconnect_conflict_handle(handle.clone());
    }

    /// Replace the credential later connection attempts send — the next
    /// `connect()`, an automatic reconnect, a `reconnect()` — with `auth`,
    /// which may be of another kind (#322). The current connection is not
    /// authenticated again: the server does not take a second auth frame on
    /// one connection.
    ///
    /// Call it before a token expires. Rejected credentials still end
    /// automatic reconnection, which leaves the client closed: build a new
    /// client, hand it [`credentials_handle`](Self::credentials_handle) with
    /// `use_credentials_handle()`, set the new credential and connect. A
    /// first `connect()` that was rejected leaves the client open; set the
    /// new credential and call `connect()` again.
    ///
    /// # Errors
    ///
    /// Returns [`MarketDataError::ConfigError`] for a blank credential; the
    /// current one is then kept.
    pub fn set_credentials(&self, auth: crate::Auth) -> Result<(), MarketDataError> {
        self.credentials.handle().set(auth)
    }

    /// The handle holding this client's credential. Code that builds a new
    /// client for each connection hands it to the next one with
    /// [`use_credentials_handle`](Self::use_credentials_handle).
    pub fn credentials_handle(&self) -> CredentialsHandle {
        self.credentials.handle()
    }

    /// Use `handle` as this client's credential from now on, in place of
    /// the one built from `ConnectionConfig::auth` — the client-requested
    /// heartbeat interval included, which is the handle's from then on. Call
    /// it before [`connect`](Self::connect).
    pub fn use_credentials_handle(&self, handle: &CredentialsHandle) {
        self.credentials.use_handle(handle);
    }

    /// Get current connection state (snapshot)
    ///
    /// Never blocks on the runtime: callable from any thread, including a
    /// tokio worker, and returns the real state outside a runtime too.
    ///
    /// # Example
    ///
    /// ```rust
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::aio::WebSocketClient;
    /// use fugle_marketdata::websocket::{ConnectionConfig, ConnectionState};
    /// use fugle_marketdata::AuthRequest;
    ///
    /// let config = ConnectionConfig::fugle_stock(
    ///     AuthRequest::with_api_key("my-api-key")
    /// );
    /// let client = WebSocketClient::new(config);
    /// assert_eq!(client.state(), ConnectionState::Disconnected);
    /// ```
    pub fn state(&self) -> ConnectionState {
        read_state(&self.state).clone()
    }

    /// A handle reading [`state`](Self::state) that stays readable after
    /// this client is dropped.
    pub fn state_handle(&self) -> ConnectionStateHandle {
        ConnectionStateHandle::new(Arc::clone(&self.state))
    }

    /// Get current connection state. Same as [`state`](Self::state).
    #[doc(hidden)]
    pub async fn state_async(&self) -> ConnectionState {
        let state = read_state(&self.state);
        state.clone()
    }

    /// Check if client has been closed
    ///
    /// Returns true if disconnect() has been called and state is Closed.
    /// Once closed, the client cannot be reused - create a new instance.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::aio::WebSocketClient;
    /// use fugle_marketdata::websocket::{ConnectionConfig, ConnectionState};
    /// use fugle_marketdata::AuthRequest;
    ///
    /// # async fn example() {
    /// let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("key"));
    /// let client = WebSocketClient::new(config);
    ///
    /// // Initially not closed
    /// assert!(!client.is_closed().await);
    /// # }
    /// ```
    pub async fn is_closed(&self) -> bool {
        let state = read_state(&self.state);
        matches!(*state, ConnectionState::Closed { .. })
    }

    /// Sync version of [`is_closed`](Self::is_closed) for FFI.
    ///
    /// Callable from any thread, on or off a tokio runtime.
    #[doc(hidden)]
    pub fn is_closed_sync(&self) -> bool {
        matches!(*read_state(&self.state), ConnectionState::Closed { .. })
    }

    /// Blocking receiver of this client's stream, for FFI consumers and
    /// threads outside any runtime.
    ///
    /// Every inbound message and every [`ConnectionEvent`] arrives as a
    /// [`StreamItem`](crate::websocket::StreamItem), in the order the client
    /// produced them; see [`connection_event`](crate::websocket::connection_event)
    /// for the guarantees. The stream exists from construction, so items
    /// queued before this call (such as `Connecting`) are not lost.
    /// Subsequent calls return the same `Arc<StreamReceiver>`.
    ///
    /// Needs no tokio runtime: it may be called from any thread, before or
    /// after [`connect`]. The receiver reports a closed stream once the
    /// client is closed for good or dropped, and every queued item has been
    /// read.
    ///
    /// Event types:
    /// - `Connecting` - Connection attempt started
    /// - `Connected` - WebSocket connection established, not yet authenticated
    /// - `Authenticated { data }` - Authentication successful
    /// - `Unauthenticated { message, data }` - Credentials rejected
    /// - `Disconnected { code, reason, intent, will_reconnect }` - Connection closed
    /// - `Reconnecting { attempt }` - Reconnection attempt started
    /// - `ReconnectFailed { attempts }` - Reconnection failed after max attempts
    /// - `HeartbeatTimeout { elapsed }` - Liveness window elapsed (precedes `Disconnected`)
    /// - `MessagesDropped { dropped, total }` - Inbound messages dropped (queue full)
    /// - `Error { message, code }` - Error occurred
    ///
    /// **Mutually exclusive with [`stream`]**: only one of the two methods
    /// may take the stream. Calling `stream_receiver()` after `stream()` (or
    /// vice versa) panics with a descriptive message.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::aio::WebSocketClient;
    /// use fugle_marketdata::websocket::{ConnectionConfig, ConnectionEvent, StreamItem};
    /// use fugle_marketdata::AuthRequest;
    ///
    /// let client = WebSocketClient::new(
    ///     ConnectionConfig::fugle_stock(AuthRequest::with_api_key("key"))
    /// );
    ///
    /// let items = client.stream_receiver();
    /// std::thread::spawn(move || {
    ///     while let Ok(item) = items.receive() {
    ///         match item {
    ///             StreamItem::Message(msg) => println!("{}", msg.event),
    ///             StreamItem::Event(ConnectionEvent::Disconnected { code, reason, .. }) => {
    ///                 println!("Disconnected: {:?} - {}", code, reason);
    ///                 break;
    ///             }
    ///             _ => {}
    ///         }
    ///     }
    /// });
    /// ```
    ///
    /// [`stream`]: Self::stream
    /// [`connect`]: Self::connect
    pub fn stream_receiver(&self) -> Arc<StreamReceiver> {
        let mut slot = self.stream_receiver.lock().expect("stream_receiver poisoned");
        if let Some(rx) = slot.as_ref() {
            return Arc::clone(rx);
        }
        let rx = self
            .stream_rx
            .lock()
            .expect("stream_rx poisoned")
            .take()
            .expect("stream() already took this client's stream");
        let receiver = Arc::new(StreamReceiver::new(rx));
        *slot = Some(Arc::clone(&receiver));
        receiver
    }

    /// Async stream of this client's messages and events, in order.
    ///
    /// Returns a [`ConnectionStream`]: `.recv().await`, `try_recv()`, or use
    /// it as a `futures::Stream`. See [`stream_receiver`] for what it
    /// carries. It ends once the client is closed for good or dropped, and
    /// every queued item has been read.
    ///
    /// **Mutually exclusive with [`stream_receiver`]**: takes ownership of
    /// the stream; can only be called once per client and panics if
    /// [`stream_receiver`] has already been called (or this method called
    /// twice).
    ///
    /// [`stream_receiver`]: Self::stream_receiver
    pub fn stream(&self) -> ConnectionStream {
        let rx = self
            .stream_rx
            .lock()
            .expect("stream_rx poisoned")
            .take()
            .expect(
                "stream already taken — `stream()` or `stream_receiver()` may only be called once \
                 between them",
            );
        ConnectionStream::new(rx)
    }

    /// Connect to WebSocket server and authenticate
    ///
    /// What it does depends on the client's state (#230):
    ///
    /// | State | `connect()` |
    /// |---|---|
    /// | Never connected, or disconnected with no reconnect under way | Opens a connection |
    /// | Connected | Refused: `AlreadyConnected` (2011) |
    /// | Another `connect()`, or a `reconnect()`, in progress | Refused: `AlreadyConnected` (2011) |
    /// | Automatic reconnect in progress (`Reconnecting`, the `Disconnected` between attempts, or an attempt's `Connecting` / `Authenticating`) | Waits for it, as [`wait_connected`](Self::wait_connected) |
    /// | `Closed` | Refused: `ClientClosed` (2010) |
    ///
    /// A `connect()` waiting on a reconnect returns `Ok(())` once the
    /// reconnect has installed its connection and queued the replay of the
    /// stored subscriptions, so a subscribe sent afterwards follows them. It
    /// fails with `ConnectionAborted` (2010) if `disconnect()` or
    /// `force_close()` is called, `ReconnectFailed` (3005) if every attempt
    /// fails, and `AuthError` (2002) if an attempt's credentials are
    /// rejected. The sync client still refuses it with `AlreadyConnected`.
    ///
    /// Use [`reconnect`](Self::reconnect) to replace a live connection.
    ///
    /// Subscriptions made before the connection was up are sent on it, after
    /// its `Authenticated`: those the server acknowledged on the last
    /// connection batched by channel and modifier, the others one frame per
    /// `subscribe` call. One that cannot be sent is reported as an `Error`
    /// event, and `connect()` still returns `Ok`.
    ///
    /// # Errors
    ///
    /// Returns error if:
    /// - Client has been closed (ClientClosed)
    /// - `disconnect()` or `force_close()` was called before the connection
    ///   was established (ConnectionAborted, code 2010); a socket already
    ///   opened is closed and the client stays `Closed`
    /// - Already connected, or another `connect()` or a `reconnect()` is in
    ///   progress (code 2011)
    /// - It waited on an automatic reconnect that gave up (ReconnectFailed,
    ///   code 3005, or AuthError when the credentials were rejected)
    /// - The credential is missing, blank or ambiguous (ConfigError)
    /// - Connection fails
    /// - Authentication fails or times out
    /// - WebSocket handshake fails
    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(target = "fugle_marketdata::ws", name = "ws.connect", skip(self))
    )]
    pub async fn connect(&self) -> Result<(), MarketDataError> {
        // A subscription that could not be sent has been reported as an
        // `Error` event; the connection itself is up.
        self.open(None).await.map(drop)
    }

    /// [`connect`](Self::connect), with the result of sending the stored
    /// subscriptions on the new connection as its `Ok` value: the first
    /// failure, for [`reconnect`](Self::reconnect) to return. A call that
    /// waited on someone else's connection sent nothing.
    ///
    /// `opening` is the connect gate if the caller holds it, with no previous
    /// connection left.
    async fn open(
        &self,
        opening: Option<Opening<'_>>,
    ) -> Result<Result<(), MarketDataError>, MarketDataError> {
        // Check if client is closed - cannot reconnect a closed client
        if self.is_closed().await {
            return Err(MarketDataError::ClientClosed);
        }
        // Bindings reject bad credentials at construction; this catches a
        // config built directly in Rust or through the UniFFI constructors.
        // Read once: the handshake below sends what was checked here.
        let auth = self.credentials.current();
        auth.validate()?;
        // Held until this connection's dispatch task is running (#119).
        let _opening = match opening {
            Some(opening) => opening,
            None => {
                // Before the gate: a call that waits on a reconnect never
                // holds it, so calls made at the same moment all wait instead
                // of one refusing the others (#268).
                if let Some(join) = self.join_dispatch_task().await {
                    join?;
                    return self.wait_connected().await.map(Ok);
                }
                #[cfg(test)]
                self.waiters.before_claim.reached().await;
                let opening = self.claim_opening()?;
                // Again under the claim: a `connect()` that finished since the
                // first look has its dispatch task running.
                if let Some(join) = self.join_dispatch_task().await {
                    // Released before the wait, which a `reconnect()` may end
                    // by connecting.
                    drop(opening);
                    #[cfg(test)]
                    self.waiters.claim_released.reached().await;
                    join?;
                    return self.wait_connected().await.map(Ok);
                }
                // Of a `reconnect()` or `connect()` that was dropped halfway.
                if self.has_previous_connection().await {
                    self.end_previous_connection().await?;
                }
                opening
            }
        };
        // The connection of that one, or a reconnect waited on, may have
        // closed the client for good since the check above: its stream has
        // ended, and would deliver nothing of a new connection (#441).
        if self.is_closed().await {
            return Err(MarketDataError::ClientClosed);
        }
        // No dispatch task, so no reconnect under way or left to report.
        self.waiters.fresh_connect();
        // A new connection of the caller's own: warn if it follows a close
        // made soon after an automatic reconnect (#226, #242).
        self.stream.caller_connecting();
        // Before the state leaves its current value, so a bad TLS setting
        // does not leave the client `Connecting`.
        let tls_connector = tls_connector_for(&self.config)?;

        // A `disconnect()` from here on waits for this call to finish, and
        // wakes it: the connection is given up at the next step instead of
        // installed (#121).
        let connecting = self.connecting.lock().await;
        // Registered before the flag is first read: shutdown sets the flag
        // before notifying, so it is either seen or wakes this.
        let shutdown = self.shutdown_notify.notified();
        tokio::pin!(shutdown);
        shutdown.as_mut().enable();
        if self.stopping() {
            return Err(MarketDataError::ConnectionAborted);
        }

        // Update state to Connecting
        {
            let mut state = write_state(&self.state);
            *state = ConnectionState::Connecting;
        }
        self.stream.emit(ConnectionEvent::Connecting {
        });

        // Connect to WebSocket (with optional TLS customization).
        let connect_result = tokio::select! {
            result = timeout(
                self.config.connect_timeout,
                crate::websocket::aio::reconnect::open_ws(&self.config, tls_connector),
            ) => result,
            () = shutdown.as_mut() => return Err(MarketDataError::ConnectionAborted),
        };
        if self.stopping() {
            // Released first: closing is this call's own business, not
            // something `disconnect()` has to wait for.
            drop(connecting);
            if let Ok(Ok((mut ws_stream, _))) = connect_result {
                let _ = timeout(ABORTED_CLOSE_TIMEOUT, ws_stream.close(None)).await;
            }
            return Err(MarketDataError::ConnectionAborted);
        }

        let (ws_stream, _response) = match connect_result {
            Ok(Ok((stream, response))) => (stream, response),
            Ok(Err(err)) => {
                {
                    let mut state = write_state(&self.state);
                    *state = ConnectionState::Disconnected;
                }
                self.stream.emit(ConnectionEvent::error(&err));
                return Err(err);
            }
            Err(_) => {
                let err = MarketDataError::TimeoutError {
                    operation: "WebSocket connect".to_string(),
                };
                {
                    let mut state = write_state(&self.state);
                    *state = ConnectionState::Disconnected;
                }
                self.stream.emit(ConnectionEvent::error(&err));
                return Err(err);
            }
        };

        // Split the stream into read/write halves
        let (mut write_half, mut ws_read) = split(ws_stream);

        crate::tracing_compat::info!(target: "fugle_marketdata::ws", "ws connected");
        self.stream.emit(ConnectionEvent::Connected {
        });

        // Update state to Authenticating
        {
            let mut state = write_state(&self.state);
            *state = ConnectionState::Authenticating;
        }

        // Send the auth frame and wait for the verdict. The frames read on the
        // way are queued after the verdict's event (shared helper with
        // try_connect; see aio/reconnect.rs).
        let handshake = tokio::select! {
            handshake = crate::websocket::aio::reconnect::authenticate(
                &mut write_half.sink,
                &mut ws_read,
                auth,
                &self.config,
                &self.stream,
            ) => Some(handshake),
            () = shutdown.as_mut() => None,
        };
        // Whatever the verdict, a connection `disconnect()` asked to stop is
        // closed rather than installed; the state stays as `disconnect()`
        // leaves it, and its `Disconnected` is the only close reported.
        let Some(handshake) = handshake.filter(|_| !self.stopping()) else {
            drop(connecting);
            let _ = timeout(ABORTED_CLOSE_TIMEOUT, write_half.sink.close()).await;
            return Err(MarketDataError::ConnectionAborted);
        };

        match handshake {
            AuthHandshake::Authenticated { data, frames } => {
                // Install the write half and spawn its writer. All
                // subsequent outbound messages flow through its channel. A
                // `disconnect()` from here on waits for `connecting`, then
                // closes this connection as usual.
                // The stored subscriptions go on the channel before the
                // writer starts and before its sender is shared (#407), so
                // nothing here waits, and they are written only once
                // `Authenticated` has been queued, as on a reconnect (#174).
                let (write_failed, failures) = self
                    .start_writer_task(write_half, || {
                        let queued = {
                            let _handoff =
                                self.handoff.lock().unwrap_or_else(PoisonError::into_inner);
                            let ((write_tx, write_rx), failures) = queue_frames(
                                stored_frames(&self.subscriptions),
                                write_queue,
                                |(write_tx, _), json| queue_frame(write_tx, json),
                            );
                            *write_state(&self.state) = ConnectionState::Connected;
                            (write_tx, write_rx, failures)
                        };
                        crate::tracing_compat::info!(target: "fugle_marketdata::ws", "ws authenticated");
                        // Before the dispatch task reads anything; a new
                        // connection may report its own close.
                        self.stream.authenticated(data, frames);
                        queued
                    })
                    .await;
                let replayed = report_resubscribe_failures(&self.stream, failures);
                #[cfg(test)]
                self.waiters.installed.reached().await;

                // Spawn dispatch task to handle incoming messages (uses read half).
                // Liveness detection is wrapped inside dispatch_messages itself
                // (read-site `tokio::time::timeout`); no separate task needed.
                self.spawn_dispatch_task(ws_read, write_failed).await;

                Ok(replayed)
            }
            AuthHandshake::Rejected { message, data, frames } => {
                {
                    let mut state = write_state(&self.state);
                    *state = ConnectionState::Disconnected;
                }
                // Server-rejected credentials are reported only as
                // Unauthenticated, never as a generic Error.
                self.stream.unauthenticated(message.clone(), data, frames);
                Err(MarketDataError::AuthError { msg: message, http: None })
            }
            AuthHandshake::Failed(err) => {
                {
                    let mut state = write_state(&self.state);
                    *state = ConnectionState::Disconnected;
                }
                self.stream.emit(ConnectionEvent::error(&err));
                Err(err)
            }
        }
    }

    /// Claim the connect gate, or `AlreadyConnected` while another
    /// `connect()` or `reconnect()` holds it.
    fn claim_opening(&self) -> Result<Opening<'_>, MarketDataError> {
        let claim = self.connect_gate.try_claim().ok_or(MarketDataError::AlreadyConnected)?;
        Ok(Opening::new(claim, &self.waiters))
    }

    /// End the previous connection, or the automatic reconnect in progress,
    /// before another is opened (#573): once this returns `Ok`, its socket is
    /// closed, its tasks are gone and the client is `Disconnected`. Nothing is
    /// reported. The caller holds the connect gate, so this runs one at a
    /// time. Does nothing if there is none.
    ///
    /// # Errors
    ///
    /// `ConnectionAborted` once `disconnect()` or `force_close()` is called,
    /// at once: the connection is then the close's to end. `ClientClosed` if
    /// the server closed it for good meanwhile.
    async fn end_previous_connection(&self) -> Result<(), MarketDataError> {
        // The task cannot change: only the holder of the gate starts one.
        let task = self.dispatch_handle.lock().await.as_ref().map(|task| Arc::clone(&task.stop));
        {
            // `subscribe()` must not find the client `Connected` without a
            // sender: it leaves the frame to the next connection from here on.
            let mut slot = self.write_tx.lock().await;
            // Nothing awaits from here to the notification, so a caller
            // dropped in here has done all of it or none.
            // Before the slot is cleared: a reconnect installing its
            // connection checks this with `write_tx` held.
            match task {
                Some(task) => task.replace(),
                // No task to do it: a write failing from here on is not
                // reported (#105).
                None => retire_writer(&self.writers),
            }
            let _handoff = self.handoff.lock().unwrap_or_else(PoisonError::into_inner);
            // Compared and set under one lock, so a `Closed` recorded
            // meanwhile is not overwritten.
            let mut state = write_state(&self.state);
            if matches!(*state, ConnectionState::Connected) {
                *state = ConnectionState::Disconnected;
            }
            *slot = None;
        }
        // Not left to the dispatch task, which may itself wait for room in
        // the queue. After the state changed, so that a `subscribe()` this
        // releases knows that another connection follows.
        self.writers.finish();
        // Nobody else waits on this: no `connect()` is opening a connection.
        self.shutdown_notify.notify_waiters();

        let ended = async {
            // The task has the same limit. Its handle stays in place, for a
            // close to abort it if this call is dropped.
            let limit = DEFAULT_SHUTDOWN_TIMEOUT + ABORT_TIMEOUT;
            if timeout(limit, self.dispatching.closed()).await.is_err() {
                if let Some(task) = self.dispatch_handle.lock().await.as_ref() {
                    task.handle.abort();
                }
                self.dispatching.closed().await;
            }
            *self.dispatch_handle.lock().await = None;
            // Left by a task stopped while it closed a lost connection, or by
            // a `connect()` dropped before it had started its task.
            self.write_side().close().await;
        };
        tokio::select! {
            biased;
            () = notified_when(&self.shutdown_notify, || self.stopping()) => {
                return Err(MarketDataError::ConnectionAborted);
            }
            () = ended => {}
        }
        #[cfg(test)]
        self.waiters.previous_ended.reached().await;
        // One step with the check for a close reported meanwhile.
        if !self.stream.connect_step(&self.state, ConnectionState::Disconnected, None) {
            return Err(if self.stopping() {
                MarketDataError::ConnectionAborted
            } else {
                MarketDataError::ClientClosed
            });
        }
        Ok(())
    }

    /// Whether anything of a previous connection is left to end: its task, or
    /// its socket if a `connect()` was dropped before it had started one.
    async fn has_previous_connection(&self) -> bool {
        self.dispatch_handle.lock().await.is_some() || self.ws_sink.lock().await.is_some()
    }

    fn write_side(&self) -> WriteSide<'_> {
        WriteSide {
            ws_sink: &self.ws_sink,
            write_tx: &self.write_tx,
            writer_handle: &self.writer_handle,
            writers: &self.writers,
        }
    }

    /// What a `connect()` does about a running dispatch task: `None` when
    /// there is none and a connection may be opened, `Some(Ok(()))` to wait
    /// on its reconnect, `Some(Err(_))` when it is connected.
    ///
    /// A second dispatch task would orphan the first, whose later close
    /// would then be reported through the shared latch as the new
    /// connection's `Disconnected` (#41). Unless connected, it is
    /// reconnecting: wait for the outcome instead (#230).
    async fn join_dispatch_task(&self) -> Option<Result<(), MarketDataError>> {
        if !self.dispatch_task_running().await {
            return None;
        }
        if self.is_connected().await && !self.waiters.reconnecting() {
            // A close waiting for the server leaves the state `Connected`.
            return Some(Err(if self.stopping() {
                MarketDataError::ConnectionAborted
            } else {
                MarketDataError::AlreadyConnected
            }));
        }
        Some(Ok(()))
    }

    /// Wait until the client is connected.
    ///
    /// Returns `Ok(())` at once when connected, and otherwise waits for the
    /// `connect()` or automatic reconnect in progress (#230). `Ok(())` means
    /// the connection is installed and the stored subscriptions are queued on
    /// it, though not necessarily sent yet, so a subscribe made afterwards
    /// follows them.
    ///
    /// Any number of callers may wait at once, and dropping the future
    /// cancels only that caller's wait.
    ///
    /// # Errors
    ///
    /// - `ConnectionAborted` (2010) once `disconnect()` or `force_close()`
    ///   has been called.
    /// - `ReconnectFailed` (3005) when the automatic reconnect gave up after
    ///   its last attempt, `AuthError` (2002) when an attempt's credentials
    ///   were rejected, and `ClientClosed` (2010) when the client closed
    ///   otherwise.
    /// - `ConnectionError` (2001) when nothing is under way to connect the
    ///   client: never connected, the `connect()` waited on failed or was
    ///   cancelled, or the reconnect's task is gone.
    pub async fn wait_connected(&self) -> Result<(), MarketDataError> {
        loop {
            // Registered before the state is read: every change a waiter
            // looks for is made before the wake-up.
            let notified = self.waiters.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.stopping() {
                return Err(MarketDataError::ConnectionAborted);
            }
            match self.state() {
                ConnectionState::Connected if !self.waiters.reconnecting() => return Ok(()),
                ConnectionState::Closed { .. } => {
                    return Err(self
                        .waiters
                        .end()
                        .map_or(MarketDataError::ClientClosed, |end| end.into_error()));
                }
                // Neither a `connect()` nor a reconnect will change the state
                // again: nothing to wait for.
                _ if !self.connect_gate.is_busy() && !self.dispatch_task_running().await => {
                    return Err(MarketDataError::ConnectionError {
                        msg: "Not connected; call connect() first".to_string(),
                    });
                }
                _ => {}
            }
            notified.await;
        }
    }

    /// Disconnect from the WebSocket server with a graceful drain.
    ///
    /// Equivalent to
    /// [`shutdown_with_timeout`](Self::shutdown_with_timeout) called with
    /// [`DEFAULT_SHUTDOWN_TIMEOUT`] (5 seconds).
    ///
    /// Within the drain window the client signals the dispatch loop to
    /// exit (so auto-reconnect does not re-establish the connection),
    /// waits for everything queued to be written, then sends a Close frame to
    /// the peer, and awaits the peer's Close
    /// acknowledgement (manifested as the dispatch task exiting). On
    /// timeout the dispatch and writer tasks are forcibly aborted and
    /// the connection is force-closed: frames not yet written are lost, and
    /// the Close frame may not have been sent. That is what happens when the
    /// server has stopped reading (#458), or is too slow for what is queued.
    /// A `subscribe()`, `unsubscribe()` or `send()` waiting for room in the
    /// outbound queue is sent too if the server makes room before the timeout;
    /// otherwise it returns [`MarketDataError::ConnectionError`] (code 2001).
    ///
    /// A `connect()` in progress is stopped: it closes the socket it opened,
    /// if any, and returns [`MarketDataError::ConnectionAborted`] (code
    /// 2010), and the client ends `Closed` as usual (#121).
    ///
    /// The emitted [`ConnectionEvent::Disconnected`] carries
    /// [`DisconnectIntent::Client`](crate::websocket::DisconnectIntent::Client)
    /// regardless of whether the drain completed in time. It is emitted at
    /// most once per connection: if the connection was already reported lost
    /// (a server Close or transport error, including one racing this call) or
    /// this client was already disconnected, no further `Disconnected` is
    /// emitted, and a `Closed` state recorded with that report is kept.
    ///
    /// The stream ends after it, once what was queued has been read, and the
    /// client cannot connect again. If the returned future is dropped before
    /// it completes, neither has happened yet: call this again, or drop the
    /// client. Do drop it, or poll it to its end: a future that was polled
    /// and then set aside may hold up every later close, `force_close()`
    /// included. The same goes for a `subscribe()`, `unsubscribe()` or
    /// `send()` that has yet to complete: set aside, it makes this wait out its
    /// timeout, and may hold up the delivery of messages too. Dropped while it waits for the server, this
    /// closes the socket, and what is still queued is not sent.
    ///
    /// # Errors
    ///
    /// None at present: a Close frame that could not be sent is only logged,
    /// and the client is closed either way.
    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(target = "fugle_marketdata::ws", name = "ws.disconnect", skip(self))
    )]
    pub async fn disconnect(&self) -> Result<(), MarketDataError> {
        self.shutdown_with_timeout(DEFAULT_SHUTDOWN_TIMEOUT).await
    }

    /// Disconnect with a caller-supplied drain timeout.
    ///
    /// See [`disconnect`](Self::disconnect) for sequencing details. Pass
    /// a small value (e.g. `Duration::from_millis(100)`) when the caller
    /// must return quickly (SIGTERM grace window expiring) and a longer
    /// value when clean Close-ack handshake matters more than latency.
    ///
    /// `timeout_dur` runs from the start of the call and covers all of it,
    /// a write the server is not reading included (#458).
    ///
    /// This takes the runtime the client connected on to be running its
    /// tasks: it is what drops an aborted task, and with it the socket. If
    /// that runtime is blocked or not being driven, this call may return up
    /// to a second after the timeout with the socket still open, to be closed
    /// once the runtime runs again; if a write is stuck as well, it returns
    /// only then.
    ///
    /// A zero timeout still sends the Close frame on a best-effort basis
    /// before forcibly aborting the background tasks, so this call is
    /// always safe to use as the only cleanup step. Sending it may take up
    /// to 50 ms, however short the timeout. With a timeout of 50 ms or less,
    /// it does not wait for queued frames, which may then be lost.
    ///
    /// Of several of these calls made at once, the timeout that elapses
    /// first closes the connection for all of them, and they all return
    /// then; a [`force_close`](Self::force_close) does so at once. This
    /// takes all of their futures being polled; one no longer wanted has to
    /// be dropped.
    ///
    /// # Errors
    /// As for [`disconnect`](Self::disconnect).
    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(target = "fugle_marketdata::ws", name = "ws.shutdown_with_timeout", skip(self))
    )]
    pub async fn shutdown_with_timeout(
        &self,
        timeout_dur: Duration,
    ) -> Result<(), MarketDataError> {
        let started = tokio::time::Instant::now();
        let remaining = || timeout_dur.saturating_sub(started.elapsed());

        // 1. Signal the dispatch loop to exit instead of reconnecting
        //    after the next dispatch return, and stop a reconnect (#110) or
        //    `connect()` (#121) in progress.
        self.request_shutdown().await;

        // 2. Drop the writer-task sender so the writer drains its queue
        //    and exits naturally on the next `rx.recv()` returning `None`.
        {
            let mut tx_guard = self.write_tx.lock().await;
            *tx_guard = None;
        }

        // 3. Wait for the writer to have written it all: the Close frame
        //    would otherwise go out as soon as the frame being written is
        //    done, ahead of the queue (#478). Then send the Close frame.
        //    `sink.close()` flushes it and closes the underlying transport's
        //    send half. None of this can happen while the server is not
        //    reading, so it may use up the timeout.
        let graceful = async {
            let _stop = StopTasksOnDrop(self);
            let drain = remaining().saturating_sub(MIN_CLOSE_TIMEOUT);
            let _ = timeout(drain, self.writers.running.closed()).await;
            self.send_close_frame(remaining().max(MIN_CLOSE_TIMEOUT)).await;

            // 4. Wait for the dispatch task to exit naturally. Server's Close
            //    ack arrives via the dispatch loop, which then sees the
            //    shutdown flag and breaks out of the reconnect loop. The
            //    writer has nothing left to do after the Close frame.
            let _ = timeout(remaining(), self.dispatching.closed()).await;
        };
        tokio::select! {
            biased;
            // Another close has stopped waiting for the server.
            () = self.cut_off() => {}
            () = graceful => {}
            // The connection is lost already. Its writer may still be stuck
            // in a write, and hold the sink.
            () = self.dispatching.closed() => {}
        }

        // 5. Stop what is left of the background tasks: all of them if the
        //    timeout elapsed, here or in another close. A writer stuck in a
        //    write releases the sink, and both halves of the socket are gone
        //    after step 6. Messages already queued stay readable.
        self.cut.send_replace(true);
        self.stop_background_tasks().await;
        let _ = timeout(ABORT_TIMEOUT, self.dispatching.closed()).await;

        // 6. Clear the sink slot regardless of close-frame outcome. Another
        //    close sending its Close frame lets go of it on the signal above.
        {
            let mut sink_guard = self.ws_sink.lock().await;
            *sink_guard = None;
        }

        // 7. Mark the client closed (even if the close failed) and emit the
        //    Client-intent Disconnected, unless the dispatch task already
        //    reported this connection's close (#41); a `Closed` state that
        //    report recorded is kept (#93).
        self.stream
            .client_closed(&self.state, 1000, "Normal closure".to_string());

        Ok(())
    }

    /// Wait until some close has stopped waiting for the server.
    async fn cut_off(&self) {
        // The sender is this client's own, so this cannot fail.
        let _ = self.cut.subscribe().wait_for(|cut| *cut).await;
    }

    /// Set `shutdown_requested` and wake whatever waits on it, then wait for
    /// a `connect()` in progress to give its connection up, or to finish
    /// installing it, before the caller closes the client (#121). No network
    /// I/O happens under that wait: a given-up socket is closed after
    /// `connect()` releases the lock.
    async fn request_shutdown(&self) {
        self.shutdown_requested
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.shutdown_notify.notify_waiters();
        self.waiters.wake();
        drop(self.connecting.lock().await);
    }

    /// True once `disconnect()` or `force_close()` has been called.
    fn stopping(&self) -> bool {
        self.shutdown_requested
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Send the WebSocket Close frame, bounded by `budget`. The wait for the
    /// sink counts too: a writer whose write the server is not reading holds
    /// it for as long as that lasts (#458).
    ///
    /// Internal helper for [`shutdown_with_timeout`]. On send failure or
    /// timeout the error is logged via `tracing` only, so the caller's
    /// overall shutdown sequence still proceeds to mark the client as closed.
    async fn send_close_frame(&self, budget: Duration) {
        let close = async {
            match self.ws_sink.lock().await.as_mut() {
                Some(sink) => sink.close().await,
                None => Ok(()),
            }
        };
        match timeout(budget, close).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                crate::tracing_compat::error!(
                    target: "fugle_marketdata::ws",
                    error = %e,
                    "failed to send WebSocket close frame"
                );
                let _ = e;
            }
            Err(_) => {
                crate::tracing_compat::warn!(
                    target: "fugle_marketdata::ws",
                    timeout_ms = budget.as_millis() as u64,
                    "close frame send timed out"
                );
            }
        }
    }

    /// True while the dispatch task (dispatch loop + auto-reconnect) runs. One
    /// that only closes the connection a `reconnect()` replaces does not
    /// count: it will not connect again.
    async fn dispatch_task_running(&self) -> bool {
        self.dispatch_handle
            .lock()
            .await
            .as_ref()
            .is_some_and(|task| !task.handle.is_finished() && !task.stop.replaced())
    }

    /// Abort the dispatch task and wait until it is gone. `emit_event` never
    /// awaits, so an abort cannot leave an emit half done.
    #[cfg(test)]
    async fn stop_dispatch_task(&self) {
        if let Some(task) = self.dispatch_handle.lock().await.take() {
            task.handle.abort();
            let _ = task.handle.await;
        }
    }

    /// Abort both background tasks, without waiting for them, and give up
    /// their handles: one kept would keep the runtime the task was on, and
    /// its file descriptors, for as long as this client (#458).
    async fn stop_background_tasks(&self) {
        if let Some(task) = self.dispatch_handle.lock().await.take() {
            task.handle.abort();
        }
        if let Some(task) = self.writer_handle.lock().await.take() {
            task.abort();
        }
    }

    /// Force close without waiting for handshake
    ///
    /// Use when graceful close is not possible or times out.
    ///
    /// A `connect()` in progress is stopped first and returns
    /// [`MarketDataError::ConnectionAborted`]; this waits for it to close the
    /// socket it opened, if any. A `disconnect()` or
    /// `shutdown_with_timeout()` in progress stops waiting for the server and
    /// returns as well; its future has to be polled for that, or dropped,
    /// and may otherwise hold this call up.
    ///
    /// If a write is stuck and the runtime the client connected on is
    /// blocked or not being driven, this returns only once it runs again.
    ///
    /// Like [`disconnect`](Self::disconnect), emits
    /// [`ConnectionEvent::Disconnected`] only if this connection has not
    /// already reported one, and keeps a `Closed` state recorded with that
    /// report.
    ///
    /// # Errors
    /// Returns [`MarketDataError`] on transport, protocol, deserialization,
    /// validation, or peer-initiated failures.
    pub async fn force_close(&self) -> Result<(), MarketDataError> {
        // Messages already queued stay readable.

        // A closed client stays closed: a `connect()` in progress gives up
        // its connection instead of installing it (#121).
        self.request_shutdown().await;
        // Before the locks below, which a graceful close may hold.
        self.cut.send_replace(true);

        // The writer is aborted without waiting; a write it fails meanwhile
        // belongs to the connection being closed, not reported (#105).
        retire_writer(&self.writers);
        {
            let mut tx_guard = self.write_tx.lock().await;
            *tx_guard = None;
        }
        // Not waited for: they may be on a runtime that is not running. A
        // graceful close in progress does wait, through `dispatching`.
        self.stop_background_tasks().await;

        // Drop sink without close frame
        {
            let mut sink_guard = self.ws_sink.lock().await;
            *sink_guard = None;
        }

        // 1006: abnormal closure.
        self.stream
            .client_closed(&self.state, 1006, "Force closed".to_string());

        Ok(())
    }

    /// Check if currently connected
    pub async fn is_connected(&self) -> bool {
        let state = read_state(&self.state);
        matches!(*state, ConnectionState::Connected)
    }

    /// Subscribe to a stock streaming channel.
    ///
    /// May be called before [`connect`](Self::connect): the subscription is
    /// recorded and sent once the connection is up. It is also re-sent after
    /// a reconnect.
    ///
    /// Accepts a [`StockSubscription`](crate::StockSubscription) carrying single or batch symbols and
    /// optional `intraday_odd_lot` modifier. On the wire the request is sent
    /// as one frame (`{channel, symbol, ...}` for single,
    /// `{channel, symbols: [...], ...}` for batch). Internally, batch
    /// subscriptions are expanded to N per-symbol rows so each symbol owns a
    /// stable local key for ACK recording and unsubscribe lookup.
    ///
    /// # Errors
    ///
    /// Returns `ClientClosed` if the client has been closed or is being closed.
    ///
    /// `InvalidParameter` (1005) if `sub` names no symbol: every entry blank,
    /// or an empty list. Nothing is sent or recorded then. Blank entries next
    /// to a symbol are dropped.
    ///
    /// # Cancel safety
    ///
    /// Dropping the returned future does not take the call back. Once the
    /// subscription is recorded, its frame is sent even if nothing waits for
    /// it (on the tokio runtime that polled the future, which must keep
    /// running: until then `disconnect()` waits for the frame, up to its
    /// deadline); dropped before that, the call has done nothing. After a timeout, do not repeat the call:
    /// each repeat waits in the queue as well, and is sent too.
    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(target = "fugle_marketdata::ws", name = "ws.subscribe", skip(self, sub))
    )]
    pub async fn subscribe(
        &self,
        sub: crate::websocket::channels::StockSubscription,
    ) -> Result<(), MarketDataError> {
        if self.is_closed().await {
            return Err(MarketDataError::ClientClosed);
        }

        let (request, expanded) = frame_subscribe(sub)?;

        // Internal bookkeeping: store N per-symbol rows (1 for single,
        // len() for batch). Each row has its own local key for ACK
        // recording. A reconnect batches them again (see
        // `frame_resubscribe`).
        self.record_and_send(expanded, request).await
    }

    /// Subscribe to a FutOpt streaming channel.
    ///
    /// Mirror of [`subscribe`](Self::subscribe) for the FutOpt domain, and
    /// like it callable before [`connect`](Self::connect). Same
    /// single/batch semantics; the modifier is `after_hours` instead of
    /// `intraday_odd_lot`.
    ///
    /// # Errors
    /// Returns `ClientClosed` if the client has been closed or is being closed,
    /// and [`MarketDataError`] on transport, protocol, deserialization,
    /// validation, or peer-initiated failures.
    ///
    /// `InvalidParameter` (1005) if `sub` names no symbol: every entry blank,
    /// or an empty list. Nothing is sent or recorded then. Blank entries next
    /// to a symbol are dropped.
    ///
    /// # Cancel safety
    ///
    /// As for [`subscribe`](Self::subscribe).
    pub async fn subscribe_futopt(
        &self,
        sub: crate::websocket::channels::FutOptSubscription,
    ) -> Result<(), MarketDataError> {
        if self.is_closed().await {
            return Err(MarketDataError::ClientClosed);
        }

        let (request, expanded) = frame_subscribe_futopt(sub)?;

        self.record_and_send(expanded, request).await
    }

    /// Record `rows`, and send `request`, their frame, if the client is
    /// connected; otherwise the handoff to the next connection sends them
    /// (#407, #409). Records nothing if the client is closed or closing.
    async fn record_and_send(
        &self,
        rows: Vec<SubscribeRequest>,
        request: SubscribeRequest,
    ) -> Result<(), MarketDataError> {
        let (sender, request_id) = {
            // Held across `handoff`, as a connection being installed holds
            // it: the sender is the one of the connection the state is of.
            let slot = self.write_tx.lock().await;
            self.change_subscriptions(&slot, || {
                let request_id = self.subscriptions.subscribe_call(rows);
                #[cfg(test)]
                self.waiters.recorded.reached();
                request_id
            })?
        };
        match sender {
            Some(sender) => {
                let json = frame_subscribe_request(request, request_id)?;
                self.send_recorded(sender, json).await
            }
            None => Ok(()),
        }
    }

    /// Send the frame of a change already made to the stored subscriptions,
    /// on the sender [`change_subscriptions`](Self::change_subscriptions) picked. A
    /// connection lost in between is not an error when another one follows:
    /// that one is sent the stored subscriptions as they are now (#409).
    async fn send_recorded(
        &self,
        sender: WriteSlot,
        json: String,
    ) -> Result<(), MarketDataError> {
        let Err(e) = send_kept(sender, json).await else { return Ok(()) };
        // `disconnect()` or `force_close()`: nothing follows.
        if self.stopping() {
            return Err(e);
        }
        let retries = self.reconnection.lock().await.should_reconnect(None, None);
        if sent_later(&self.state, retries) { Ok(()) } else { Err(e) }
    }

    /// [`change_subscriptions`] on this client. `slot` is the content of the
    /// write slot, which the caller holds.
    fn change_subscriptions<T>(
        &self,
        slot: &WriteSlot,
        change: impl FnOnce() -> T,
    ) -> Result<(Option<WriteSlot>, T), MarketDataError> {
        let handoff = self.handoff.lock().unwrap_or_else(PoisonError::into_inner);
        let closing = || {
            #[cfg(test)]
            self.waiters.sender_read.reached();
            self.stopping()
        };
        change_subscriptions(&handoff, &self.state, || slot.clone(), closing, change)
    }

    /// Unsubscribe by server id(s) or local key(s) — accepts single or batch
    /// via `impl IntoIterator<Item = impl Into<String>>`.
    ///
    /// Each entry is either the server-assigned id returned in a `subscribed`
    /// ACK or a local key (`"{channel}:{symbol}[:modifier]"`); both remove
    /// the local subscription, so it is not restored on reconnect, and any
    /// other key with the same id (a FutOpt alias and its contract). A key
    /// whose ACK has not arrived yet is unsubscribed when the ACK brings its
    /// server id (#136). An entry that is neither is sent as is.
    ///
    /// Sends a single `{event:"unsubscribe", data:{ids:[...]}}` frame on
    /// the wire when there is more than one id, or `{data:{id:"..."}}`
    /// for a single id — both shapes are accepted by the Fugle server.
    ///
    /// # Errors
    ///
    /// Returns `ClientClosed` if the client has been closed or is being closed.
    ///
    /// # Cancel safety
    ///
    /// Dropping the returned future does not take the call back. Once the
    /// subscriptions are removed, the frame is sent even if nothing waits for
    /// it, as for [`subscribe`](Self::subscribe). Do not repeat it after a
    /// timeout: the server may answer the repeat with an error, as the
    /// subscription is gone.
    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(target = "fugle_marketdata::ws", name = "ws.unsubscribe", skip(self, ids))
    )]
    pub async fn unsubscribe(
        &self,
        ids: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<(), MarketDataError> {
        if self.is_closed().await {
            return Err(MarketDataError::ClientClosed);
        }

        let keys: Vec<String> = ids.into_iter().map(Into::into).collect();
        if keys.is_empty() {
            return Ok(());
        }

        // One step with respect to a handoff, so that an id the lost
        // connection issued is never sent on the next one (#409).
        let (sender, wire_ids) = {
            let slot = self.write_tx.lock().await;
            self.change_subscriptions(&slot, || unsubscribe_wire_ids(&self.subscriptions, &keys))?
        };
        match sender {
            Some(sender) if !wire_ids.is_empty() => {
                self.send_recorded(sender, frame_unsubscribe(wire_ids)?).await
            }
            _ => Ok(()),
        }
    }

    /// Get all active subscriptions
    pub fn subscriptions(&self) -> Vec<SubscribeRequest> {
        self.subscriptions.get_all()
    }

    /// Number of currently active subscriptions.
    ///
    /// Cheap query — single read-lock on the internal subscription map.
    pub fn subscription_count(&self) -> usize {
        self.subscriptions.count()
    }

    /// Returns `true` iff at least one active subscription matches the
    /// given channel and symbol. Modifier-suffixed forms (`:afterhours`,
    /// `:oddlot`) are matched alongside the base form.
    pub fn is_subscribed(&self, channel: &Channel, symbol: &str) -> bool {
        let base = format!("{}:{}", channel.as_str(), symbol);
        let modifier_prefix = format!("{}:", base);
        self.subscriptions
            .keys()
            .iter()
            .any(|k| k == &base || k.starts_with(&modifier_prefix))
    }

    /// Manually reconnect after disconnection
    ///
    /// # Errors
    ///
    /// Returns `ClientClosed` if the client has been closed.
    /// A closed client cannot be reconnected - create a new instance.
    /// Returns `ConnectionAborted` if `disconnect()` or `force_close()` is
    /// called before the new connection is established (#121), and
    /// `AlreadyConnected` (2011) while a `connect()` or another `reconnect()`
    /// is in progress.
    ///
    /// The old connection is closed before the new one is opened, without a
    /// `Disconnected`: what was queued is written, then a Close frame, and
    /// the server gets 2 seconds to answer it. A server that is not reading
    /// holds this up for 5 seconds; what it has not taken by then is lost,
    /// except subscriptions, which the new connection is sent. An automatic
    /// reconnect in progress is stopped at once.
    ///
    /// Meanwhile the state is `Disconnected`, [`send`](Self::send) fails with
    /// `ConnectionError` (2001), and `subscribe()` and `unsubscribe()` are
    /// left to the new connection. A `send()` already waiting for room in the
    /// outbound queue fails too, while the sync client still sends it if the
    /// server makes room in time.
    ///
    /// If the new connection fails or its credentials are rejected, the
    /// client stays `Disconnected`, with no connection. Call `connect()` or
    /// this again, after [`set_credentials`](Self::set_credentials) if need
    /// be.
    ///
    /// Dropping the returned future gives the reconnect up: the client is left
    /// without a connection, no event says so, and no automatic reconnect
    /// follows. The old connection still closes by itself within 5 seconds; a
    /// `connect()` made meanwhile waits for that first, in addition to its
    /// `connect_timeout`.
    pub async fn reconnect(&self) -> Result<(), MarketDataError> {
        // Check if client is closed - cannot reconnect a closed client
        if self.is_closed().await {
            return Err(MarketDataError::ClientClosed);
        }

        // The connection is the close's to end: it may be waiting for the
        // server's answer.
        if self.stopping() {
            return Err(MarketDataError::ConnectionAborted);
        }

        // Held until the new connection is up, or this call has ended.
        let opening = self.claim_opening()?;
        // Its dispatch task has to be gone before `open()` re-arms the latch,
        // so its socket's close cannot claim the new connection's
        // `Disconnected` (#41).
        self.end_previous_connection().await?;

        // Reset reconnection manager for fresh attempt
        {
            let mut reconnection = self.reconnection.lock().await;
            reconnection.reset();
        }

        // `open()` sends the stored subscriptions itself.
        self.open(Some(opening)).await?
    }

    /// Send a WebSocket request message
    ///
    /// Used internally and exposed for advanced use cases
    ///
    /// # Errors
    ///
    /// Returns `ClientClosed` if the client has been closed, and
    /// `ConnectionError` (2001) while it is not connected: before `connect()`,
    /// during an automatic reconnect or a [`reconnect`](Self::reconnect), and
    /// after one that failed. Unlike a subscription, the request is not kept
    /// for the next connection.
    ///
    /// `Ok` means queued. If the connection is lost before the request is
    /// written, it is lost too.
    pub async fn send(&self, request: WebSocketRequest) -> Result<(), MarketDataError> {
        if self.is_closed().await {
            return Err(MarketDataError::ClientClosed);
        }

        let json = frame_request(&request)?;
        self.enqueue_write(json).await
    }

    /// Measure the round trip to the server: send a `ping` and wait for its
    /// `pong`, returning the time between the two on the local clock.
    ///
    /// Unlike [`send`](Self::send)ing a [`WebSocketRequest::ping`] — fire and
    /// forget, with the pong delivered on the stream — this waits for the
    /// answer, and its pong is not delivered on the stream. It works whether
    /// or not the health check's probe is enabled, and costs nothing in the
    /// background.
    ///
    /// `timeout` bounds the whole call, queueing the ping included; `None`
    /// means [`DEFAULT_LATENCY_TIMEOUT_MS`](crate::DEFAULT_LATENCY_TIMEOUT_MS)
    /// (5s).
    ///
    /// # Errors
    ///
    /// - `InvalidParameter` (1005) for a zero `timeout`.
    /// - `ClientClosed` when not connected.
    /// - `ConnectionError` when the connection closes before the pong.
    /// - `TimeoutError` (3001) when no pong arrives within `timeout`.
    pub async fn measure_latency(
        &self,
        timeout: Option<Duration>,
    ) -> Result<Duration, MarketDataError> {
        let timeout = latency_timeout_or_default(timeout)?;
        if !self.is_connected().await {
            return Err(MarketDataError::ClientClosed);
        }
        let (tx, rx) = oneshot::channel();
        let state = self.latency.register(move |arrived| {
            let _ = tx.send(arrived);
        });
        let sent = std::time::Instant::now();
        let exchange = async {
            self.enqueue_write(latency_frame(state.clone())?).await?;
            rx.await.map_err(|_| latency_connection_lost())
        };
        let result = match tokio::time::timeout(timeout, exchange).await {
            Ok(result) => result,
            Err(_elapsed) => Err(latency_timeout()),
        };
        if result.is_err() {
            self.latency.cancel(&state);
        }
        result.map(|arrived| arrived.saturating_duration_since(sent))
    }

    /// Send raw text message to WebSocket
    ///
    /// Used internally for sending subscription requests
    #[allow(dead_code, reason = "kept for future direct-frame test harness")]
    pub(crate) async fn send_text(&self, text: &str) -> Result<(), MarketDataError> {
        self.enqueue_write(text.to_string()).await
    }

    /// Get list of active subscription keys
    pub fn subscription_keys(&self) -> Vec<String> {
        self.subscriptions.keys()
    }

    /// Internal: Spawn message dispatch task
    ///
    /// Takes ownership of the read half of the WebSocket stream for message dispatch.
    /// When the connection drops, triggers auto-reconnect if configured. Uses a loop
    /// (not recursion) to handle repeated reconnections within a single spawned task.
    async fn spawn_dispatch_task(
        &self,
        ws_read: WsStream,
        write_failed: oneshot::Receiver<WriteFailure>,
    ) {
        let stream = self.stream.clone();
        let health = self.health_check_config.clone();
        let latency = Arc::clone(&self.latency);

        // Clone Arcs needed for auto-reconnect inside spawned task
        let reconnection = Arc::clone(&self.reconnection);
        let config = self.config.clone();
        let state = Arc::clone(&self.state);
        let ws_sink = Arc::clone(&self.ws_sink);
        let write_tx_slot = Arc::clone(&self.write_tx);
        let writer_handle = Arc::clone(&self.writer_handle);
        let writers = Arc::clone(&self.writers);
        let subscriptions = Arc::clone(&self.subscriptions);
        let handoff = Arc::clone(&self.handoff);
        let stop = Arc::new(Stop::new(
            Arc::clone(&self.shutdown_requested),
            Arc::clone(&self.shutdown_notify),
        ));
        let task_stop = Arc::clone(&stop);
        let waiters = Arc::clone(&self.waiters);
        let credentials = Arc::clone(&self.credentials);

        // Taken first, so nothing awaits once the task is spawned: a caller
        // dropped here cannot lose its handle.
        let mut dispatch_handle = self.dispatch_handle.lock().await;
        let task = async move {
            // Dispatch → reconnect → dispatch loop (avoids recursive async which breaks Send)
            let write_side = WriteSide {
                ws_sink: &ws_sink,
                write_tx: &write_tx_slot,
                writer_handle: &writer_handle,
                writers: &writers,
            };
            let mut current_ws_read = ws_read;
            let mut current_write_failed = write_failed;
            loop {
                let ended = dispatch_messages(
                    &mut current_ws_read,
                    stream.clone(),
                    &health,
                    &latency,
                    Arc::clone(&subscriptions),
                    Arc::clone(&write_tx_slot),
                    &stop,
                    Arc::clone(&reconnection),
                    Arc::clone(&state),
                    &mut current_write_failed,
                )
                .await;
                // The connection is gone, or going. Retire its writer while
                // the receiver is still alive, so a write failing from here
                // on is never reported as `Error` (#105).
                retire_writer(&writers);
                let after = match ended {
                    Ended::Lost(after) => after,
                    Ended::Replaced => {
                        close_replaced(current_ws_read, &write_side).await;
                        break;
                    }
                };
                drop(current_ws_read);

                // Graceful-shutdown short-circuit: when `disconnect()` /
                // `shutdown_with_timeout()` set the flag, the dispatch
                // loop's exit must not loop back into reconnect — that
                // would re-establish the connection the caller just asked
                // to tear down. A server Close that arrived before the flag
                // was set has already been propagated as a `Disconnected`
                // event; one arriving after it is the ack of our own Close
                // and is swallowed by the dispatch loop. Likewise for
                // `reconnect()`, which closes what is left itself.
                if stop.stopping() {
                    break;
                }

                // A `connect()` from here on waits for the outcome (#230).
                waiters.reconnect_started();
                // Also when no reconnect follows: the socket would otherwise
                // stay open until the client is closed or dropped (#573).
                close_lost(&write_side, &stop).await;
                // Reported as final: no attempt is made, so there is no
                // `ReconnectFailed` either (#86).
                let After::Reconnect(retry) = after else {
                    break;
                };
                // Attempt auto-reconnect; returns new streams on success.
                match try_reconnect(
                    retry,
                    Arc::clone(&reconnection),
                    config.clone(),
                    Arc::clone(&state),
                    stream.clone(),
                    Arc::clone(&ws_sink),
                    Arc::clone(&write_tx_slot),
                    Arc::clone(&writer_handle),
                    Arc::clone(&writers),
                    Arc::clone(&subscriptions),
                    Arc::clone(&handoff),
                    Arc::clone(&stop),
                    Arc::clone(&waiters),
                    Arc::clone(&credentials),
                )
                .await
                {
                    Some((ws_read, write_failed)) => {
                        // `disconnect()` may have set the flag after the new
                        // writer was installed. It then closes this
                        // connection like any other, what was replayed on it
                        // sent first; the dispatch loop reads the peer's
                        // Close ack (#478).
                        current_ws_read = ws_read;
                        current_write_failed = write_failed;
                        // Installed, its replay queued: release the waiters.
                        waiters.reconnect_finished();
                        // Loop back to dispatch with the new connection
                    }
                    None => {
                        // Reconnection failed — exit task
                        break;
                    }
                }
            }
            // The state is final for this task; waiters read it (#230).
            waiters.reconnect_finished();
        };
        let handle = tokio::spawn(holding(task, self.dispatching.subscribe()));
        *dispatch_handle = Some(DispatchTask { handle, stop: task_stop });
    }

    /// Internal: Install `sink` and spawn the writer task that drains the
    /// outbound channel into it, replacing any previous writer (see
    /// [`start_writer_with`], which `queue` is passed to). Returns the
    /// receiver of the writer's failed write, for the dispatch loop, and
    /// what `queue` returned.
    async fn start_writer_task<T>(
        &self,
        write_half: WriteHalf,
        queue: impl FnOnce() -> (tokio_mpsc::Sender<String>, tokio_mpsc::Receiver<String>, T),
    ) -> (oneshot::Receiver<WriteFailure>, T) {
        let (_, write_failed, queued) = start_writer_with(
            write_half,
            &self.ws_sink,
            &self.write_tx,
            &self.writer_handle,
            &self.writers,
            self.stream.clone(),
            || false,
            queue,
        )
        .await
        .expect("installed unconditionally");
        (write_failed, queued)
    }

    /// Internal: Push a JSON string onto the outbound write channel. Returns
    /// `ConnectionError` if not connected, `ClientClosed` if closed.
    ///
    /// The state decides, not the slot alone: a lost connection leaves
    /// `Connected` before its sender is cleared (#573). A new one sets both
    /// with the slot held.
    async fn enqueue_write(&self, json: String) -> Result<(), MarketDataError> {
        let sender = {
            let slot = self.write_tx.lock().await;
            let state = read_state(&self.state);
            match *state {
                ConnectionState::Connected => slot.clone(),
                ConnectionState::Closed { .. } => return Err(MarketDataError::ClientClosed),
                _ => None,
            }
        };
        send_on(sender, json).await
    }
}

/// Closes the connection at once, like [`force_close`](WebSocketClient::force_close):
/// no Close frame is sent, frames not yet written are lost, and nothing
/// reconnects. The stream ends once what was queued has been read; no
/// `Disconnected` is added to it (#441). To close gracefully, call
/// [`disconnect`](WebSocketClient::disconnect) first.
///
/// Needs no tokio runtime. The socket is closed by the runtime `connect()`
/// ran on, as soon as it runs or shuts down.
impl Drop for WebSocketClient {
    fn drop(&mut self) {
        // Nothing else locks this one while the client is being dropped.
        let dispatch = self.dispatch_handle.try_lock().ok().and_then(|mut slot| slot.take());
        // Read before the task is told to stop, which may end it at once. A
        // `disconnect()` cancelled earlier has told it already.
        let running = self.stopping() || dispatch.as_ref().is_some_and(|task| !task.handle.is_finished());
        self.shutdown_requested.store(true, std::sync::atomic::Ordering::SeqCst);
        self.shutdown_notify.notify_waiters();
        // As in `force_close()`: a write failing from here on belongs to the
        // connection being closed.
        retire_writer(&self.writers);
        // Before the abort, which may end the task while it still reports.
        self.stream.client_dropped(&self.state, running);
        if let Some(task) = dispatch {
            task.handle.abort();
        }
        // Locked only by a reconnect replacing the writer this instant. It
        // either sees the flag above, or its writer ends when the dispatch
        // task and this client have dropped the channel's sender.
        if let Some(task) = self.writer_handle.try_lock().ok().and_then(|mut slot| slot.take()) {
            task.abort();
        }
    }
}

/// Stops the client's background tasks when dropped, so that a close given
/// up by its caller while it waits for the server does not leave the socket
/// open (#441). What is still queued is then not sent.
struct StopTasksOnDrop<'a>(&'a WebSocketClient);

impl Drop for StopTasksOnDrop<'_> {
    fn drop(&mut self) {
        // The client keeps the write half, and with it the socket, however
        // its tasks end. A writer in the middle of a write has it locked, and
        // clears it as it ends.
        self.0.writers.abandoned.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Ok(mut sink) = self.0.ws_sink.try_lock() {
            *sink = None;
        }
        // Locked otherwise only for an instant: by another close, which
        // stops the task itself, or to see whether it runs.
        if let Some(task) = self.0.dispatch_handle.try_lock().ok().and_then(|mut slot| slot.take()) {
            task.handle.abort();
        }
        if let Some(task) = self.0.writer_handle.try_lock().ok().and_then(|mut slot| slot.take()) {
            task.abort();
        }
    }
}

// `run_writer_task` is now in `aio::writer` (PR2 split).
// `try_reconnect` + `try_connect` + `tls_connector_for` are now in `aio::reconnect`.


/// Push `json` onto `sender`, the write slot's content.
async fn send_on(
    sender: Option<tokio_mpsc::Sender<String>>,
    json: String,
) -> Result<(), MarketDataError> {
    match sender {
        Some(s) => s.send(json).await.map_err(|_| writer_gone()),
        None => Err(MarketDataError::ConnectionError {
            msg: "Not connected".to_string(),
        }),
    }
}

fn writer_gone() -> MarketDataError {
    MarketDataError::ConnectionError { msg: "Writer task is not running".to_string() }
}

/// [`send_on`] for the frame of a change already made to the stored
/// subscriptions: it is queued also if the caller stops waiting for room
/// (#628).
async fn send_kept(
    sender: Option<tokio_mpsc::Sender<String>>,
    json: String,
) -> Result<(), MarketDataError> {
    let Some(sender) = sender else { return send_on(None, json).await };
    let json = match sender.try_send(json) {
        Ok(()) => return Ok(()),
        Err(TrySendError::Full(json)) => json,
        Err(TrySendError::Closed(_)) => return Err(writer_gone()),
    };
    // Unconstrained, so that the first poll takes a place in line even with
    // the task's budget used up: the place is what keeps the frames in order.
    let send = tokio::task::unconstrained(async move {
        sender.reserve_owned().await.map(|room| {
            room.send(json);
        })
    });
    let kept = KeptSend { send: Some(send.boxed()), runtime: Handle::try_current().ok() };
    kept.await.map_err(|_| writer_gone())
}

/// A send waiting for room in the outbound queue. Dropped before it is done,
/// it goes on in a task of its own, in the same place in line. It holds only
/// the queue and the frame, and ends when the queue takes nothing more.
struct KeptSend {
    send: Option<BoxFuture<'static, Result<(), SendError<()>>>>,
    /// Taken while polled: the drop may run outside any runtime.
    runtime: Option<Handle>,
}

impl Future for KeptSend {
    type Output = Result<(), SendError<()>>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let Some(send) = self.send.as_mut() else { return Poll::Ready(Ok(())) };
        let sent = ready!(send.poll_unpin(cx));
        self.send = None;
        Poll::Ready(sent)
    }
}

impl Drop for KeptSend {
    fn drop(&mut self) {
        if let (Some(send), Some(runtime)) = (self.send.take(), &self.runtime) {
            // A runtime that is shutting down drops it at once.
            drop(runtime.spawn(send));
        }
    }
}

#[cfg(test)]
#[path = "handoff_tests.rs"]
mod handoff_tests;

#[cfg(test)]
#[path = "closing_tests.rs"]
mod closing_tests;

#[cfg(test)]
#[path = "unsubscribe_tests.rs"]
mod unsubscribe_tests;

#[cfg(test)]
#[path = "write_failure_tests.rs"]
mod dispatch_write_failure_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;
    use crate::websocket::channels::StockSubscription;
    use crate::websocket::DisconnectIntent;
    use crate::AuthRequest;

    #[test]
    fn test_connection_state_variants() {
        // Test all state variants exist and can be created
        let _disconnected = ConnectionState::Disconnected;
        let _connecting = ConnectionState::Connecting;
        let _authenticating = ConnectionState::Authenticating;
        let _connected = ConnectionState::Connected;
        let _reconnecting = ConnectionState::Reconnecting { attempt: 1 };
        let _closed = ConnectionState::Closed {
            code: Some(1000),
            reason: "Normal closure".to_string(),
            intent: DisconnectIntent::Client,
        };
    }

    #[test]
    fn test_connection_event_variants() {
        // Test all event variants exist and can be created
        let _connecting = ConnectionEvent::Connecting;
        let _connected = ConnectionEvent::Connected;
        let _authenticated = ConnectionEvent::Authenticated {
            data: serde_json::Value::Null,
            frame: String::new(),
        };
        let _unauthenticated = ConnectionEvent::Unauthenticated {
            message: "Invalid credentials".to_string(),
            data: serde_json::Value::Null,
            frame: String::new(),
        };
        let _disconnected = ConnectionEvent::Disconnected {
            code: Some(1000),
            reason: "Normal closure".to_string(),
            intent: DisconnectIntent::Client,
            will_reconnect: false,
        };
        let _reconnecting = ConnectionEvent::Reconnecting {
            attempt: 1,
        };
        let _failed = ConnectionEvent::ReconnectFailed {
            attempts: 5,
        };
        let _error = ConnectionEvent::Error(crate::errors::ErrorInfo::new(
            crate::errors::error_code::CONNECTION,
            crate::errors::ErrorKind::Network,
            "Connection failed",
        ));
    }

    #[tokio::test]
    async fn test_websocket_client_new() {
        let config =
            ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        let state = client.state_async().await;
        assert_eq!(state, ConnectionState::Disconnected);
    }

    #[tokio::test]
    async fn test_connect_rejects_blank_credential_before_connecting() {
        for auth in [AuthRequest::with_api_key(""), AuthRequest::with_token("  ")] {
            let config = ConnectionConfig::new("ws://127.0.0.1:1", auth);
            let client = WebSocketClient::new(config);

            let err = client.connect().await.expect_err("blank credential");
            assert!(matches!(err, MarketDataError::ConfigError(_)), "{err:?}");
            assert_eq!(client.state_async().await, ConnectionState::Disconnected);
        }
    }

    /// A `connect()` held up while another one connected and the server then
    /// closed the client for good: it must not open a connection whose
    /// messages the ended stream would not deliver (#441).
    #[tokio::test(flavor = "multi_thread")]
    async fn connect_does_not_reopen_a_client_closed_meanwhile() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = ConnectionConfig::new(
            format!("ws://{}", listener.local_addr().unwrap()),
            AuthRequest::with_api_key("test-key"),
        );
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                let _ = ws.next().await; // auth
                let authenticated = r#"{"event":"authenticated"}"#;
                let _ = ws
                    .send(tokio_tungstenite::tungstenite::Message::Text(authenticated.into()))
                    .await;
                let _ = ws.close(None).await;
                while let Some(Ok(_)) = ws.next().await {}
            }
        });
        let client = Arc::new(WebSocketClient::with_reconnection_config(
            config,
            ReconnectionConfig::disabled(),
        ));
        let (reached, resume) = client.waiters.before_claim.arm();
        let held = tokio::spawn({
            let client = Arc::clone(&client);
            async move { client.connect().await }
        });
        reached.await.expect("held");
        client.connect().await.expect("connect");
        while !client.is_closed().await || client.dispatch_task_running().await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let closed = client.state();

        resume.send(()).expect("resume");
        let result = held.await.expect("task");

        assert!(matches!(result, Err(MarketDataError::ClientClosed)), "{result:?}");
        assert_eq!(client.state(), closed);
    }

    #[tokio::test]
    async fn test_websocket_client_state() {
        let config =
            ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Initial state should be Disconnected
        let state = client.state_async().await;
        assert_eq!(state, ConnectionState::Disconnected);

        // Manually change state for testing
        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Connecting;
        }

        let state = client.state_async().await;
        assert_eq!(state, ConnectionState::Connecting);
    }

    #[test]
    fn state_handle_reads_the_state_after_the_client_is_dropped() {
        let config =
            ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);
        let handle = client.state_handle();
        assert_eq!(handle.state(), ConnectionState::Disconnected);

        *write_state(&client.state) = ConnectionState::Connected;
        assert!(handle.is_connected());
        assert!(!handle.is_closed());

        *write_state(&client.state) = ConnectionState::Closed {
            code: Some(1000),
            reason: "Normal closure".to_string(),
            intent: DisconnectIntent::Client,
        };
        drop(client);
        assert!(!handle.is_connected());
        assert!(handle.is_closed());
    }

    #[test]
    fn state_handle_is_active_while_connecting_connected_or_reconnecting() {
        let config =
            ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);
        let handle = client.state_handle();
        let cases = [
            (ConnectionState::Disconnected, false),
            (ConnectionState::Connecting, true),
            (ConnectionState::Authenticating, true),
            (ConnectionState::Connected, true),
            (ConnectionState::Reconnecting { attempt: 1 }, true),
            (
                ConnectionState::Closed {
                    code: None,
                    reason: String::new(),
                    intent: DisconnectIntent::Server,
                },
                false,
            ),
        ];
        for (state, active) in cases {
            *write_state(&client.state) = state.clone();
            assert_eq!(handle.is_active(), active, "{state:?}");
        }
    }

    #[tokio::test]
    async fn test_websocket_client_events() {
        let config =
            ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        client.stream.emit(ConnectionEvent::Connecting);

        let mut stream = client.stream();
        assert!(matches!(
            stream.recv().await,
            Some(crate::websocket::StreamItem::Event(ConnectionEvent::Connecting))
        ));
    }

    #[tokio::test]
    async fn test_is_connected() {
        let config =
            ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Initially not connected
        assert!(!client.is_connected().await);

        // Manually set to Connected for testing
        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Connected;
        }

        assert!(client.is_connected().await);
    }

    #[tokio::test]
    async fn test_connection_state_transitions() {
        let config =
            ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Test state transitions
        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Connecting;
        }
        assert_eq!(client.state_async().await, ConnectionState::Connecting);

        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Authenticating;
        }
        assert_eq!(client.state_async().await, ConnectionState::Authenticating);

        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Connected;
        }
        assert_eq!(client.state_async().await, ConnectionState::Connected);
        assert!(client.is_connected().await);
    }

    #[tokio::test]
    async fn test_subscribe_when_disconnected() {
        use crate::models::Channel;

        let config =
            ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Subscribe while disconnected
        let sub = StockSubscription::new(Channel::Trades, "2330");
        let result = client.subscribe(sub).await;
        assert!(result.is_ok());

        // Subscription should be stored
        let subs = client.subscriptions();
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].channel, "trades");
        assert_eq!(subs[0].symbol.as_deref(), Some("2330"));
    }

    #[tokio::test]
    async fn test_subscribe_when_connected() {
        use crate::models::Channel;

        let config =
            ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Manually set to Connected for testing
        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Connected;
        }

        // Subscribe while connected
        let sub = StockSubscription::new(Channel::Trades, "2330");
        // Note: This will fail without actual connection, but subscription should be stored
        let _ = client.subscribe(sub).await;

        // Subscription should be stored regardless of send result
        let subs = client.subscriptions();
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].channel, "trades");
        assert_eq!(subs[0].symbol.as_deref(), Some("2330"));
    }

    #[tokio::test]
    async fn test_unsubscribe_removes_from_state() {
        use crate::models::Channel;

        let config =
            ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Subscribe
        let sub = StockSubscription::new(Channel::Trades, "2330");
        let _ = client.subscribe(sub).await;
        assert_eq!(client.subscriptions().len(), 1);

        // Unsubscribe
        let result = client.unsubscribe(["trades:2330"]).await;
        assert!(result.is_ok());

        // Subscription should be removed
        assert_eq!(client.subscriptions().len(), 0);
    }

    #[tokio::test]
    async fn unsubscribe_removes_futopt_subscription_from_state() {
        use crate::websocket::channels::FutOptSubscription;
        use crate::FutOptChannel;

        let config =
            ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        let sub = FutOptSubscription::new(FutOptChannel::Books, "TXFE6").with_after_hours(true);
        let _ = client.subscribe_futopt(sub.clone()).await;
        assert_eq!(client.subscriptions().len(), 1);

        let result = client.unsubscribe(sub.keys()).await;
        assert!(result.is_ok());
        assert_eq!(client.subscriptions().len(), 0);
    }

    #[tokio::test]
    async fn test_subscriptions_restored_after_reconnect() {
        use crate::models::Channel;

        let config =
            ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Add subscriptions
        let _ = client.subscribe(StockSubscription::new(Channel::Trades, "2330")).await;
        let _ = client.subscribe(StockSubscription::new(Channel::Candles, "2317")).await;

        // Subscriptions should be stored
        let subs = client.subscriptions();
        assert_eq!(subs.len(), 2);
        assert_eq!(subs[0].key(), "trades:2330");
        assert_eq!(subs[1].key(), "candles:2317");
    }

    #[tokio::test]
    async fn test_manual_reconnect_resets_attempts() {
        // Nothing listens on port 1.
        let config =
            ConnectionConfig::new("ws://127.0.0.1:1/", AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Simulate failed reconnection attempts
        {
            let mut reconnection = client.reconnection.lock().await;
            let _ = reconnection.next_delay();
            let _ = reconnection.next_delay();
            assert_eq!(reconnection.current_attempt(), 2);
        }

        // Manual reconnect should reset
        // Note: This will fail without actual server, but should reset attempts
        assert!(client.reconnect().await.is_err());

        // Attempts should be reset
        {
            let reconnection = client.reconnection.lock().await;
            assert_eq!(reconnection.current_attempt(), 0);
        }
    }

    #[tokio::test]
    async fn test_with_reconnection_config() {
        use std::time::Duration;

        let config =
            ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let reconnection_config = ReconnectionConfig {
            max_attempts: 10,
            initial_delay: Duration::from_secs(2),
            ..ReconnectionConfig::default()
        };

        let client = WebSocketClient::with_reconnection_config(config, reconnection_config);

        // Verify reconnection config is used
        {
            let reconnection = client.reconnection.lock().await;
            assert_eq!(reconnection.attempts_remaining(), Some(10));
        }
    }

    // ========================================================================
    // Closed Client Protection Tests (Phase 7)
    // ========================================================================

    #[tokio::test]
    async fn test_is_closed_after_disconnect() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Initially not closed
        assert!(!client.is_closed().await);

        // Manually set to Closed state for testing
        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Closed {
                code: Some(1000),
                reason: "Normal closure".to_string(),
                intent: DisconnectIntent::Client,
            };
        }

        // Now should be closed
        assert!(client.is_closed().await);
    }

    #[tokio::test]
    async fn test_subscribe_fails_when_closed() {
        use crate::models::Channel;

        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Set to Closed state
        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Closed {
                code: Some(1000),
                reason: "Test closure".to_string(),
                intent: DisconnectIntent::Client,
            };
        }

        // Subscribe should fail with ClientClosed error
        let result = client.subscribe(StockSubscription::new(Channel::Trades, "2330")).await;
        assert!(matches!(result, Err(MarketDataError::ClientClosed)));
    }

    #[tokio::test]
    async fn test_unsubscribe_fails_when_closed() {
        use crate::models::Channel;

        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // First add a subscription while not closed
        let _ = client.subscribe(StockSubscription::new(Channel::Trades, "2330")).await;

        // Set to Closed state
        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Closed {
                code: Some(1000),
                reason: "Test closure".to_string(),
                intent: DisconnectIntent::Client,
            };
        }

        // Unsubscribe should fail with ClientClosed error
        let result = client.unsubscribe(["trades:2330"]).await;
        assert!(matches!(result, Err(MarketDataError::ClientClosed)));
    }

    #[tokio::test]
    async fn test_connect_fails_when_closed() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Set to Closed state
        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Closed {
                code: Some(1000),
                reason: "Test closure".to_string(),
                intent: DisconnectIntent::Client,
            };
        }

        // Connect should fail with ClientClosed error
        let result = client.connect().await;
        assert!(matches!(result, Err(MarketDataError::ClientClosed)));
    }

    #[tokio::test]
    async fn test_reconnect_fails_when_closed() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Set to Closed state
        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Closed {
                code: Some(1000),
                reason: "Test closure".to_string(),
                intent: DisconnectIntent::Client,
            };
        }

        // Reconnect should fail with ClientClosed error
        let result = client.reconnect().await;
        assert!(matches!(result, Err(MarketDataError::ClientClosed)));
    }

    #[tokio::test]
    async fn test_subscribe_channel_fails_when_closed() {
        use crate::models::Channel;
        use crate::websocket::channels::StockSubscription;

        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Set to Closed state
        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Closed {
                code: Some(1000),
                reason: "Test closure".to_string(),
                intent: DisconnectIntent::Client,
            };
        }

        // subscribe_channel should fail with ClientClosed error
        let sub = StockSubscription::new(Channel::Trades, "2330");
        let result = client.subscribe(sub).await;
        assert!(matches!(result, Err(MarketDataError::ClientClosed)));
    }

    fn closed_client() -> WebSocketClient {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);
        *write_state(&client.state) = ConnectionState::Closed {
            code: Some(1000),
            reason: "Normal closure".to_string(),
            intent: DisconnectIntent::Client,
        };
        client
    }

    fn assert_sync_getters_see_closed(client: &WebSocketClient) {
        assert!(matches!(client.state(), ConnectionState::Closed { .. }));
        assert!(client.is_closed_sync());
    }

    #[test]
    fn test_is_closed_sync() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);
        assert!(!client.is_closed_sync());
    }

    /// #33: off any runtime, the sync getters used to report a fake
    /// `Disconnected` / not-closed.
    #[test]
    fn sync_getters_read_real_state_off_runtime() {
        assert_sync_getters_see_closed(&closed_client());
    }

    /// #33: on a runtime thread, the sync getters used to panic with
    /// `Cannot start a runtime from within a runtime`.
    #[tokio::test(flavor = "current_thread")]
    async fn sync_getters_do_not_panic_on_current_thread_runtime() {
        assert_sync_getters_see_closed(&closed_client());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sync_getters_do_not_panic_on_multi_thread_runtime() {
        let client = closed_client();
        assert_sync_getters_see_closed(&client);
        // Also from a worker task, not just the test's block_on thread.
        let client = Arc::new(client);
        let worker = Arc::clone(&client);
        tokio::spawn(async move { assert_sync_getters_see_closed(&worker) })
            .await
            .expect("worker task");
    }

    #[test]
    fn full_event_allowance_drops_and_counts() {
        let config = ConnectionConfig::builder("wss://example.com", AuthRequest::with_api_key("k"))
            .event_buffer(2)
            .build();
        let client = WebSocketClient::new(config);
        client.stream.emit(ConnectionEvent::Connecting);
        client.stream.emit(ConnectionEvent::Connected);
        assert_eq!(client.events_dropped_total(), 0);
        client.stream.emit(ConnectionEvent::Reconnecting { attempt: 1 });
        assert_eq!(client.events_dropped_total(), 1);

        let items = client.stream_receiver();
        assert!(items.try_receive().is_some());
        assert!(items.try_receive().is_some());
        assert!(items.try_receive().is_none(), "third event must have been dropped");
    }

    #[tokio::test]
    async fn stream_receiver_is_idempotent_and_blocks_stream() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("k"));
        let client = WebSocketClient::new(config);

        let r1 = client.stream_receiver();
        let r2 = client.stream_receiver();
        assert!(Arc::ptr_eq(&r1, &r2), "stream_receiver() must return the cached Arc");

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            client.stream()
        }));
        assert!(
            panicked.is_err(),
            "stream() must panic after stream_receiver() has taken the stream"
        );
    }

    #[tokio::test]
    async fn stream_blocks_stream_receiver() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("k"));
        let client = WebSocketClient::new(config);

        let _stream = client.stream();

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            client.stream_receiver()
        }));
        assert!(
            panicked.is_err(),
            "stream_receiver() must panic after stream() has taken the stream"
        );
    }
}

/// Tests for stock streaming channel subscription API (Phase 4)
#[cfg(test)]
mod channel_tests {
    use super::*;
    use crate::models::Channel;
    use crate::websocket::channels::StockSubscription;
    use crate::AuthRequest;

    #[tokio::test]
    async fn test_subscribe_channel_stores_subscription() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        let sub = StockSubscription::new(Channel::Trades, "2330");
        // Note: This will fail to send (not connected) but should store locally
        let _ = client.subscribe(sub).await;

        let keys = client.subscription_keys();
        assert!(keys.contains(&"trades:2330".to_string()));
    }

    #[tokio::test]
    async fn test_subscribe_channel_odd_lot() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        let sub = StockSubscription::new(Channel::Trades, "2330").with_odd_lot(true);
        let _ = client.subscribe(sub).await;

        let keys = client.subscription_keys();
        assert!(keys.contains(&"trades:2330:oddlot".to_string()));
    }

    #[tokio::test]
    async fn test_subscribe_multiple_channels() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Subscribe to multiple channels
        let _ = client
            .subscribe(StockSubscription::new(Channel::Trades, "2330"))
            .await;
        let _ = client
            .subscribe(StockSubscription::new(Channel::Candles, "2330"))
            .await;
        let _ = client
            .subscribe(StockSubscription::new(Channel::Books, "2330"))
            .await;

        let keys = client.subscription_keys();
        assert_eq!(keys.len(), 3);
        assert!(keys.contains(&"trades:2330".to_string()));
        assert!(keys.contains(&"candles:2330".to_string()));
        assert!(keys.contains(&"books:2330".to_string()));
    }

    #[tokio::test]
    async fn test_subscribe_symbols_convenience() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        let _ = client
            .subscribe(StockSubscription::new(
                Channel::Trades,
                vec!["2330", "2317", "2454"],
            ))
            .await;

        let keys = client.subscription_keys();
        assert_eq!(keys.len(), 3);
        assert!(keys.contains(&"trades:2330".to_string()));
        assert!(keys.contains(&"trades:2317".to_string()));
        assert!(keys.contains(&"trades:2454".to_string()));
    }

    #[tokio::test]
    async fn unsubscribe_removes_single_subscription() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        let sub = StockSubscription::new(Channel::Trades, "2330");
        let _ = client.subscribe(sub.clone()).await;
        assert_eq!(client.subscription_keys().len(), 1);

        let _ = client.unsubscribe(sub.keys()).await;
        assert_eq!(client.subscription_keys().len(), 0);
    }

    #[tokio::test]
    async fn unsubscribe_does_not_affect_other_subscriptions() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        let sub1 = StockSubscription::new(Channel::Trades, "2330");
        let sub2 = StockSubscription::new(Channel::Candles, "2330");
        let _ = client.subscribe(sub1.clone()).await;
        let _ = client.subscribe(sub2).await;
        assert_eq!(client.subscription_keys().len(), 2);

        let _ = client.unsubscribe(sub1.keys()).await;

        let keys = client.subscription_keys();
        assert_eq!(keys.len(), 1);
        assert!(keys.contains(&"candles:2330".to_string()));
    }

    #[tokio::test]
    async fn batch_subscribe_with_odd_lot_expands_to_per_symbol_keys() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        let _ = client
            .subscribe(
                StockSubscription::new(Channel::Trades, vec!["2330", "2317"]).with_odd_lot(true),
            )
            .await;

        let keys = client.subscription_keys();
        assert_eq!(keys.len(), 2);
        assert!(keys.contains(&"trades:2330:oddlot".to_string()));
        assert!(keys.contains(&"trades:2317:oddlot".to_string()));
    }

    #[tokio::test]
    async fn test_subscribe_all_channel_types() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Subscribe to all channel types
        let _ = client
            .subscribe(StockSubscription::new(Channel::Trades, "2330"))
            .await;
        let _ = client
            .subscribe(StockSubscription::new(Channel::Candles, "2330"))
            .await;
        let _ = client
            .subscribe(StockSubscription::new(Channel::Books, "2330"))
            .await;
        let _ = client
            .subscribe(StockSubscription::new(Channel::Aggregates, "2330"))
            .await;
        let _ = client
            .subscribe(StockSubscription::new(Channel::Indices, "IX0001"))
            .await;

        let keys = client.subscription_keys();
        assert_eq!(keys.len(), 5);
    }
}

/// Tests for graceful shutdown (Phase 7 - Plan 02)
#[cfg(test)]
mod disconnect_tests {
    use super::*;
    use crate::websocket::channels::StockSubscription;
    use crate::AuthRequest;

    #[tokio::test]
    async fn test_disconnect_sets_closed_state() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Manually set to Connected for testing
        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Connected;
        }

        // Disconnect should succeed even without actual connection
        let result = client.disconnect().await;
        assert!(result.is_ok());

        // State should be Closed
        let state = client.state_async().await;
        assert!(matches!(
            state,
            ConnectionState::Closed {
                code: Some(1000),
                ..
            }
        ));
    }

    #[tokio::test]
    async fn test_disconnect_emits_event() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Manually set to Connected
        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Connected;
        }

        // Disconnect
        let _ = client.disconnect().await;

        // Check event was emitted
        let event = match client.stream_receiver().try_receive() {
            Some(crate::websocket::StreamItem::Event(event)) => Ok(event),
            other => Err(other),
        };

        assert!(matches!(
            event,
            Ok(ConnectionEvent::Disconnected {
                code: Some(1000),
                ..
            })
        ));
    }

    #[tokio::test]
    async fn test_force_close_sets_abnormal_code() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Manually set to Connected
        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Connected;
        }

        // Force close
        let result = client.force_close().await;
        assert!(result.is_ok());

        // State should be Closed with 1006
        let state = client.state_async().await;
        assert!(matches!(
            state,
            ConnectionState::Closed {
                code: Some(1006),
                ..
            }
        ));
    }

    #[tokio::test]
    async fn test_force_close_emits_event_with_1006() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Manually set to Connected
        {
            let mut state = write_state(&client.state);
            *state = ConnectionState::Connected;
        }

        // Force close
        let _ = client.force_close().await;

        // Check event was emitted with 1006
        let event = match client.stream_receiver().try_receive() {
            Some(crate::websocket::StreamItem::Event(event)) => Ok(event),
            other => Err(other),
        };

        assert!(matches!(
            event,
            Ok(ConnectionEvent::Disconnected {
                code: Some(1006),
                reason,
                ..
            }) if reason == "Force closed"
        ));
    }

    #[tokio::test]
    async fn test_disconnect_from_disconnected_state() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Client starts in Disconnected state
        let state = client.state_async().await;
        assert_eq!(state, ConnectionState::Disconnected);

        // Disconnect should succeed even when already disconnected
        let result = client.disconnect().await;
        assert!(result.is_ok());

        // State should now be Closed
        let state = client.state_async().await;
        assert!(matches!(state, ConnectionState::Closed { .. }));
    }

    #[tokio::test]
    async fn test_is_closed_after_disconnect() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Initially not closed
        assert!(!client.is_closed().await);

        // Disconnect
        let _ = client.disconnect().await;

        // Now should be closed
        assert!(client.is_closed().await);
    }

    #[tokio::test]
    async fn test_is_closed_after_force_close() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Initially not closed
        assert!(!client.is_closed().await);

        // Force close
        let _ = client.force_close().await;

        // Now should be closed
        assert!(client.is_closed().await);
    }

    #[tokio::test]
    async fn test_operations_fail_after_disconnect() {
        use crate::models::Channel;

        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        // Disconnect
        let _ = client.disconnect().await;

        // Subscribe should fail with ClientClosed
        let sub = StockSubscription::new(Channel::Trades, "2330");
        let result = client.subscribe(sub).await;
        assert!(matches!(result, Err(MarketDataError::ClientClosed)));

        // Reconnect should fail with ClientClosed
        let result = client.reconnect().await;
        assert!(matches!(result, Err(MarketDataError::ClientClosed)));

        // Connect should fail with ClientClosed
        let result = client.connect().await;
        assert!(matches!(result, Err(MarketDataError::ClientClosed)));
    }

    #[tokio::test]
    async fn test_closed_state_has_normal_closure_reason() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        let _ = client.disconnect().await;

        let state = client.state_async().await;
        if let ConnectionState::Closed { code, reason, .. } = state {
            assert_eq!(code, Some(1000));
            assert_eq!(reason, "Normal closure");
        } else {
            panic!("Expected Closed state");
        }
    }

    #[tokio::test]
    async fn test_force_closed_state_has_force_reason() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::new(config);

        let _ = client.force_close().await;

        let state = client.state_async().await;
        if let ConnectionState::Closed { code, reason, .. } = state {
            assert_eq!(code, Some(1006));
            assert_eq!(reason, "Force closed");
        } else {
            panic!("Expected Closed state");
        }
    }
}

/// A failed write ends the connection like a failed read (#97).
#[cfg(test)]
mod write_failure_tests {
    use super::*;
    use crate::websocket::channels::StockSubscription;
    use crate::websocket::{DisconnectIntent, StreamItem};
    use crate::AuthRequest;
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    const WAIT: Duration = Duration::from_secs(5);

    /// Server that authenticates every client, then neither reads nor closes:
    /// the client's read half keeps waiting whatever happens to its writes.
    async fn silent_server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        tokio::spawn(async move {
            let mut held_open = Vec::new();
            loop {
                let (tcp, _) = listener.accept().await.expect("accept");
                let mut ws = tokio_tungstenite::accept_async(tcp).await.expect("handshake");
                ws.next().await; // auth
                ws.send(Message::Text(r#"{"event":"authenticated"}"#.into()))
                    .await
                    .expect("authenticated");
                held_open.push(ws);
            }
        });
        url
    }

    async fn connected_client(reconnection: ReconnectionConfig) -> WebSocketClient {
        let url = silent_server().await;
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::with_reconnection_config(config, reconnection);
        client.connect().await.expect("connect");
        client
    }

    /// Reconnects, but not before the test has finished.
    fn slow_reconnect() -> ReconnectionConfig {
        ReconnectionConfig::new(5, Duration::from_secs(30), Duration::from_secs(30)).expect("valid")
    }

    /// Close the write half locally, so the next write fails while the read
    /// half has not noticed anything.
    async fn break_writes(client: &WebSocketClient) {
        let mut sink = client.ws_sink.lock().await;
        sink.as_mut().expect("sink").close().await.expect("close sink");
    }

    async fn write(client: &WebSocketClient) {
        client
            .subscribe(StockSubscription::new(Channel::Trades, "2330"))
            .await
            .expect("queued");
    }

    /// Next event, with the state read the moment it arrives.
    fn next_event(client: &WebSocketClient) -> Option<(ConnectionEvent, ConnectionState)> {
        let rx = client.stream_receiver();
        loop {
            match rx.receive_timeout(WAIT).expect("receive") {
                Some(StreamItem::Event(event)) => return Some((event, client.state())),
                Some(StreamItem::Message(_)) => continue,
                None => return None,
            }
        }
    }

    /// Nothing but messages is queued.
    fn assert_no_event(client: &WebSocketClient) {
        while let Some(item) = client.stream_receiver().try_receive() {
            assert!(matches!(item, StreamItem::Message(_)), "{item:?}");
        }
    }

    fn skip_handshake(client: &WebSocketClient) {
        for _ in 0..3 {
            let (event, _) = next_event(client).expect("handshake event");
            assert!(
                matches!(
                    event,
                    ConnectionEvent::Connecting
                        | ConnectionEvent::Connected
                        | ConnectionEvent::Authenticated { .. }
                ),
                "{event:?}"
            );
        }
    }

    fn expect_write_error(client: &WebSocketClient) {
        match next_event(client) {
            Some((ConnectionEvent::Error(info), _)) => {
                assert!(info.message.starts_with("WebSocket write error: "), "{info:?}");
            }
            other => panic!("expected Error, got {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn failed_write_without_reconnect_closes_the_connection() {
        let client = connected_client(ReconnectionConfig::disabled()).await;
        skip_handshake(&client);

        break_writes(&client).await;
        write(&client).await;

        expect_write_error(&client);
        let (event, state) = next_event(&client).expect("Disconnected");
        let ConnectionEvent::Disconnected { code, reason, intent, will_reconnect } = event else {
            panic!("expected Disconnected, got {event:?}");
        };
        assert_eq!((code, intent, will_reconnect), (None, DisconnectIntent::Network, false));
        assert!(reason.starts_with("WebSocket write error: "), "{reason}");
        let closed = ConnectionState::Closed { code, reason, intent };
        assert_eq!(state, closed, "state matches the report when it arrives");

        // A later close keeps the reported state and reports nothing (#93).
        client.disconnect().await.expect("disconnect");
        client.force_close().await.expect("force_close");
        assert_eq!(client.state(), closed);
        assert_no_event(&client);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn failed_write_with_reconnect_leaves_connected_and_reconnects() {
        let client = connected_client(slow_reconnect()).await;
        skip_handshake(&client);

        break_writes(&client).await;
        write(&client).await;

        expect_write_error(&client);
        let (event, state) = next_event(&client).expect("Disconnected");
        assert!(
            matches!(
                event,
                ConnectionEvent::Disconnected {
                    code: None,
                    intent: DisconnectIntent::Network,
                    will_reconnect: true,
                    ..
                }
            ),
            "{event:?}"
        );
        assert_ne!(state, ConnectionState::Connected);
        let (event, _) = next_event(&client).expect("Reconnecting");
        assert!(matches!(event, ConnectionEvent::Reconnecting { attempt: 1 }), "{event:?}");

        client.force_close().await.expect("force_close");
    }

    /// While frames that arrived before the failed write are still waited for,
    /// the caller's `disconnect()`, `force_close()` or `reconnect()` does not
    /// wait with it, and the failed write is not reported (#574).
    #[tokio::test(flavor = "multi_thread")]
    async fn ending_the_connection_after_a_failed_write_does_not_wait_for_more_frames() {
        for how in ["disconnect", "force_close", "reconnect"] {
            let client = connected_client(slow_reconnect()).await;
            skip_handshake(&client);
            break_writes(&client).await;
            let started = tokio::time::Instant::now();
            write(&client).await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_no_event(&client);

            match how {
                "disconnect" => client.disconnect().await,
                "force_close" => client.force_close().await,
                _ => client.reconnect().await,
            }
            .expect(how);
            let took = started.elapsed();
            assert!(took < crate::websocket::inbound::WRITE_FAILURE_DRAIN_TIME, "{how}: {took:?}");
            if how == "reconnect" {
                skip_handshake(&client);
            } else {
                let (event, _) = next_event(&client).expect("Disconnected");
                let by_client =
                    matches!(event, ConnectionEvent::Disconnected { intent: DisconnectIntent::Client, .. });
                assert!(by_client, "{how}: {event:?}");
            }
            assert_no_event(&client);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn failed_write_during_shutdown_is_reported_as_the_client_close() {
        let client = connected_client(ReconnectionConfig::disabled()).await;
        skip_handshake(&client);

        client.shutdown_requested.store(true, std::sync::atomic::Ordering::SeqCst);
        break_writes(&client).await;
        // As queued before the close began: a `subscribe()` is refused by now.
        client.enqueue_write("{}".to_string()).await.expect("queued");
        // The dispatch task takes the failure and exits without a report.
        tokio::time::timeout(WAIT, async {
            while client.dispatch_task_running().await {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("dispatch task exits");
        assert_no_event(&client);

        client.disconnect().await.expect("disconnect");
        let (event, _) = next_event(&client).expect("Disconnected");
        assert!(
            matches!(
                event,
                ConnectionEvent::Disconnected { intent: DisconnectIntent::Client, .. }
            ),
            "{event:?}"
        );
        assert_no_event(&client);
    }

    /// Server that authenticates one client, then sends `Close(1000, "bye")`
    /// (a close the reconnect policy does not retry) when `close` fires. A
    /// plain thread, so it runs while the test's runtime thread is blocked.
    fn closing_server() -> (String, std::sync::mpsc::Sender<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        let (close, close_rx) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let (tcp, _) = listener.accept().expect("accept");
            let mut ws = tungstenite::accept(tcp).expect("handshake");
            ws.read().expect("auth");
            ws.send(tungstenite::Message::Text(r#"{"event":"authenticated"}"#.into()))
                .expect("authenticated");
            let _ = close_rx.recv();
            let frame = tungstenite::protocol::CloseFrame {
                code: 1000.into(),
                reason: "bye".into(),
            };
            let _ = ws.close(Some(frame));
            let _ = ws.flush();
            // Hold the socket open until the test ends.
            let _ = close_rx.recv();
        });
        (url, close)
    }

    /// The server's Close already sits in the socket when the write fails:
    /// the close is reported with its code and reason, and the reconnect
    /// decision follows that code, not the write failure's.
    #[tokio::test(flavor = "current_thread")]
    async fn failed_write_does_not_hide_a_close_already_received() {
        let (url, close) = closing_server();
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::with_reconnection_config(config, slow_reconnect());
        client.connect().await.expect("connect");
        skip_handshake(&client);

        break_writes(&client).await;
        close.send(()).expect("server closes");
        // Block the only runtime thread until the Close has arrived, so the
        // dispatch task has not seen it when the writer fails.
        std::thread::sleep(Duration::from_millis(200));
        write(&client).await;

        let rx = client.stream_receiver();
        let deadline = tokio::time::Instant::now() + WAIT;
        let (event, state) = loop {
            match rx.try_receive() {
                Some(StreamItem::Event(event @ ConnectionEvent::Disconnected { .. })) => {
                    break (event, client.state());
                }
                Some(_) => continue,
                None => {
                    assert!(tokio::time::Instant::now() < deadline, "no Disconnected");
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        };
        assert_eq!(
            event,
            ConnectionEvent::Disconnected {
                code: Some(1000),
                reason: "bye".to_string(),
                intent: DisconnectIntent::Server,
                will_reconnect: false,
            }
        );
        let closed = ConnectionState::Closed {
            code: Some(1000),
            reason: "bye".to_string(),
            intent: DisconnectIntent::Server,
        };
        assert_eq!(state, closed);

        // No reconnect follows.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_no_event(&client);
        assert_eq!(client.state(), closed);
        drop(close);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn failed_write_after_dispatch_stopped_is_still_reported_as_error() {
        let client = connected_client(ReconnectionConfig::disabled()).await;
        skip_handshake(&client);

        client.stop_dispatch_task().await;
        break_writes(&client).await;
        write(&client).await;

        expect_write_error(&client);
        assert_eq!(client.state(), ConnectionState::Connected, "nothing to report the close");
    }

    /// Text frames received after authentication, per connection in accept order.
    type Received = Arc<std::sync::Mutex<Vec<Vec<String>>>>;

    /// Server that authenticates every connection and records the text
    /// frames each one sends afterwards. Keeps reading, so writes succeed.
    async fn recording_server() -> (String, Received) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        let received: Received = Arc::default();
        let log = Arc::clone(&received);
        tokio::spawn(async move {
            loop {
                let (tcp, _) = listener.accept().await.expect("accept");
                let index = {
                    let mut log = log.lock().unwrap();
                    log.push(Vec::new());
                    log.len() - 1
                };
                let log = Arc::clone(&log);
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(tcp).await.expect("handshake");
                    ws.next().await; // auth
                    ws.send(Message::Text(r#"{"event":"authenticated"}"#.into()))
                        .await
                        .expect("authenticated");
                    while let Some(Ok(msg)) = ws.next().await {
                        if let Message::Text(text) = msg {
                            log.lock().unwrap()[index].push(text.to_string());
                        }
                    }
                });
            }
        });
        (url, received)
    }

    /// Frames still queued for a replaced connection never reach the new
    /// one (#105).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn reconnect_does_not_write_old_frames_to_the_new_connection() {
        const ROUNDS: usize = 30;
        let (url, received) = recording_server().await;
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        let client =
            WebSocketClient::with_reconnection_config(config, ReconnectionConfig::disabled());
        client.connect().await.expect("connect");

        for round in 0..ROUNDS {
            // Keep this connection's writer busy until it is stopped.
            let old_tx = client.write_tx.lock().await.clone().expect("writer");
            let pump = tokio::spawn(async move {
                while old_tx.send(format!("old-{round}")).await.is_ok() {}
            });
            tokio::time::sleep(Duration::from_millis(5)).await;
            client.reconnect().await.expect("reconnect");
            tokio::time::timeout(WAIT, pump).await.expect("old writer stops").expect("pump");
        }
        client.send_text("fresh").await.expect("queued");

        let deadline = tokio::time::Instant::now() + WAIT;
        while !received.lock().unwrap().get(ROUNDS).is_some_and(|f| f.iter().any(|f| f == "fresh")) {
            assert!(tokio::time::Instant::now() < deadline, "fresh frame not received");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let received = received.lock().unwrap().clone();
        for (conn, frames) in received.iter().enumerate() {
            let own = format!("old-{conn}");
            let foreign: Vec<_> =
                frames.iter().filter(|f| **f != own && *f != "fresh").collect();
            assert!(foreign.is_empty(), "connection {conn} received {foreign:?}");
        }
        client.force_close().await.expect("force_close");
    }

    /// Server that authenticates one client, then drops the connection when
    /// `drop_it` fires, sending `last` first if given. Later connections are
    /// accepted and never answered.
    async fn dropping_server(last: Option<&'static str>) -> (String, tokio::sync::oneshot::Sender<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        let (drop_it, dropped) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("accept");
            let mut ws = tokio_tungstenite::accept_async(tcp).await.expect("handshake");
            ws.next().await; // auth
            ws.send(Message::Text(r#"{"event":"authenticated"}"#.into()))
                .await
                .expect("authenticated");
            let _ = dropped.await;
            if let Some(last) = last {
                ws.send(Message::Text(last.into())).await.expect("last frame");
            }
            drop(ws);
            std::future::pending::<()>().await;
        });
        (url, drop_it)
    }

    /// Drop the connection on the server, then try to write on it: once the
    /// close is reported, no `Error` follows (#105).
    async fn assert_lost_connection_write_is_silent(reconnection: ReconnectionConfig) {
        let will = reconnection.enabled;
        let (url, drop_it) = dropping_server(None).await;
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::with_reconnection_config(config, reconnection);
        client.connect().await.expect("connect");
        skip_handshake(&client);

        drop_it.send(()).expect("server drops the connection");
        loop {
            match next_event(&client) {
                Some((ConnectionEvent::Error(_), _)) => {}
                Some((ConnectionEvent::Disconnected { intent, will_reconnect, .. }, _)) => {
                    assert_eq!((intent, will_reconnect), (DisconnectIntent::Network, will));
                    break;
                }
                other => panic!("expected Disconnected, got {other:?}"),
            }
        }
        if will {
            let (event, _) = next_event(&client).expect("Reconnecting");
            assert!(matches!(event, ConnectionEvent::Reconnecting { attempt: 1 }), "{event:?}");
        } else {
            // The dispatch task is gone, and with it the writer's receiver.
            tokio::time::timeout(WAIT, async {
                while client.dispatch_task_running().await {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("dispatch task exits");
        }

        // The lost connection's writer is gone, or going: nothing is written
        // on it any more, and nothing fails unasked (#573).
        client.send_text("late").await.expect_err("queued on a lost connection");
        tokio::time::sleep(Duration::from_millis(300)).await;

        assert_no_event(&client);
        client.force_close().await.expect("force_close");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn failed_write_while_reconnecting_is_not_reported() {
        assert_lost_connection_write_is_silent(slow_reconnect()).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn failed_write_after_the_connection_closed_is_not_reported() {
        assert_lost_connection_write_is_silent(ReconnectionConfig::disabled()).await;
    }

    /// A probe that cannot be queued — the write path is stuck — still
    /// gets its verdict on time: the connection is declared dead at
    /// `idle_probe_after + probe_timeout` (#150).
    #[tokio::test(flavor = "multi_thread")]
    async fn stuck_write_path_does_not_hold_the_probe_verdict_back() {
        const IDLE: Duration = Duration::from_millis(200);
        const PROBE_TIMEOUT: Duration = Duration::from_millis(200);
        let (url, received) = recording_server().await;
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        let health = HealthCheckConfig {
            probe_enabled: true,
            idle_probe_after: Some(IDLE),
            probe_timeout: Some(PROBE_TIMEOUT),
            ..HealthCheckConfig::default()
        };
        let client =
            WebSocketClient::with_full_config(config, ReconnectionConfig::disabled(), health);
        client.connect().await.expect("connect");

        // A full queue nobody drains stands in for a writer stuck on the sink.
        let (stuck_tx, _stuck_rx) = tokio_mpsc::channel(1);
        stuck_tx.try_send("filler".to_string()).expect("fill");
        *client.write_tx.lock().await = Some(stuck_tx);
        let started = std::time::Instant::now();

        let receiver = client.stream_receiver();
        let timeout = tokio::task::spawn_blocking(move || loop {
            match receiver.receive_timeout(Duration::from_secs(5)) {
                Ok(Some(StreamItem::Event(ConnectionEvent::HeartbeatTimeout { elapsed }))) => {
                    return Some(elapsed);
                }
                Ok(Some(_)) => continue,
                _ => return None,
            }
        })
        .await
        .expect("reader");

        assert_eq!(timeout, Some(IDLE + PROBE_TIMEOUT));
        assert!(started.elapsed() < Duration::from_secs(2), "took {:?}", started.elapsed());
        assert!(received.lock().unwrap()[0].is_empty(), "the probe got out");
    }

    /// `force_close()` sets `shutdown_requested` and then reports the
    /// client's close; the dispatch task can read the flag before and
    /// report after. Its report must then be held back (#159). Reporting
    /// the close without the flag replays that interleaving: what the task
    /// sees is exactly the flag unset and the close reported.
    async fn assert_nothing_follows_the_client_s_close(
        client: WebSocketClient,
        fail: impl FnOnce(),
    ) {
        skip_handshake(&client);
        client
            .stream
            .client_closed(&client.state, 1006, "Force closed".into());
        let closed = client.state();
        let (event, _) = next_event(&client).expect("the client's close");
        assert!(
            matches!(
                event,
                ConnectionEvent::Disconnected { intent: DisconnectIntent::Client, will_reconnect: false, .. }
            ),
            "{event:?}"
        );

        fail();
        tokio::time::timeout(WAIT, async {
            while client.dispatch_task_running().await {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("dispatch task exits");

        assert_no_event(&client);
        assert_eq!(client.state(), closed);
        client.force_close().await.expect("force_close");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn heartbeat_timeout_after_the_client_s_close_is_reported_is_not_reported() {
        let url = silent_server().await;
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        let health = HealthCheckConfig {
            heartbeat_timeout: Duration::from_millis(300),
            ..HealthCheckConfig::default()
        };
        let client =
            WebSocketClient::with_full_config(config, ReconnectionConfig::disabled(), health);
        client.connect().await.expect("connect");
        assert_nothing_follows_the_client_s_close(client, || {}).await;
    }

    /// Report the client's close, then have the server send `last`, if
    /// given, and drop the connection.
    async fn assert_nothing_follows_the_client_s_close_dropped(last: Option<&'static str>) {
        let (url, drop_it) = dropping_server(last).await;
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::with_full_config(
            config,
            ReconnectionConfig::disabled(),
            HealthCheckConfig::disabled(),
        );
        client.connect().await.expect("connect");
        assert_nothing_follows_the_client_s_close(client, || {
            drop_it.send(()).expect("server drops the connection");
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn transport_error_after_the_client_s_close_is_reported_is_not_reported() {
        assert_nothing_follows_the_client_s_close_dropped(None).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn deserialize_error_after_the_client_s_close_is_reported_is_not_reported() {
        assert_nothing_follows_the_client_s_close_dropped(Some("not json")).await;
    }

    /// A client with two subscriptions made before `connect()`, against a
    /// server recording what each connection sends.
    async fn early_client() -> (Arc<WebSocketClient>, Received) {
        let (url, received) = recording_server().await;
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        let client =
            WebSocketClient::with_reconnection_config(config, ReconnectionConfig::disabled());
        for channel in [Channel::Trades, Channel::Books] {
            client
                .subscribe(StockSubscription::new(channel, "2330"))
                .await
                .expect("subscribe");
        }
        (Arc::new(client), received)
    }

    /// `connect()` on its own task, held once its connection is installed.
    async fn connect_held_installed(
        client: &Arc<WebSocketClient>,
    ) -> (JoinHandle<Result<(), MarketDataError>>, oneshot::Sender<()>) {
        let (reached, resume) = client.waiters.installed.arm();
        let connecting = Arc::clone(client);
        let connect = tokio::spawn(async move { connecting.connect().await });
        timeout(WAIT, reached).await.expect("held in time").expect("held");
        (connect, resume)
    }

    /// Wait until `connection` has sent `count` frames.
    async fn frames_from(received: &Received, connection: usize, count: usize) -> Vec<String> {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let frames = received.lock().unwrap().get(connection).cloned().unwrap_or_default();
            if frames.len() >= count {
                return frames;
            }
            assert!(tokio::time::Instant::now() < deadline, "got only {frames:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// A `disconnect()` or `force_close()` that arrives while a `connect()`
    /// with stored subscriptions is finishing adds no `Error` (#407).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn closing_as_the_stored_subscriptions_are_sent_reports_no_error() {
        for force in [false, true] {
            let (client, _received) = early_client().await;
            let (connect, resume) = connect_held_installed(&client).await;
            let closing = Arc::clone(&client);
            let close = tokio::spawn(async move {
                if force {
                    closing.force_close().await
                } else {
                    closing.disconnect().await
                }
            });
            while !client.stopping() {
                tokio::task::yield_now().await;
            }
            resume.send(()).expect("connect is held");
            connect.await.expect("connect task").expect("connect");
            close.await.expect("close task").expect("close");

            let events: Vec<ConnectionEvent> =
                std::iter::from_fn(|| client.stream_receiver().try_receive())
                    .filter_map(|item| match item {
                        StreamItem::Event(event) => Some(event),
                        _ => None,
                    })
                    .collect();
            assert!(
                matches!(
                    events[..],
                    [
                        ConnectionEvent::Connecting,
                        ConnectionEvent::Connected,
                        ConnectionEvent::Authenticated { .. },
                        ConnectionEvent::Disconnected { intent: DisconnectIntent::Client, .. },
                    ]
                ),
                "force {force}: {events:?}"
            );
        }
    }

    /// A `connect()` dropped once the client reads `Connected` has already
    /// queued every stored subscription (#407).
    #[tokio::test(flavor = "multi_thread")]
    async fn dropping_connect_once_connected_loses_no_subscription() {
        let (client, received) = early_client().await;
        let (connect, _resume) = connect_held_installed(&client).await;
        connect.abort();
        assert!(connect.await.expect_err("aborted").is_cancelled());

        assert_eq!(client.state(), ConnectionState::Connected);
        let frames = frames_from(&received, 0, 2).await;
        assert!(frames[0].contains("trades") && frames[1].contains("books"), "{frames:?}");
        client.force_close().await.expect("force_close");
    }

    /// A `connect()` dropped before that has installed nothing; the next one
    /// sends every stored subscription (#407).
    #[tokio::test(flavor = "multi_thread")]
    async fn dropping_connect_before_connected_leaves_them_for_the_next() {
        let (client, received) = early_client().await;
        // Holds `connect()` inside the writer's installation.
        let slot = client.writer_handle.lock().await;
        let connecting = Arc::clone(&client);
        let connect = tokio::spawn(async move { connecting.connect().await });
        timeout(WAIT, async {
            while client.write_tx.try_lock().is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("connect reaches the writer");
        connect.abort();
        assert!(connect.await.expect_err("aborted").is_cancelled());
        drop(slot);
        assert_ne!(client.state(), ConnectionState::Connected);

        client.connect().await.expect("connect");
        let frames = frames_from(&received, 1, 2).await;
        assert!(frames[0].contains("trades") && frames[1].contains("books"), "{frames:?}");
        client.force_close().await.expect("force_close");
    }
}

/// `disconnect()` during an auto-reconnect stops it promptly (#110).
#[cfg(test)]
mod disconnect_during_reconnect_tests {
    use super::*;
    use crate::websocket::aio::writer::start_writer;
    use crate::websocket::StreamItem;
    use crate::AuthRequest;
    use futures_util::{SinkExt, StreamExt};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;
    use tokio::time::Instant;
    use tokio_tungstenite::tungstenite::Message;

    const WAIT: Duration = Duration::from_secs(5);
    /// Well under the drain budget `disconnect()` would otherwise wait out.
    const PROMPT: Duration = Duration::from_secs(1);

    /// What the server does with connections after the first.
    #[derive(Clone, Copy)]
    enum Later {
        /// Accept, never answer the auth frame.
        NeverAuthenticate,
        /// Authenticate, then keep reading, so a Close is answered.
        AuthenticateAndServe,
    }

    /// Server that authenticates the first connection and drops it when
    /// `drop_it` fires; later connections are handled as `later` says.
    /// Returns the URL and the number of connections accepted.
    async fn server(later: Later) -> (String, Arc<AtomicUsize>, oneshot::Sender<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        let accepted = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&accepted);
        let (drop_it, dropped) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let mut dropped = Some(dropped);
            loop {
                let Ok((tcp, _)) = listener.accept().await else { return };
                let first = count.fetch_add(1, Ordering::SeqCst) == 0;
                let dropped = dropped.take();
                tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else { return };
                    ws.next().await; // auth
                    if !first && matches!(later, Later::NeverAuthenticate) {
                        std::future::pending::<()>().await;
                    }
                    let authenticated = r#"{"event":"authenticated"}"#;
                    if ws.send(Message::Text(authenticated.into())).await.is_err() {
                        return;
                    }
                    match dropped {
                        Some(dropped) => {
                            let _ = dropped.await;
                        }
                        None => while let Some(Ok(_)) = ws.next().await {},
                    }
                });
            }
        });
        (url, accepted, drop_it)
    }

    async fn client(url: String, delay: Duration) -> WebSocketClient {
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        let reconnection = ReconnectionConfig::new(u32::MAX, delay, delay).expect("valid");
        let client = WebSocketClient::with_reconnection_config(config, reconnection);
        client.connect().await.expect("connect");
        client
    }

    /// Wait for an event matching `wanted`, skipping everything else.
    fn wait_for(client: &WebSocketClient, wanted: impl Fn(&ConnectionEvent) -> bool) {
        let rx = client.stream_receiver();
        let deadline = std::time::Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match rx.receive_timeout(left).expect("receive") {
                Some(StreamItem::Event(event)) if wanted(&event) => return,
                Some(_) => continue,
                None => panic!("event not received"),
            }
        }
    }

    /// `disconnect()` returns promptly, the client is closed with no writer
    /// left, and no connection attempt is started afterwards.
    ///
    /// Attempts are counted on the client, not as connections the server
    /// accepted: an attempt `disconnect()` gives up may already have
    /// completed its TCP handshake, and a busy server task can accept it
    /// only after `disconnect()` has returned, though the client has closed
    /// it without sending its auth frame (#365).
    async fn assert_disconnect_stops_reconnecting(client: &WebSocketClient) {
        let started = Instant::now();
        client.disconnect().await.expect("disconnect");
        let elapsed = started.elapsed();
        assert!(elapsed < PROMPT, "disconnect took {elapsed:?}");

        assert!(client.is_closed().await);
        assert!(client.write_tx.lock().await.is_none(), "writer sender left");
        assert!(client.writer_handle.lock().await.is_none(), "writer task left");
        let attempts = || client.waiters.reconnect_attempts.load(Ordering::SeqCst);
        let started = attempts();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(attempts(), started, "reconnect attempted after disconnect");
        assert!(client.is_closed().await, "state rewritten after disconnect");
    }

    /// A reconnect that authenticates once shutdown was requested leaves the
    /// current writer in place.
    #[tokio::test(flavor = "multi_thread")]
    async fn writer_is_not_installed_once_shutdown_was_requested() {
        let (url, _accepted, _drop_it) = server(Later::NeverAuthenticate).await;
        let client = client(url.clone(), Duration::from_secs(30)).await;
        let tcp = tokio::net::TcpStream::connect(url.trim_start_matches("ws://").trim_end_matches('/')).await.expect("connect");
        let tcp = tokio_tungstenite::MaybeTlsStream::Plain(crate::websocket::aio::socket::Socket::new(tcp));
        let (ws, _) = tokio_tungstenite::client_async(&url, tcp).await.expect("connect");
        let (write_half, _read) = split(ws);
        let current = client.write_tx.lock().await.clone().expect("writer");
        let generation = client.writers.generation.load(Ordering::SeqCst);

        client.shutdown_requested.store(true, Ordering::SeqCst);
        let started = start_writer(
            write_half,
            &client.ws_sink,
            &client.write_tx,
            &client.writer_handle,
            &client.writers,
            client.stream.clone(),
            Some(&client.shutdown_requested),
        )
        .await;

        assert!(started.is_none());
        let slot = client.write_tx.lock().await.clone().expect("writer kept");
        assert!(slot.same_channel(&current), "writer replaced");
        assert_eq!(client.writers.generation.load(Ordering::SeqCst), generation);
        assert!(!current.is_closed(), "current writer stopped");
        client.force_close().await.expect("force_close");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_during_reconnect_backoff_returns_promptly() {
        let (url, accepted, drop_it) = server(Later::NeverAuthenticate).await;
        let client = client(url, Duration::from_secs(30)).await;

        drop_it.send(()).expect("server drops the connection");
        wait_for(&client, |e| matches!(e, ConnectionEvent::Reconnecting { .. }));

        assert_disconnect_stops_reconnecting(&client).await;
        assert_eq!(accepted.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_while_reconnect_authenticates_returns_promptly() {
        let (url, accepted, drop_it) = server(Later::NeverAuthenticate).await;
        let client = client(url, Duration::from_millis(100)).await;
        // The first connection's `Connected`.
        wait_for(&client, |e| matches!(e, ConnectionEvent::Connected));

        drop_it.send(()).expect("server drops the connection");
        wait_for(&client, |e| matches!(e, ConnectionEvent::Connected));

        assert_disconnect_stops_reconnecting(&client).await;
        assert_eq!(accepted.load(Ordering::SeqCst), 2);
    }

    /// `disconnect()` spread over a reconnect that succeeds: during the
    /// backoff, while connecting, or right after it has authenticated.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn disconnect_racing_reconnects_returns_promptly() {
        const ROUNDS: u64 = 10;
        for round in 0..ROUNDS {
            let (url, _accepted, drop_it) = server(Later::AuthenticateAndServe).await;
            let client = client(url, Duration::from_millis(100)).await;
            drop_it.send(()).expect("server drops the connection");
            wait_for(&client, |e| matches!(e, ConnectionEvent::Reconnecting { .. }));
            // Spread the call over a reconnect cycle (~100ms backoff).
            tokio::time::sleep(Duration::from_millis(80 + round * 6)).await;

            assert_disconnect_stops_reconnecting(&client).await;
        }
    }
}

/// `disconnect()` / `force_close()` while `connect()` is still establishing
/// the connection (#121).
#[cfg(test)]
mod connect_abort_tests {
    use super::*;
    use crate::websocket::{DisconnectIntent, StreamItem};
    use crate::AuthRequest;
    use futures_util::StreamExt;
    use std::sync::atomic::Ordering;
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;
    use tokio_tungstenite::tungstenite::Message;

    /// Far below the 10s auth timeout, so a pass means `connect()` was woken.
    const PROMPT: Duration = Duration::from_secs(3);

    /// What the server saw after the client's auth frame.
    #[derive(Debug, PartialEq)]
    enum Seen {
        CloseFrame,
        Eof,
    }

    /// Server that reads the auth frame, reports it on `authing`, answers
    /// with `verdict` once `answer` fires (never if it is dropped), then
    /// reports how the client ended the connection.
    async fn auth_server(
        verdict: &'static str,
    ) -> (String, oneshot::Receiver<()>, oneshot::Sender<()>, oneshot::Receiver<Seen>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        let (authing_tx, authing) = oneshot::channel();
        let (answer, answer_rx) = oneshot::channel::<()>();
        let (seen_tx, seen) = oneshot::channel();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("accept");
            let mut ws = tokio_tungstenite::accept_async(tcp).await.expect("handshake");
            ws.next().await; // auth
            let _ = authing_tx.send(());
            let frame = tokio::select! {
                Ok(()) = answer_rx => {
                    let _ = ws.send(Message::Text(verdict.into())).await;
                    ws.next().await
                }
                frame = ws.next() => frame,
            };
            let _ = seen_tx.send(match frame {
                Some(Ok(Message::Close(_))) => Seen::CloseFrame,
                Some(Ok(other)) => panic!("unexpected frame {other:?}"),
                _ => Seen::Eof,
            });
        });
        (url, authing, answer, seen)
    }

    fn client(url: String) -> Arc<WebSocketClient> {
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        Arc::new(WebSocketClient::with_reconnection_config(
            config,
            ReconnectionConfig::disabled(),
        ))
    }

    fn spawn_connect(
        client: &Arc<WebSocketClient>,
    ) -> JoinHandle<Result<(), MarketDataError>> {
        let client = Arc::clone(client);
        tokio::spawn(async move { client.connect().await })
    }

    async fn aborted(connect: JoinHandle<Result<(), MarketDataError>>) {
        let result = timeout(PROMPT, connect).await.expect("connect returns promptly");
        let err = result.expect("join").expect_err("connect is aborted");
        assert!(matches!(err, MarketDataError::ConnectionAborted), "{err:?}");
        assert_eq!(err.to_error_code(), 2010);
    }

    /// Every queued event, in order.
    fn events(client: &WebSocketClient) -> Vec<ConnectionEvent> {
        let rx = client.stream_receiver();
        let mut events = Vec::new();
        while let Some(item) = rx.try_receive() {
            if let StreamItem::Event(event) = item {
                events.push(event);
            }
        }
        events
    }

    fn assert_client_closed(client: &WebSocketClient, code: u16) {
        assert!(
            matches!(
                client.state(),
                ConnectionState::Closed { code: Some(c), intent: DisconnectIntent::Client, .. }
                    if c == code
            ),
            "{:?}",
            client.state()
        );
    }

    /// Nothing of the given-up connection is left installed.
    async fn assert_nothing_installed(client: &WebSocketClient) {
        assert!(client.write_tx.lock().await.is_none());
        assert!(client.ws_sink.lock().await.is_none());
        assert!(client.dispatch_handle.lock().await.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_while_authenticating_aborts_connect_and_closes_the_socket() {
        let (url, authing, _answer, seen) = auth_server(r#"{"event":"authenticated"}"#).await;
        let client = client(url);
        let connect = spawn_connect(&client);
        authing.await.expect("auth frame sent");

        client.disconnect().await.expect("disconnect");

        aborted(connect).await;
        assert_eq!(timeout(PROMPT, seen).await.expect("seen").expect("seen"), Seen::CloseFrame);
        assert_client_closed(&client, 1000);
        assert_nothing_installed(&client).await;
        let events = events(&client);
        assert!(
            matches!(
                events.as_slice(),
                [
                    ConnectionEvent::Connecting,
                    ConnectionEvent::Connected,
                    ConnectionEvent::Disconnected { intent: DisconnectIntent::Client, .. },
                ]
            ),
            "{events:?}"
        );
        assert!(!client.is_connected().await);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn force_close_while_authenticating_aborts_connect() {
        let (url, authing, _answer, seen) = auth_server(r#"{"event":"authenticated"}"#).await;
        let client = client(url);
        let connect = spawn_connect(&client);
        authing.await.expect("auth frame sent");

        client.force_close().await.expect("force_close");

        aborted(connect).await;
        assert_eq!(timeout(PROMPT, seen).await.expect("seen").expect("seen"), Seen::CloseFrame);
        assert_client_closed(&client, 1006);
        assert_nothing_installed(&client).await;
    }

    /// The verdict arrives after shutdown was requested but before
    /// `connect()` was woken: authenticated or not, the connection is given
    /// up and closed, and reported neither as authenticated nor rejected.
    #[tokio::test(flavor = "multi_thread")]
    async fn verdict_after_shutdown_request_is_not_installed() {
        for verdict in [
            r#"{"event":"authenticated"}"#,
            r#"{"event":"error","code":1000,"data":{"message":"Invalid authentication credentials"}}"#,
        ] {
            let (url, authing, answer, seen) = auth_server(verdict).await;
            let client = client(url);
            let connect = spawn_connect(&client);
            authing.await.expect("auth frame sent");

            // The flag alone, without the wake-up `disconnect()` sends.
            client.shutdown_requested.store(true, Ordering::SeqCst);
            answer.send(()).expect("answer");

            aborted(connect).await;
            assert_eq!(
                timeout(PROMPT, seen).await.expect("seen").expect("seen"),
                Seen::CloseFrame,
                "{verdict}"
            );
            assert_nothing_installed(&client).await;
            let events = events(&client);
            assert!(
                matches!(events.as_slice(), [ConnectionEvent::Connecting, ConnectionEvent::Connected]),
                "{verdict}: {events:?}"
            );

            client.disconnect().await.expect("disconnect");
            assert_client_closed(&client, 1000);
        }
    }

    /// The server accepts TCP but never completes the WebSocket upgrade.
    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_while_opening_the_socket_aborts_connect() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        let (accepted_tx, accepted) = oneshot::channel();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("accept");
            let _ = accepted_tx.send(());
            let _held_open = tcp;
            std::future::pending::<()>().await;
        });
        let client = client(url);
        let connect = spawn_connect(&client);
        accepted.await.expect("accepted");

        client.disconnect().await.expect("disconnect");

        aborted(connect).await;
        assert_client_closed(&client, 1000);
        let events = events(&client);
        assert!(
            matches!(
                events.as_slice(),
                [
                    ConnectionEvent::Connecting,
                    ConnectionEvent::Disconnected { intent: DisconnectIntent::Client, .. },
                ]
            ),
            "{events:?}"
        );
    }

    /// Shutdown already requested once `connect()` is past its closed check
    /// (`disconnect()` completing in between): nothing is written. The flag
    /// is set before the call, which that check does not read, so no timing
    /// is involved.
    #[tokio::test(flavor = "multi_thread")]
    async fn shutdown_requested_before_connect_starts_leaves_the_state_alone() {
        let (url, _authing, _answer, _seen) = auth_server(r#"{"event":"authenticated"}"#).await;
        let client = client(url);
        client.shutdown_requested.store(true, Ordering::SeqCst);

        aborted(spawn_connect(&client)).await;
        assert_eq!(client.state(), ConnectionState::Disconnected);
        assert!(events(&client).is_empty());
    }

    /// Closing the given-up socket can take `connect()` up to
    /// `ABORTED_CLOSE_TIMEOUT`; `disconnect()` does not wait for that, so a
    /// short budget is kept. The server reads one byte of the auth frame (so
    /// the client has built it and is writing) and no more: the frame, far
    /// larger than the socket buffers, is still being written when
    /// `connect()` is woken, and the Close frame queued behind it cannot be
    /// sent.
    #[tokio::test(flavor = "multi_thread")]
    async fn short_shutdown_budget_is_kept_while_connect_closes_its_socket() {
        const BUDGET: Duration = Duration::from_millis(100);
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        let (writing_tx, writing) = oneshot::channel();
        tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let (tcp, _) = listener.accept().await.expect("accept");
            let mut ws = tokio_tungstenite::accept_async(tcp).await.expect("handshake");
            ws.get_mut().read_exact(&mut [0u8; 1]).await.expect("auth frame starts");
            let _ = writing_tx.send(());
            std::future::pending::<()>().await;
        });
        let key = "k".repeat(32 * 1024 * 1024);
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key(key));
        let client = Arc::new(WebSocketClient::with_reconnection_config(
            config,
            ReconnectionConfig::disabled(),
        ));
        let connect = spawn_connect(&client);
        writing.await.expect("auth frame being written");

        let started = std::time::Instant::now();
        client.shutdown_with_timeout(BUDGET).await.expect("shutdown");
        let elapsed = started.elapsed();

        assert!(elapsed < ABORTED_CLOSE_TIMEOUT - BUDGET, "took {elapsed:?}");
        assert_client_closed(&client, 1000);
        aborted(connect).await;
    }
}

/// A `connect()` during an automatic reconnect waits for its outcome, and
/// `wait_connected()` (#230).
#[cfg(test)]
mod connect_during_reconnect_tests {
    use super::*;
    use crate::errors::error_code;
    use crate::websocket::aio::connect_wait::ReconnectEnd;
    use crate::websocket::channels::StockSubscription;
    use crate::websocket::StreamItem;
    use crate::AuthRequest;
    use futures_util::{SinkExt, StreamExt};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;

    const WAIT: Duration = Duration::from_secs(5);
    /// Long enough for a waiter that should not return to have returned.
    const SETTLE: Duration = Duration::from_millis(200);

    /// What the server does with connections after the first.
    #[derive(Clone, Copy, Debug)]
    enum Later {
        /// Authenticate, then record the frames received.
        Serve,
        /// Reject the credentials.
        Reject,
        /// Close the TCP connection before the WebSocket handshake.
        Refuse,
    }

    /// Text frames received after authentication, per connection in accept order.
    type Received = Arc<std::sync::Mutex<Vec<Vec<String>>>>;

    struct Server {
        url: String,
        accepted: Arc<AtomicUsize>,
        received: Received,
        drop_first: Option<oneshot::Sender<()>>,
    }

    impl Server {
        /// Drop the first connection without a Close frame.
        fn drop_first(&mut self) {
            let _ = self.drop_first.take().expect("first connection").send(());
        }

        fn frames(&self, connection: usize) -> Vec<String> {
            self.received.lock().unwrap().get(connection).cloned().unwrap_or_default()
        }
    }

    /// Server that authenticates the first connection, records its frames
    /// and drops it on [`Server::drop_first`]; later connections are
    /// handled as `later` says.
    async fn server(later: Later) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        let accepted = Arc::new(AtomicUsize::new(0));
        let received: Received = Arc::default();
        let (drop_first, dropped) = oneshot::channel::<()>();
        let (count, log) = (Arc::clone(&accepted), Arc::clone(&received));
        tokio::spawn(async move {
            let mut dropped = Some(dropped);
            loop {
                let Ok((tcp, _)) = listener.accept().await else { return };
                let index = count.fetch_add(1, Ordering::SeqCst);
                log.lock().unwrap().push(Vec::new());
                let dropped = dropped.take();
                let log = Arc::clone(&log);
                tokio::spawn(async move {
                    if index > 0 && matches!(later, Later::Refuse) {
                        return drop(tcp);
                    }
                    let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else { return };
                    ws.next().await; // auth
                    let verdict = if index > 0 && matches!(later, Later::Reject) {
                        r#"{"event":"error","code":1000,"data":{"message":"Invalid token"}}"#
                    } else {
                        r#"{"event":"authenticated"}"#
                    };
                    if ws.send(Message::Text(verdict.into())).await.is_err() {
                        return;
                    }
                    let record = async {
                        while let Some(Ok(msg)) = ws.next().await {
                            if let Message::Text(text) = msg {
                                log.lock().unwrap()[index].push(text.to_string());
                            }
                        }
                    };
                    match dropped {
                        Some(dropped) => tokio::select! {
                            _ = dropped => {}
                            () = record => {}
                        },
                        None => record.await,
                    }
                });
            }
        });
        Server { url, accepted, received, drop_first: Some(drop_first) }
    }

    fn reconnection(max_attempts: u32, delay: Duration) -> ReconnectionConfig {
        ReconnectionConfig::new(max_attempts, delay, delay).expect("valid")
    }

    async fn connected(server: &Server, reconnection: ReconnectionConfig) -> Arc<WebSocketClient> {
        let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
        let client = Arc::new(WebSocketClient::with_reconnection_config(config, reconnection));
        client.connect().await.expect("connect");
        client
    }

    /// Wait for an event matching `wanted`, skipping everything else.
    fn wait_for(client: &WebSocketClient, wanted: impl Fn(&ConnectionEvent) -> bool) {
        let rx = client.stream_receiver();
        let deadline = std::time::Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match rx.receive_timeout(left).expect("receive") {
                Some(StreamItem::Event(event)) if wanted(&event) => return,
                Some(_) => continue,
                None => panic!("event not received"),
            }
        }
    }

    fn lost(client: &WebSocketClient) {
        wait_for(client, |e| {
            matches!(e, ConnectionEvent::Disconnected { will_reconnect: true, .. })
        });
    }

    fn spawn_connect(client: &Arc<WebSocketClient>) -> JoinHandle<Result<(), MarketDataError>> {
        let client = Arc::clone(client);
        tokio::spawn(async move { client.connect().await })
    }

    fn spawn_wait(client: &Arc<WebSocketClient>) -> JoinHandle<Result<(), MarketDataError>> {
        let client = Arc::clone(client);
        tokio::spawn(async move { client.wait_connected().await })
    }

    async fn outcome(waiter: JoinHandle<Result<(), MarketDataError>>) -> Result<(), MarketDataError> {
        timeout(WAIT, waiter).await.expect("waiter returns").expect("join")
    }

    async fn subscribe(client: &WebSocketClient, symbol: &str) {
        client
            .subscribe(StockSubscription::new(Channel::Trades, symbol))
            .await
            .expect("queued");
    }

    /// Wait until connection `connection` has received a frame naming `symbol`.
    async fn received(server: &Server, connection: usize, symbol: &str) -> Vec<String> {
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let frames = server.frames(connection);
            if frames.iter().any(|f| f.contains(symbol)) {
                return frames;
            }
            assert!(tokio::time::Instant::now() < deadline, "{symbol} not received: {frames:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// The replay of `2330` reached connection 1 before the `2317`
    /// subscribed after the waiters returned.
    async fn assert_replay_first(server: &Server) {
        let frames = received(server, 1, "2317").await;
        let replay = frames.iter().position(|f| f.contains("2330")).expect("replayed");
        let later = frames.iter().position(|f| f.contains("2317")).expect("subscribed");
        assert!(replay < later, "{frames:?}");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn connect_during_reconnect_waits_for_it_and_opens_no_connection() {
        let mut server = server(Later::Serve).await;
        let client = connected(&server, reconnection(5, Duration::from_millis(300))).await;
        subscribe(&client, "2330").await;
        server.drop_first();
        lost(&client);

        let (connect, wait) = (spawn_connect(&client), spawn_wait(&client));
        outcome(connect).await.expect("connect joins the reconnect");
        outcome(wait).await.expect("wait_connected");
        subscribe(&client, "2317").await;

        assert_replay_first(&server).await;
        assert_eq!(server.accepted.load(Ordering::SeqCst), 2, "one new connection");
        client.force_close().await.expect("force_close");
    }

    /// A waiter returns only once the replay is queued on the new connection.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn waiters_wait_for_the_replay_to_be_queued() {
        let mut server = server(Later::Serve).await;
        let client = connected(&server, reconnection(5, Duration::from_millis(100))).await;
        subscribe(&client, "2330").await;
        let (reached, resume) = client.waiters.replay_hold.arm();
        server.drop_first();
        lost(&client);
        reached.await.expect("held");
        // `Connected` and `Authenticated` follow the queued replay (#409).
        assert_eq!(client.state(), ConnectionState::Authenticating);

        let (connect, wait) = (spawn_connect(&client), spawn_wait(&client));
        tokio::time::sleep(SETTLE).await;
        assert!(!connect.is_finished(), "connect() returned before the replay");
        assert!(!wait.is_finished(), "wait_connected() returned before the replay");

        resume.send(()).expect("resume");
        outcome(connect).await.expect("connect joins the reconnect");
        outcome(wait).await.expect("wait_connected");
        wait_for(&client, |e| matches!(e, ConnectionEvent::Authenticated { .. }));
        assert_eq!(client.state(), ConnectionState::Connected);
        subscribe(&client, "2317").await;
        assert_replay_first(&server).await;
        client.force_close().await.expect("force_close");
    }

    /// Every waiter gets `ReconnectFailed`, not only the first.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn waiters_get_reconnect_failed_when_attempts_run_out() {
        let mut server = server(Later::Refuse).await;
        let client = connected(&server, reconnection(1, Duration::from_secs(1))).await;
        server.drop_first();
        lost(&client);

        let (connect, wait) = (spawn_connect(&client), spawn_wait(&client));
        for result in [outcome(connect).await, outcome(wait).await] {
            let err = result.expect_err("reconnect failed");
            assert!(matches!(err, MarketDataError::ReconnectFailed { attempts: 1 }), "{err:?}");
            assert_eq!(err.to_error_code(), error_code::RECONNECT_FAILED);
        }
        assert!(client.is_closed().await);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn waiters_get_auth_error_when_the_reconnect_is_rejected() {
        let mut server = server(Later::Reject).await;
        let client = connected(&server, reconnection(5, Duration::from_secs(1))).await;
        server.drop_first();
        lost(&client);

        let err = outcome(spawn_connect(&client)).await.expect_err("rejected");
        assert!(matches!(&err, MarketDataError::AuthError { msg, .. } if msg == "Invalid token"), "{err:?}");
        assert_eq!(err.to_error_code(), error_code::AUTH);
    }

    /// Reads the stream on the thread that queues to it, as soon as it does,
    /// and passes on what waiters are told once `ReconnectFailed` is there.
    struct Reader {
        queue: QueueReceiver,
        waiters: Arc<ConnectWaiters>,
        told: std::sync::mpsc::Sender<Option<ReconnectEnd>>,
    }

    impl std::task::Wake for Reader {
        fn wake(self: Arc<Self>) {
            let waker = std::task::Waker::from(Arc::clone(&self));
            let mut context = std::task::Context::from_waker(&waker);
            while let std::task::Poll::Ready(Some(item)) = self.queue.poll_recv(&mut context) {
                if matches!(item, StreamItem::Event(ConnectionEvent::ReconnectFailed { .. })) {
                    let _ = self.told.send(self.waiters.end());
                }
            }
        }
    }

    /// Why the reconnect gave up is there for waiters before the client reads
    /// `Closed`: one that looks in between would get `ClientClosed` (#570).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn waiters_are_told_why_before_the_reconnect_is_reported_as_failed() {
        for (later, expected) in [
            (Later::Refuse, ReconnectEnd::MaxAttempts { attempts: 1 }),
            (Later::Reject, ReconnectEnd::Rejected { message: "Invalid token".into() }),
        ] {
            let mut server = server(later).await;
            let client = connected(&server, reconnection(1, Duration::from_millis(100))).await;
            let queue = client.stream_rx.lock().unwrap().take().expect("not taken");
            let (told, end) = std::sync::mpsc::channel();
            let reader = Arc::new(Reader { queue, waiters: Arc::clone(&client.waiters), told });
            std::task::Wake::wake(Arc::clone(&reader));

            server.drop_first();

            let end = tokio::task::spawn_blocking(move || end.recv_timeout(WAIT)).await.unwrap();
            assert_eq!(end.expect("ReconnectFailed"), Some(expected));
        }
    }

    /// Tells the task to stop when it reports `on`, from the loss itself
    /// onwards, on its own thread: before it does anything else. It is not
    /// notified, so that it has to look.
    struct StopOn {
        queue: QueueReceiver,
        on: &'static str,
        stop: Arc<std::sync::atomic::AtomicBool>,
        /// The `Disconnected` was read; an `Error` may come before it.
        lost: std::sync::atomic::AtomicBool,
        after: std::sync::Mutex<Vec<String>>,
    }

    impl std::task::Wake for StopOn {
        fn wake(self: Arc<Self>) {
            let waker = std::task::Waker::from(Arc::clone(&self));
            let mut context = std::task::Context::from_waker(&waker);
            while let std::task::Poll::Ready(Some(item)) = self.queue.poll_recv(&mut context) {
                let StreamItem::Event(event) = item else { continue };
                let event = format!("{event:?}");
                self.lost.fetch_or(event.starts_with("Disconnected"), Ordering::SeqCst);
                if self.stop.load(Ordering::SeqCst) {
                    self.after.lock().unwrap().push(event);
                } else if self.lost.load(Ordering::SeqCst) && event.starts_with(self.on) {
                    self.stop.store(true, Ordering::SeqCst);
                }
            }
        }
    }

    /// Lose the connection of a client that is told to stop once it has
    /// reported `on`. Returns what it reported from then on.
    async fn stopped_on(on: &'static str, later: Later, client: &WebSocketClient, server: &mut Server) -> Vec<String> {
        let queue = client.stream_rx.lock().unwrap().take().expect("not taken");
        let stop = Arc::clone(&client.shutdown_requested);
        let reader = Arc::new(StopOn { queue, on, stop, lost: Default::default(), after: Default::default() });
        std::task::Wake::wake(Arc::clone(&reader));
        server.drop_first();
        let deadline = tokio::time::Instant::now() + WAIT;
        while client.dispatch_task_running().await {
            assert!(tokio::time::Instant::now() < deadline, "{on}, {later:?}: goes on");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(client.shutdown_requested.load(Ordering::SeqCst), "{on} was not reported");
        let after = std::mem::take(&mut *reader.after.lock().unwrap());
        after
    }

    /// Looked at after the wait, after a failed attempt and before the next
    /// one: whoever stops the client reports its end (#570).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reconnect_told_to_stop_reports_nothing_more() {
        for (on, later) in [
            ("Reconnecting", Later::Serve),
            ("Unauthenticated", Later::Reject),
            ("Error", Later::Refuse),
        ] {
            let mut server = server(later).await;
            let client = connected(&server, reconnection(5, Duration::from_millis(100))).await;
            let after = stopped_on(on, later, &client, &mut server).await;
            assert!(after.is_empty(), "{on}: {after:?}");
        }
    }

    /// What is left of the connection is then for whoever stops the client:
    /// its writer has not been taken (#570).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_loss_leaves_the_connection_alone_once_told_to_stop() {
        let mut server = server(Later::Serve).await;
        let client = connected(&server, reconnection(5, Duration::from_millis(100))).await;
        let after = stopped_on("Disconnected", Later::Serve, &client, &mut server).await;
        assert!(after.is_empty(), "{after:?}");
        assert!(client.writer_handle.lock().await.is_some(), "stopped by the task");
    }

    /// Locks the reconnect policy as soon as the loss has been reported.
    struct LockPolicy {
        queue: QueueReceiver,
        policy: Arc<Mutex<ReconnectionManager>>,
        locked: std::sync::mpsc::Sender<tokio::sync::OwnedMutexGuard<ReconnectionManager>>,
    }

    impl std::task::Wake for LockPolicy {
        fn wake(self: Arc<Self>) {
            let policy = Arc::clone(&self.policy).try_lock_owned().expect("not locked to report");
            let _ = self.locked.send(policy);
        }
    }

    /// The reconnect waits for its policy when it is told to stop: after it
    /// looked at the flag, and before the wait that this is to end (#570).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_reconnect_told_to_stop_before_it_waits_does_not_wait() {
        let mut server = server(Later::Serve).await;
        let client = connected(&server, reconnection(5, Duration::from_secs(60))).await;
        let queue = client.stream_rx.lock().unwrap().take().expect("not taken");
        while queue.try_recv().is_ok() {}
        let (locked, policy) = std::sync::mpsc::channel();
        let reconnection = Arc::clone(&client.reconnection);
        let reader = Arc::new(LockPolicy { queue, policy: reconnection, locked });
        let waker = std::task::Waker::from(Arc::clone(&reader));
        assert!(reader.queue.poll_recv(&mut std::task::Context::from_waker(&waker)).is_pending());

        server.drop_first();
        let policy = tokio::task::spawn_blocking(move || policy.recv_timeout(WAIT)).await.unwrap();
        // Time to get to the lock. Were it too short, this would still pass.
        tokio::time::sleep(SETTLE).await;
        assert!(client.waiters.reconnecting(), "a reconnect has begun");
        client.shutdown_requested.store(true, Ordering::SeqCst);
        client.shutdown_notify.notify_waiters();
        drop(policy.expect("the loss was reported"));

        let deadline = tokio::time::Instant::now() + WAIT;
        while client.dispatch_task_running().await {
            assert!(tokio::time::Instant::now() < deadline, "waits before the attempt");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn disconnect_during_backoff_aborts_the_waiters_promptly() {
        let mut server = server(Later::Serve).await;
        let client = connected(&server, reconnection(5, Duration::from_secs(30))).await;
        server.drop_first();
        lost(&client);
        let (connect, wait) = (spawn_connect(&client), spawn_wait(&client));
        tokio::time::sleep(SETTLE).await;
        assert!(!connect.is_finished() && !wait.is_finished());

        let started = std::time::Instant::now();
        client.disconnect().await.expect("disconnect");
        assert!(started.elapsed() < Duration::from_secs(1), "took {:?}", started.elapsed());
        for result in [outcome(connect).await, outcome(wait).await] {
            let err = result.expect_err("aborted");
            assert!(matches!(err, MarketDataError::ConnectionAborted), "{err:?}");
            assert_eq!(err.to_error_code(), error_code::CLIENT_CLOSED);
        }
    }

    /// `reconnect()` stops the reconnect in progress; its own connection
    /// releases whoever waited on it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn manual_reconnect_releases_waiters_of_the_reconnect_it_stops() {
        let mut server = server(Later::Serve).await;
        let client = connected(&server, reconnection(5, Duration::from_secs(30))).await;
        server.drop_first();
        lost(&client);
        let wait = spawn_wait(&client);
        tokio::time::sleep(SETTLE).await;
        assert!(!wait.is_finished());

        client.reconnect().await.expect("reconnect");
        outcome(wait).await.expect("released by the new connection");
        client.force_close().await.expect("force_close");
    }

    /// `connect()` calls that start at the same moment during a reconnect
    /// all wait on it: none is refused because another holds the connect
    /// gate while it decides (#268).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_connects_during_reconnect_all_wait() {
        const CALLERS: usize = 32;
        const ROUNDS: usize = 20;
        let mut server = server(Later::Serve).await;
        let client = connected(&server, reconnection(5, Duration::from_secs(30))).await;
        server.drop_first();
        lost(&client);

        let mut refused = Vec::new();
        for _ in 0..ROUNDS {
            let start = Arc::new(tokio::sync::Barrier::new(CALLERS));
            let connects: Vec<_> = (0..CALLERS)
                .map(|_| {
                    let (client, start) = (Arc::clone(&client), Arc::clone(&start));
                    tokio::spawn(async move {
                        start.wait().await;
                        client.connect().await
                    })
                })
                .collect();
            tokio::time::sleep(SETTLE).await;
            for connect in connects {
                if connect.is_finished() {
                    refused.push(connect.await.expect("join"));
                } else {
                    connect.abort();
                }
            }
        }
        assert!(refused.is_empty(), "{} returned during the backoff: {:?}", refused.len(), refused.first());
        assert_eq!(server.accepted.load(Ordering::SeqCst), 1, "no connection opened");
        client.force_close().await.expect("force_close");
    }

    /// A `connect()` that finds the reconnect only after claiming the gate
    /// (it first looked while another `connect()` was yet to finish)
    /// releases the gate before it waits: a `reconnect()` can still connect,
    /// and ends the wait (#268).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn connect_that_claimed_the_gate_releases_it_before_waiting() {
        let mut server = server(Later::Serve).await;
        let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
        let reconnection = reconnection(5, Duration::from_secs(30));
        let client = Arc::new(WebSocketClient::with_reconnection_config(config, reconnection));
        let (before_claim, claim) = client.waiters.before_claim.arm();
        let (claim_released, wait) = client.waiters.claim_released.arm();

        // Looks first with no dispatch task, claims once one is reconnecting.
        let late = spawn_connect(&client);
        timeout(WAIT, before_claim).await.expect("first look").expect("paused");
        client.connect().await.expect("connect");
        server.drop_first();
        lost(&client);
        claim.send(()).expect("paused");
        timeout(WAIT, claim_released).await.expect("second look").expect("paused");

        assert!(!client.connect_gate.is_busy(), "holds the gate while it waits");
        timeout(WAIT, client.reconnect()).await.expect("returns").expect("reconnect");
        wait.send(()).expect("paused");
        outcome(late).await.expect("released by the new connection");
        assert_eq!(server.accepted.load(Ordering::SeqCst), 2, "one new connection");
        client.force_close().await.expect("force_close");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn connect_while_connected_is_still_refused() {
        let server = server(Later::Serve).await;
        let client = connected(&server, reconnection(5, Duration::from_millis(100))).await;

        let err = client.connect().await.expect_err("refused");
        assert!(matches!(err, MarketDataError::AlreadyConnected), "{err:?}");
        assert_eq!(err.to_error_code(), error_code::ALREADY_CONNECTED);
        client.wait_connected().await.expect("connected");
        client.force_close().await.expect("force_close");
    }

    /// Server that accepts one connection and answers its auth frame when
    /// `answer` fires, never if it is dropped.
    async fn gated_url() -> (String, oneshot::Sender<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        let (answer, answer_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("accept");
            let mut ws = tokio_tungstenite::accept_async(tcp).await.expect("handshake");
            ws.next().await; // auth
            if answer_rx.await.is_ok() {
                let _ = ws.send(Message::Text(r#"{"event":"authenticated"}"#.into())).await;
            }
            while let Some(Ok(_)) = ws.next().await {}
        });
        (url, answer)
    }

    /// A client whose first `connect()` is waiting for the auth verdict.
    async fn authenticating() -> (Arc<WebSocketClient>, JoinHandle<Result<(), MarketDataError>>, oneshot::Sender<()>) {
        let (url, answer) = gated_url().await;
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("k"));
        let client = Arc::new(WebSocketClient::new(config));
        let connect = spawn_connect(&client);
        while client.state() != ConnectionState::Authenticating {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        (client, connect, answer)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn wait_connected_waits_for_a_first_connect() {
        let (client, connect, answer) = authenticating().await;
        let wait = spawn_wait(&client);
        tokio::time::sleep(SETTLE).await;
        assert!(!wait.is_finished(), "waits for the connect() in progress");

        answer.send(()).expect("server waiting");
        outcome(connect).await.expect("connect");
        outcome(wait).await.expect("released by the connect()");
        client.force_close().await.expect("force_close");
    }

    /// A first `connect()` cancelled mid-handshake leaves the state
    /// `Authenticating` with nothing left to change it: a waiter is released
    /// and a later one fails at once instead of waiting forever.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn waiters_of_a_cancelled_connect_are_released() {
        let (client, connect, _answer) = authenticating().await;
        let wait = spawn_wait(&client);
        tokio::time::sleep(SETTLE).await;
        assert!(!wait.is_finished(), "waits for the connect() in progress");

        connect.abort();
        let err = outcome(wait).await.expect_err("nothing left to wait for");
        assert!(matches!(err, MarketDataError::ConnectionError { .. }), "{err:?}");
        let err = timeout(Duration::from_secs(1), client.wait_connected())
            .await
            .expect("returns at once")
            .expect_err("not connected");
        assert!(matches!(err, MarketDataError::ConnectionError { .. }), "{err:?}");
    }

    #[tokio::test]
    async fn wait_connected_without_a_connection_fails_at_once() {
        let config = ConnectionConfig::new("ws://127.0.0.1:1", AuthRequest::with_api_key("k"));
        let client = WebSocketClient::new(config);
        let err = timeout(Duration::from_secs(1), client.wait_connected())
            .await
            .expect("returns at once")
            .expect_err("not connected");
        assert!(matches!(err, MarketDataError::ConnectionError { .. }), "{err:?}");
    }

    /// Events up to and including the next `Disconnected`.
    fn events_until_disconnected(client: &WebSocketClient) -> Vec<ConnectionEvent> {
        let rx = client.stream_receiver();
        let deadline = std::time::Instant::now() + WAIT;
        let mut events = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            match rx.receive_timeout(left).expect("receive") {
                Some(StreamItem::Event(event)) => {
                    let done = matches!(event, ConnectionEvent::Disconnected { .. });
                    events.push(event);
                    if done {
                        return events;
                    }
                }
                Some(_) => continue,
                None => panic!("Disconnected not received: {events:?}"),
            }
        }
    }

    fn conflict_warnings(events: &[ConnectionEvent]) -> usize {
        events
            .iter()
            .filter(|e| {
                matches!(e, ConnectionEvent::Error(info)
                    if info.code == crate::error_code::RECONNECT_CONFLICT)
            })
            .count()
    }

    /// Events queued so far, without waiting for more.
    fn events_so_far(client: &WebSocketClient) -> Vec<ConnectionEvent> {
        let rx = client.stream_receiver();
        let mut events = Vec::new();
        while let Ok(Some(item)) = rx.receive_timeout(Duration::from_millis(50)) {
            if let StreamItem::Event(event) = item {
                events.push(event);
            }
        }
        events
    }

    /// A client that shares `client`'s reconnect-conflict record, as the
    /// bindings build one for each `connect()`.
    fn next_client(server: &Server, client: &WebSocketClient) -> WebSocketClient {
        let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
        let next = WebSocketClient::with_reconnection_config(config, reconnection(3, Duration::from_millis(100)));
        next.use_reconnect_conflict_handle(&client.reconnect_conflict_handle());
        next
    }

    /// Code that reconnects on its own closes the connection an automatic
    /// reconnect just restored and connects again: warned about once, by
    /// that `connect()`, before its `Connecting` (#226, #242).
    #[tokio::test(flavor = "multi_thread")]
    async fn connect_after_a_disconnect_soon_after_a_reconnect_warns_once() {
        let mut server = server(Later::Serve).await;
        let client = connected(&server, reconnection(3, Duration::from_millis(100))).await;
        server.drop_first();
        lost(&client);
        wait_for(&client, |e| matches!(e, ConnectionEvent::Authenticated { .. }));

        client.disconnect().await.expect("disconnect");
        let events = events_until_disconnected(&client);
        assert_eq!(conflict_warnings(&events), 0, "{events:?}");

        let next = next_client(&server, &client);
        next.connect().await.expect("connect");
        let events = events_so_far(&next);
        assert_eq!(conflict_warnings(&events), 1, "{events:?}");
        assert!(
            matches!(events.as_slice(), [ConnectionEvent::Error(_), ConnectionEvent::Connecting, ..]),
            "{events:?}"
        );

        // Once per record: the next round is not warned about again.
        next.disconnect().await.expect("disconnect");
        let last = next_client(&server, &next);
        last.connect().await.expect("connect");
        assert_eq!(conflict_warnings(&events_so_far(&last)), 0);
        last.disconnect().await.expect("disconnect");
    }

    /// A program that closes the connection soon after an automatic
    /// reconnect and connects no more is not warned about (#242).
    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_soon_after_a_reconnect_without_a_connect_does_not_warn() {
        let mut server = server(Later::Serve).await;
        let client = connected(&server, reconnection(3, Duration::from_millis(100))).await;
        server.drop_first();
        lost(&client);
        wait_for(&client, |e| matches!(e, ConnectionEvent::Authenticated { .. }));

        client.disconnect().await.expect("disconnect");
        let mut events = events_until_disconnected(&client);
        events.extend(events_so_far(&client));
        assert_eq!(conflict_warnings(&events), 0, "{events:?}");
    }

    /// A `connect()` that joins the reconnect (#230) is not warned about.
    #[tokio::test(flavor = "multi_thread")]
    async fn connect_joining_a_reconnect_does_not_warn() {
        let mut server = server(Later::Serve).await;
        let client = connected(&server, reconnection(3, Duration::from_millis(100))).await;
        server.drop_first();
        lost(&client);
        outcome(spawn_connect(&client)).await.expect("joined");
        let events = events_so_far(&client);
        assert_eq!(conflict_warnings(&events), 0, "{events:?}");
        client.disconnect().await.expect("disconnect");
    }

    /// A connection the caller's own `connect()` opened is closed without
    /// the warning.
    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_without_a_reconnect_does_not_warn() {
        let server = server(Later::Serve).await;
        let client = connected(&server, reconnection(3, Duration::from_millis(100))).await;

        client.disconnect().await.expect("disconnect");
        let events = events_until_disconnected(&client);
        assert_eq!(conflict_warnings(&events), 0, "{events:?}");
    }
}
