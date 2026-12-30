//! What a connection receives and how its end is reported, the same for both
//! clients.
//!
//! Each client keeps what differs: how it reads and writes the socket, how it
//! queues the unsubscribe frames this asks for, and what is still read after a
//! failed write. The frames of the auth handshake do not come through here (see
//! `StreamSender::authenticated`).

use crate::models::WebSocketMessage;
use crate::tracing_compat::{debug, warn};
use crate::websocket::connection_event::{will_reconnect_after, ConnectionClose};
use crate::websocket::liveness::LatencyWaiters;
use crate::websocket::protocol::{
    handle_subscribed_event, parse_binary_frame, parse_text_frame, SUBSCRIPTION_REFUSED_CODE,
};
use crate::websocket::retry::Retry;
use crate::websocket::stream_queue::StreamSender;
use crate::websocket::{
    ConnectionEvent, ConnectionState, DisconnectIntent, ReconnectionManager, SubscriptionManager,
};
use crate::MarketDataError;
use std::ops::Deref;
use std::sync::RwLock;
use std::time::{Duration, Instant};

/// Most frames read after a failed write before it is reported. Bounds how
/// long a socket that keeps delivering data can postpone the report.
pub(crate) const WRITE_FAILURE_DRAIN_LIMIT: usize = 256;

/// Longest these frames are read, and on the async client waited for, all
/// together: also the most a failed write can delay its report, and with it
/// the reconnect.
pub(crate) const WRITE_FAILURE_DRAIN_TIME: Duration = Duration::from_millis(500);

/// A frame that carries a message.
pub(crate) enum Data<'a> {
    Text(&'a str),
    Binary(&'a [u8]),
}

/// How a connection ended.
pub(crate) enum End {
    /// The server sent a Close.
    Closed { code: Option<u16>, reason: Option<String> },
    /// It ended without one.
    Dropped,
    /// Reading from it, or writing to it, failed. `message` is what is
    /// reported, in place of the error's own text.
    Failed { error: MarketDataError, message: String },
    /// The health check declared it dead, after this long without a frame.
    HeartbeatTimeout(Duration),
}

/// What follows a connection that ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum After {
    /// Nothing from here: the client was told to stop, or `reconnect()`
    /// replaces the connection. Whoever asked goes on. Nothing was reported.
    Stopped,
    /// No connection. Reported so, unless the client's close already was.
    Final,
    /// A reconnect. Reported so, unless the client's close already was.
    Reconnect(Retry),
}

/// One authenticated connection, as its frames are read. The next connection
/// gets its own.
pub(crate) struct Inbound<'a> {
    stream: &'a StreamSender,
    state: &'a RwLock<ConnectionState>,
    latency: &'a LatencyWaiters,
    subscriptions: &'a SubscriptionManager,
    /// The code of the last `error` frame this connection delivered: `1000`
    /// is the server rejecting the credentials before it closes (#201).
    last_error_code: Option<i32>,
}

impl<'a> Inbound<'a> {
    pub(crate) fn new(
        stream: &'a StreamSender,
        state: &'a RwLock<ConnectionState>,
        latency: &'a LatencyWaiters,
        subscriptions: &'a SubscriptionManager,
    ) -> Self {
        Self { stream, state, latency, subscriptions, last_error_code: None }
    }

    /// Take in a frame. Returns the message in it, for the caller to push onto
    /// the stream. `cancels` is set to the ids of subscriptions unsubscribed
    /// before this ack of theirs (#136): the caller queues an unsubscribe frame
    /// for these first, so that whoever reads the ack finds nothing left to
    /// send.
    ///
    /// `None` when there is nothing to deliver, for either of two reasons: the
    /// message is the answer to a ping of the SDK's own, or the frame could not
    /// be parsed, which has been reported here. The connection goes on in both.
    pub(crate) fn data(
        &mut self,
        data: Data<'_>,
        cancels: &mut Vec<String>,
    ) -> Option<WebSocketMessage> {
        let message = self.parse(data)?;
        *cancels = self.acks(&message);
        Some(message)
    }

    /// The first half of [`data`](Self::data): everything but the ids of a
    /// `subscribed` message, which [`acks`](Self::acks) records. The async
    /// client runs the two apart, the second under its write slot (#623).
    pub(crate) fn parse(&mut self, data: Data<'_>) -> Option<WebSocketMessage> {
        let parsed = match data {
            Data::Text(text) => {
                debug!(
                    target: "fugle_marketdata::ws",
                    bytes = text.len(),
                    kind = "text",
                    "ws frame received"
                );
                parse_text_frame(text)
            }
            Data::Binary(bytes) => {
                debug!(
                    target: "fugle_marketdata::ws",
                    bytes = bytes.len(),
                    kind = "binary",
                    "ws frame received"
                );
                parse_binary_frame(bytes)
            }
        };
        let message = match parsed {
            Ok(message) => message,
            Err(e) => {
                let what = if matches!(data, Data::Text(_)) { "message" } else { "binary message" };
                // Not after the client's close has been reported (#159).
                self.stream.emit_unless_closed(ConnectionEvent::error_with_message(
                    &e,
                    format!("Failed to deserialize {what}: {e}"),
                ));
                return None;
            }
        };
        if self.latency.intercept_pong(&message, Instant::now()) {
            return None;
        }
        if let Some(code) = message.error_code() {
            self.last_error_code = Some(code);
        }
        self.refusal(&message);
        Some(message)
    }

    /// Act on an `error` that answers a subscribe of the SDK's (#624). What a
    /// refusal removed is reported here, ahead of the message.
    fn refusal(&self, message: &WebSocketMessage) {
        let Some(id) = message.request_id.as_deref().filter(|_| message.is_error()) else {
            return;
        };
        if message.code != Some(SUBSCRIPTION_REFUSED_CODE) {
            self.subscriptions.request_failed(id);
        } else if let Some(refused) = self.subscriptions.request_refused(id) {
            if refused.removed.is_empty() && refused.kept.is_empty() {
                // All of it unsubscribed meanwhile.
                return;
            }
            let reason = message.error_message().unwrap_or_default();
            self.stream
                .emit_unless_closed(ConnectionEvent::subscription_refused(&reason, &refused));
        }
    }

    /// Record the ids `message` carries, if it is `subscribed`. Returns those
    /// to unsubscribe, as [`data`](Self::data) sets them.
    pub(crate) fn acks(&self, message: &WebSocketMessage) -> Vec<String> {
        let cancels = handle_subscribed_event(self.subscriptions, message);
        if let Some(id) = message.request_id.as_deref().filter(|_| message.is_subscribed()) {
            self.subscriptions.request_answered(id);
        }
        cancels
    }

    /// Report that the connection ended, unless the client was told to stop.
    /// Returns what follows. This is the one place that decides whether to
    /// reconnect: the caller does as it is told, so that what is reported is
    /// what happens. It checks whether it is to stop first, as that may have
    /// changed since, and a heartbeat timeout is never `Stopped`.
    ///
    /// `stopping` is whether the client is being closed or `reconnect()`
    /// replaces this connection: whoever asked reports what is to be reported
    /// (#22). The two are not atomic, and the stream holds back a second report
    /// (#41, #159). It is not asked about a heartbeat timeout: the caller has,
    /// as it goes on reading when it is to stop.
    ///
    /// `closing` is whether no connection follows whatever the policy says. Not
    /// so while `reconnect()` replaces the connection: recorded as final, this
    /// loss would refuse the one about to be opened (#607).
    ///
    /// `policy` is the caller's lock on the reconnect policy. Both closures are
    /// called with it held, so what is reported is as recent as can be.
    pub(crate) fn end<P: Deref<Target = ReconnectionManager>>(
        &self,
        end: End,
        policy: P,
        stopping: impl FnOnce() -> bool,
        closing: impl FnOnce() -> bool,
    ) -> After {
        let (code, intent) = match end {
            End::Closed { code, .. } => (code, DisconnectIntent::Server),
            _ => (None, DisconnectIntent::Network),
        };
        let close = ConnectionClose { code, last_error_code: self.last_error_code };
        if !matches!(end, End::HeartbeatTimeout(_)) && stopping() {
            return After::Stopped;
        }
        let will_reconnect = will_reconnect_after(&policy, intent, close, closing());
        // Reporting wakes the stream's reader on this thread. One that calls
        // `subscribe()` right there may need the policy: with it still locked,
        // the sync client would wait for itself.
        drop(policy);

        match end {
            End::Closed { reason, .. } => {
                let reason = reason.unwrap_or_else(|| "Server initiated close".to_string());
                self.stream.connection_lost(self.state, code, reason, intent, will_reconnect);
            }
            End::Dropped => {
                let reason = "Connection closed".to_string();
                self.stream.connection_lost(self.state, code, reason, intent, will_reconnect);
            }
            End::Failed { error, message } => {
                let event = ConnectionEvent::error_with_message(&error, message.clone());
                self.stream.connection_failed(self.state, event, message, will_reconnect);
            }
            End::HeartbeatTimeout(elapsed) => {
                let elapsed_ms = elapsed.as_millis() as u64;
                warn!(
                    target: "fugle_marketdata::ws",
                    elapsed_ms,
                    "heartbeat timeout: no inbound frame in window"
                );
                let event = ConnectionEvent::HeartbeatTimeout { elapsed };
                let reason = format!("Heartbeat timeout after {elapsed_ms}ms");
                self.stream.connection_failed(self.state, event, reason, will_reconnect);
            }
        }
        if will_reconnect {
            After::Reconnect(Retry::new(code))
        } else {
            After::Final
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics_compat::DropCounter;
    use crate::models::{Channel, SubscribeRequest};
    use crate::websocket::liveness::probe_frame;
    use crate::websocket::stream_queue::{stream, QueueReceiver};
    use crate::websocket::{ConnectionConfig, ReconnectionConfig, StreamItem};
    use crate::AuthRequest;
    use std::sync::{mpsc, Arc, Mutex};
    use std::task::{Context, Wake, Waker};

    /// A client that is `Connected`, without its socket.
    struct Client {
        stream: StreamSender,
        queue: QueueReceiver,
        state: RwLock<ConnectionState>,
        latency: LatencyWaiters,
        subscriptions: SubscriptionManager,
    }

    impl Client {
        fn new() -> Self {
            let config = ConnectionConfig::new("ws://localhost", AuthRequest::with_api_key("k"));
            let counter = || DropCounter::new("test", "localhost", "test");
            let (stream, queue) = stream(&config, counter(), counter());
            assert!(stream.authenticated(serde_json::Value::Null, Vec::new()));
            queue.try_recv().expect("Authenticated");
            Self {
                stream,
                queue,
                state: RwLock::new(ConnectionState::Connected),
                latency: LatencyWaiters::default(),
                subscriptions: SubscriptionManager::new(),
            }
        }

        fn inbound(&self) -> Inbound<'_> {
            Inbound::new(&self.stream, &self.state, &self.latency, &self.subscriptions)
        }

        fn events(&self) -> Vec<ConnectionEvent> {
            std::iter::from_fn(|| self.queue.try_recv().ok())
                .map(|item| match item {
                    StreamItem::Event(event) => event,
                    StreamItem::Message(message) => panic!("only the caller pushes: {message:?}"),
                })
                .collect()
        }
    }

    fn data(inbound: &mut Inbound<'_>, data: Data<'_>) -> Option<(Vec<String>, WebSocketMessage)> {
        let mut cancels = Vec::new();
        inbound.data(data, &mut cancels).map(|message| (cancels, message))
    }

    const KINDS: [fn(&str) -> Data<'_>; 2] = [|text| Data::Text(text), |text| Data::Binary(text.as_bytes())];

    /// Only a `requestId` the SDK is waiting on has any effect (#624).
    #[test]
    fn an_error_without_a_tracked_request_id_changes_nothing() {
        let client = Client::new();
        let id = client
            .subscriptions
            .subscribe_call(vec![SubscribeRequest::new(Channel::Trades, "2330")]);
        let mut inbound = client.inbound();
        for request_id in ["", r#","requestId":"r-17""#, r#","requestId":17"#, r#","requestId":{}"#] {
            let frame = format!(r#"{{"event":"error","code":1001{request_id}}}"#);
            let (_, message) = data(&mut inbound, Data::Text(&frame)).expect("delivered");
            assert_eq!(message.raw, frame);
        }
        assert_eq!(client.events(), []);
        assert_eq!(client.subscriptions.keys(), ["trades:2330"]);

        let frame = format!(r#"{{"event":"error","code":1001,"requestId":"{id}"}}"#);
        data(&mut inbound, Data::Text(&frame)).expect("delivered");

        let events = client.events();
        assert!(
            matches!(&events[..], [ConnectionEvent::Error(info)]
                if info.code == crate::error_code::SUBSCRIPTION_REFUSED),
            "{events:?}"
        );
        assert_eq!(client.subscriptions.count(), 0);
    }

    /// Unsubscribed before the refusal: there is nothing to tell of.
    #[test]
    fn a_refusal_of_what_is_no_longer_stored_is_not_reported() {
        let client = Client::new();
        let id = client
            .subscriptions
            .subscribe_call(vec![SubscribeRequest::new(Channel::Trades, "2330")]);
        assert_eq!(client.subscriptions.resolve_unsubscribe("trades:2330"), None);

        let frame = format!(r#"{{"event":"error","code":1001,"requestId":"{id}"}}"#);
        data(&mut client.inbound(), Data::Text(&frame)).expect("delivered");

        assert_eq!(client.events(), []);
    }

    #[test]
    fn a_message_is_returned_for_the_caller_to_deliver() {
        for kind in KINDS {
            let client = Client::new();
            let mut inbound = client.inbound();
            let (cancels, message) =
                data(&mut inbound, kind(r#"{"event":"data","channel":"trades"}"#)).expect("a message");
            assert_eq!(message.event, "data");
            assert!(cancels.is_empty(), "{cancels:?}");
            assert_eq!(inbound.last_error_code, None);
            assert!(client.events().is_empty());
        }
    }

    /// The answers to the SDK's own pings go to whoever waits for them; those
    /// to the caller's are messages.
    #[test]
    fn only_the_sdk_s_own_pongs_are_kept_back() {
        for kind in KINDS {
            let client = Client::new();
            let mut inbound = client.inbound();
            let (answered, answer) = mpsc::channel();
            let state = client.latency.register(move |_| answered.send(()).unwrap());
            let pong = |state: &str| format!(r#"{{"event":"pong","data":{{"state":"{state}"}}}}"#);

            assert!(data(&mut inbound, kind(&probe_frame().replace("ping", "pong"))).is_none());
            assert!(answer.try_recv().is_err(), "a probe's pong answers nobody");
            assert!(data(&mut inbound, kind(&pong(&state))).is_none());
            answer.try_recv().expect("answered");
            assert!(data(&mut inbound, kind(&pong("mine"))).is_some());
            assert!(client.events().is_empty());
        }
    }

    /// The last one counts, of this connection only.
    #[test]
    fn the_code_of_the_last_error_is_kept_for_the_close() {
        for kind in KINDS {
            let client = Client::new();
            let mut inbound = client.inbound();
            for code in [1003, 1000] {
                let error = format!(r#"{{"event":"error","code":{code},"data":{{"message":"no"}}}}"#);
                assert!(data(&mut inbound, kind(&error)).is_some(), "delivered as well");
                data(&mut inbound, kind(r#"{"event":"data"}"#)).expect("a message");
                assert_eq!(inbound.last_error_code, Some(code));
            }
            assert_eq!(client.inbound().last_error_code, None);
        }
    }

    #[test]
    fn an_ack_is_recorded_and_returns_what_was_unsubscribed_before_it() {
        for kind in KINDS {
            let client = Client::new();
            for symbol in ["2330", "2317"] {
                client.subscriptions.subscribe(SubscribeRequest::new(Channel::Trades, symbol));
            }
            assert_eq!(client.subscriptions.resolve_unsubscribe("trades:2317"), None);
            let ack = r#"{"event":"subscribed","data":[
                {"id":"A","channel":"trades","symbol":"2330"},
                {"id":"B","channel":"trades","symbol":"2317"}]}"#;

            let (cancels, message) = data(&mut client.inbound(), kind(ack)).expect("a message");

            assert_eq!(cancels, ["B"]);
            assert_eq!(message.event, "subscribed");
            assert_eq!(client.subscriptions.take_server_id("trades:2330").as_deref(), Some("A"));
        }
    }

    #[test]
    fn a_frame_that_does_not_parse_is_reported_unless_the_client_closed() {
        let frames = [
            (Data::Text("{"), "Failed to deserialize message: "),
            (Data::Binary(b"{"), "Failed to deserialize binary message: "),
            (Data::Binary(b"\xff"), "Failed to deserialize binary message: "),
        ];
        for (frame, prefix) in frames {
            let client = Client::new();
            assert!(data(&mut client.inbound(), frame).is_none());
            let events = client.events();
            let [ConnectionEvent::Error(info)] = &events[..] else { panic!("{events:?}") };
            assert!(info.message.starts_with(prefix), "{info:?}");
            assert_eq!(info.code, crate::error_code::DESERIALIZATION, "{info:?}");

            client.stream.client_closed(&client.state, 1000, "bye".to_string());
            assert_eq!(client.events().len(), 1, "Disconnected");
            assert!(data(&mut client.inbound(), Data::Text("{")).is_none());
            assert!(client.events().is_empty());
        }
    }

    fn reset() -> MarketDataError {
        MarketDataError::from_tungstenite(tungstenite::Error::Io(
            std::io::ErrorKind::ConnectionReset.into(),
        ))
    }

    /// Every way to end, with the events before its `Disconnected`, and the
    /// `code`, `reason` and `intent` of that.
    #[allow(clippy::type_complexity)]
    fn ends() -> Vec<(End, Vec<ConnectionEvent>, (Option<u16>, &'static str, DisconnectIntent))> {
        use DisconnectIntent::{Network, Server};
        let elapsed = Duration::from_millis(1500);
        let failed = ConnectionEvent::error_with_message(&reset(), "the message".to_string());
        let closed = |code, reason: Option<&str>| End::Closed { code, reason: reason.map(Into::into) };
        vec![
            (closed(Some(1001), Some("bye")), vec![], (Some(1001), "bye", Server)),
            (closed(Some(1001), Some("")), vec![], (Some(1001), "", Server)),
            (closed(None, None), vec![], (None, "Server initiated close", Server)),
            (End::Dropped, vec![], (None, "Connection closed", Network)),
            (
                End::Failed { error: reset(), message: "the message".to_string() },
                vec![failed],
                (None, "the message", Network),
            ),
            (
                End::HeartbeatTimeout(elapsed),
                vec![ConnectionEvent::HeartbeatTimeout { elapsed }],
                (None, "Heartbeat timeout after 1500ms", Network),
            ),
        ]
    }

    fn policy() -> Box<ReconnectionManager> {
        Box::new(ReconnectionManager::new(ReconnectionConfig::default()))
    }

    /// A connection follows, unless the client is being closed: the event, the
    /// state and what the caller is told all agree.
    #[test]
    fn an_end_is_reported_with_the_state_to_match() {
        for closing in [false, true] {
            for (end, mut expected, (code, reason, intent)) in ends() {
                let client = Client::new();
                let after = client.inbound().end(end, policy(), || false, || closing);

                let expected_after =
                    if closing { After::Final } else { After::Reconnect(Retry::new(code)) };
                assert_eq!(after, expected_after, "{reason}");
                let reason = reason.to_string();
                let state = client.state.read().unwrap().clone();
                if closing {
                    let reason = reason.clone();
                    assert_eq!(state, ConnectionState::Closed { code, reason, intent });
                } else {
                    assert_eq!(state, ConnectionState::Disconnected, "{reason}");
                }
                let will_reconnect = !closing;
                expected.push(ConnectionEvent::Disconnected { code, reason, intent, will_reconnect });
                assert_eq!(client.events(), expected);
            }
        }
    }

    /// The policy is asked with both codes.
    #[test]
    fn an_end_the_policy_does_not_retry_is_final() {
        let rejected = r#"{"event":"error","code":1000,"data":{"message":"no"}}"#;
        let normal = |code| End::Closed { code: Some(code), reason: None };
        for (end, rejects) in [(normal(1000), false), (normal(1001), true), (End::Dropped, true)] {
            let client = Client::new();
            let mut inbound = client.inbound();
            if rejects {
                data(&mut inbound, Data::Text(rejected)).expect("a message");
            }
            assert_eq!(inbound.end(end, policy(), || false, || false), After::Final);
            let events = client.events();
            assert!(
                matches!(events[..], [ConnectionEvent::Disconnected { will_reconnect: false, .. }]),
                "{events:?}"
            );
        }
    }

    /// Whoever told the client to stop reports what there is to report. A
    /// heartbeat timeout was looked at by the caller.
    #[test]
    fn an_end_is_not_reported_once_told_to_stop() {
        for (end, _, (code, ..)) in ends() {
            let client = Client::new();
            let heartbeat = matches!(end, End::HeartbeatTimeout(_));
            let after = client.inbound().end(end, policy(), || true, || false);
            let expected = if heartbeat { After::Reconnect(Retry::new(code)) } else { After::Stopped };
            assert_eq!(after, expected);
            assert_eq!(client.events().is_empty(), !heartbeat, "{code:?}");
            let connected = *client.state.read().unwrap() == ConnectionState::Connected;
            assert_eq!(connected, !heartbeat, "{code:?}");
        }
    }

    #[test]
    fn an_end_is_not_reported_after_the_client_s_close() {
        for (end, ..) in ends() {
            let client = Client::new();
            client.stream.client_closed(&client.state, 1000, "bye".to_string());
            assert_eq!(client.events().len(), 1, "Disconnected");
            let closed = client.state.read().unwrap().clone();
            client.inbound().end(end, policy(), || false, || false);
            assert!(client.events().is_empty());
            assert_eq!(*client.state.read().unwrap(), closed);
        }
    }

    type Log = Arc<Mutex<Vec<&'static str>>>;

    /// A lock on the policy that logs when it is released.
    struct Locked(Box<ReconnectionManager>, Log);

    impl Deref for Locked {
        type Target = ReconnectionManager;
        fn deref(&self) -> &ReconnectionManager {
            &self.0
        }
    }

    impl Drop for Locked {
        fn drop(&mut self) {
            self.1.lock().unwrap().push("unlocked");
        }
    }

    /// The stream's reader, woken on the thread that reports.
    struct Reader(Log);

    impl Wake for Reader {
        fn wake(self: Arc<Self>) {
            self.0.lock().unwrap().push("read");
        }
    }

    /// Both flags are read with the policy locked, and it is released before
    /// anything is reported: the reader may need it (#570).
    #[test]
    fn the_policy_is_unlocked_before_the_reader_is_woken() {
        for (end, ..) in ends() {
            let client = Client::new();
            let log = Log::default();
            let waker = Waker::from(Arc::new(Reader(Arc::clone(&log))));
            assert!(client.queue.poll_recv(&mut Context::from_waker(&waker)).is_pending());
            let read = |flag| {
                log.lock().unwrap().push(flag);
                false
            };
            let mut expected = vec!["stopping", "closing", "unlocked", "read"];
            if matches!(end, End::HeartbeatTimeout(_)) {
                expected.remove(0);
            }

            let policy = Locked(policy(), Arc::clone(&log));
            client.inbound().end(end, policy, || read("stopping"), || read("closing"));

            assert_eq!(*log.lock().unwrap(), expected);
        }
    }
}
