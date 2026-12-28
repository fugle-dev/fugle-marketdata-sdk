//! `disconnect()`, `force_close()` and `reconnect()` while the owner thread reads what
//! arrived before a write failed (#574).

use super::*;
use crate::models::WebSocketRequest;
use crate::websocket::{DisconnectIntent, StreamItem};
use crate::AuthRequest;
use std::net::{Shutdown, TcpListener};
use std::sync::atomic::AtomicUsize;
use tungstenite::protocol::CloseFrame;
use tungstenite::Message;

const WAIT: Duration = Duration::from_secs(10);

/// Hold the owner thread between a failed write and reading what arrived, a
/// Close included, and `stop` it meanwhile. Returns what was reported from
/// then on, and the number of connections.
fn stop_after_a_failed_write(
    stop: fn(&WebSocketClient) -> Result<(), MarketDataError>,
) -> (Vec<StreamItem>, usize) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("ws://{}", listener.local_addr().expect("addr"));
    let (send_close, told) = mpsc::channel::<()>();
    let (close_sent, sent) = mpsc::channel::<()>();
    let connections = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&connections);
    let accept = move |listener: &TcpListener| {
        let mut ws = tungstenite::accept(listener.accept().expect("accept").0).expect("handshake");
        count.fetch_add(1, Ordering::SeqCst);
        ws.read().expect("auth");
        ws.send(Message::Text(r#"{"event":"authenticated"}"#.into())).expect("authenticated");
        ws
    };
    thread::spawn(move || {
        let mut ws = accept(&listener);
        told.recv().expect("told");
        ws.close(Some(CloseFrame { code: 1001.into(), reason: "bye".into() })).expect("close");
        close_sent.send(()).expect("sent");
        // The first is not read any more.
        let mut open = Vec::from([ws]);
        loop {
            open.push(accept(&listener));
        }
    });
    let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
    let delay = Duration::from_millis(100);
    let retry = ReconnectionConfig::new(5, delay, delay).expect("reconnection config");
    let client = Arc::new(WebSocketClient::with_reconnection_config(config, retry));
    client.connect().expect("connect");

    let (reached, resume) = client.shared.write_failed.arm();
    // The owner thread may still be on its way to registering its socket.
    let deadline = Instant::now() + WAIT;
    while client.shared.socket.lock().unwrap().is_none() {
        assert!(Instant::now() < deadline, "no socket");
        thread::sleep(Duration::from_millis(1));
    }
    let socket = client.shared.socket.lock().unwrap().as_ref().expect("socket").try_clone();
    socket.expect("clone").shutdown(Shutdown::Write).expect("shutdown");
    client.send(WebSocketRequest::ping(None)).expect("queued");
    reached.recv_timeout(WAIT).expect("the write failed");
    send_close.send(()).expect("server");
    sent.recv_timeout(WAIT).expect("the Close was sent");

    let stream = client.stream_receiver();
    while stream.try_receive().is_some() {}
    let stopping = {
        let client = Arc::clone(&client);
        thread::spawn(move || stop(&client))
    };
    let deadline = Instant::now() + WAIT;
    while !client.shared.should_stop.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "not told to stop");
        thread::sleep(Duration::from_millis(1));
    }
    let resumed = Instant::now();
    resume.send(()).expect("resume");
    stopping.join().expect("thread").expect("stop");
    // Without the wait for the server's Close of a connection still up.
    assert!(resumed.elapsed() < Duration::from_secs(1), "{:?}", resumed.elapsed());

    // Longer than the wait before an automatic reconnect.
    thread::sleep(Duration::from_millis(300));
    let items = std::iter::from_fn(|| stream.try_receive())
        .filter(|item| !matches!(item, StreamItem::Message(_)))
        .collect();
    let _ = client.force_close();
    (items, connections.load(Ordering::SeqCst))
}

fn assert_only_the_client_s_close(stop: fn(&WebSocketClient) -> Result<(), MarketDataError>) {
    let (items, connections) = stop_after_a_failed_write(stop);
    assert!(
        matches!(
            items.as_slice(),
            [StreamItem::Event(ConnectionEvent::Disconnected {
                intent: DisconnectIntent::Client,
                will_reconnect: false,
                ..
            })]
        ),
        "{items:?}"
    );
    assert_eq!(connections, 1);
}

#[test]
fn disconnect_after_a_failed_write_is_the_only_close_reported() {
    assert_only_the_client_s_close(WebSocketClient::disconnect);
}

#[test]
fn force_close_after_a_failed_write_is_the_only_close_reported() {
    assert_only_the_client_s_close(WebSocketClient::force_close);
}

/// The old connection's end is not reported, by the write or by the Close.
#[test]
fn reconnect_after_a_failed_write_opens_one_connection() {
    let (items, connections) = stop_after_a_failed_write(WebSocketClient::reconnect);
    assert!(
        matches!(
            items.as_slice(),
            [
                StreamItem::Event(ConnectionEvent::Connecting),
                StreamItem::Event(ConnectionEvent::Connected),
                StreamItem::Event(ConnectionEvent::Authenticated { .. }),
            ]
        ),
        "{items:?}"
    );
    assert_eq!(connections, 2);
}
