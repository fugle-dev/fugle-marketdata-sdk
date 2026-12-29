//! `DeliveryReader`: which messages of a client's stream a binding hands on,
//! and when it learns what became of the `authenticated` frame (#569).
//!
//! On the client's own queue, without a socket.

#![cfg(feature = "test-utils")]

use marketdata_core::testing::FakeStream;
use marketdata_core::websocket::delivery::{Delivery, DeliveryReader};
use marketdata_core::websocket::{ConnectionConfig, ConnectionEvent, MessageOverflow, StreamReceiver};
use marketdata_core::AuthRequest;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Duration;

const AUTH: &str = r#"{"event":"authenticated"}"#;
const REJECTED: &str = r#"{"event":"error","code":1000}"#;

fn data(id: &str) -> String {
    format!(r#"{{"event":"data","id":"{id}"}}"#)
}

fn config(buffer: usize, overflow: MessageOverflow) -> ConnectionConfig {
    ConnectionConfig::builder("ws://127.0.0.1", AuthRequest::with_api_key("k"))
        .message_buffer(buffer)
        .message_overflow(overflow)
        .build()
}

fn roomy() -> (FakeStream, Arc<StreamReceiver>) {
    FakeStream::new(&config(100, MessageOverflow::DropNewest))
}

fn name(delivery: Delivery) -> String {
    match delivery {
        Delivery::Event(event) => match event {
            ConnectionEvent::Connected => "connected".to_string(),
            ConnectionEvent::Authenticated { .. } => "authenticated".to_string(),
            ConnectionEvent::Unauthenticated { .. } => "unauthenticated".to_string(),
            ConnectionEvent::Disconnected { will_reconnect, .. } => format!("disconnected({will_reconnect})"),
            ConnectionEvent::Reconnecting { attempt, .. } => format!("reconnecting({attempt})"),
            ConnectionEvent::ReconnectFailed { .. } => "reconnect failed".to_string(),
            ConnectionEvent::MessagesDropped { dropped, .. } => format!("dropped({dropped})"),
            other => format!("{other:?}"),
        },
        Delivery::Message { message, auth_frame } => {
            let id = message.id.unwrap_or(message.event);
            if auth_frame { format!("auth frame {id}") } else { id }
        }
        Delivery::AuthFrameDropped => "auth frame dropped".to_string(),
    }
}

/// Everything a reader gets once the client is gone.
fn read_all(fake: FakeStream, stream: Arc<StreamReceiver>) -> Vec<String> {
    drop(fake);
    DeliveryReader::new(stream).map(name).collect()
}

/// Reads as a binding does, on a thread of its own while the client lives.
fn read_live(stream: Arc<StreamReceiver>) -> Receiver<String> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for delivery in DeliveryReader::new(stream) {
            if tx.send(name(delivery)).is_err() {
                break;
            }
        }
    });
    rx
}

fn next(rx: &Receiver<String>) -> String {
    rx.recv_timeout(Duration::from_secs(10)).expect("nothing delivered")
}

#[test]
fn the_auth_frame_is_marked_wherever_the_handshake_read_it() {
    let (fake, stream) = roomy();
    fake.connected();
    fake.authenticated(&[&data("early"), AUTH]);
    fake.message(&data("1"));
    fake.disconnected(false);
    assert_eq!(
        read_all(fake, stream),
        ["connected", "authenticated", "early", "auth frame authenticated", "1", "disconnected(false)"]
    );
}

/// The same text again is an ordinary message.
#[test]
fn only_the_first_message_with_that_text_is_the_auth_frame() {
    let (fake, stream) = roomy();
    fake.authenticated(&[AUTH]);
    fake.message(AUTH);
    assert_eq!(read_all(fake, stream), ["authenticated", "auth frame authenticated", "authenticated"]);
}

#[test]
fn the_frames_of_a_rejected_handshake_are_left_out() {
    let (fake, stream) = roomy();
    fake.connected();
    fake.unauthenticated(&[&data("early"), REJECTED]);
    fake.reconnect_failed(1);
    assert_eq!(read_all(fake, stream), ["connected", "unauthenticated", "reconnect failed"]);
}

/// Also after a connection that was authenticated, though core still queues
/// them.
#[test]
fn a_rejected_reconnect_delivers_no_message() {
    let (fake, stream) = roomy();
    fake.authenticated(&[AUTH]);
    fake.disconnected(true);
    fake.reconnecting(1);
    fake.connected();
    fake.unauthenticated(&[REJECTED]);
    fake.reconnect_failed(1);
    assert_eq!(
        read_all(fake, stream),
        [
            "authenticated",
            "auth frame authenticated",
            "disconnected(true)",
            "reconnecting(1)",
            "connected",
            "unauthenticated",
            "reconnect failed",
        ]
    );
}

#[test]
fn every_reconnect_has_an_auth_frame_of_its_own() {
    let (fake, stream) = roomy();
    let mut expected = Vec::new();
    for round in 1..=3 {
        fake.connected();
        fake.authenticated(&[AUTH]);
        fake.message(&data("1"));
        fake.disconnected(true);
        fake.reconnecting(round);
        expected.extend(["connected", "authenticated", "auth frame authenticated", "1"].map(String::from));
        expected.extend(["disconnected(true)".to_string(), format!("reconnecting({round})")]);
    }
    assert_eq!(read_all(fake, stream), expected);
}

/// `DropNewest`: what came before the frame fills the queue.
#[test]
fn an_auth_frame_with_no_room_is_dropped() {
    let (fake, stream) = FakeStream::new(&config(1, MessageOverflow::DropNewest));
    fake.authenticated(&[&data("early"), AUTH]);
    assert_eq!(fake.messages_dropped(), 1);
    let rx = read_live(stream);
    assert_eq!(next(&rx), "authenticated");
    assert_eq!(next(&rx), "early");
    // Without waiting for what comes next: nothing does.
    assert_eq!(next(&rx), "auth frame dropped");
    fake.message(&data("1"));
    assert_eq!(next(&rx), "1");
    // The drop is reported with the next message.
    assert_eq!(next(&rx), "dropped(1)");
    drop(fake);
    assert!(rx.recv_timeout(Duration::from_secs(10)).is_err(), "given twice, or the stream did not end");
}

/// `DropOldest`: what came after it pushed it out. The report of the drop
/// stands where the frame was, and tells before the messages do.
#[test]
fn an_auth_frame_pushed_out_is_reported_before_the_next_event() {
    let (fake, stream) = FakeStream::new(&config(2, MessageOverflow::DropOldest));
    fake.authenticated(&[AUTH]);
    for id in ["1", "2", "3"] {
        fake.message(&data(id));
    }
    assert_eq!(fake.messages_dropped(), 2);
    fake.disconnected(false);
    assert_eq!(
        read_all(fake, stream),
        ["authenticated", "auth frame dropped", "dropped(2)", "2", "3", "disconnected(false)"]
    );
}

/// The drop of an earlier frame is reported in its place, ahead of the auth
/// frame. That is given up then, and comes as any other message.
#[test]
fn an_auth_frame_behind_a_drop_report_comes_unmarked() {
    for later in 0..3 {
        let (fake, stream) = FakeStream::new(&config(1 + later, MessageOverflow::DropOldest));
        fake.authenticated(&[&data("early"), AUTH]);
        let later: Vec<_> = (0..later).map(|i| i.to_string()).collect();
        for id in &later {
            fake.message(&data(id));
        }
        let mut expected = vec!["authenticated", "auth frame dropped", "dropped(1)", "authenticated"];
        expected.extend(later.iter().map(String::as_str));
        assert_eq!(read_all(fake, stream), expected);
    }
}

#[test]
fn an_auth_frame_that_got_too_old_is_dropped() {
    let config = ConnectionConfig::builder("ws://127.0.0.1", AuthRequest::with_api_key("k"))
        .message_max_age(Duration::from_millis(1))
        .build();
    let (fake, stream) = FakeStream::new(&config);
    fake.authenticated(&[AUTH]);
    std::thread::sleep(Duration::from_millis(20));
    fake.message(&data("1"));
    assert_eq!(fake.messages_dropped(), 1);
    let delivered = read_all(fake, stream);
    assert_eq!(delivered[..3], ["authenticated", "auth frame dropped", "dropped(1)"]);
    assert_eq!(delivered[3..], ["1"]);
}

/// A reconnect's frame is told of as the first connection's is, and the event
/// that told is given right after.
#[test]
fn the_auth_frame_of_a_reconnect_can_be_dropped_too() {
    let (fake, stream) = FakeStream::new(&config(2, MessageOverflow::DropNewest));
    fake.authenticated(&[AUTH]);
    fake.message(&data("1"));
    fake.disconnected(true);
    // The queue still holds both.
    fake.authenticated(&[AUTH]);
    fake.disconnected(false);
    assert_eq!(
        read_all(fake, stream),
        [
            "authenticated",
            "auth frame authenticated",
            "1",
            "disconnected(true)",
            "authenticated",
            "auth frame dropped",
            "dropped(1)",
            "disconnected(false)",
        ]
    );
}

#[test]
fn a_connection_lost_right_after_authenticating_still_has_its_auth_frame() {
    let (fake, stream) = roomy();
    fake.authenticated(&[AUTH]);
    fake.disconnected(true);
    assert_eq!(read_all(fake, stream), ["authenticated", "auth frame authenticated", "disconnected(true)"]);
}

/// Then there is no frame to wait for, and none is made up.
#[test]
fn an_authenticated_without_a_frame_awaits_none() {
    let (fake, stream) = roomy();
    fake.authenticated(&[]);
    fake.message(&data("1"));
    fake.disconnected(false);
    assert_eq!(read_all(fake, stream), ["authenticated", "1", "disconnected(false)"]);
}
