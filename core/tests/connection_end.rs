//! What is left of a connection once it has ended, or is replaced by
//! `reconnect()` (#573): nothing. Its socket is closed before the next one
//! opens, and `send()` fails instead of losing the frame.
//!
//! What the server sees first, a Close or not, is checked only where it is
//! promised. The `source_kind` of an end without a Close is left out: it may
//! change (#526).

#![cfg(feature = "tokio-comp")]

#[path = "common/pair.rs"]
mod pair;

use marketdata_core::{
    aio, error_code, ConnectionEvent, ConnectionState, DisconnectIntent,
    HealthCheckConfig, MarketDataError, ReconnectionConfig, WebSocketRequest,
};
use pair::*;
use serde_json::json;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

/// For what does not depend on the server: far below the 5 seconds
/// `reconnect()` gives the old connection.
const PROMPT: Duration = Duration::from_secs(2);

/// For a socket closed by a call that has returned.
const AT_ONCE: Duration = Duration::from_millis(500);

/// Long enough for a call that waits to have got there.
const SETTLE: Duration = Duration::from_millis(300);

/// A reconnect that does not come during the test.
const LATER: Duration = Duration::from_secs(60);

/// More than the socket buffers of both ends hold, in one frame the server
/// still accepts.
const BIG: usize = 14 * 1024 * 1024;

fn ping(state: impl Into<String>) -> WebSocketRequest {
    WebSocketRequest::ping(Some(state.into()))
}

fn pinged(state: &str) -> Sent {
    Sent::Text(json!({"event": "ping", "data": {"state": state}}))
}

fn assert_not_sent(result: Result<(), MarketDataError>) {
    let error = result.expect_err("sent");
    assert_eq!(error.info().code, error_code::CONNECTION, "{error:?}");
}

fn read_until_disconnected(client: &Client) {
    client.read_until_event(|event| matches!(event, ConnectionEvent::Disconnected { .. }));
}

fn read_until_reconnecting(client: &Client) {
    client.read_until_event(|event| matches!(event, ConnectionEvent::Reconnecting { .. }));
}

/// The client closes the socket, whether or not with a Close, which is
/// answered.
fn assert_gone(connection: &mut Connection) {
    loop {
        match connection.read_within(PROMPT) {
            None => panic!("the socket is still open"),
            Some(Sent::Gone(_)) => break,
            Some(_) => {}
        }
    }
    assert!(connection.is_closed_within(PROMPT), "the socket is still open");
}

/// The client sends a Close and closes the connection.
fn assert_closed(connection: &mut Connection) {
    assert_eq!(connection.read_within(PROMPT), Some(Sent::Close));
    assert_gone(connection);
}

/// Bound a call that must not wait for the server.
fn promptly<T>(what: &str, call: impl FnOnce() -> T) -> T {
    let at = Instant::now();
    let result = call();
    assert!(at.elapsed() < PROMPT, "{what} took {:?}", at.elapsed());
    result
}

fn async_client(server: &Server, reconnection: ReconnectionConfig) -> Client {
    Kind::Async.client(server, reconnection)
}

fn parts(client: &Client) -> (&aio::WebSocketClient, &Runtime) {
    match client {
        Client::Async(client, runtime) => (client, runtime),
        Client::Sync(_) => unreachable!(),
    }
}

/// `reconnect()`, dropped after [`SETTLE`].
fn reconnect_given_up(client: &Client) {
    let (client, runtime) = parts(client);
    runtime
        .block_on(async { tokio::time::timeout(SETTLE, client.reconnect()).await })
        .expect_err("reconnect() returned");
}

/// The frames that get the writer stuck. A single one is not enough on
/// Windows: a socket with room takes a write whole, whatever its size.
const STUCK: usize = 2;

/// Get the async client's writer stuck and the queue behind it full, with
/// [`STUCK`] big frames, then `0`, `1`, ... Returns how many of those.
fn stall(client: &Client) -> usize {
    for _ in 0..STUCK {
        client.send(ping("x".repeat(BIG))).unwrap();
    }
    let (inner, runtime) = parts(client);
    for i in 0..1000 {
        let send = async { tokio::time::timeout(SETTLE, inner.send(ping(i.to_string()))).await };
        match runtime.block_on(send) {
            Ok(sent) => sent.unwrap(),
            Err(_) => return i,
        }
    }
    panic!("the queue never filled");
}

/// Closes the client if the test fails, which ends the calls that wait for
/// room: a `thread::scope` would wait for them forever.
struct CloseOnPanic<'a>(&'a Client);

impl Drop for CloseOnPanic<'_> {
    fn drop(&mut self) {
        if thread::panicking() {
            let _ = self.0.force_close();
        }
    }
}

// --- A connection that ended ---------------------------------------------

#[test]
fn a_close_is_answered_before_the_next_connection() {
    both(|kind| {
        let server = Server::start([Auth::Accept, Auth::Leave]);
        let client = kind.client(&server, quick());
        client.connect().unwrap();
        let mut first = server.accept();

        first.close(Some(1001));

        let _second = server.accept();
        assert_closed(&mut first);
    });
}

#[test]
fn a_final_close_is_answered() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().unwrap();
        let mut first = server.accept();

        first.close(Some(1000));

        read_until_disconnected(&client);
        assert_closed(&mut first);
        assert!(matches!(client.state(), ConnectionState::Closed { code: Some(1000), .. }));
    });
}

/// End a connection with `end`; its socket is closed once the next one is
/// there and, without a reconnect, at once.
fn assert_ends_closed(health: HealthCheckConfig, end: impl Fn(&mut Connection) + Sync) {
    both(|kind| {
        let server = Server::start([Auth::Accept, Auth::Leave]);
        let client = kind.client_with_health(&server, quick(), health.clone());
        client.connect().unwrap();
        let mut first = server.accept();
        end(&mut first);
        let _second = server.accept();
        assert_gone(&mut first);
    });
    both(|kind| {
        let server = Server::start([]);
        let off = ReconnectionConfig::disabled();
        let client = kind.client_with_health(&server, off, health.clone());
        client.connect().unwrap();
        let mut first = server.accept();
        end(&mut first);
        read_until_disconnected(&client);
        assert_gone(&mut first);
    });
}

#[test]
fn a_silent_connection_is_closed() {
    let mut health = HealthCheckConfig::default();
    health.heartbeat_timeout = Duration::from_millis(500);
    assert_ends_closed(health, |_| {});
}

#[test]
fn a_connection_with_an_invalid_frame_is_closed() {
    assert_ends_closed(HealthCheckConfig::disabled(), |first| first.send_raw(&[0xff, 0x00]));
}

#[test]
fn a_connection_the_server_ended_without_a_close_is_closed() {
    assert_ends_closed(HealthCheckConfig::disabled(), |first| first.half_close());
}

/// An account with room for one connection: the server refuses another while
/// the first is open. The first attempt gets through (#573).
#[test]
fn a_reconnect_fits_a_limit_of_one_connection() {
    both(|kind| {
        let server = Server::start([Auth::Accept, Auth::Leave, Auth::Leave]);
        let client = kind.client(&server, quick());
        client.connect().unwrap();
        let mut first = server.accept();
        client.read_until_message("authenticated");
        let open = AtomicBool::new(true);

        thread::scope(|scope| {
            scope.spawn(|| {
                first.close(Some(1001));
                assert_gone(&mut first);
                open.store(false, Ordering::SeqCst);
            });
            let mut second = server.accept();
            // The server needs a moment to notice.
            thread::sleep(Duration::from_millis(50));
            if open.load(Ordering::SeqCst) {
                second.close(Some(1008));
                server.accept().authenticate();
            } else {
                second.authenticate();
            }
            assert_eq!(
                names(&client.read_until_message("authenticated")),
                [
                    "Disconnected", "Reconnecting 1", "Connecting", "Connected", "Authenticated",
                    "m:authenticated",
                ]
            );
        });
    });
}

// --- send() without a connection -----------------------------------------

#[test]
fn send_while_waiting_to_reconnect_fails() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, retry(5, Duration::from_secs(4)));
        client.connect().unwrap();
        server.accept().close(Some(1001));
        read_until_reconnecting(&client);

        assert_not_sent(client.send(ping("lost")));
        client.subscribe("2330");

        assert!(matches!(client.state(), ConnectionState::Reconnecting { attempt: 1, .. }), "too late");
        let mut second = server.accept();
        client.read_until_message("authenticated");
        assert_eq!(
            client.frames_sent(&mut second),
            [subscribe(json!({"channel": "trades", "symbol": "2330"}))]
        );
    });
}

#[test]
fn send_after_a_rejected_reconnect_fails() {
    both(|kind| {
        let server = Server::start([Auth::Accept, Auth::Reject]);
        let client = kind.client(&server, ReconnectionConfig::disabled());
        client.connect().unwrap();
        let mut first = server.accept();
        thread::scope(|scope| {
            let reconnect = scope.spawn(|| client.reconnect());
            assert_closed(&mut first);
            let result = reconnect.join().unwrap();
            assert!(matches!(result, Err(MarketDataError::AuthError { .. })), "{result:?}");
        });
        assert_eq!(client.state(), ConnectionState::Disconnected);

        assert_not_sent(client.send(ping("stray")));

        // Not closed for good.
        client.connect().unwrap();
        assert_eq!(server.accepted(), 3);
    });
}

/// The writer is stuck when the connection ends. It does not hold up the
/// reconnect, nor a `send()` waiting for room behind it. A `subscribe()` that
/// waits is in `client_parity.rs`.
#[test]
fn a_send_waiting_for_room_is_released_when_the_connection_ends() {
    let server = Server::start([]);
    let client = async_client(&server, retry(5, LATER));
    client.connect().unwrap();
    let first = server.accept();
    client.read_until_message("authenticated");
    stall(&client);

    thread::scope(|scope| {
        let _close = CloseOnPanic(&client);
        let sends = [0, 1, 2].map(|_| scope.spawn(|| client.send(ping("waiting"))));
        thread::sleep(SETTLE);
        assert!(sends.iter().all(|send| !send.is_finished()), "the queue has room");

        first.half_close();

        read_until_disconnected(&client);
        promptly("the wait for the reconnect", || read_until_reconnecting(&client));
        promptly("the release", || {
            for send in sends {
                assert_not_sent(send.join().unwrap());
            }
        });
    });
    promptly("force_close()", || client.force_close()).unwrap();
}

// --- reconnect() ---------------------------------------------------------

#[test]
fn reconnect_closes_the_old_connection_first() {
    both(|kind| {
        let server = Server::start([Auth::Accept, Auth::Leave]);
        let client = kind.client(&server, quick());
        client.connect().unwrap();
        let mut first = server.accept();
        client.read_until_message("authenticated");
        thread::scope(|scope| {
            let reconnect = scope.spawn(|| client.reconnect());
            assert_closed(&mut first);
            let mut second = server.accept();
            assert_not_sent(client.send(ping("early")));
            second.authenticate();
            reconnect.join().unwrap().unwrap();
            assert_eq!(client.frames_sent(&mut second), []);
        });
        // The end of the old one is not reported.
        assert_eq!(
            names(&client.read_until_message("authenticated")),
            ["Connecting", "Connected", "Authenticated", "m:authenticated"]
        );
    });
}

/// Everything queued goes out in order, then the Close: with the writer in
/// the middle of a frame, and more behind it.
#[test]
fn reconnect_sends_what_was_queued_first() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, ReconnectionConfig::disabled());
        client.connect().unwrap();
        let mut first = server.accept();
        let big = "x".repeat(BIG);
        client.send(ping(big.as_str())).unwrap();
        for i in 0..20 {
            client.send(ping(i.to_string())).unwrap();
        }
        thread::scope(|scope| {
            let reconnect = scope.spawn(|| client.reconnect());
            thread::sleep(SETTLE);

            assert!(first.read() == pinged(&big), "not the first frame");
            for i in 0..20 {
                assert_eq!(first.read(), pinged(&i.to_string()));
            }
            assert_closed(&mut first);
            reconnect.join().unwrap().unwrap();
        });
    });
}

/// There is always something to read, so nothing may wait for a pause.
#[test]
fn reconnect_does_not_wait_for_a_busy_server_to_pause() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, ReconnectionConfig::disabled());
        client.connect().unwrap();
        let mut first = server.accept();
        let payload = data("busy").to_string();
        let mut frame = vec![0x81, u8::try_from(payload.len()).unwrap()];
        assert!(payload.len() < 126);
        frame.extend(payload.as_bytes());
        let frames = frame.repeat(500);
        let (mut socket, done) = (first.socket(), AtomicBool::new(false));
        thread::scope(|scope| {
            let busy = scope.spawn(|| {
                while !done.load(Ordering::SeqCst) {
                    if socket.write_all(&frames).is_err() {
                        break;
                    }
                }
            });
            thread::sleep(SETTLE);
            let at = Instant::now();
            let reconnect = scope.spawn(|| client.reconnect());
            // Before the answer to the Close, which must not end up inside a frame.
            let sent = first.read();
            done.store(true, Ordering::SeqCst);
            busy.join().unwrap();
            assert_eq!(sent, Sent::Close);
            assert_gone(&mut first);
            reconnect.join().unwrap().unwrap();
            assert!(at.elapsed() < Duration::from_secs(4), "took {:?}", at.elapsed());
        });
    });
}

/// The dispatch task waits for room itself, to unsubscribe what was
/// unsubscribed before its ack: it cannot see the `reconnect()`. A
/// `subscribe()` that waited is left to the new connection.
#[test]
fn reconnect_releases_the_calls_waiting_for_room() {
    let server = Server::start([]);
    let client = async_client(&server, ReconnectionConfig::disabled());
    client.connect().unwrap();
    let mut first = server.accept();
    client.subscribe("2330");
    first.read_subscribe();
    client.unsubscribe(["trades:2330"]);
    let queued = stall(&client);

    thread::scope(|scope| {
        let _close = CloseOnPanic(&client);
        let send = scope.spawn(|| client.send(ping("waiting")));
        let subscribe = scope.spawn(|| client.subscribe("2317"));
        first.ack("2330", "A");
        thread::sleep(SETTLE);
        assert!(!send.is_finished() && !subscribe.is_finished(), "the queue has room");

        let reconnect = scope.spawn(|| client.reconnect());

        promptly("the release", || {
            assert_not_sent(send.join().unwrap());
            subscribe.join().unwrap();
        });
        assert!(!reconnect.is_finished(), "did not wait for the queue");
        for _ in 0..STUCK {
            assert!(first.read() == pinged(&"x".repeat(BIG)), "not a big frame");
        }
        for i in 0..queued {
            assert_eq!(first.read(), pinged(&i.to_string()));
        }
        assert_closed(&mut first);
        reconnect.join().unwrap().unwrap();
        assert_eq!(server.accept().read_subscribe(), json!({"channel": "trades", "symbol": "2317"}));
    });
}

/// It is not left waiting for the old connection to close, which takes the
/// server's answer.
#[test]
fn reconnect_fails_a_latency_measurement_at_once() {
    let server = Server::start([]);
    let client = async_client(&server, ReconnectionConfig::disabled());
    client.connect().unwrap();
    // Answers neither the ping nor the Close.
    let _first = server.accept();
    let (inner, runtime) = parts(&client);
    thread::scope(|scope| {
        let measure = scope.spawn(|| runtime.block_on(inner.measure_latency(None)));
        thread::sleep(SETTLE);

        let reconnect = scope.spawn(|| client.reconnect());

        let at = Instant::now();
        assert_not_sent(measure.join().unwrap().map(drop));
        assert!(at.elapsed() < Duration::from_secs(1), "took {:?}", at.elapsed());
        assert!(!reconnect.is_finished(), "did not wait for the answer");
        reconnect.join().unwrap().unwrap();
    });
}

/// A server that does not answer the Close holds `reconnect()` up for 2
/// seconds, not the 5 it gets to take what is queued.
#[test]
fn reconnect_waits_two_seconds_for_the_answer_to_its_close() {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, ReconnectionConfig::disabled());
        client.connect().unwrap();
        let mut first = server.accept();

        let at = Instant::now();
        client.reconnect().unwrap();

        let took = at.elapsed();
        assert!(took >= Duration::from_millis(1900) && took < Duration::from_secs(4), "took {took:?}");
        // Read only now, so that it was not answered.
        assert_closed(&mut first);
    });
}

/// A server that reads nothing holds `reconnect()` up for 5 seconds at most.
#[test]
fn reconnect_gives_up_on_a_server_that_does_not_read() {
    let server = Server::start([]);
    let client = async_client(&server, ReconnectionConfig::disabled());
    client.connect().unwrap();
    let mut first = server.accept();
    stall(&client);

    let at = Instant::now();
    client.reconnect().unwrap();

    let took = at.elapsed();
    assert!(took >= Duration::from_secs(4) && took < Duration::from_secs(8), "took {took:?}");
    // The old connection was cut off, with no Close and the queue not sent.
    // Of the big frames, Windows has taken some whole.
    let big = pinged(&"x".repeat(BIG));
    let mut whole = 0;
    let end = loop {
        match first.read() {
            sent if sent == big => whole += 1,
            end => break end,
        }
    };
    assert!(matches!(end, Sent::Gone(_)), "{end:?} after {whole} big frames");
    assert!(whole == 0 || cfg!(windows), "{whole} big frames arrived");
    let mut second = server.accept();
    assert_eq!(client.frames_sent(&mut second), []);
}

/// `close` a client whose `reconnect()` waits for the old connection's
/// server: it keeps its own limit, and its event is the last.
fn assert_ends_a_reconnect(code: u16, close: impl Fn(&Client) -> Result<(), MarketDataError> + Sync) {
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().unwrap();
        // Does not answer the Close.
        let mut first = server.accept();
        client.read_until_message("authenticated");
        thread::scope(|scope| {
            let reconnect = scope.spawn(|| client.reconnect());
            thread::sleep(SETTLE);

            promptly("the close", || close(&client)).unwrap();

            let error = reconnect.join().unwrap().expect_err("reconnected");
            assert_eq!(error.info().code, error_code::CLIENT_CLOSED, "{error:?}");
        });
        assert!(
            matches!(client.state(), ConnectionState::Closed { code: Some(c), intent: DisconnectIntent::Client, .. } if c == code),
            "{:?}",
            client.state()
        );
        assert_eq!(names(&client.read_to_end()), ["Disconnected"]);
        assert!(first.is_closed_within(AT_ONCE), "the socket is still open");
        assert_eq!(server.accepted(), 1);
    });
}

#[test]
fn disconnect_ends_a_reconnect() {
    assert_ends_a_reconnect(1000, |client| client.shutdown_with_timeout(SETTLE));
}

#[test]
fn force_close_ends_a_reconnect() {
    assert_ends_a_reconnect(1006, |client| client.force_close());
}

/// Dropped while the old connection closes, a `reconnect()` leaves its task
/// where `force_close()` finds it.
#[test]
fn force_close_after_a_reconnect_given_up_closes_the_socket() {
    let server = Server::start([]);
    let client = async_client(&server, quick());
    client.connect().unwrap();
    let mut first = server.accept();
    reconnect_given_up(&client);

    client.force_close().unwrap();

    // Its Close was not answered: the task alone would wait 2 seconds.
    assert!(first.is_closed_within(AT_ONCE), "the socket is still open");
}

/// With no other call, and a server that reads nothing: the task closes the
/// socket once its 5 seconds are over.
#[test]
fn a_reconnect_given_up_closes_the_socket_of_a_server_that_does_not_read() {
    let server = Server::start([]);
    let client = async_client(&server, ReconnectionConfig::disabled());
    client.connect().unwrap();
    let mut first = server.accept();
    stall(&client);
    reconnect_given_up(&client);

    // Reading earlier would let the task end the connection in order.
    thread::sleep(Duration::from_millis(5500));

    assert!(first.is_closed_within(PROMPT), "the socket is still open");
    assert_eq!(server.accepted(), 1);
}

#[test]
fn connect_after_a_reconnect_given_up_waits_for_the_old_connection_to_end() {
    let server = Server::start([]);
    let client = async_client(&server, quick());
    client.connect().unwrap();
    let mut first = server.accept();
    reconnect_given_up(&client);
    assert_not_sent(client.send(ping("lost")));

    client.connect().unwrap();

    let mut second = server.accept();
    assert!(first.is_closed_within(Duration::from_millis(50)), "two connections");
    // The old one's end took nothing of the new one with it.
    assert_eq!(client.frames_sent(&mut second), []);
    assert_eq!(server.accepted(), 2);
}

/// Whoever waits for the connection a `reconnect()` was to make is told that
/// there is none, whether it is given up closing the old connection or
/// opening the new one.
#[test]
fn a_reconnect_given_up_releases_those_waiting_for_it() {
    let server = Server::start([]);
    let client = async_client(&server, quick());
    client.connect().unwrap();
    let _first = server.accept();
    let (inner, runtime) = parts(&client);
    thread::scope(|scope| {
        let given_up = scope.spawn(|| reconnect_given_up(&client));
        thread::sleep(SETTLE / 3);
        let waiting = scope.spawn(|| runtime.block_on(inner.wait_connected()));
        given_up.join().unwrap();
        promptly("wait_connected()", || assert_not_sent(waiting.join().unwrap()));
    });

    let server = Server::start([Auth::Accept, Auth::Leave]);
    let client = async_client(&server, retry(5, LATER));
    client.connect().unwrap();
    server.accept().close(Some(1001));
    read_until_reconnecting(&client);
    thread::scope(|scope| {
        let waiting = scope.spawn(|| client.connect());
        thread::sleep(SETTLE);
        assert!(!waiting.is_finished(), "did not wait for the reconnect");
        reconnect_given_up(&client);
        promptly("connect()", || assert_not_sent(waiting.join().unwrap()));
    });
}
