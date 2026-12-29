//! `subscribe()` / `unsubscribe()` while a reconnect hands the stored
//! subscriptions over to its new connection (#409), and the events of a
//! handoff, on a first connection too (#570).

use super::*;
use crate::models::futopt::FutOptChannel;
use crate::websocket::channels::{FutOptSubscription, StockSubscription};
use crate::websocket::queue_reader::{
    assert_authenticated_with_its_frame, assert_closed_last, assert_failed_replay, authentications,
    QueueReader,
};
use crate::websocket::StreamItem;
use crate::AuthRequest;
use std::collections::HashMap;
use std::net::{Shutdown, TcpListener, TcpStream};
use tungstenite::Message;

const WAIT: Duration = Duration::from_secs(10);

/// One connection of [`Server`]: the frames read after authentication, and
/// its socket, shut down to drop it.
struct Connection {
    frames: Vec<String>,
    socket: TcpStream,
}

/// Once set, the next connection to read a text frame reads nothing further,
/// a Close included, until the test sends on the channel.
type ReadHold = Arc<Mutex<Option<mpsc::Receiver<()>>>>;

/// Authenticates every connection, records what each one sends and acks each
/// single-symbol subscribe with the id `c{connection}-{symbol}`.
struct Server {
    url: String,
    log: Arc<Mutex<Vec<Connection>>>,
    read_hold: ReadHold,
}

impl Server {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        let log: Arc<Mutex<Vec<Connection>>> = Arc::default();
        let read_hold = ReadHold::default();
        let (accepted, hold) = (Arc::clone(&log), Arc::clone(&read_hold));
        thread::spawn(move || {
            for tcp in listener.incoming() {
                let tcp = tcp.expect("accept");
                let index = {
                    let mut log = accepted.lock().unwrap();
                    let socket = tcp.try_clone().expect("clone");
                    log.push(Connection { frames: Vec::new(), socket });
                    log.len() - 1
                };
                let (log, hold) = (Arc::clone(&accepted), Arc::clone(&hold));
                thread::spawn(move || {
                    let Ok(mut ws) = tungstenite::accept(tcp) else { return };
                    let _ = ws.read(); // auth
                    let _ = ws.send(Message::Text(r#"{"event":"authenticated"}"#.into()));
                    loop {
                        let text = match ws.read() {
                            Ok(Message::Text(text)) => text,
                            Ok(_) => continue,
                            Err(_) => return,
                        };
                        log.lock().unwrap()[index].frames.push(text.to_string());
                        let frame: serde_json::Value = serde_json::from_str(&text).expect("json");
                        let symbol = frame["data"]["symbol"].as_str();
                        if let (Some("subscribe"), Some(symbol)) = (frame["event"].as_str(), symbol) {
                            let ack = format!(
                                r#"{{"event":"subscribed","data":{{"id":"c{index}-{symbol}","channel":"trades","symbol":"{symbol}"}}}}"#
                            );
                            let _ = ws.send(Message::Text(ack.into()));
                        }
                        let held = hold.lock().unwrap().take();
                        if let Some(resume) = held {
                            let _ = resume.recv();
                        }
                    }
                });
            }
        });
        Self { url, log, read_hold }
    }

    fn drop_connection(&self, index: usize) {
        let _ = self.log.lock().unwrap()[index].socket.shutdown(Shutdown::Both);
    }

    fn frames(&self, index: usize) -> Vec<String> {
        self.log.lock().unwrap().get(index).map(|c| c.frames.clone()).unwrap_or_default()
    }

    fn connections(&self) -> usize {
        self.log.lock().unwrap().len()
    }

    /// How often connection `index` was asked to subscribe each symbol.
    fn subscribed(&self, index: usize) -> HashMap<String, usize> {
        let mut counts = HashMap::new();
        for text in self.frames(index) {
            let frame: serde_json::Value = serde_json::from_str(&text).expect("json");
            if frame["event"] != "subscribe" {
                continue;
            }
            let data = &frame["data"];
            let batch = data["symbols"].as_array().into_iter().flatten();
            for symbol in batch.chain(std::iter::once(&data["symbol"])).filter_map(|s| s.as_str()) {
                *counts.entry(symbol.to_string()).or_insert(0) += 1;
            }
        }
        counts
    }

    fn wait_subscribed(&self, index: usize, symbol: &str) {
        let deadline = Instant::now() + WAIT;
        while !self.subscribed(index).contains_key(symbol) {
            assert!(Instant::now() < deadline, "{symbol} not subscribed on connection {index}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// Wait until connection `index` has sent `count` frames.
    fn wait_frames(&self, index: usize, count: usize) {
        let deadline = Instant::now() + WAIT;
        while self.frames(index).len() < count {
            assert!(Instant::now() < deadline, "{:?}", self.frames(index));
            thread::sleep(Duration::from_millis(2));
        }
    }
}

fn connected(server: &Server) -> Arc<WebSocketClient> {
    let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
    let delay = Duration::from_millis(100);
    let reconnection = ReconnectionConfig::new(100, delay, delay).expect("valid");
    let client = Arc::new(WebSocketClient::with_reconnection_config(config, reconnection));
    client.connect().expect("connect");
    client
}

fn wait_for(client: &WebSocketClient, wanted: impl Fn(&StreamItem) -> bool) {
    let receiver = client.stream_receiver();
    loop {
        let item = receiver.receive_timeout(WAIT).expect("stream").expect("item in time");
        if wanted(&item) {
            break;
        }
    }
}

fn authenticated(item: &StreamItem) -> bool {
    matches!(item, StreamItem::Event(ConnectionEvent::Authenticated { .. }))
}

fn subscribe(client: &WebSocketClient, symbol: &str) {
    client
        .subscribe(StockSubscription::new(Channel::Trades, symbol))
        .expect("subscribe");
}

fn once(symbols: &[&str]) -> HashMap<String, usize> {
    symbols.iter().map(|s| (s.to_string(), 1)).collect()
}

#[test]
fn subscribe_during_the_reconnect_handoff_is_sent_once() {
    let server = Server::start();
    let client = connected(&server);
    wait_for(&client, authenticated);
    subscribe(&client, "2330");
    server.wait_subscribed(0, "2330");

    let (reached, resume) = client.shared.replay_hold.arm();
    server.drop_connection(0);
    reached.recv_timeout(WAIT).expect("held");
    subscribe(&client, "2317");
    resume.send(()).expect("resume");

    wait_for(&client, authenticated);
    subscribe(&client, "2454");
    server.wait_subscribed(1, "2454");
    assert_eq!(server.subscribed(1), once(&["2330", "2317", "2454"]), "{:?}", server.frames(1));
    client.force_close().expect("force_close");
}

/// Call `send()` until it is refused, or has filled a write queue that is to
/// hold `replayed` frames as well. Returns how many calls succeeded.
fn send_until_refused(client: &WebSocketClient, replayed: usize) -> usize {
    for sent in 0..WRITE_QUEUE_CAPACITY + replayed {
        match client.send(WebSocketRequest::ping(Some("early".into()))) {
            Ok(()) => {}
            Err(MarketDataError::ConnectionError { .. }) => return sent,
            Err(e) => panic!("{e:?}"),
        }
    }
    WRITE_QUEUE_CAPACITY + replayed
}

/// The stored subscriptions come first on connection `index`, and `send()` and
/// `subscribe()` work as soon as `Authenticated` has been read.
fn assert_handed_over(server: &Server, client: &WebSocketClient, index: usize) {
    wait_for(client, authenticated);
    client.send(WebSocketRequest::ping(Some("late".into()))).expect("send");
    subscribe(client, "2454");
    server.wait_subscribed(index, "2454");
    let frames = server.frames(index);
    assert_eq!(frames.len(), 3, "{frames:?}");
    assert!(frames[0].contains("2330"), "{frames:?}");
    assert!(frames[1].contains("late"), "{frames:?}");
    assert!(frames[2].contains("2454"), "{frames:?}");
}

/// `send()` finds no queue until the stored subscriptions are on it. It could
/// fill the queue first, and the reconnect then waited for room forever: its
/// own thread is the one that empties the queue (#587).
#[test]
fn send_cannot_fill_the_queue_before_a_reconnect_has_replayed() {
    let server = Server::start();
    let client = connected(&server);
    wait_for(&client, authenticated);
    subscribe(&client, "2330");
    server.wait_subscribed(0, "2330");

    // Dropping a client whose thread is stuck would hang the test instead of
    // failing it.
    std::mem::forget(Arc::clone(&client));
    let (reached, resume) = client.shared.before_replay.arm();
    server.drop_connection(0);
    reached.recv_timeout(WAIT).expect("held");
    let sent = send_until_refused(&client, 1);
    resume.send(()).expect("resume");

    assert_handed_over(&server, &client, 1);
    assert_eq!(sent, 0);
    client.force_close().expect("force_close");
}

/// As above, for the subscriptions stored before `connect()`.
#[test]
fn send_cannot_fill_the_queue_before_a_first_connection_has_replayed() {
    let server = Server::start();
    let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
    let client = Arc::new(WebSocketClient::new(config));
    subscribe(&client, "2330");

    let (reached, resume) = client.shared.before_replay.arm();
    let connecting = {
        let client = Arc::clone(&client);
        thread::spawn(move || client.connect())
    };
    reached.recv_timeout(WAIT).expect("held");
    let sent = send_until_refused(&client, 1);
    resume.send(()).expect("resume");

    // Before the join, which would wait for a stuck `connect()` forever.
    assert_handed_over(&server, &client, 0);
    connecting.join().expect("thread").expect("connect");
    assert_eq!(sent, 0);
    client.force_close().expect("force_close");
}

/// The key is not replayed, or is cancelled once its ack arrives.
#[test]
fn unsubscribe_during_the_reconnect_handoff_leaves_nothing_subscribed() {
    let server = Server::start();
    let client = connected(&server);
    subscribe(&client, "2330");
    wait_for(&client, |item| {
        matches!(item, StreamItem::Message(message) if message.event == "subscribed")
    });

    let (reached, resume) = client.shared.replay_hold.arm();
    server.drop_connection(0);
    reached.recv_timeout(WAIT).expect("held");
    client.unsubscribe(["trades:2330"]).expect("unsubscribe");
    resume.send(()).expect("resume");

    wait_for(&client, authenticated);
    subscribe(&client, "2454");
    server.wait_subscribed(1, "2454");
    if server.subscribed(1).contains_key("2330") {
        // Replayed before the unsubscribe: cancelled when its ack arrives.
        let deadline = Instant::now() + WAIT;
        while !server.frames(1).iter().any(|f| f.contains("c1-2330")) {
            assert!(Instant::now() < deadline, "{:?}", server.frames(1));
            thread::sleep(Duration::from_millis(2));
        }
    }
    let frames = server.frames(1);
    assert!(!frames.iter().any(|f| f.contains("c0-2330")), "{frames:?}");
    client.force_close().expect("force_close");
}

/// `reconnect()` waits for the old connection to close; a subscribe made
/// meanwhile is recorded for the new one instead of failing.
#[test]
fn subscribe_while_reconnect_closes_the_old_connection_is_sent_once() {
    let server = Server::start();
    let client = connected(&server);
    let (resume, held) = mpsc::channel();
    *server.read_hold.lock().unwrap() = Some(held);
    subscribe(&client, "2330");
    server.wait_subscribed(0, "2330");

    let reconnecting = {
        let client = Arc::clone(&client);
        thread::spawn(move || client.reconnect())
    };
    // The old writer's sender is gone; the close waits for the server.
    let deadline = Instant::now() + WAIT;
    while client.shared.write_tx_slot.lock().unwrap().is_some() {
        assert!(Instant::now() < deadline, "reconnect() has not started");
        thread::sleep(Duration::from_millis(1));
    }
    let during = client.subscribe(StockSubscription::new(Channel::Trades, "2317"));
    resume.send(()).expect("resume");
    reconnecting.join().expect("thread").expect("reconnect");
    during.expect("subscribe during reconnect()");

    subscribe(&client, "2454");
    server.wait_subscribed(1, "2454");
    assert_eq!(server.subscribed(1), once(&["2330", "2317", "2454"]), "{:?}", server.frames(1));
    client.force_close().expect("force_close");
}

/// A connection lost between picking its sender and sending: another
/// connection re-sends the subscription, so only without one is it an error.
#[test]
fn a_lost_connection_fails_a_subscribe_only_when_none_follows() {
    let server = Server::start();
    let delay = Duration::from_millis(100);
    for (reconnection, restored) in
        [(ReconnectionConfig::new(5, delay, delay).expect("valid"), true), (ReconnectionConfig::disabled(), false)]
    {
        let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::with_reconnection_config(config, reconnection);
        client.connect().expect("connect");
        // The owner thread is gone and the loss not reported yet.
        let (dead, _) = mpsc::sync_channel(1);
        *client.shared.write_tx_slot.lock().unwrap() = Some(dead);

        let sent = client.subscribe(StockSubscription::new(Channel::Trades, "2330"));
        assert_eq!(sent.is_ok(), restored, "{sent:?}");
        client.force_close().expect("force_close");
    }
}

/// The old supervisor has ended and the new connection is not open yet.
#[test]
fn calls_between_reconnect_s_two_connections_are_recorded() {
    let server = Server::start();
    let client = connected(&server);
    subscribe(&client, "2330");

    let (reached, resume) = client.shared.supervisor_stopped.arm();
    let reconnecting = {
        let client = Arc::clone(&client);
        thread::spawn(move || client.reconnect())
    };
    reached.recv_timeout(WAIT).expect("stopped");
    let subscribed = client.subscribe(StockSubscription::new(Channel::Trades, "2317"));
    let unsubscribed = client.unsubscribe(["trades:2330"]);
    resume.send(()).expect("resume");
    reconnecting.join().expect("thread").expect("reconnect");
    subscribed.expect("subscribe during reconnect()");
    unsubscribed.expect("unsubscribe during reconnect()");

    server.wait_subscribed(1, "2317");
    assert_eq!(server.subscribed(1), once(&["2317"]), "{:?}", server.frames(1));
    client.force_close().expect("force_close");
}

/// `reconnect()` does not sit out the delay before the next automatic
/// reconnect, and neither does dropping the client (#426).
#[test]
fn reconnect_and_drop_do_not_wait_for_the_backoff() {
    for drop_it in [false, true] {
        let server = Server::start();
        let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
        let delay = Duration::from_secs(60);
        let reconnection = ReconnectionConfig::new(5, delay, delay).expect("valid");
        let client = WebSocketClient::with_reconnection_config(config, reconnection);
        client.connect().expect("connect");
        server.drop_connection(0);
        wait_for(&client, |item| {
            matches!(item, StreamItem::Event(ConnectionEvent::Reconnecting { .. }))
        });

        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            if drop_it {
                drop(client);
                let _ = done.send(None);
            } else {
                let result = client.reconnect();
                let _ = done.send(Some((result, client.is_connected())));
            }
        });
        if let Some((result, up)) = finished.recv_timeout(WAIT).expect("returned during the backoff") {
            result.expect("reconnect");
            assert!(up);
        }
    }
}

/// `connect()` and a second `reconnect()` are refused as code 2011, not as
/// closed, and leave the first `reconnect()` alone.
#[test]
fn connecting_during_reconnect_is_refused_as_in_progress() {
    let server = Server::start();
    let client = connected(&server);

    let (reached, resume) = client.shared.supervisor_stopped.arm();
    let reconnecting = {
        let client = Arc::clone(&client);
        thread::spawn(move || client.reconnect())
    };
    reached.recv_timeout(WAIT).expect("stopped");
    let connect = client.connect();
    assert!(matches!(connect, Err(MarketDataError::AlreadyConnected)), "{connect:?}");
    let second = client.reconnect();
    resume.send(()).expect("resume");
    let first = reconnecting.join().expect("thread");

    assert!(matches!(second, Err(MarketDataError::AlreadyConnected)), "{second:?}");
    first.expect("reconnect");
    assert!(client.is_connected());
    assert_eq!(server.connections(), 2);
    client.force_close().expect("force_close");
}

#[test]
fn disconnect_during_reconnect_leaves_the_client_closed() {
    let server = Server::start();
    let client = connected(&server);

    let (reached, resume) = client.shared.supervisor_stopped.arm();
    let reconnecting = {
        let client = Arc::clone(&client);
        thread::spawn(move || client.reconnect())
    };
    reached.recv_timeout(WAIT).expect("stopped");
    client.disconnect().expect("disconnect");
    resume.send(()).expect("resume");
    let result = reconnecting.join().expect("thread");

    assert!(matches!(result, Err(MarketDataError::ClientClosed)), "{result:?}");
    assert!(client.is_closed(), "{:?}", client.state());
    assert_eq!(server.connections(), 1);
}

/// A close recorded as `reconnect()` leaves the state `Connected` is not
/// overwritten.
#[test]
fn reconnect_does_not_overwrite_a_close_recorded_meanwhile() {
    let server = Server::start();
    let client = connected(&server);

    let (reached, resume) = client.shared.leaving_connected.arm();
    let reconnecting = {
        let client = Arc::clone(&client);
        thread::spawn(move || client.reconnect())
    };
    reached.recv_timeout(WAIT).expect("leaving");
    let closing = {
        let client = Arc::clone(&client);
        thread::spawn(move || {
            client.shared.stream.client_closed(&client.shared.state, 1000, "bye".into());
        })
    };
    // Time for the close to be recorded, were nothing holding it back.
    thread::sleep(Duration::from_millis(200));
    resume.send(()).expect("resume");
    closing.join().expect("close");
    let _ = reconnecting.join().expect("thread");

    assert!(client.is_closed(), "{:?}", client.state());
    client.force_close().expect("force_close");
}

/// The frame of a sender picked before `disconnect()`, whose connection has
/// ended by the time it is used, is an error, reconnection enabled or not.
#[test]
fn a_send_failing_during_disconnect_is_an_error() {
    let server = Server::start();
    let client = connected(&server);
    client.shared.closing.store(true, Ordering::SeqCst);
    let (dead, _) = mpsc::sync_channel(1);

    let sent = client.send_recorded(Some(dead), "{}".to_string());

    assert!(matches!(sent, Err(MarketDataError::ConnectionError { .. })), "{sent:?}");
    client.force_close().expect("force_close");
}

type Call = fn(&WebSocketClient) -> Result<(), MarketDataError>;

/// Every call that changes the stored subscriptions; `trades:2330` is stored.
const CALLS: [(&str, Call); 4] = [
    ("subscribe", |c| c.subscribe(StockSubscription::new(Channel::Trades, "2317"))),
    ("batch", |c| c.subscribe(StockSubscription::new(Channel::Trades, ["2317", "2454"]))),
    ("futopt", |c| c.subscribe_futopt(FutOptSubscription::new(FutOptChannel::Trades, "TXFA4"))),
    ("unsubscribe", |c| c.unsubscribe(["trades:2330"])),
];

fn assert_refused(name: &str, client: &WebSocketClient, result: Result<(), MarketDataError>) {
    assert!(matches!(result, Err(MarketDataError::ClientClosed)), "{name}: {result:?}");
    assert_eq!(client.subscription_keys(), ["trades:2330"], "{name}");
}

/// A client closed while a call waits for its turn refuses it, instead of
/// taking the client for one not connected yet (#502). The close itself does
/// not wait for `handoff`. The last one is not the caller's, such as the
/// server's: only the state tells.
#[test]
fn a_call_waiting_while_the_client_is_closed_is_refused() {
    for (name, call) in CALLS {
        let closes: [fn(&WebSocketClient); 3] = [
            |c| c.disconnect().expect("disconnect"),
            |c| c.force_close().expect("force_close"),
            |c| c.shared.stream.client_closed(&c.shared.state, 1000, "bye".into()),
        ];
        for close in closes {
            let server = Server::start();
            let client = connected(&server);
            subscribe(&client, "2330");

            let handoff = client.shared.handoff.lock().unwrap();
            let calling = {
                let client = Arc::clone(&client);
                thread::spawn(move || call(&client))
            };
            // Time to get past the first check and wait for `handoff`.
            thread::sleep(Duration::from_millis(200));
            close(&client);
            drop(handoff);

            let result = calling.join().expect("thread");
            assert_refused(name, &client, result);
        }
    }
}

/// A close between reading the sender and the check after it: the check has
/// to come last, or the sender, or its absence, is taken for a usable one.
#[test]
fn a_client_closed_after_the_sender_was_read_refuses_the_call() {
    let server = Server::start();
    for (name, call) in CALLS {
        for connect in [false, true] {
            let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
            let client = Arc::new(WebSocketClient::new(config));
            subscribe(&client, "2330");
            if connect {
                client.connect().expect("connect");
            }

            let (reached, resume) = client.shared.sender_read.arm();
            let calling = {
                let client = Arc::clone(&client);
                thread::spawn(move || call(&client))
            };
            reached.recv_timeout(WAIT).expect("read");
            client.disconnect().expect("disconnect");
            resume.send(()).expect("resume");

            let result = calling.join().expect("thread");
            assert_refused(name, &client, result);
        }
    }
}

/// `disconnect()` has begun and the state does not read `Closed` yet, with
/// the connection up or being replaced.
#[test]
fn a_call_made_while_the_client_is_closing_is_refused() {
    let server = Server::start();
    for (name, call) in CALLS {
        for state in [ConnectionState::Connected, ConnectionState::Reconnecting { attempt: 1 }] {
            let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
            let client = WebSocketClient::new(config);
            subscribe(&client, "2330");
            *client.shared.state.write().unwrap() = state;
            client.shared.closing.store(true, Ordering::SeqCst);

            assert_refused(name, &client, call(&client));
        }
    }
}

/// Subscribing without pause across several reconnects: none fails, and each
/// connection is sent every subscription exactly once.
#[test]
fn concurrent_subscribes_across_reconnects_are_each_sent_once() {
    const ROUNDS: usize = 8;
    let server = Server::start();
    let client = connected(&server);
    // Written by the test to stop every subscriber at once.
    let gate = Arc::new(RwLock::new(()));
    let done: Arc<Mutex<Vec<String>>> = Arc::default();
    let stop = Arc::new(AtomicBool::new(false));
    let workers: Vec<_> = (0..3)
        .map(|worker| {
            let (client, gate, done, stop) =
                (Arc::clone(&client), Arc::clone(&gate), Arc::clone(&done), Arc::clone(&stop));
            thread::spawn(move || {
                for i in 0.. {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let symbol = format!("w{worker}-{i}");
                    let running = gate.read().unwrap_or_else(PoisonError::into_inner);
                    subscribe(&client, &symbol);
                    done.lock().unwrap().push(symbol);
                    drop(running);
                    thread::sleep(Duration::from_millis(2));
                }
            })
        })
        .collect();

    for round in 0..=ROUNDS {
        let deadline = Instant::now() + WAIT;
        while server.connections() <= round || !client.is_connected() {
            assert!(Instant::now() < deadline, "not reconnected");
            thread::sleep(Duration::from_millis(2));
        }
        thread::sleep(Duration::from_millis(30));

        let quiet = gate.write().unwrap_or_else(PoisonError::into_inner);
        let expected = done.lock().unwrap().clone();
        let deadline = Instant::now() + WAIT;
        let counts = loop {
            let counts = server.subscribed(round);
            if expected.iter().all(|symbol| counts.contains_key(symbol)) {
                break counts;
            }
            assert!(Instant::now() < deadline, "connection {round} is missing subscriptions");
            thread::sleep(Duration::from_millis(5));
        };
        let repeated: Vec<_> = counts.iter().filter(|(_, count)| **count != 1).collect();
        assert!(repeated.is_empty(), "connection {round}: {repeated:?}");
        assert_eq!(counts.len(), expected.len(), "connection {round}");
        drop(quiet);
        if round < ROUNDS {
            server.drop_connection(round);
        }
    }

    stop.store(true, Ordering::SeqCst);
    for worker in workers {
        worker.join().expect("no subscribe failed");
    }
    client.force_close().expect("force_close");
}

/// A `disconnect()` made before the supervisor exists does not wait for it;
/// the `connect()` that starts it then has it watched, so that a server that
/// is not reading does not keep it (#426).
#[test]
fn a_supervisor_started_after_disconnect_is_not_left_stuck() {
    let server = Server::start();
    let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
    let client = Arc::new(WebSocketClient::new(config));
    // Two replay frames: the server reads the first and no further.
    let padding = "x".repeat(8 * 1024 * 1024);
    for channel in [Channel::Trades, Channel::Books] {
        let sub = StockSubscription::new(channel, format!("s-{padding}"));
        client.subscribe(sub).expect("subscribe");
    }
    let (resume_read, held) = mpsc::channel();
    *server.read_hold.lock().unwrap() = Some(held);
    let (reached, resume) = client.shared.before_supervisor.arm();
    let connecting = {
        let client = Arc::clone(&client);
        thread::spawn(move || client.connect())
    };
    reached.recv_timeout(WAIT).expect("authenticated");
    client.disconnect().expect("disconnect");
    resume.send(()).expect("resume");
    let result = connecting.join().expect("thread");
    assert!(matches!(result, Err(MarketDataError::ConnectionAborted)), "{result:?}");

    assert!(client.shared.wait_ended(WAIT), "the supervisor is still writing");
    drop(resume_read);
}

/// A client that has not connected yet, and the reader of its queue.
fn read_queue(server: &Server) -> (Arc<WebSocketClient>, Arc<QueueReader>) {
    let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
    let delay = Duration::from_millis(100);
    let reconnection = ReconnectionConfig::new(100, delay, delay).expect("valid");
    let client = Arc::new(WebSocketClient::with_reconnection_config(config, reconnection));
    let rx = client.stream_rx_slot.lock().unwrap().take().expect("not taken");
    let reader = QueueReader::start(rx, Arc::clone(&client.shared.state));
    (client, reader)
}

fn subscribe_books(client: &WebSocketClient, symbol: &str) {
    client.subscribe(StockSubscription::new(Channel::Books, symbol)).expect("subscribe");
}

/// On a first connection and on an automatic reconnect (#570).
#[test]
fn authenticated_and_its_frame_are_queued_together() {
    let server = Server::start();
    let (client, reader) = read_queue(&server);
    client.connect().expect("connect");
    assert_authenticated_with_its_frame(&reader.since_authenticated(1, 0)[0]);

    server.drop_connection(0);
    assert_authenticated_with_its_frame(&reader.since_authenticated(2, 0)[0]);
    client.force_close().expect("force_close");
}

/// The other subscriptions are sent, on a first connection and on an
/// automatic reconnect.
#[test]
fn a_subscription_that_cannot_be_sent_again_is_an_error_after_authenticated() {
    let server = Server::start();
    let (client, reader) = read_queue(&server);
    client.shared.subscriptions.fail_resubscribe("books:2317");
    // First, so that the other one is still to be sent.
    subscribe_books(&client, "2317");
    subscribe(&client, "2330");
    client.connect().expect("connect");

    for index in 0..2 {
        assert_failed_replay(&reader.since_authenticated(index + 1, 1), "books:2317");
        // Sent last: whatever was replayed has arrived before it.
        client.send(WebSocketRequest::ping(Some("last".into()))).expect("send");
        server.wait_frames(index, 2);
        assert_eq!(server.subscribed(index), once(&["2330"]), "{:?}", server.frames(index));
        if index == 0 {
            server.drop_connection(0);
        }
    }
    client.force_close().expect("force_close");
}

/// Closed between `Authenticated` and the `Error` of a first connection.
#[test]
fn a_close_during_the_first_handoff_is_the_last_event() {
    let server = Server::start();
    let (client, reader) = read_queue(&server);
    client.shared.subscriptions.fail_resubscribe("books:2317");
    subscribe_books(&client, "2317");
    let closing = Arc::downgrade(&client);
    let (closed_tx, closed) = mpsc::channel();
    reader.at_authenticated(move || {
        let client = closing.upgrade().expect("alive");
        closed_tx.send(client.force_close()).expect("send");
    });

    let result = client.connect();
    assert!(matches!(result, Err(MarketDataError::ConnectionAborted)), "{result:?}");
    closed.try_recv().expect("authenticated").expect("force_close");
    assert!(client.shared.wait_ended(WAIT), "the supervisor ends");
    let batches = reader.batches();
    assert_closed_last(&batches);
    assert_eq!(authentications(&batches), 1, "{batches:#?}");
}

/// Closed before the new connection is reported, or between `Authenticated`
/// and the `Error`.
#[test]
fn a_close_during_the_reconnect_handoff_is_the_last_event() {
    for reported in [false, true] {
        let server = Server::start();
        let (client, reader) = read_queue(&server);
        subscribe_books(&client, "2317");
        client.connect().expect("connect");
        reader.since_authenticated(1, 0);
        client.shared.subscriptions.fail_resubscribe("books:2317");

        if reported {
            let closing = Arc::downgrade(&client);
            let (closed_tx, closed) = mpsc::channel();
            reader.at_authenticated(move || {
                let client = closing.upgrade().expect("alive");
                closed_tx.send(client.force_close()).expect("send");
            });
            server.drop_connection(0);
            closed.recv_timeout(WAIT).expect("authenticated").expect("force_close");
        } else {
            let (reached, resume) = client.shared.replay_hold.arm();
            server.drop_connection(0);
            reached.recv_timeout(WAIT).expect("held");
            client.force_close().expect("force_close");
            resume.send(()).expect("resume");
        }

        assert!(client.shared.wait_ended(WAIT), "the supervisor ends");
        let batches = reader.batches();
        assert_closed_last(&batches);
        assert_eq!(authentications(&batches), if reported { 2 } else { 1 }, "{batches:#?}");
        assert!(matches!(client.state(), ConnectionState::Closed { .. }), "{:?}", client.state());
    }
}
