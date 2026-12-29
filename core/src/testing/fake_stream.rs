//! A client's stream without a client.

use crate::metrics_compat::DropCounter;
use crate::models::WebSocketMessage;
use crate::websocket::stream_queue::{stream, StreamSender};
use crate::websocket::{
    ConnectionConfig, ConnectionEvent, ConnectionState, DisconnectIntent, StreamReceiver,
};
use std::sync::{Arc, RwLock};

/// Queues events and messages the way a client does, with no socket: the
/// queue is the client's own, so its capacity, drops and end are too. Dropping
/// it ends the stream.
///
/// Frames are JSON text; one that does not parse panics.
pub struct FakeStream {
    sender: StreamSender,
    state: RwLock<ConnectionState>,
    messages_dropped: DropCounter,
}

impl FakeStream {
    /// The stream of a client built from `config`, and its reading end.
    pub fn new(config: &ConnectionConfig) -> (Self, Arc<StreamReceiver>) {
        let counter = |name| DropCounter::new(name, "fake", "fake");
        let messages_dropped = counter("fake_messages_dropped");
        let (sender, rx) = stream(config, messages_dropped.clone(), counter("fake_events_dropped"));
        let fake = Self { sender, state: RwLock::new(ConnectionState::Connecting), messages_dropped };
        (fake, Arc::new(StreamReceiver::new(rx)))
    }

    /// A connection is up, and not authenticated yet: `Connected`.
    pub fn connected(&self) {
        self.sender.start_connection();
        self.sender.emit(ConnectionEvent::Connected);
    }

    /// `Authenticated`, with the `frames` the handshake read: the last one is
    /// the server's `authenticated`.
    pub fn authenticated(&self, frames: &[&str]) {
        self.sender.authenticated(serde_json::Value::Null, parse(frames));
    }

    /// `Unauthenticated`, with the `frames` the handshake read.
    pub fn unauthenticated(&self, frames: &[&str]) {
        self.sender.unauthenticated("rejected".to_string(), serde_json::Value::Null, parse(frames));
    }

    /// A message of the current connection.
    pub fn message(&self, frame: &str) {
        self.sender.push_message(parse(&[frame]).remove(0));
    }

    /// The server closed the connection: `Disconnected`.
    pub fn disconnected(&self, will_reconnect: bool) {
        self.sender.connection_lost(
            &self.state,
            Some(1001),
            "bye".to_string(),
            DisconnectIntent::Server,
            will_reconnect,
        );
    }

    /// `Reconnecting`.
    pub fn reconnecting(&self, attempt: u32) {
        self.sender.emit(ConnectionEvent::Reconnecting { attempt });
    }

    /// The client gave up reconnecting: `ReconnectFailed`.
    pub fn reconnect_failed(&self, attempts: u32) {
        self.sender.reconnect_failed(
            &self.state,
            None,
            attempts,
            "gave up".to_string(),
            DisconnectIntent::Network,
        );
    }

    /// Messages dropped on the current connection.
    pub fn messages_dropped(&self) -> u64 {
        self.messages_dropped.load()
    }
}

fn parse(frames: &[&str]) -> Vec<WebSocketMessage> {
    frames.iter().map(|frame| WebSocketMessage::parse(frame).expect("a JSON frame")).collect()
}
