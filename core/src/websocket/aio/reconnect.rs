//! Reconnection and fresh-connect helpers for the async client.

use crate::websocket::aio::connect_wait::{ConnectWaiters, ReconnectEnd};
use crate::websocket::aio::writer::{
    start_writer_with, write_queue, WriteFailure, Writers,
};
use crate::websocket::aio::{SharedState, WsSink, WsStream};
use crate::websocket::connection_event::ConnectionClose;
use crate::websocket::credentials::CredentialsSlot;
use crate::websocket::tunnel::Tunnel;
use crate::websocket::stream_queue::{rejected_reason, StreamSender, MAX_ATTEMPTS_REASON};
use crate::websocket::sync::owner_thread::{report_resubscribe_failures, ResubscribeFailure};
use crate::websocket::protocol::{
    classify_auth_response, closed_during_auth, frame_auth, frame_resubscribe, AuthHandshake,
    AuthOutcome, ResubscribeFrame, AUTH_FAILED_CLOSE_TIMEOUT,
};
use crate::models::WebSocketMessage;
use crate::websocket::{
    ConnectionConfig, ConnectionEvent, ConnectionState, DisconnectIntent, ReconnectionManager,
    SubscriptionManager,
};
use crate::{AuthRequest, MarketDataError};
use futures_util::{SinkExt, StreamExt};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError};
use tokio::sync::mpsc as tokio_mpsc;
use tokio::sync::{oneshot, Mutex, Notify};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout, Duration};
use tokio_tungstenite::tungstenite::handshake::client::Response;
use tokio_tungstenite::{
    client_async_tls_with_config, connect_async_tls_with_config, Connector, MaybeTlsStream,
    WebSocketStream,
};
use tokio_tungstenite::tungstenite::Message;

/// Build the rustls `Connector` shared by initial connect and reconnect paths.
/// Same `Arc<ClientConfig>` is reused across reconnects so the OS trust-store
/// load (`rustls-native-certs`) is amortized.
pub(crate) fn tls_connector_for(
    config: &ConnectionConfig,
) -> Result<Connector, MarketDataError> {
    let client_config = crate::tls::build_rustls_config(&config.tls)?;
    Ok(Connector::Rustls(client_config))
}

/// Open the WebSocket: directly, or through the proxy the configuration
/// calls for. Shared by `WebSocketClient::connect` and `try_connect`, which
/// bound it with `connect_timeout` and may drop it at any point.
pub(crate) async fn open_ws(
    config: &ConnectionConfig,
    connector: Connector,
) -> Result<(WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>, Response), MarketDataError> {
    let opened = match Tunnel::for_config(config)? {
        None => {
            connect_async_tls_with_config(&config.url, None, false, Some(connector)).await
        }
        // TLS verifies the target's name, taken from the URL, not the proxy's.
        Some(tunnel) => {
            let tcp = tunnel.open().await?;
            client_async_tls_with_config(&config.url, tcp, None, Some(connector)).await
        }
    };
    opened.map_err(MarketDataError::from_tungstenite)
}

/// Put each of `frames` on a channel that has room for all of them and that
/// nothing drains yet, without waiting; returns the ones that could not be,
/// unreported: they are reported after the connection's `Authenticated`.
pub(crate) fn queue_subscriptions(
    frames: Vec<ResubscribeFrame>,
    write_tx: &tokio_mpsc::Sender<String>,
) -> Vec<ResubscribeFailure> {
    let mut failures = Vec::new();
    for ResubscribeFrame { label, frame } in frames {
        let sent = frame.and_then(|json| {
            write_tx.try_send(json).map_err(|e| MarketDataError::ConnectionError {
                msg: format!("Failed to queue the frame: {e}"),
            })
        });
        if let Err(e) = sent {
            failures.push((label, e));
        }
    }
    failures
}

/// Send the auth frame for `auth`, then read frames off `ws_read` until a terminal
/// auth outcome arrives or `config.auth_timeout` elapses. The text frames read are
/// returned with the outcome, to be queued after the matching event (#68).
/// Shared by
/// `WebSocketClient::connect` and `try_connect` so the auth protocol cannot
/// drift between fresh-connect and reconnect.
///
/// On a handshake that failed or was rejected the connection is closed,
/// within [`AUTH_FAILED_CLOSE_TIMEOUT`], before it is given up: a server that
/// sent a Close gets its reply, any other gets a Close of ours, rather than a
/// dropped socket (#292).
pub(crate) async fn authenticate(
    ws_sink: &mut WsSink,
    ws_read: &mut WsStream,
    auth: AuthRequest,
    config: &ConnectionConfig,
    stream: &StreamSender,
) -> AuthHandshake {
    // The drop count restarts with each connection attempt.
    stream.start_connection();
    let auth_json = match frame_auth(auth) {
        Ok(json) => json,
        Err(e) => return AuthHandshake::Failed(e),
    };
    if let Err(e) = ws_sink.send(Message::Text(auth_json.into())).await {
        return AuthHandshake::Failed(MarketDataError::from_tungstenite(e));
    }
    let handshake = await_auth_response(ws_read, config.auth_timeout).await;
    if !matches!(handshake, AuthHandshake::Authenticated { .. }) {
        let _ = timeout(AUTH_FAILED_CLOSE_TIMEOUT, ws_sink.close()).await;
    }
    handshake
}

/// Read frames off `ws_read` until a terminal auth outcome arrives or
/// `auth_timeout` elapses.
pub(crate) async fn await_auth_response(
    ws_read: &mut WsStream,
    auth_timeout: Duration,
) -> AuthHandshake {
    let result = timeout(auth_timeout, async {
        let mut frames = Vec::new();
        while let Some(msg_result) = ws_read.next().await {
            match msg_result {
                Ok(Message::Text(text)) => {
                    if let Ok(ws_msg) = crate::websocket::protocol::parse_text_frame(&text) {
                        let outcome = classify_auth_response(&ws_msg);
                        frames.push(ws_msg);
                        match outcome {
                            AuthOutcome::Authenticated(data) => {
                                return AuthHandshake::Authenticated { data, frames }
                            }
                            AuthOutcome::Rejected { message, data } => {
                                return AuthHandshake::Rejected { message, data, frames }
                            }
                            AuthOutcome::Failed(e) => return AuthHandshake::Failed(e),
                            AuthOutcome::Pending => {}
                        }
                    }
                }
                // No auth outcome can follow a Close (#292).
                Ok(Message::Close(frame)) => {
                    return AuthHandshake::Failed(closed_during_auth(frame.as_ref()))
                }
                Err(e) => return AuthHandshake::Failed(MarketDataError::from_tungstenite(e)),
                _ => {}
            }
        }
        AuthHandshake::Failed(closed_during_auth(None))
    })
    .await;
    result.unwrap_or_else(|_| {
        AuthHandshake::Failed(MarketDataError::TimeoutError {
            operation: "WebSocket authentication".to_string(),
        })
    })
}

/// Attempt auto-reconnection after a disconnect.
///
/// Called from within the dispatch loop's spawned task. Takes owned values
/// (cloned from the spawned task) because `mpsc::Sender` is `!Sync` and
/// holding `&mpsc::Sender` across await points would make the future `!Send`.
/// Returns the new read half and the receiver of its writer's failed write
/// on successful reconnect, `None` if the policy does not retry `close`
/// (see [`ReconnectionManager::should_reconnect`]), all attempts are
/// exhausted, an attempt's credentials were rejected (#201), or
/// `shutdown_requested` was set.
///
/// Once `disconnect()` sets `shutdown_requested` this emits nothing further
/// (`disconnect()` queues the final `Disconnected` itself, #98):
/// the flag is checked before each attempt, after its backoff sleep, and
/// inside [`try_connect`] before each lifecycle event. `shutdown_notify`
/// ends a backoff sleep or connection attempt in progress, and a connection
/// that authenticates after shutdown was requested is dropped instead of
/// installed, so `disconnect()` need not wait out its drain budget (#110).
///
/// When it gives up after an attempt, how it ended is recorded in `waiters`
/// before the state becomes `Closed`, for a `connect()` waiting on it
/// (#230).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn try_reconnect(
    close: ConnectionClose,
    reconnection: Arc<Mutex<ReconnectionManager>>,
    config: ConnectionConfig,
    state: SharedState,
    stream: StreamSender,
    ws_sink: Arc<Mutex<Option<WsSink>>>,
    write_tx_slot: Arc<Mutex<Option<tokio_mpsc::Sender<String>>>>,
    writer_handle: Arc<Mutex<Option<JoinHandle<()>>>>,
    writers: Arc<Writers>,
    subscriptions: Arc<SubscriptionManager>,
    handoff: Arc<std::sync::Mutex<()>>,
    shutdown_requested: Arc<AtomicBool>,
    shutdown_notify: Arc<Notify>,
    waiters: Arc<ConnectWaiters>,
    credentials: Arc<CredentialsSlot>,
) -> Option<(WsStream, oneshot::Receiver<WriteFailure>)> {
    let stopping = || shutdown_requested.load(Ordering::SeqCst);
    // Registered before the flag is first read: shutdown sets the flag
    // before notifying, so it is either seen by `stopping()` or wakes this.
    let shutdown = shutdown_notify.notified();
    tokio::pin!(shutdown);
    shutdown.as_mut().enable();

    // Check if we should attempt reconnection
    let should_reconnect = {
        let reconnection = reconnection.lock().await;
        reconnection.should_reconnect(close.code, close.last_error_code)
    };

    if !should_reconnect {
        // Not retriable. The close was already reported as
        // `Disconnected { will_reconnect: false }`, which recorded the
        // matching `Closed` state (#86); no attempt was made, so there is no
        // `ReconnectFailed` to report.
        return None;
    }

    // Attempt reconnection with exponential backoff. Liveness detection
    // is owned by each dispatch-task instance via the read-site timeout;
    // a successful reconnect spawns a fresh dispatch task that picks up
    // a fresh timeout window. No separate pause/resume needed.
    loop {
        if stopping() {
            return None;
        }
        let delay = {
            let mut reconnection = reconnection.lock().await;
            reconnection.next_delay()
        };

        match delay {
            Some(d) => {
                let attempt = {
                    let reconnection = reconnection.lock().await;
                    reconnection.current_attempt()
                };

                // A close reported since the check above ends the loop
                // here, so nothing follows the final event (#145).
                if !stream.connect_step(
                    &state,
                    ConnectionState::Reconnecting { attempt },
                    Some(ConnectionEvent::Reconnecting { attempt }),
                ) {
                    return None;
                }
                crate::tracing_compat::warn!(
                    target: "fugle_marketdata::ws",
                    attempt,
                    delay_ms = d.as_millis() as u64,
                    "ws reconnect attempt"
                );

                // Wait before reconnecting
                tokio::select! {
                    () = sleep(d) => {}
                    () = shutdown.as_mut() => return None,
                }
                if stopping() {
                    return None;
                }

                // Try to connect and authenticate. A shutdown drops the
                // attempt where it stands; `disconnect()` reports the
                // stopped reconnect itself (#98).
                #[cfg(test)]
                waiters.reconnect_attempts.fetch_add(1, Ordering::SeqCst);
                let connected = tokio::select! {
                    // Read per attempt: a credential set during the
                    // backoff is the one sent (#322).
                    result = try_connect(
                        config.clone(),
                        credentials.current(),
                        Arc::clone(&state),
                        stream.clone(),
                        &shutdown_requested,
                    ) => result,
                    () = shutdown.as_mut() => return None,
                };
                match connected {
                    Ok((new_sink, ws_read, data, frames)) => {
                        // Reset reconnection manager on success
                        {
                            let mut reconnection = reconnection.lock().await;
                            reconnection.reset();
                        }

                        #[cfg(test)]
                        waiters.replay_hold.reached().await;

                        // Replace the old writer, then install the new sink,
                        // unless shutdown was requested meanwhile. The stored
                        // subscriptions are handed over as in a first
                        // `connect()` (#409): under `handoff`, with the write
                        // slot held, and written only once `Authenticated`
                        // has been queued (#174).
                        let (write_failed_rx, failures) = {
                            let (_, write_failed_rx, failures) = start_writer_with(
                                new_sink,
                                &ws_sink,
                                &write_tx_slot,
                                &writer_handle,
                                &writers,
                                stream.clone(),
                                Some(&shutdown_requested),
                                || {
                                    let (write_tx, write_rx, failures) = {
                                        let _handoff = handoff
                                            .lock()
                                            .unwrap_or_else(PoisonError::into_inner);
                                        // Ids the lost connection issued are stale.
                                        subscriptions.clear_server_ids();
                                        let stored = frame_resubscribe(subscriptions.get_all());
                                        let (write_tx, write_rx) = write_queue(stored.len());
                                        let failures = queue_subscriptions(stored, &write_tx);
                                        // A close reported meanwhile keeps it
                                        // from reopening (#145).
                                        let open = stream.connect_step(
                                            &state,
                                            ConnectionState::Connected,
                                            None,
                                        );
                                        (write_tx, write_rx, open.then_some(failures))
                                    };
                                    // Outside `handoff`: queuing the event
                                    // wakes the consumer.
                                    let failures = failures.filter(|_| {
                                        stream.reconnect_authenticated(&state, data, frames)
                                    });
                                    match failures {
                                        Some(failures) => (write_tx, write_rx, Some(failures)),
                                        // Closed: nothing is to be written.
                                        None => {
                                            let (write_tx, write_rx) = write_queue(0);
                                            (write_tx, write_rx, None)
                                        }
                                    }
                                },
                            )
                            .await?;
                            (write_failed_rx, failures?)
                        };
                        crate::tracing_compat::info!(target: "fugle_marketdata::ws", "ws authenticated");
                        let _ = report_resubscribe_failures(&stream, failures);

                        // Liveness detection auto-restarts: the caller of
                        // try_reconnect re-enters the dispatch loop with this
                        // new ws_read, and dispatch_messages's read-site
                        // timeout is a fresh `tokio::time::timeout` per loop
                        // iteration.
                        return Some((ws_read, write_failed_rx));
                    }
                    // The close was reported meanwhile (#145).
                    Err(MarketDataError::ClientClosed) => return None,
                    // Stopped mid-attempt; the shutdown path owns the close.
                    Err(_) if stopping() => return None,
                    // The server rejected the credentials (reported as
                    // `Unauthenticated` by `try_connect`): the same ones
                    // would be rejected again, so the loop stops here with
                    // `ReconnectFailed`, the state `Closed` (#201).
                    Err(MarketDataError::AuthError { msg, .. }) => {
                        let attempts = {
                            let reconnection = reconnection.lock().await;
                            reconnection.current_attempt()
                        };
                        waiters.set_end(Some(ReconnectEnd::Rejected { message: msg.clone() }));
                        // Unless a racing `disconnect()` reported the close first.
                        stream.reconnect_failed(
                            &state,
                            close.code,
                            attempts,
                            rejected_reason(&msg),
                            DisconnectIntent::Server,
                        );
                        return None;
                    }
                    Err(e) => {
                        // Report why this attempt failed before the next
                        // `Reconnecting` (#200), as the sync client does.
                        if !stream.emit_unless_closed(ConnectionEvent::error(&e)) {
                            return None;
                        }
                        continue;
                    }
                }
            }
            None => {
                // Max attempts reached
                let attempts = {
                    let reconnection = reconnection.lock().await;
                    reconnection.current_attempt()
                };
                waiters.set_end(Some(ReconnectEnd::MaxAttempts { attempts }));

                // Unless a racing `disconnect()` reported the close first.
                stream.reconnect_failed(
                    &state,
                    close.code,
                    attempts,
                    MAX_ATTEMPTS_REASON.to_string(),
                    DisconnectIntent::Network,
                );

                return None;
            }
        }
    }
}

/// What [`try_connect`] hands over: the two halves of the socket, and the
/// payload and frames of the handshake, not reported yet.
pub(crate) type AuthenticatedSocket = (WsSink, WsStream, serde_json::Value, Vec<WebSocketMessage>);

/// Attempt a fresh connection: connect to WebSocket and authenticate.
///
/// On success, returns the write sink, the read stream and the handshake,
/// the state still `Authenticating`. The caller installs the sink, reports
/// `Authenticated` and sets up dispatch. Takes owned values for Send safety.
///
/// Only the reconnect loop calls this. If `shutdown_requested` is set while
/// connecting, or the client's close has been reported (#145), the new
/// connection is dropped without emitting further events or changing the
/// state, and `ClientClosed` is returned. Any other error leaves the state
/// `Disconnected`: a transport or handshake failure is the caller's to
/// report (#200), its lifecycle events ending at `Connecting` or
/// `Connected`; rejected credentials are reported here as `Unauthenticated`
/// and returned as `AuthError`, on which the caller stops (#201).
pub(crate) async fn try_connect(
    config: ConnectionConfig,
    auth: AuthRequest,
    state: SharedState,
    stream: StreamSender,
    shutdown_requested: &AtomicBool,
) -> Result<AuthenticatedSocket, MarketDataError> {
    let stopping = || shutdown_requested.load(Ordering::SeqCst);

    // Each step is reported only if the client's close has not been (#145).
    if !stream.connect_step(&state, ConnectionState::Connecting, Some(ConnectionEvent::Connecting {})) {
        return Err(MarketDataError::ClientClosed);
    }

    // Connect to WebSocket
    let tls_connector = match tls_connector_for(&config) {
        Ok(connector) => connector,
        Err(e) => {
            if !stream.connect_step(&state, ConnectionState::Disconnected, None) {
                return Err(MarketDataError::ClientClosed);
            }
            return Err(e);
        }
    };
    let connect_result = timeout(
        config.connect_timeout,
        open_ws(&config, tls_connector),
    )
    .await;

    let (ws_stream, _response) = match connect_result {
        Ok(Ok(connected)) => connected,
        Ok(Err(err)) => {
            if !stream.connect_step(&state, ConnectionState::Disconnected, None) {
                return Err(MarketDataError::ClientClosed);
            }
            return Err(err);
        }
        Err(_) => {
            if !stream.connect_step(&state, ConnectionState::Disconnected, None) {
                return Err(MarketDataError::ClientClosed);
            }
            return Err(MarketDataError::TimeoutError {
                operation: "WebSocket connect".to_string(),
            });
        }
    };

    // Split the stream
    let (mut new_ws_sink, mut ws_read) = ws_stream.split();

    if stopping() {
        return Err(MarketDataError::ClientClosed);
    }
    crate::tracing_compat::info!(target: "fugle_marketdata::ws", "ws connected");
    if !stream.connect_step(
        &state,
        ConnectionState::Authenticating,
        Some(ConnectionEvent::Connected {}),
    ) {
        return Err(MarketDataError::ClientClosed);
    }

    // Shared with WebSocketClient::connect
    let handshake = authenticate(
        &mut new_ws_sink,
        &mut ws_read,
        auth,
        &config,
        &stream,
    )
    .await;
    if stopping() {
        return Err(MarketDataError::ClientClosed);
    }

    match handshake {
        AuthHandshake::Authenticated { data, frames } => {
            Ok((new_ws_sink, ws_read, data, frames))
        }
        AuthHandshake::Rejected { message, data, frames } => {
            if !stream.connect_step(&state, ConnectionState::Disconnected, None)
                || !stream.unauthenticated(message.clone(), data, frames)
            {
                return Err(MarketDataError::ClientClosed);
            }
            Err(MarketDataError::AuthError { msg: message, http: None })
        }
        AuthHandshake::Failed(e) => {
            if !stream.connect_step(&state, ConnectionState::Disconnected, None) {
                return Err(MarketDataError::ClientClosed);
            }
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::error_code;
    use crate::metrics_compat::DropCounter;
    use crate::models::{Channel, SubscribeRequest};
    use crate::websocket::stream_queue::stream;
    use crate::websocket::StreamItem;
    use crate::AuthRequest;

    /// The two halves of a replay in one step.
    fn replay_subscriptions(
        frames: Vec<ResubscribeFrame>,
        stream: &StreamSender,
        write_tx: &tokio_mpsc::Sender<String>,
    ) -> Result<(), MarketDataError> {
        report_resubscribe_failures(stream, queue_subscriptions(frames, write_tx))
    }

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

    #[tokio::test]
    async fn replay_queues_one_frame_per_batch_in_order() {
        let (tx, rx) = event_stream();
        let (write_tx, mut write_rx) = tokio_mpsc::channel(8);

        replay_subscriptions(frames(), &tx, &write_tx).expect("replay succeeds");

        let first = write_rx.try_recv().expect("first frame");
        let second = write_rx.try_recv().expect("second frame");
        assert!(write_rx.try_recv().is_err(), "one frame per batch");
        assert!(first.contains(r#""symbols":["2330","2454"]"#), "{first}");
        assert!(second.contains(r#""symbol":"2317""#), "{second}");
        assert!(rx.try_recv().is_err(), "no events on success");
    }

    /// `try_connect` mid-reconnect against `url`: the state
    /// `Reconnecting { 1 }`, shutdown not requested.
    async fn attempt(
        url: String,
    ) -> (
        Result<AuthenticatedSocket, MarketDataError>,
        SharedState,
        crate::websocket::stream_queue::QueueReceiver,
    ) {
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("k"));
        let counter = || DropCounter::new("test", "localhost", "test");
        let (tx, rx) = stream(&config, counter(), counter());
        let state: SharedState =
            Arc::new(std::sync::RwLock::new(ConnectionState::Reconnecting { attempt: 1 }));
        let shutdown = AtomicBool::new(false);
        let auth = config.auth.clone();
        let result = try_connect(config, auth, Arc::clone(&state), tx, &shutdown).await;
        (result, state, rx)
    }

    fn events(rx: &crate::websocket::stream_queue::QueueReceiver) -> Vec<String> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(|item| match item {
                StreamItem::Event(event) => format!("{event:?}"),
                StreamItem::Message(message) => format!("m:{}", message.event),
            })
            .collect()
    }

    /// A `ws://` URL nothing listens on.
    async fn refusing_url() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        drop(listener);
        url
    }

    /// A `ws://` URL of a server that answers the first frame it reads (the
    /// auth frame) with `answer` and then waits for the client to go away.
    async fn answering_url(answer: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("accept");
            let mut ws = tokio_tungstenite::accept_async(tcp).await.expect("handshake");
            ws.next().await.expect("auth").expect("auth frame");
            ws.send(Message::Text(answer.into())).await.expect("answer");
            while let Some(Ok(_)) = ws.next().await {}
        });
        url
    }

    /// A reconnect attempt the transport refuses ends in the state
    /// `Disconnected` (#200), with tungstenite's error for the caller to
    /// report — the same code as the sync client's since #201.
    #[tokio::test]
    async fn refused_attempt_leaves_state_disconnected() {
        let (result, state, rx) = attempt(refusing_url().await).await;

        let err = result.expect_err("refused");
        assert_eq!(err.info().code, error_code::WEBSOCKET, "{err:?}");
        assert_eq!(*state.read().unwrap(), ConnectionState::Disconnected);
        assert_eq!(events(&rx), ["Connecting"]);
    }

    /// An `error` other than `1000` in answer to the auth frame fails the
    /// attempt (`ConnectionError`) and leaves the state `Disconnected`, with
    /// no `Unauthenticated` (#201).
    #[tokio::test]
    async fn attempt_with_auth_service_down_leaves_state_disconnected() {
        let (result, state, rx) = attempt(
            answering_url(r#"{"event":"error","code":1011,"data":{"message":"Auth service unavailable"}}"#)
                .await,
        )
        .await;

        let err = result.expect_err("failed");
        assert!(
            matches!(&err, MarketDataError::ConnectionError { msg }
                if msg == "Authentication failed (server error 1011): Auth service unavailable"),
            "{err:?}"
        );
        assert_eq!(*state.read().unwrap(), ConnectionState::Disconnected);
        assert_eq!(events(&rx), ["Connecting", "Connected"]);
    }

    /// Rejected credentials are reported here as `Unauthenticated` and
    /// returned as `AuthError`, the signal `try_reconnect` stops on (#201).
    #[tokio::test]
    async fn rejected_attempt_reports_unauthenticated_and_returns_auth_error() {
        let (result, state, rx) = attempt(
            answering_url(r#"{"event":"error","code":1000,"data":{"message":"Invalid token"}}"#).await,
        )
        .await;

        let err = result.expect_err("rejected");
        assert!(matches!(&err, MarketDataError::AuthError { msg, .. } if msg == "Invalid token"), "{err:?}");
        assert_eq!(*state.read().unwrap(), ConnectionState::Disconnected);
        // The rejection frame follows `Unauthenticated` (guarantee 4).
        let events = events(&rx);
        assert_eq!(events.len(), 4, "{events:?}");
        assert_eq!(&events[..2], ["Connecting", "Connected"]);
        assert!(events[2].starts_with("Unauthenticated"), "{events:?}");
        assert_eq!(events[3], "m:error");
    }

    /// An auth frame that cannot be sent is a `WebSocketError`, as on the
    /// sync client (#564).
    #[tokio::test]
    async fn auth_frame_that_cannot_be_sent_is_a_websocket_error() {
        let (stream, _rx) = event_stream();
        let config = ConnectionConfig::new(
            answering_url("{}").await,
            AuthRequest::with_api_key("k"),
        );
        let addr = config.url.trim_start_matches("ws://").to_string();
        let tcp = tokio::net::TcpStream::connect(addr).await.expect("connect");
        let tcp = tcp.into_std().expect("std socket");
        let handle = tcp.try_clone().expect("second handle");
        let tcp = tokio::net::TcpStream::from_std(tcp).expect("tokio socket");
        let (ws, _) = tokio_tungstenite::client_async(&config.url, MaybeTlsStream::Plain(tcp))
            .await
            .expect("client handshake");
        handle.shutdown(std::net::Shutdown::Write).expect("shutdown");
        let (mut sink, mut read) = ws.split();

        let AuthHandshake::Failed(err) =
            authenticate(&mut sink, &mut read, config.auth.clone(), &config, &stream).await
        else {
            panic!("the auth frame was sent")
        };

        assert_eq!(err.info().code, error_code::WEBSOCKET, "{err:?}");
        assert_eq!(err.source_kind(), crate::ErrorKind::Network, "{err:?}");
    }

    #[tokio::test]
    async fn replay_reports_each_failed_batch_and_keeps_going() {
        let (tx, rx) = event_stream();
        let (write_tx, write_rx) = tokio_mpsc::channel(8);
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
}
