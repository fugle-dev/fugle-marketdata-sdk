//! Sync WebSocket client public surface.
//!
//! Mirrors the async `aio::WebSocketClient` API minus `.await` and
//! `stream()` (the async stream).

use crate::models::{Channel, SubscribeRequest, WebSocketRequest};
use crate::websocket::connect_gate::{ConnectClaim, ConnectGate};
use crate::websocket::liveness::{
    latency_connection_lost, latency_frame, latency_timeout, latency_timeout_or_default,
    LatencyWaiters,
};
use crate::websocket::stream_queue::QueueReceiver;
use crate::websocket::protocol::{
    frame_request, AuthHandshake, frame_resubscribe, frame_subscribe, frame_subscribe_futopt,
    frame_unsubscribe, unsubscribe_wire_ids,
};
use crate::websocket::sync::owner_thread::{
    do_auth_handshake, do_blocking_connect, queue_subscriptions, report_resubscribe_failures,
    run_supervisor, OwnerShared,
    WRITE_QUEUE_CAPACITY,
};
use crate::websocket::credentials::CredentialsSlot;
use crate::websocket::{
    ConnectionConfig, CredentialsHandle, ConnectionEvent, ConnectionState, HealthCheckConfig,
    MessagesDroppedHandle, ReconnectionConfig, ReconnectionManager, StreamReceiver,
    SubscriptionManager,
};
use crate::MarketDataError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, RwLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

/// Synchronous WebSocket client.
///
/// All operations block the caller. No tokio runtime required. Internally
/// owns one OS thread per active connection (the supervisor/owner thread).
pub struct WebSocketClient {
    pub(super) shared: Arc<OwnerShared>,
    /// Holds the stream's receiver until `stream_receiver()` takes it.
    stream_rx_slot: Mutex<Option<QueueReceiver>>,
    /// Cached `StreamReceiver` returned by `stream_receiver()`.
    stream_receiver: Mutex<Option<Arc<StreamReceiver>>>,
    /// Supervisor thread JoinHandle (Some once connected, None after disconnect).
    supervisor_handle: Mutex<Option<thread::JoinHandle<()>>>,
    /// Held for the duration of each `connect()` and `reconnect()`, so a
    /// concurrent one is refused rather than opening a second connection
    /// (#119).
    connect_gate: ConnectGate,
    /// Why the TLS settings cannot be used, for `connect()` to return.
    tls_error: Option<String>,
}

/// Default drain timeout for [`WebSocketClient::disconnect`] when no
/// explicit value is supplied.
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

impl WebSocketClient {
    /// Create a new WebSocket client with default reconnection + health check config.
    pub fn new(config: ConnectionConfig) -> Self {
        Self::with_full_config(config, ReconnectionConfig::default(), HealthCheckConfig::default())
    }

    /// Create a new WebSocket client with custom reconnection config.
    pub fn with_reconnection_config(
        config: ConnectionConfig,
        reconnection_config: ReconnectionConfig,
    ) -> Self {
        Self::with_full_config(config, reconnection_config, HealthCheckConfig::default())
    }

    /// Create a new WebSocket client with custom health check config.
    pub fn with_health_check_config(
        config: ConnectionConfig,
        health_check_config: HealthCheckConfig,
    ) -> Self {
        Self::with_full_config(config, ReconnectionConfig::default(), health_check_config)
    }

    /// Create a new WebSocket client with full custom config.
    pub fn with_full_config(
        config: ConnectionConfig,
        reconnection_config: ReconnectionConfig,
        health_check_config: HealthCheckConfig,
    ) -> Self {
        // Eagerly build the rustls config so connect() reuses an Arc-shared instance
        // and reconnects don't pay the native-certs load cost (~10-50ms).
        // A setting it cannot use is reported by `connect()`, as on the async
        // client (#459); the default config then only fills the slot.
        let (tls_config, tls_error) = match crate::tls::build_rustls_config(&config.tls) {
            Ok(tls_config) => (tls_config, None),
            Err(error) => {
                let message = match error {
                    MarketDataError::ConfigError(message) => message,
                    other => other.to_string(),
                };
                let unused = crate::tls::build_rustls_config(&crate::tls::TlsConfig::default())
                    .unwrap_or_else(|e| panic!("Failed to build TLS config: {e}"));
                (unused, Some(message))
            }
        };

        let (messages_dropped, events_dropped) =
            crate::metrics_compat::build_drop_counters(&config);
        let (stream, stream_rx) = crate::websocket::stream_queue::stream(
            &config,
            messages_dropped.clone(),
            events_dropped.clone(),
        );

        let shared = Arc::new(OwnerShared {
            credentials: CredentialsSlot::new(config.auth.clone()),
            config,
            tls_config,
            health: health_check_config,
            latency: LatencyWaiters::default(),
            reconnection: Mutex::new(ReconnectionManager::new(reconnection_config)),
            state: Arc::new(RwLock::new(ConnectionState::Disconnected)),
            subscriptions: Arc::new(SubscriptionManager::new()),
            stream,
            write_tx_slot: Mutex::new(None),
            handoff: Mutex::new(()),
            should_stop: Arc::new(AtomicBool::new(false)),
            closing: AtomicBool::new(false),
            replacing: AtomicBool::new(false),
            abort: AtomicBool::new(false),
            socket: Mutex::new(None),
            last_write: Mutex::new(Instant::now()),
            supervisor: Default::default(),
            messages_dropped,
            events_dropped,
            #[cfg(test)]
            replay_hold: Default::default(),
            #[cfg(test)]
            before_replay: Default::default(),
            #[cfg(test)]
            supervisor_stopped: Default::default(),
            #[cfg(test)]
            leaving_connected: Default::default(),
            #[cfg(test)]
            before_supervisor: Default::default(),
            #[cfg(test)]
            sender_read: Default::default(),
            #[cfg(test)]
            write_failed: Default::default(),
        });

        Self {
            shared,
            stream_rx_slot: Mutex::new(Some(stream_rx)),
            stream_receiver: Mutex::new(None),
            supervisor_handle: Mutex::new(None),
            connect_gate: ConnectGate::default(),
            tls_error,
        }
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
        self.shared.credentials.handle().set(auth)
    }

    /// The handle holding this client's credential. Code that builds a new
    /// client for each connection hands it to the next one with
    /// [`use_credentials_handle`](Self::use_credentials_handle).
    pub fn credentials_handle(&self) -> CredentialsHandle {
        self.shared.credentials.handle()
    }

    /// Use `handle` as this client's credential from now on, in place of
    /// the one built from `ConnectionConfig::auth` — the client-requested
    /// heartbeat interval included, which is the handle's from then on. Call
    /// it before [`connect`](Self::connect).
    pub fn use_credentials_handle(&self, handle: &CredentialsHandle) {
        self.shared.credentials.use_handle(handle);
    }

    /// Current connection state (snapshot).
    pub fn state(&self) -> ConnectionState {
        self.shared.state.read().expect("state lock poisoned").clone()
    }

    /// Returns true once the client has been disconnected and cannot be reused.
    pub fn is_closed(&self) -> bool {
        matches!(*self.shared.state.read().expect("state lock poisoned"), ConnectionState::Closed { .. })
    }

    /// True iff the supervisor reports a `Connected` state.
    pub fn is_connected(&self) -> bool {
        matches!(*self.shared.state.read().expect("state lock poisoned"), ConnectionState::Connected)
    }

    /// Receiver of this client's ordered stream of messages and events.
    /// Idempotent; subsequent calls return the same `Arc<StreamReceiver>`.
    ///
    /// The stream exists from construction, so items queued before this
    /// call are not lost. See
    /// [`connection_event`](crate::websocket::connection_event) for the
    /// ordering guarantees and the per-kind allowances.
    pub fn stream_receiver(&self) -> Arc<StreamReceiver> {
        let mut slot = self.stream_receiver.lock().expect("stream_receiver lock poisoned");
        if let Some(rx) = slot.as_ref() {
            return Arc::clone(rx);
        }
        let rx = self
            .stream_rx_slot
            .lock()
            .expect("stream_rx_slot lock poisoned")
            .take()
            .expect("stream receiver already taken");
        let receiver = Arc::new(StreamReceiver::new(rx));
        *slot = Some(Arc::clone(&receiver));
        receiver
    }

    /// Connect to the WebSocket server and authenticate. Blocks until either
    /// authentication succeeds or fails.
    ///
    /// Refused while this client is connected, connecting or
    /// auto-reconnecting; use [`reconnect`](Self::reconnect) to replace a
    /// live connection. Unlike the async client's `connect()`, which waits
    /// for an automatic reconnect in progress (#230), this still refuses it
    /// with code 2011.
    ///
    /// Subscriptions made before the connection was up are sent on it, after
    /// its `Authenticated`, one frame per channel and modifier. One that
    /// cannot be sent is reported as an `Error` event, and `connect()` still
    /// returns `Ok`.
    ///
    /// # Errors
    /// Returns [`MarketDataError`] on transport, protocol, deserialization,
    /// validation, or peer-initiated failures, code 2011 while already
    /// connected, connecting or reconnecting, and `ConnectionAborted` (2010)
    /// if `disconnect()` or `force_close()` is called meanwhile. While it
    /// waits for the server to authenticate it, it returns that only once the
    /// server answers or `auth_timeout` elapses, and the socket stays open
    /// until then.
    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(target = "fugle_marketdata::ws", name = "ws.sync.connect", skip(self))
    )]
    pub fn connect(&self) -> Result<(), MarketDataError> {
        // A subscription that could not be sent has been reported as an
        // `Error` event; the connection itself is up.
        self.open(None).map(drop)
    }

    /// [`connect`](Self::connect), with the result of sending the stored
    /// subscriptions on the new connection as its `Ok` value: the first
    /// failure, for [`reconnect`](Self::reconnect) to return. `claim` is the
    /// gate if the caller already holds it.
    fn open(&self, claim: Option<ConnectClaim>) -> Result<Result<(), MarketDataError>, MarketDataError> {
        if self.is_closed() {
            return Err(MarketDataError::ClientClosed);
        }
        // Bindings reject bad credentials at construction; this catches a
        // config built directly in Rust or through the UniFFI constructors.
        // Read once: the handshake below sends what was checked here.
        let auth = self.shared.credentials.current();
        auth.validate()?;
        // Held until this connection's supervisor is running (#119).
        let Some(_claim) = claim.or_else(|| self.connect_gate.try_claim()) else {
            return Err(MarketDataError::AlreadyConnected);
        };
        // A `disconnect()` takes the handle before the thread has ended.
        if self.supervisor_handle.lock().expect("supervisor handle lock poisoned").is_some()
            || self.shared.supervisor_running()
        {
            return Err(MarketDataError::AlreadyConnected);
        }

        // Before the state leaves its current value, as on the async client.
        if let Some(message) = &self.tls_error {
            return Err(MarketDataError::ConfigError(message.clone()));
        }

        self.connect_step(ConnectionState::Connecting, Some(ConnectionEvent::Connecting {}))?;

        let mut ws = match do_blocking_connect(
            &self.shared.config,
            Arc::clone(&self.shared.tls_config),
            &self.shared.should_stop,
        ) {
            Ok(ws) => ws,
            // `disconnect()` stopped it and has reported the close.
            Err(MarketDataError::ConnectionAborted) => {
                return Err(MarketDataError::ConnectionAborted)
            }
            Err(e) => {
                self.connect_step(ConnectionState::Disconnected, Some(ConnectionEvent::error(&e)))?;
                return Err(e);
            }
        };
        crate::tracing_compat::info!(target: "fugle_marketdata::ws", "ws connected");
        self.connect_step(ConnectionState::Authenticating, Some(ConnectionEvent::Connected {}))?;

        let (data, frames) = match do_auth_handshake(&mut ws, auth, &self.shared.config, &self.shared.stream) {
            AuthHandshake::Authenticated { data, frames } => (data, frames),
            AuthHandshake::Rejected { message, data, frames } => {
                self.connect_step(ConnectionState::Disconnected, None)?;
                // Server-rejected credentials are reported only as
                // Unauthenticated, never as a generic Error.
                self.shared.stream.unauthenticated(message.clone(), data, frames);
                return Err(MarketDataError::AuthError { msg: message, http: None });
            }
            AuthHandshake::Failed(e) => {
                self.connect_step(ConnectionState::Disconnected, Some(ConnectionEvent::error(&e)))?;
                return Err(e);
            }
        };

        // Build the outbound queue, put the stored subscriptions on it
        // (#407) and install its sender into the shared slot. They are
        // queued before the slot is shared, on a channel with room for all
        // of them, so this thread cannot block on a queue nothing drains yet.
        let (write_rx, failures) = {
            let _handoff = self.shared.handoff.lock().unwrap_or_else(PoisonError::into_inner);
            // Ids a previous connection issued are stale.
            self.shared.subscriptions.clear_server_ids();
            let frames = frame_resubscribe(self.shared.subscriptions.get_all());
            #[cfg(test)]
            let frames = self.shared.subscriptions.with_unbuildable(frames);
            let (write_tx, write_rx) =
                mpsc::sync_channel::<String>(WRITE_QUEUE_CAPACITY + frames.len());
            #[cfg(test)]
            self.shared.before_replay.reached();
            let failures = queue_subscriptions(frames, &write_tx);
            *self.shared.write_tx_slot.lock().expect("write_tx_slot lock poisoned") = Some(write_tx);
            // A client closed meanwhile is not reopened: its stream has
            // ended (#441). Dropping `ws` closes the socket.
            if let Err(e) = self.connect_step(ConnectionState::Connected, None) {
                *self.shared.write_tx_slot.lock().expect("write_tx_slot lock poisoned") = None;
                return Err(e);
            }
            (write_rx, failures)
        };
        crate::tracing_compat::info!(target: "fugle_marketdata::ws", "ws authenticated");
        // Before the supervisor reads anything; a new connection may report
        // its own close.
        if !self.shared.stream.authenticated(data, frames) {
            *self.shared.write_tx_slot.lock().expect("write_tx_slot lock poisoned") = None;
            return Err(MarketDataError::ConnectionAborted);
        }
        // After `Authenticated`, as on a reconnect (#174).
        let replayed = report_resubscribe_failures(&self.shared.stream, failures);

        #[cfg(test)]
        self.shared.before_supervisor.reached();
        // `shutdown_with_timeout` bounds its wait on `running`, as
        // `JoinHandle::join` has no timeout.
        let shared = Arc::clone(&self.shared);
        let running = self.shared.running();
        let handle = thread::Builder::new()
            .name("fugle-ws-supervisor".to_string())
            .spawn(move || {
                let _running = running;
                run_supervisor(ws, write_rx, shared);
            })
            .map_err(|e| MarketDataError::ConnectionError {
                msg: format!("Failed to spawn supervisor thread: {e}"),
            })?;
        *self.supervisor_handle.lock().expect("supervisor handle lock poisoned") = Some(handle);
        // A `disconnect()` that looked for a supervisor before this one was
        // marked running did not wait for it (#426).
        if self.shared.closing.load(Ordering::SeqCst) {
            self.watch_supervisor(Instant::now());
            return Err(MarketDataError::ConnectionAborted);
        }

        Ok(replayed)
    }

    /// Disconnect gracefully with the default drain timeout
    /// ([`DEFAULT_SHUTDOWN_TIMEOUT`], 5 seconds).
    ///
    /// See [`shutdown_with_timeout`](Self::shutdown_with_timeout) for
    /// detailed sequencing — this is a thin wrapper.
    ///
    /// # Errors
    /// Returns [`MarketDataError`] on transport, protocol, deserialization,
    /// validation, or peer-initiated failures.
    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(target = "fugle_marketdata::ws", name = "ws.sync.disconnect", skip(self))
    )]
    pub fn disconnect(&self) -> Result<(), MarketDataError> {
        self.shutdown_with_timeout(DEFAULT_SHUTDOWN_TIMEOUT)
    }

    /// Disconnect with a caller-supplied drain timeout.
    ///
    /// Sequence:
    /// 1. Set the supervisor's `should_stop` flag.
    /// 2. Drop the writer-side sender so the owner loop's drain step
    ///    cannot pick up new frames.
    /// 3. Wait up to `timeout_dur` for the supervisor thread to signal
    ///    exit (the owner loop polls `should_stop` every
    ///    `READ_POLL_INTERVAL`, drains its write queue, sends Close, then
    ///    waits up to ~2 s for the peer's Close ack). `reconnect()` and
    ///    dropping the client wait for that too.
    /// 4. On signal: best-effort `join` the thread.
    /// 5. On timeout: leave the thread to wind down on its own (it has
    ///    already been instructed to stop and will not resurrect the
    ///    connection); detach the handle.
    /// 6. Update state and emit `Disconnected { intent: Client }`.
    ///
    /// `Disconnected` is emitted at most once per connection: if the
    /// connection was already reported lost (a server Close or transport
    /// error, including one racing this call) or this client was already
    /// disconnected, step 6 emits nothing and keeps a `Closed` state
    /// recorded with that report.
    ///
    /// `timeout_dur` of zero is valid and behaves as "fire-and-forget":
    /// the call returns immediately, the supervisor exits in the
    /// background.
    ///
    /// A supervisor left running goes on writing what was queued for as long
    /// as the server takes it. After 5 seconds without a whole frame written,
    /// its socket is shut down, and a `subscribe()`, `unsubscribe()` or `send()`
    /// still waiting for a place in the queue returns an error.
    ///
    /// A call made while another is stopping the client waits for the same
    /// supervisor, up to its own `timeout_dur`.
    ///
    /// The stream ends after this, once what was queued has been read, and
    /// the client cannot connect again. A `connect()` in progress returns
    /// `ConnectionAborted`.
    ///
    /// # Errors
    /// Returns [`MarketDataError`] on transport, protocol, deserialization,
    /// validation, or peer-initiated failures.
    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(target = "fugle_marketdata::ws", name = "ws.sync.shutdown_with_timeout", skip(self))
    )]
    pub fn shutdown_with_timeout(
        &self,
        timeout_dur: Duration,
    ) -> Result<(), MarketDataError> {
        let stopped_at = Instant::now();
        self.shared.closing.store(true, Ordering::SeqCst);
        self.shared.should_stop.store(true, Ordering::SeqCst);

        // Drop the writer sender so the owner loop's `try_recv` sees
        // `Disconnected` after draining and bails out via the close path.
        *self
            .shared
            .write_tx_slot
            .lock()
            .expect("write_tx_slot lock poisoned") = None;

        // Taken before the wait and the lock released, so that a second
        // caller is not stuck behind this one: it gets no handle and waits,
        // up to its own timeout, for the same supervisor to end.
        let handle = self.take_supervisor();
        let ended = self.shared.wait_ended(timeout_dur);

        if let Some(handle) = handle {
            if ended {
                // Thread already exited (or about to); join completes
                // fast.
                let _ = handle.join();
            } else {
                // Drain budget exhausted. Detach: the supervisor still
                // sees `should_stop` and exits once it has written what
                // was queued, but blocking the caller longer would defeat
                // the timeout contract.
                drop(handle);
            }
        }
        // It never gets there if the server is not reading (#426).
        if !ended {
            self.watch_supervisor(stopped_at);
        }

        self.shared
            .stream
            .client_closed(&self.shared.state, 1000, "Normal closure".to_string());

        Ok(())
    }

    /// Force-close without waiting for the supervisor.
    ///
    /// Unlike [`disconnect`](Self::disconnect), queued writes are discarded
    /// and no Close frame is sent: the socket is shut down at once, a write
    /// the server is not reading included, like the async client's
    /// `force_close`. A `connect()` or `reconnect()` still waiting for the
    /// server to authenticate it keeps its socket until that wait ends.
    ///
    /// Like [`disconnect`](Self::disconnect), emits
    /// [`ConnectionEvent::Disconnected`] only if this connection has not
    /// already reported one, and keeps a `Closed` state recorded with that
    /// report.
    ///
    /// # Errors
    /// Returns [`MarketDataError`] on transport, protocol, deserialization,
    /// validation, or peer-initiated failures.
    pub fn force_close(&self) -> Result<(), MarketDataError> {
        self.shared.closing.store(true, Ordering::SeqCst);
        // `abort` first, so the owner loop never sees `should_stop` alone
        // and takes the graceful path.
        self.shared.abort.store(true, Ordering::SeqCst);
        self.shared.should_stop.store(true, Ordering::SeqCst);
        *self.shared.write_tx_slot.lock().expect("write_tx_slot lock poisoned") = None;
        // After the flags, so the owner loop reports nothing of its own.
        self.shared.shutdown_socket();
        // Drop the join handle without joining — supervisor will exit on its own.
        drop(self.take_supervisor());
        // Should that one shutdown have missed a blocked write.
        if self.shared.supervisor_running() {
            self.watch_supervisor(Instant::now());
        }

        self.shared
            .stream
            .client_closed(&self.shared.state, 1006, "Force closed".to_string());

        Ok(())
    }

    /// Subscribe to a stock-domain stream.
    ///
    /// May be called before `connect()`: the subscription is recorded and
    /// sent once the connection is up. It is also re-sent after a reconnect.
    ///
    /// # Errors
    /// Returns `ClientClosed` if the client has been closed or is being closed,
    /// and [`MarketDataError`] on transport, protocol, deserialization,
    /// validation, or peer-initiated failures.
    ///
    /// `InvalidParameter` (1005) if `sub` names no symbol: every entry blank,
    /// or an empty list. Nothing is sent or recorded then. Blank entries next
    /// to a symbol are dropped.
    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(target = "fugle_marketdata::ws", name = "ws.sync.subscribe", skip(self, sub))
    )]
    pub fn subscribe(
        &self,
        sub: crate::websocket::channels::StockSubscription,
    ) -> Result<(), MarketDataError> {
        if self.is_closed() {
            return Err(MarketDataError::ClientClosed);
        }

        let (json, expanded) = frame_subscribe(sub)?;
        self.record_and_send(expanded, json)
    }

    /// Subscribe to a FutOpt-domain stream.
    ///
    /// May be called before `connect()`: the subscription is recorded and
    /// sent once the connection is up. It is also re-sent after a reconnect.
    ///
    /// # Errors
    /// Returns `ClientClosed` if the client has been closed or is being closed,
    /// and [`MarketDataError`] on transport, protocol, deserialization,
    /// validation, or peer-initiated failures.
    ///
    /// `InvalidParameter` (1005) if `sub` names no symbol: every entry blank,
    /// or an empty list. Nothing is sent or recorded then. Blank entries next
    /// to a symbol are dropped.
    pub fn subscribe_futopt(
        &self,
        sub: crate::websocket::channels::FutOptSubscription,
    ) -> Result<(), MarketDataError> {
        if self.is_closed() {
            return Err(MarketDataError::ClientClosed);
        }

        let (json, expanded) = frame_subscribe_futopt(sub)?;
        self.record_and_send(expanded, json)
    }

    /// Record `rows`, and send `json`, their frame, if the client is
    /// connected; otherwise the handoff to the next connection sends them
    /// (#407, #409). Records nothing if the client is closed or closing.
    fn record_and_send(
        &self,
        rows: Vec<SubscribeRequest>,
        json: String,
    ) -> Result<(), MarketDataError> {
        let sender = {
            let _handoff = self.shared.handoff.lock().unwrap_or_else(PoisonError::into_inner);
            let sender = self.connected_sender()?;
            for row in rows {
                self.shared.subscriptions.subscribe(row);
            }
            sender
        };
        // Sent outside `handoff`: a full queue blocks.
        match sender {
            Some(sender) => self.send_recorded(sender, json),
            None => Ok(()),
        }
    }

    /// Send the frame of a change already made to the stored subscriptions,
    /// on the sender [`connected_sender`](Self::connected_sender) picked. A
    /// connection lost in between is not an error when another one follows:
    /// that one is sent the stored subscriptions as they are now (#409).
    fn send_recorded(
        &self,
        sender: Option<mpsc::SyncSender<String>>,
        json: String,
    ) -> Result<(), MarketDataError> {
        let Err(e) = send_on(sender, json) else { return Ok(()) };
        // `disconnect()` or `force_close()`: nothing follows.
        if self.shared.closing.load(Ordering::SeqCst) {
            return Err(e);
        }
        let retries = self
            .shared
            .reconnection
            .lock()
            .expect("reconnection lock poisoned")
            .should_reconnect(None, None);
        let replaced = match *self.shared.state.read().expect("state lock poisoned") {
            ConnectionState::Closed { .. } => false,
            // Still to be reported lost: the policy decides what follows.
            ConnectionState::Connected => retries,
            // Lost, or being replaced by `reconnect()`.
            _ => true,
        };
        if replaced { Ok(()) } else { Err(e) }
    }

    /// `None` when not connected, so nothing is to be sent; otherwise what
    /// the write slot holds. Called under `handoff`, so that it is the
    /// sender of the connection the state is of.
    ///
    /// `ClientClosed` once the client is closed or closing: no connection
    /// follows, so "not connected" would not mean "sent later" (#502). A
    /// close does not take `handoff`, so this is checked last: it sets
    /// `closing` before it clears the slot or changes the state, and whoever
    /// read either as it left them sees `closing` here.
    fn connected_sender(
        &self,
    ) -> Result<Option<Option<mpsc::SyncSender<String>>>, MarketDataError> {
        let sender = self.is_connected().then(|| {
            self.shared.write_tx_slot.lock().expect("write_tx_slot lock poisoned").clone()
        });
        #[cfg(test)]
        self.shared.sender_read.reached();
        if self.shared.closing.load(Ordering::SeqCst) || self.is_closed() {
            return Err(MarketDataError::ClientClosed);
        }
        Ok(sender)
    }

    /// Unsubscribe by server id or local key.
    ///
    /// Same semantics as the async client's `unsubscribe`: both forms remove
    /// the local subscription, and a key whose ACK has not arrived yet is
    /// unsubscribed when the ACK brings its server id (#136).
    ///
    /// # Errors
    /// Returns `ClientClosed` if the client has been closed or is being closed,
    /// and [`MarketDataError`] on transport, protocol, deserialization,
    /// validation, or peer-initiated failures.
    #[cfg_attr(
        feature = "tracing",
        tracing::instrument(target = "fugle_marketdata::ws", name = "ws.sync.unsubscribe", skip(self, ids))
    )]
    pub fn unsubscribe(
        &self,
        ids: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<(), MarketDataError> {
        if self.is_closed() {
            return Err(MarketDataError::ClientClosed);
        }

        let keys: Vec<String> = ids.into_iter().map(Into::into).collect();
        if keys.is_empty() {
            return Ok(());
        }

        // One step with respect to a handoff, so that an id the lost
        // connection issued is never sent on the next one (#409).
        let (wire_ids, sender) = {
            let _handoff = self.shared.handoff.lock().unwrap_or_else(PoisonError::into_inner);
            let sender = self.connected_sender()?;
            (unsubscribe_wire_ids(&self.shared.subscriptions, &keys), sender)
        };
        match sender {
            Some(sender) if !wire_ids.is_empty() => {
                self.send_recorded(sender, frame_unsubscribe(wire_ids)?)
            }
            _ => Ok(()),
        }
    }

    /// Get all active subscriptions.
    pub fn subscriptions(&self) -> Vec<SubscribeRequest> {
        self.shared.subscriptions.get_all()
    }

    /// Get list of active subscription keys.
    pub fn subscription_keys(&self) -> Vec<String> {
        self.shared.subscriptions.keys()
    }

    /// Number of currently active subscriptions.
    pub fn subscription_count(&self) -> usize {
        self.shared.subscriptions.count()
    }

    /// Number of inbound messages dropped because the consumer fell behind,
    /// counted from the start of the current connection.
    ///
    /// Messages are dropped rather than blocking the read thread: when the
    /// message buffer is full, new arrivals under `MessageOverflow::DropNewest`
    /// (the default) and the oldest unread ones under
    /// `MessageOverflow::DropOldest`; with `message_max_age` set, unread
    /// messages older than that as well. A
    /// non-zero value usually indicates the consumer (`stream_receiver()`
    /// reader) is too slow or stalled.
    ///
    /// Restarts from zero when `connect()` or a reconnect attempt opens a
    /// new connection; after `disconnect()` it still reads the last
    /// connection's count. With the `metrics` feature the exported counter
    /// is not reset and keeps counting across connections.
    pub fn messages_dropped_total(&self) -> u64 {
        self.shared.messages_dropped.load()
    }

    /// A handle reading [`messages_dropped_total`](Self::messages_dropped_total)
    /// that stays readable after this client is dropped.
    pub fn messages_dropped_handle(&self) -> MessagesDroppedHandle {
        MessagesDroppedHandle::new(self.shared.messages_dropped.clone())
    }

    /// Total number of lifecycle [`ConnectionEvent`]s dropped because the
    /// stream already held `event_buffer` unread events, since this client
    /// was constructed.
    ///
    /// Mirrors [`Self::messages_dropped_total`] for events. Drop-newest
    /// backpressure: while the event allowance is full, new events are
    /// discarded rather than blocking the supervisor. `Authenticated`,
    /// `Unauthenticated`, `Disconnected` and `ReconnectFailed` are the
    /// exception: they are always queued.
    ///
    /// Counter is monotonic and thread-safe (`AtomicU64`).
    #[must_use]
    pub fn events_dropped_total(&self) -> u64 {
        self.shared.events_dropped.load()
    }

    /// Returns `true` iff at least one active subscription matches the
    /// given channel and symbol. Modifier-suffixed forms (`:afterhours`,
    /// `:oddlot`) are matched alongside the base form.
    pub fn is_subscribed(&self, channel: &Channel, symbol: &str) -> bool {
        let base = format!("{}:{}", channel.as_str(), symbol);
        let modifier_prefix = format!("{}:", base);
        self.shared
            .subscriptions
            .keys()
            .iter()
            .any(|k| k == &base || k.starts_with(&modifier_prefix))
    }

    /// Manually reconnect. Stops the current connection, calls connect() —
    /// simpler and safer than poking the supervisor — then re-sends every
    /// stored subscription. A subscription that cannot be re-sent is reported
    /// as an `Error` event naming its key; the rest are still sent and the
    /// first failure is returned.
    ///
    /// The old connection is given [`DEFAULT_SHUTDOWN_TIMEOUT`] (5 seconds)
    /// to write what was queued and close. A server that is not reading does
    /// not hold the call back longer: the socket is then shut down, and the
    /// new connection is sent the stored subscriptions. A frame queued by
    /// [`send`](Self::send) and not yet written is lost with it.
    ///
    /// # Errors
    /// Returns [`MarketDataError`] on transport, protocol, deserialization,
    /// validation, or peer-initiated failures, and code 2011 while another
    /// `connect()` or `reconnect()` is in progress.
    pub fn reconnect(&self) -> Result<(), MarketDataError> {
        if self.is_closed() {
            return Err(MarketDataError::ClientClosed);
        }
        // Held until the new connection is up, so that a `connect()` made
        // while the old one ends is refused as one in progress (#409).
        let Some(claim) = self.connect_gate.try_claim() else {
            return Err(MarketDataError::AlreadyConnected);
        };
        self.stop_supervisor_for_reconnect()?;
        // Reset the reconnection counter for a fresh attempt.
        {
            let mut mgr = self.shared.reconnection.lock().expect("reconnection lock poisoned");
            mgr.reset();
        }

        // `open()` sends the stored subscriptions itself.
        self.open(Some(claim))?
    }

    /// The first half of [`reconnect`](Self::reconnect): end the current
    /// connection without the client reading `Closed` on the way, so that
    /// `subscribe()` and `unsubscribe()` keep working for the new one
    /// (#409). Any `Closed` stays final: the server's normal close or
    /// reconnect attempts exhausted, as on the async client, and a
    /// `disconnect()` / `force_close()` made meanwhile (`ClientClosed`).
    ///
    /// The caller holds the connect gate, so this runs one at a time.
    fn stop_supervisor_for_reconnect(&self) -> Result<(), MarketDataError> {
        self.shared.replacing.store(true, Ordering::SeqCst);
        self.shared.should_stop.store(true, Ordering::SeqCst);
        {
            let _handoff = self.shared.handoff.lock().unwrap_or_else(PoisonError::into_inner);
            // The connection stops reading `Connected` together with losing
            // its sender. Compared and set under one lock, so a `Closed`
            // recorded meanwhile is not overwritten.
            {
                let mut state = self.shared.state.write().expect("state lock poisoned");
                if matches!(*state, ConnectionState::Connected) {
                    #[cfg(test)]
                    self.shared.leaving_connected.reached();
                    *state = ConnectionState::Disconnected;
                }
            }
            *self.shared.write_tx_slot.lock().expect("write_tx_slot lock poisoned") = None;
        }
        let handle = self.take_supervisor();
        // Also with a `disconnect()` holding the handle: no new connection
        // while the old supervisor runs.
        self.shared.wait_at_most(DEFAULT_SHUTDOWN_TIMEOUT);
        if let Some(handle) = handle {
            let _ = handle.join();
        }
        #[cfg(test)]
        self.shared.supervisor_stopped.reached();
        self.shared.replacing.store(false, Ordering::SeqCst);
        // Cleared before `closing` is read: a `disconnect()` sets them in the
        // other order, so it is either seen here or sets the flag again.
        self.shared.should_stop.store(false, Ordering::SeqCst);
        if self.shared.closing.load(Ordering::SeqCst) {
            self.shared.should_stop.store(true, Ordering::SeqCst);
            return Err(MarketDataError::ClientClosed);
        }
        Ok(())
    }

    /// Send an arbitrary WebSocket request frame.
    ///
    /// # Errors
    /// Returns `ConnectionError` (2001) while there is no connection to send
    /// on: before [`connect`](Self::connect), and during a reconnect until
    /// the stored subscriptions have been queued on the new connection. The
    /// frame is not sent later. Wait for
    /// [`Authenticated`](ConnectionEvent::Authenticated) before trying again.
    ///
    /// Returns `ClientClosed` if the client has been closed, and
    /// [`MarketDataError`] on transport, protocol, deserialization,
    /// validation, or peer-initiated failures.
    pub fn send(&self, request: WebSocketRequest) -> Result<(), MarketDataError> {
        if self.is_closed() {
            return Err(MarketDataError::ClientClosed);
        }
        let json = frame_request(&request)?;
        self.enqueue_write(json)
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
    pub fn measure_latency(&self, timeout: Option<Duration>) -> Result<Duration, MarketDataError> {
        let timeout = latency_timeout_or_default(timeout)?;
        if !self.is_connected() {
            return Err(MarketDataError::ClientClosed);
        }
        let deadline = Instant::now() + timeout;
        let (tx, rx) = mpsc::sync_channel(1);
        let state = self.shared.latency.register(move |arrived| {
            let _ = tx.try_send(arrived);
        });
        let sent = Instant::now();
        let result = latency_frame(state.clone())
            .and_then(|frame| self.enqueue_write_until(frame, deadline))
            .and_then(|()| {
                match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                    Ok(arrived) => Ok(arrived.saturating_duration_since(sent)),
                    Err(mpsc::RecvTimeoutError::Timeout) => Err(latency_timeout()),
                    Err(mpsc::RecvTimeoutError::Disconnected) => Err(latency_connection_lost()),
                }
            });
        if result.is_err() {
            self.shared.latency.cancel(&state);
        }
        result
    }

    /// [`enqueue_write`](Self::enqueue_write), giving up at `deadline` while
    /// the queue is full instead of blocking on it.
    fn enqueue_write_until(&self, json: String, deadline: Instant) -> Result<(), MarketDataError> {
        let sender = self
            .shared
            .write_tx_slot
            .lock()
            .expect("write_tx_slot lock poisoned")
            .clone()
            .ok_or(MarketDataError::ClientClosed)?;
        let mut json = json;
        loop {
            match sender.try_send(json) {
                Ok(()) => return Ok(()),
                Err(mpsc::TrySendError::Disconnected(_)) => return Err(latency_connection_lost()),
                Err(mpsc::TrySendError::Full(back)) => {
                    if Instant::now() >= deadline {
                        return Err(latency_timeout());
                    }
                    json = back;
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }

    fn enqueue_write(&self, json: String) -> Result<(), MarketDataError> {
        let sender_clone = {
            let guard = self.shared.write_tx_slot.lock().expect("write_tx_slot lock poisoned");
            guard.clone()
        };
        send_on(sender_clone, json)
    }

    /// The supervisor's handle, the lock released on return.
    fn take_supervisor(&self) -> Option<thread::JoinHandle<()>> {
        self.supervisor_handle.lock().expect("supervisor handle lock poisoned").take()
    }

    /// Leave a thread to shut the socket down if the supervisor, told to stop
    /// at `stopped_at`, stops getting frames out.
    fn watch_supervisor(&self, stopped_at: Instant) {
        let shared = Arc::clone(&self.shared);
        let watching = thread::Builder::new()
            .name("fugle-ws-shutdown".to_string())
            .spawn(move || shared.wait_unless_stalled(stopped_at));
        if watching.is_err() {
            self.shared.shutdown_socket();
        }
    }

    /// Report a step of a `connect()`: set the state to `next` and queue
    /// `event`. `ConnectionAborted` once `disconnect()` or `force_close()`
    /// has been called: nothing follows the final event they report, and
    /// the state they leave is kept (#441).
    fn connect_step(
        &self,
        next: ConnectionState,
        event: Option<ConnectionEvent>,
    ) -> Result<(), MarketDataError> {
        if self.shared.closing.load(Ordering::SeqCst)
            || !self.shared.stream.connect_step(&self.shared.state, next, event)
        {
            return Err(MarketDataError::ConnectionAborted);
        }
        Ok(())
    }
}

impl Drop for WebSocketClient {
    fn drop(&mut self) {
        // Best-effort shutdown. The supervisor writes what was queued first;
        // a server that stops reading has its socket shut down, so the join
        // is bounded (#426).
        let stopped_at = Instant::now();
        self.shared.closing.store(true, Ordering::SeqCst);
        self.shared.should_stop.store(true, Ordering::SeqCst);
        *self.shared.write_tx_slot.lock().expect("write_tx_slot lock poisoned") = None;
        if let Some(handle) = self.take_supervisor() {
            self.shared.wait_unless_stalled(stopped_at);
            let _ = handle.join();
        }
    }
}

/// Push `json` onto `sender`, the write slot's content.
fn send_on(
    sender: Option<mpsc::SyncSender<String>>,
    json: String,
) -> Result<(), MarketDataError> {
    match sender {
        Some(tx) => tx.send(json).map_err(|_| MarketDataError::ConnectionError {
            msg: "Writer queue closed (supervisor exited)".to_string(),
        }),
        None => Err(MarketDataError::ConnectionError {
            msg: "Not connected".to_string(),
        }),
    }
}

#[cfg(test)]
#[path = "handoff_tests.rs"]
mod handoff_tests;

#[cfg(test)]
#[path = "write_failure_tests.rs"]
mod write_failure_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AuthRequest;

    #[test]
    fn test_new_starts_disconnected() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test"));
        let client = WebSocketClient::new(config);
        assert_eq!(client.state(), ConnectionState::Disconnected);
        assert!(!client.is_closed());
        assert!(!client.is_connected());
    }

    #[test]
    fn test_connect_rejects_blank_credential_before_connecting() {
        for auth in [AuthRequest::with_api_key(""), AuthRequest::with_sdk_token("\t")] {
            let config = ConnectionConfig::new("ws://127.0.0.1:1", auth);
            let client = WebSocketClient::new(config);

            let err = client.connect().expect_err("blank credential");
            assert!(matches!(err, MarketDataError::ConfigError(_)), "{err:?}");
            assert_eq!(client.state(), ConnectionState::Disconnected);
        }
    }

    #[test]
    fn events_dropped_total_starts_at_zero() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test"));
        let client = WebSocketClient::new(config);
        assert_eq!(client.events_dropped_total(), 0);
    }

    #[test]
    fn events_dropped_increments_on_saturation() {
        let config = ConnectionConfig::builder("wss://example.com", AuthRequest::with_api_key("k"))
            .event_buffer(1) // saturate after a single unread event
            .build();
        let client = WebSocketClient::new(config);

        // Cheap and deterministic: report straight through the shared stream
        // without connecting.
        for _ in 0..3 {
            client.shared.stream.emit(ConnectionEvent::Connecting);
        }
        assert_eq!(client.events_dropped_total(), 2);
        assert_eq!(client.messages_dropped_total(), 0);
    }

    #[test]
    fn test_subscribe_before_connect_records_subscription() {
        use crate::models::Channel;
        use crate::websocket::channels::StockSubscription;
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test"));
        let client = WebSocketClient::new(config);

        let sub = StockSubscription::new(Channel::Trades, "2330");
        client.subscribe(sub).unwrap();

        assert_eq!(client.subscription_keys().len(), 1);
    }

    #[test]
    fn test_unsubscribe_when_disconnected_removes_state() {
        use crate::models::Channel;
        use crate::websocket::channels::StockSubscription;
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test"));
        let client = WebSocketClient::new(config);

        let sub = StockSubscription::new(Channel::Trades, "2330");
        client.subscribe(sub).unwrap();
        assert_eq!(client.subscription_keys().len(), 1);

        client.unsubscribe(["trades:2330"]).unwrap();
        assert_eq!(client.subscription_keys().len(), 0);
    }

    #[test]
    fn test_subscription_count_zero_on_fresh_client() {
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test"));
        let client = WebSocketClient::new(config);
        assert_eq!(client.subscription_count(), 0);
    }

    #[test]
    fn test_subscription_count_tracks_subscribe_unsubscribe() {
        use crate::models::Channel;
        use crate::websocket::channels::StockSubscription;
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test"));
        let client = WebSocketClient::new(config);

        client.subscribe(StockSubscription::new(Channel::Trades, "2330")).unwrap();
        client.subscribe(StockSubscription::new(Channel::Books, "2330")).unwrap();
        assert_eq!(client.subscription_count(), 2);

        client.unsubscribe(["trades:2330"]).unwrap();
        assert_eq!(client.subscription_count(), 1);
    }

    #[test]
    fn test_is_subscribed_positive_match() {
        use crate::models::Channel;
        use crate::websocket::channels::StockSubscription;
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test"));
        let client = WebSocketClient::new(config);

        client.subscribe(StockSubscription::new(Channel::Trades, "2330")).unwrap();
        assert!(client.is_subscribed(&Channel::Trades, "2330"));
    }

    #[test]
    fn test_is_subscribed_negative_match_other_channel() {
        use crate::models::Channel;
        use crate::websocket::channels::StockSubscription;
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test"));
        let client = WebSocketClient::new(config);

        client.subscribe(StockSubscription::new(Channel::Trades, "2330")).unwrap();
        assert!(!client.is_subscribed(&Channel::Books, "2330"));
        assert!(!client.is_subscribed(&Channel::Trades, "1234"));
    }

    #[test]
    fn test_is_subscribed_false_on_fresh_client() {
        use crate::models::Channel;
        let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test"));
        let client = WebSocketClient::new(config);
        assert!(!client.is_subscribed(&Channel::Trades, "2330"));
    }
}
