//! What a connection receives, the same for both clients.
//!
//! Each client keeps what differs: how it reads and writes the socket, and how
//! it queues the unsubscribe frames this asks for. The frames of the auth
//! handshake do not come through here (see `StreamSender::authenticated`).

use crate::models::WebSocketMessage;
use crate::tracing_compat::debug;
use crate::websocket::connection_event::ConnectionClose;
use crate::websocket::liveness::LatencyWaiters;
use crate::websocket::protocol::{handle_subscribed_event, parse_binary_frame, parse_text_frame};
use crate::websocket::stream_queue::StreamSender;
use crate::websocket::{ConnectionEvent, SubscriptionManager};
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

/// One authenticated connection, as its frames are read. The next connection
/// gets its own.
pub(crate) struct Inbound<'a> {
    stream: &'a StreamSender,
    latency: &'a LatencyWaiters,
    subscriptions: &'a SubscriptionManager,
    /// The code of the last `error` frame this connection delivered: `1000`
    /// is the server rejecting the credentials before it closes (#201).
    last_error_code: Option<i32>,
}

impl<'a> Inbound<'a> {
    pub(crate) fn new(
        stream: &'a StreamSender,
        latency: &'a LatencyWaiters,
        subscriptions: &'a SubscriptionManager,
    ) -> Self {
        Self { stream, latency, subscriptions, last_error_code: None }
    }

    /// Take in a frame. Returns the message in it, for the caller to push onto
    /// the stream. `cancels` is set to the ids of subscriptions unsubscribed
    /// before this ack of theirs (#136): the caller queues an unsubscribe frame
    /// for these first, so that whoever reads the ack finds nothing left to
    /// send. Returned along with the message, they made the async client
    /// measurably slower.
    ///
    /// `None` when there is nothing to deliver, for either of two reasons: the
    /// message is the answer to a ping of the SDK's own, or the frame could not
    /// be parsed, which has been reported here. The connection goes on in both.
    pub(crate) fn data(
        &mut self,
        data: Data<'_>,
        cancels: &mut Vec<String>,
    ) -> Option<WebSocketMessage> {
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
        *cancels = handle_subscribed_event(self.subscriptions, &message);
        Some(message)
    }

    /// How this connection ended, for the reconnect policy. `code` is that of
    /// the server's Close, if there was one.
    pub(crate) fn close_with(&self, code: Option<u16>) -> ConnectionClose {
        ConnectionClose { code, last_error_code: self.last_error_code }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics_compat::DropCounter;
    use crate::models::{Channel, SubscribeRequest};
    use crate::websocket::liveness::probe_frame;
    use crate::websocket::stream_queue::{stream, QueueReceiver};
    use crate::websocket::{ConnectionConfig, ConnectionState, StreamItem};
    use crate::AuthRequest;
    use std::sync::{mpsc, RwLock};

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
            Inbound::new(&self.stream, &self.latency, &self.subscriptions)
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

    #[test]
    fn a_message_is_returned_for_the_caller_to_deliver() {
        for kind in KINDS {
            let client = Client::new();
            let mut inbound = client.inbound();
            let (cancels, message) =
                data(&mut inbound, kind(r#"{"event":"data","channel":"trades"}"#)).expect("a message");
            assert_eq!(message.event, "data");
            assert!(cancels.is_empty(), "{cancels:?}");
            assert_eq!(inbound.close_with(None), ConnectionClose::default());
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
                let close = ConnectionClose { code: Some(1001), last_error_code: Some(code) };
                assert_eq!(inbound.close_with(Some(1001)), close);
            }
            assert_eq!(client.inbound().close_with(None), ConnectionClose::default());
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
}
