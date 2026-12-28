//! Where the two `WebSocketClient`s differ today, so that sharing code
//! between them (#570) does not change either unnoticed.
//!
//! **This records what happens, not what was decided.** Whoever makes the two
//! alike moves the test to `client_parity.rs`.

#![cfg(feature = "tokio-comp")]

#[path = "common/pair.rs"]
mod pair;

use marketdata_core::{ConnectionEvent, ReconnectionConfig, StreamItem};
use pair::*;

/// Current behaviour, not a decision: the text for a failed read.
#[test]
fn the_text_of_a_read_error() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, ReconnectionConfig::disabled());
        client.connect().unwrap();
        drop(server.accept());

        let items = client.read_until_event(|event| matches!(event, ConnectionEvent::Error(_)));

        let Some(StreamItem::Event(ConnectionEvent::Error(error))) = items.last() else {
            unreachable!()
        };
        let start = match kind {
            Kind::Sync => "WebSocket read error: ",
            Kind::Async => "WebSocket error: ",
        };
        assert!(error.message.starts_with(start), "{error:?}");
    });
}
