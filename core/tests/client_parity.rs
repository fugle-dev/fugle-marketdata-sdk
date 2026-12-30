//! What both `WebSocketClient`s do alike in the parts they are to share
//! (#570): recording and sending subscriptions, deciding on what was
//! received, and deciding whether to reconnect. Each scenario runs against
//! both, with one set of assertions, and stays as it is while the code under
//! it moves.
//!
//! Where the two differ is in `client_differences.rs`.

#![cfg(feature = "tokio-comp")]

#[path = "common/pair.rs"]
mod pair;

use marketdata_core::{
    error_code, Channel, ConnectionEvent, ConnectionState, DisconnectIntent, ErrorKind,
    FutOptChannel, FutOptSubscription, HealthCheckConfig, ReconnectionConfig, StockSubscription,
    StreamItem, WebSocketRequest,
};
use pair::*;
use serde_json::json;
use std::collections::BTreeSet;
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::Message;

fn is_disconnected(event: &ConnectionEvent) -> bool {
    matches!(event, ConnectionEvent::Disconnected { .. })
}

fn is_reconnecting(event: &ConnectionEvent) -> bool {
    matches!(event, ConnectionEvent::Reconnecting { .. })
}

/// Wait until the client has dealt with `n` acks.
fn read_acks(client: &Client, n: usize) {
    for _ in 0..n {
        client.read_until_message("subscribed");
    }
}

// --- Subscriptions -------------------------------------------------------

/// Each subscribe frame, the resent ones included, has a `requestId` not used
/// before on its connection, and no other frame has one (#624): the server
/// here checks both of every frame it reads.
#[test]
fn only_subscribe_frames_have_a_request_id() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().unwrap();
        let mut connection = server.accept();
        client.subscribe("2330");
        client.subscribe(["2317", "2454"]);
        let odd_lot = StockSubscription::new(Channel::Trades, "2603").with_odd_lot(true);
        let after_hours =
            FutOptSubscription::new(FutOptChannel::Books, "TXFA7").with_after_hours(true);
        match &client {
            Client::Sync(client) => {
                client.subscribe(odd_lot).unwrap();
                client.subscribe_futopt(after_hours).unwrap();
            }
            Client::Async(client, runtime) => {
                runtime.block_on(client.subscribe(odd_lot)).unwrap();
                runtime.block_on(client.subscribe_futopt(after_hours)).unwrap();
            }
        }
        client.unsubscribe(["unknown"]);
        client.send(WebSocketRequest::subscriptions()).unwrap();
        assert_eq!(client.frames_sent(&mut connection).len(), 6, "{kind:?}");

        connection.close(Some(1001));
        client.read_until_event(|event| matches!(event, ConnectionEvent::Authenticated { .. }));
        client.read_until_event(|event| matches!(event, ConnectionEvent::Authenticated { .. }));
        let mut second = server.accept();
        assert_eq!(client.frames_sent(&mut second).len(), 4, "{kind:?}");
    });
}

#[test]
fn several_ids_are_unsubscribed_in_one_frame() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, ReconnectionConfig::disabled());
        client.connect().unwrap();
        let mut connection = server.accept();
        client.subscribe(["2330", "2317", "2454"]);
        connection.read_subscribe();
        connection.send(json!({"event": "subscribed", "data": [
            acked("2330", "A"), acked("2317", "B"), acked("2454", "C"),
        ]}));
        read_acks(&client, 1);

        client.unsubscribe([]);
        // By key, by the server's id, and one only the server may know.
        client.unsubscribe(["trades:2330", "B", "unknown"]);
        client.unsubscribe(["unknown"]);

        assert_eq!(
            client.frames_sent(&mut connection),
            [unsubscribe(json!({"ids": ["A", "B", "unknown"]})), unsubscribe(json!({"id": "unknown"}))]
        );
        assert_eq!(client.subscription_keys(), ["trades:2454"]);
    });
}

#[test]
fn subscribing_again_before_the_ack_takes_the_unsubscribe_back() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, ReconnectionConfig::disabled());
        client.connect().unwrap();
        let mut connection = server.accept();
        client.subscribe("2330");
        client.unsubscribe(["trades:2330"]);
        client.subscribe("2330");
        let wanted = subscribe(json!({"channel": "trades", "symbol": "2330"}));
        assert_eq!(client.frames_sent(&mut connection), [wanted.clone(), wanted]);

        connection.ack("2330", "A");
        connection.ack("2330", "A");
        read_acks(&client, 2);

        assert_eq!(client.frames_sent(&mut connection), []);
        assert_eq!(client.subscription_keys(), ["trades:2330"]);
    });
}

/// Subscribing again while the ack is on its way: whether the ack or the call
/// gets there first, no unsubscribe follows the new subscribe. The order that
/// went wrong in the async client is forced in its unit tests (#623).
#[test]
fn subscribing_again_as_the_ack_arrives_is_not_cancelled() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, ReconnectionConfig::disabled());
        client.connect().unwrap();
        let mut connection = server.accept();
        let symbols = ["2330", "2317", "2454", "2303", "2881"];
        for symbol in symbols {
            client.subscribe(symbol);
            client.unsubscribe([&format!("trades:{symbol}")]);
            connection.read_subscribe();

            connection.ack(symbol, symbol);
            client.subscribe(symbol);
            read_acks(&client, 1);

            let again = subscribe(json!({"channel": "trades", "symbol": symbol}));
            let cancel = unsubscribe(json!({"id": symbol}));
            let sent = client.frames_sent(&mut connection);
            assert!(
                sent == [again.clone()] || sent == [cancel, again],
                "{sent:#?}"
            );
            connection.ack(symbol, symbol);
            read_acks(&client, 1);
            assert_eq!(client.frames_sent(&mut connection), []);
        }
        assert_eq!(client.subscription_keys(), symbols.map(|s| format!("trades:{s}")));
    });
}

#[test]
fn an_ack_for_several_symbols_cancels_only_the_unsubscribed_one() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, ReconnectionConfig::disabled());
        client.connect().unwrap();
        let mut connection = server.accept();
        client.subscribe(["2330", "2317", "2454"]);
        client.unsubscribe(["trades:2317"]);
        assert_eq!(
            client.frames_sent(&mut connection),
            [subscribe(json!({"channel": "trades", "symbols": ["2330", "2317", "2454"]}))]
        );

        connection.send(json!({"event": "subscribed", "data": [
            acked("2330", "A"), acked("2317", "B"), acked("2454", "C"),
        ]}));
        read_acks(&client, 1);

        assert_eq!(client.frames_sent(&mut connection), [unsubscribe(json!({"id": "B"}))]);
        assert_eq!(client.subscription_keys(), ["trades:2330", "trades:2454"]);
    });
}

#[test]
fn changes_made_while_waiting_to_reconnect_are_sent_once() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, retry(5, Duration::from_secs(4)));
        client.connect().unwrap();
        let mut first = server.accept();
        client.subscribe("2330");
        client.subscribe("2317");
        first.read_subscribe();
        first.read_subscribe();
        first.ack("2330", "A");
        read_acks(&client, 1);
        first.close(Some(1001));
        client.read_until_event(is_reconnecting);

        client.subscribe("2454");
        // Acknowledged, not acknowledged, and new.
        client.unsubscribe(["trades:2330"]);
        client.subscribe("2603");
        client.unsubscribe(["trades:2603"]);
        assert!(matches!(client.state(), ConnectionState::Reconnecting { attempt: 1, .. }), "too late");

        let mut second = server.accept();
        client.read_until_message("authenticated");
        // Neither was acknowledged: one frame per call (#621).
        assert_eq!(
            client.frames_sent(&mut second),
            [
                subscribe(json!({"channel": "trades", "symbol": "2317"})),
                subscribe(json!({"channel": "trades", "symbol": "2454"})),
            ]
        );
    });
}

#[test]
fn acknowledged_subscriptions_are_batched_after_a_reconnect() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().unwrap();
        let mut first = server.accept();
        for (symbol, id) in [("2330", "A"), ("2317", "B")] {
            client.subscribe(symbol);
            first.read_subscribe();
            first.ack(symbol, id);
        }
        read_acks(&client, 2);
        first.close(Some(1001));
        client.read_until_event(is_reconnecting);

        let mut second = server.accept();
        client.read_until_message("authenticated");
        assert_eq!(
            client.frames_sent(&mut second),
            [subscribe(json!({"channel": "trades", "symbols": ["2330", "2317"]}))]
        );
    });
}

#[test]
fn ids_of_a_lost_connection_are_not_used_on_the_next() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().unwrap();
        let mut first = server.accept();
        client.subscribe(["2330", "2317"]);
        first.read_subscribe();
        first.ack("2330", "old-2330");
        first.ack("2317", "old-2317");
        read_acks(&client, 2);
        first.close(Some(1001));
        client.read_until_event(is_reconnecting);
        let mut second = server.accept();
        client.read_until_message("authenticated");
        second.read_subscribe();

        // Before the new ack there is no id to send.
        client.unsubscribe(["trades:2330"]);
        assert_eq!(client.frames_sent(&mut second), []);
        second.ack("2330", "new-2330");
        second.ack("2317", "new-2317");
        read_acks(&client, 2);
        client.unsubscribe(["trades:2317"]);

        assert_eq!(
            client.frames_sent(&mut second),
            [unsubscribe(json!({"id": "new-2330"})), unsubscribe(json!({"id": "new-2317"}))]
        );
        assert_eq!(client.subscription_keys(), Vec::<String>::new());
    });
}

#[test]
fn a_large_batch_is_one_frame_after_a_reconnect() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().unwrap();
        let mut first = server.accept();
        let symbols: Vec<String> = (10_000..11_000).map(|n| n.to_string()).collect();
        client.subscribe(symbols.clone());
        first.read_subscribe();
        first.close(Some(1001));
        client.read_until_event(is_reconnecting);

        let mut second = server.accept();
        client.read_until_message("authenticated");
        assert_eq!(
            client.frames_sent(&mut second),
            [subscribe(json!({"channel": "trades", "symbols": symbols}))]
        );
    });
}

/// More callers than the queue of frames to write has room for, so that some
/// wait for it when the connection is lost.
#[test]
fn a_subscribe_waiting_for_room_is_sent_on_the_next_connection() {
    const CALLERS: usize = 80;
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().unwrap();
        let mut first = server.accept();
        client.read_until_message("authenticated");
        // Nobody reads `first`: more than the sockets' buffers take, so that
        // the client is stuck writing.
        for _ in 0..4 {
            client.send(WebSocketRequest::ping(Some("x".repeat(16 << 20)))).unwrap();
        }

        let symbols: BTreeSet<String> = (1000..1000 + CALLERS).map(|n| n.to_string()).collect();
        thread::scope(|scope| {
            let callers: Vec<_> = symbols
                .iter()
                .map(|symbol| scope.spawn(|| client.subscribe(symbol.as_str())))
                .collect();
            // A caller picks the connection to send on as it records its
            // subscription: all of them have picked the first.
            let deadline = Instant::now() + WAIT;
            while client.subscription_keys().len() < CALLERS {
                assert!(Instant::now() < deadline, "not all recorded");
                thread::sleep(Duration::from_millis(1));
            }
            assert!(callers.iter().any(|caller| !caller.is_finished()), "the queue took them all");

            match kind {
                // Stuck writing, it does not read a Close.
                Kind::Sync => drop(first),
                Kind::Async => first.close(Some(1001)),
            }
            // `subscribe` panics on an error.
            callers.into_iter().for_each(|caller| caller.join().expect("subscribe"));
        });

        let mut second = server.accept();
        client.read_until_message("authenticated");
        let sent = client.frames_sent(&mut second);
        // Never acknowledged, so each caller's is a frame of its own (#621).
        let subscribed: BTreeSet<String> = sent
            .iter()
            .map(|sent| {
                let Sent::Text(frame) = sent else { panic!("{sent:#?}") };
                assert_eq!(
                    (&frame["event"], &frame["data"]["channel"]),
                    (&json!("subscribe"), &json!("trades"))
                );
                frame["data"]["symbol"].as_str().expect("symbol").to_string()
            })
            .collect();
        assert_eq!((sent.len(), subscribed), (CALLERS, symbols));
    });
}

// --- What was received ---------------------------------------------------

#[test]
fn a_frame_that_cannot_be_parsed_is_reported_and_the_connection_goes_on() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, ReconnectionConfig::disabled());
        client.connect().unwrap();
        let mut connection = server.accept();
        client.read_until_message("authenticated");

        connection.send_message(Message::Text("{".into()));
        connection.send_message(Message::Binary(vec![0xff, 1].into()));
        connection.send(data("after"));

        let items = client.read_until_message("data");
        let code = error_code::DESERIALIZATION;
        assert_eq!(names(&items), [format!("Error {code}"), format!("Error {code}"), "m:after".into()]);
        let messages = ["Failed to deserialize message: ", "Failed to deserialize binary message: "];
        for (item, start) in items.iter().zip(messages) {
            let StreamItem::Event(ConnectionEvent::Error(error)) = item else { unreachable!() };
            assert!(error.message.starts_with(start), "{error:?}");
        }
        assert_eq!(client.state(), ConnectionState::Connected);
    });
}

#[test]
fn a_binary_frame_counts_like_a_text_one() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().unwrap();
        let mut connection = server.accept();
        client.read_until_message("authenticated");
        let binary = |frame: serde_json::Value| Message::Binary(frame.to_string().into_bytes().into());

        client.subscribe("2330");
        connection.read_subscribe();
        connection.send_message(binary(json!({"event": "subscribed", "data": acked("2330", "A")})));
        read_acks(&client, 1);
        client.unsubscribe(["trades:2330"]);
        assert_eq!(client.frames_sent(&mut connection), [unsubscribe(json!({"id": "A"}))]);

        connection.send_message(binary(data("one")));
        connection.send_message(binary(error(1000)));
        connection.close(None);

        // Credentials rejected: no reconnect.
        assert_eq!(names(&client.read_to_end()), ["m:one", "m:error", "Disconnected"]);
    });
}

#[test]
fn a_binary_ack_cancels_what_was_unsubscribed_before_it() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, ReconnectionConfig::disabled());
        client.connect().unwrap();
        let mut connection = server.accept();
        client.subscribe("2330");
        client.unsubscribe(["trades:2330"]);
        connection.read_subscribe();

        let ack = json!({"event": "subscribed", "data": acked("2330", "A")});
        connection.send_message(Message::Binary(ack.to_string().into_bytes().into()));
        read_acks(&client, 1);

        assert_eq!(client.frames_sent(&mut connection), [unsubscribe(json!({"id": "A"}))]);
    });
}

#[test]
fn a_ping_is_answered_once_and_not_delivered() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, ReconnectionConfig::disabled());
        client.connect().unwrap();
        let mut connection = server.accept();
        client.read_until_message("authenticated");

        connection.send_message(Message::Ping(vec![1, 2, 3].into()));
        connection.send(data("after"));

        assert_eq!(names(&client.read_until_message("data")), ["m:after"]);
        assert_eq!(client.frames_sent(&mut connection), [Sent::Pong(vec![1, 2, 3])]);
    });
}

fn heartbeat(timeout: Duration) -> HealthCheckConfig {
    let mut config = HealthCheckConfig::default();
    config.enabled = true;
    config.heartbeat_timeout = timeout;
    config
}

/// Pings alone keep the connection for twice as long as silence would.
#[test]
fn a_ping_counts_as_activity() {
    both(|kind| {
        let timeout = Duration::from_millis(1500);
        let server = Server::start([]);
        let client =
            kind.client_with_health(&server, ReconnectionConfig::disabled(), heartbeat(timeout));
        client.connect().unwrap();
        let mut connection = server.accept();
        client.read_until_message("authenticated");

        let started = Instant::now();
        while started.elapsed() < timeout * 2 {
            connection.send_message(Message::Ping(Vec::new().into()));
            thread::sleep(Duration::from_millis(100));
        }
        connection.send(data("after"));

        assert_eq!(names(&client.read_until_message("data")), ["m:after"]);
    });
}

/// `fail` makes the connection fail under the client, and returns it if it is
/// still open: `Error`, then `Disconnected` with the same text, and the client
/// is closed with it.
fn assert_fails(source_kind: ErrorKind, fail: impl Fn(Connection) -> Option<Connection> + Sync) {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, ReconnectionConfig::disabled());
        client.connect().unwrap();
        let mut connection = server.accept();
        client.read_until_message("authenticated");
        connection.send(data("before"));

        let _open = fail(connection);

        let items = client.read_to_end();
        let failed = format!("Error {}", error_code::WEBSOCKET);
        assert_eq!(names(&items), ["m:before", failed.as_str(), "Disconnected"]);
        let [_, StreamItem::Event(ConnectionEvent::Error(error)), StreamItem::Event(ConnectionEvent::Disconnected {
            code: None,
            reason,
            intent: DisconnectIntent::Network,
            will_reconnect: false,
            ..
        })] = items.as_slice()
        else {
            panic!("{items:#?}")
        };
        assert_eq!(&error.message, reason);
        assert_eq!(error.source_kind, source_kind, "{error:?}");
        assert_closed(&client, None, reason, DisconnectIntent::Network);
    });
}

fn assert_closed(client: &Client, code: Option<u16>, reason: &str, intent: DisconnectIntent) {
    match client.state() {
        ConnectionState::Closed { code: c, reason: r, intent: i, .. } => {
            assert_eq!((c, r.as_str(), i), (code, reason, intent));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_connection_that_ends_without_a_close_is_an_error_and_a_disconnect() {
    assert_fails(ErrorKind::Network, |_| None);
}

#[test]
fn an_invalid_frame_is_an_error_and_a_disconnect() {
    // The opcode 3 is reserved.
    assert_fails(ErrorKind::Protocol, |mut connection| {
        connection.send_raw(&[0x83, 0]);
        Some(connection)
    });
}

#[test]
fn a_frame_over_the_size_limit_is_an_error_and_a_disconnect() {
    // The header of a binary frame of 1 GiB; none of it follows.
    assert_fails(ErrorKind::Protocol, |mut connection| {
        connection.send_raw(&[0x82, 127, 0, 0, 0, 0, 0x40, 0, 0, 0]);
        Some(connection)
    });
}

// --- Reconnecting --------------------------------------------------------

/// How a connection ends.
#[derive(Debug, Clone, Copy)]
enum End {
    Close(Option<u16>),
    /// `error` frames with these codes, then a Close.
    ErrorsThenClose(&'static [i32], Option<u16>),
    ErrorThenDrop(i32),
    Drop,
    /// Nothing more is sent, with the health check on.
    Silence,
    ErrorThenSilence(i32),
}

/// Each row, with reconnecting enabled and disabled: `will_reconnect` is what
/// then happens, and says so before it does.
#[test]
fn will_reconnect_is_what_happens_next() {
    use DisconnectIntent::{Network, Server as Peer};
    use End::*;
    let table = [
        // How it ends, the `code` and `intent` reported, whether it is retried.
        (Close(Some(1000)), Some(1000), Peer, false),
        (Close(Some(1001)), Some(1001), Peer, true),
        (Close(Some(1013)), Some(1013), Peer, true),
        (Close(Some(4000)), Some(4000), Peer, true),
        (Close(None), None, Peer, true),
        (ErrorsThenClose(&[1000], None), None, Peer, false),
        (ErrorsThenClose(&[1000], Some(1001)), Some(1001), Peer, false),
        (ErrorsThenClose(&[1003], Some(1013)), Some(1013), Peer, true),
        // The last one counts.
        (ErrorsThenClose(&[1000, 1003], None), None, Peer, true),
        (ErrorsThenClose(&[1003, 1000], None), None, Peer, false),
        (ErrorThenDrop(1000), None, Network, false),
        (ErrorThenDrop(1003), None, Network, true),
        (Drop, None, Network, true),
        (Silence, None, Network, true),
        (ErrorThenSilence(1000), None, Network, false),
        (ErrorThenSilence(1003), None, Network, true),
    ];
    thread::scope(|scope| {
        for (end, code, intent, retried) in table {
            for enabled in [true, false] {
                scope.spawn(move || {
                    both(|kind| assert_will_reconnect(kind, end, code, intent, enabled, retried && enabled));
                });
            }
        }
    });
}

fn assert_will_reconnect(
    kind: Kind,
    end: End,
    code: Option<u16>,
    intent: DisconnectIntent,
    enabled: bool,
    expected: bool,
) {
    let row = format!("{kind:?}, {end:?}, enabled: {enabled}");
    let server = Server::start([]);
    let reconnection = if enabled { quick() } else { ReconnectionConfig::disabled() };
    let health = match end {
        End::Silence | End::ErrorThenSilence(_) => heartbeat(Duration::from_millis(500)),
        _ => HealthCheckConfig::disabled(),
    };
    let client = kind.client_with_health(&server, reconnection, health);
    client.connect().unwrap();
    let mut connection = Some(server.accept());
    {
        let open = connection.as_mut().unwrap();
        match end {
            End::Close(code) => open.close(code),
            End::ErrorsThenClose(errors, code) => {
                errors.iter().for_each(|&code| open.send(error(code)));
                open.close(code);
            }
            End::ErrorThenDrop(code) | End::ErrorThenSilence(code) => open.send(error(code)),
            End::Drop | End::Silence => {}
        }
    }
    if matches!(end, End::ErrorThenDrop(_) | End::Drop) {
        connection = None;
    }

    let items = client.read_until_event(is_disconnected);
    let Some(StreamItem::Event(ConnectionEvent::Disconnected {
        code: reported,
        reason,
        intent: by,
        will_reconnect,
        ..
    })) = items.last()
    else {
        unreachable!()
    };
    assert_eq!((*reported, *by, *will_reconnect), (code, intent, expected), "{row}");
    if let End::Silence | End::ErrorThenSilence(_) = end {
        let timed_out = &items[items.len() - 2];
        assert!(
            matches!(timed_out, StreamItem::Event(ConnectionEvent::HeartbeatTimeout { elapsed, .. })
                if *elapsed == Duration::from_millis(500)),
            "{row}: {timed_out:?}"
        );
    }

    if expected {
        let _second = server.accept();
        assert_eq!(
            names(&client.read_until_message("authenticated")),
            ["Reconnecting 1", "Connecting", "Connected", "Authenticated", "m:authenticated"],
            "{row}"
        );
    } else {
        assert_closed(&client, code, reason, intent);
        assert_eq!(names(&client.read_to_end()), Vec::<String>::new(), "{row}");
        assert_eq!(server.accepted(), 1, "{row}");
    }
    drop(connection);
}

/// `error{1000}` is about the connection it was sent on. Only `reconnect()`
/// gets from such a connection to another.
#[test]
fn an_error_of_one_connection_does_not_count_on_the_next() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().unwrap();
        let mut first = server.accept();
        first.send(error(1000));
        client.read_until_message("error");
        thread::scope(|scope| {
            // `reconnect()` waits for the answer to its Close.
            scope.spawn(move || while !matches!(first.read(), Sent::Gone(_) | Sent::Close) {});
            client.reconnect().unwrap();
        });
        client.read_until_message("authenticated");

        let mut second = server.accept();
        second.close(None);

        let items = client.read_until_event(is_disconnected);
        assert!(
            matches!(
                items.as_slice(),
                [StreamItem::Event(ConnectionEvent::Disconnected { will_reconnect: true, .. })]
            ),
            "{items:#?}"
        );
        server.accept();
    });
}

#[test]
fn attempts_are_counted_from_one_again_after_a_reconnect() {
    both(|kind| {
        let server = Server::start([Auth::Accept, Auth::Close, Auth::Accept]);
        let client = kind.client(&server, quick());
        client.connect().unwrap();
        let mut first = server.accept();
        client.read_until_message("authenticated");

        first.close(Some(1001));
        let failed = format!("Error {}", error_code::CONNECTION);
        assert_eq!(
            names(&client.read_until_message("authenticated")),
            [
                "Disconnected", "Reconnecting 1", "Connecting", "Connected", failed.as_str(),
                "Reconnecting 2", "Connecting", "Connected", "Authenticated", "m:authenticated",
            ]
        );

        server.accept().close(Some(1001));
        assert_eq!(
            names(&client.read_until_event(is_reconnecting)),
            ["Disconnected", "Reconnecting 1"]
        );
    });
}

#[test]
fn running_out_of_attempts_closes_the_client() {
    both(|kind| {
        let server = Server::start([Auth::Accept, Auth::Close, Auth::Close, Auth::Close]);
        let client = kind.client(&server, retry(3, Duration::from_millis(100)));
        client.connect().unwrap();
        let mut first = server.accept();
        client.read_until_message("authenticated");

        first.close(Some(1001));

        let failed = format!("Error {}", error_code::CONNECTION);
        let mut expected = vec!["Disconnected".to_string()];
        for attempt in 1..=3 {
            expected.extend([
                format!("Reconnecting {attempt}"),
                "Connecting".into(),
                "Connected".into(),
                failed.clone(),
            ]);
        }
        expected.push("ReconnectFailed 3".into());
        assert_eq!(names(&client.read_to_end()), expected);
        // The code is that of the connection that was lost.
        assert_closed(
            &client,
            Some(1001),
            "Max reconnection attempts reached",
            DisconnectIntent::Network,
        );
        assert_eq!(server.accepted(), 4);
    });
}

#[test]
fn credentials_rejected_on_a_reconnect_close_the_client() {
    both(|kind| {
        let server = Server::start([Auth::Accept, Auth::Reject]);
        let client = kind.client(&server, quick());
        client.connect().unwrap();
        let mut first = server.accept();
        client.read_until_message("authenticated");

        first.close(Some(1001));

        assert_eq!(
            names(&client.read_to_end()),
            [
                "Disconnected", "Reconnecting 1", "Connecting", "Connected", "Unauthenticated",
                "m:error", "ReconnectFailed 1",
            ]
        );
        // The code is that of the connection that was lost.
        assert_closed(&client, Some(1001), "Credentials rejected: test", DisconnectIntent::Server);
        assert_eq!(server.accepted(), 2);
    });
}

#[test]
fn closing_while_a_reconnect_authenticates_reports_only_that() {
    both(|kind| {
        let server = Server::start([Auth::Accept, Auth::Leave]);
        let client = kind.client(&server, quick());
        client.connect().unwrap();
        server.accept().close(Some(1001));
        client.read_until_event(is_reconnecting);
        client.read_until_event(|event| matches!(event, ConnectionEvent::Connected));
        let mut second = server.accept();

        client.shutdown_with_timeout(Duration::from_millis(100)).unwrap();
        // Too late to be of use.
        let _ = second.try_authenticate();

        let items = client.read_to_end();
        assert!(
            matches!(
                items.as_slice(),
                [StreamItem::Event(ConnectionEvent::Disconnected {
                    code: Some(1000),
                    intent: DisconnectIntent::Client,
                    will_reconnect: false,
                    ..
                })]
            ),
            "{items:#?}"
        );
        assert_closed(&client, Some(1000), "Normal closure", DisconnectIntent::Client);
        // It goes, and nothing takes its place.
        while !matches!(second.read(), Sent::Gone(_) | Sent::Close) {}
        assert_eq!(server.accepted(), 2);
    });
}
