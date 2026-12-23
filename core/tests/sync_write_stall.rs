//! The sync client while its socket writes are stuck: the server has
//! authenticated it and reads nothing further (#426).

use std::collections::HashSet;
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use marketdata_core::websocket::channels::StockSubscription;
use marketdata_core::{AuthRequest, Channel, ConnectionConfig, MarketDataError, WebSocketClient};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::Message;

/// Longest any step may take before the test fails.
const WAIT: Duration = Duration::from_secs(20);

/// Makes each subscribe frame big enough to fill the socket buffers.
const PADDING: usize = 16 * 1024;

/// A listener whose connections have a small receive buffer.
fn listener() -> TcpListener {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_io().build().expect("runtime");
    let _guard = runtime.enter();
    let socket = tokio::net::TcpSocket::new_v4().expect("socket");
    socket.set_recv_buffer_size(4 * 1024).expect("SO_RCVBUF");
    socket.bind("127.0.0.1:0".parse::<SocketAddr>().expect("addr")).expect("bind");
    let listener = socket.listen(16).expect("listen").into_std().expect("std");
    listener.set_nonblocking(false).expect("blocking");
    listener
}

struct Server {
    url: String,
    /// The symbols asked for on connections after the first.
    later: Arc<Mutex<HashSet<String>>>,
    /// The symbols asked for on the first connection, once it is read.
    first: Arc<Mutex<Vec<String>>>,
    /// Lets the first connection be read.
    read_first: mpsc::Sender<()>,
    /// Fires when the first connection, being read, ends with a Close.
    first_closed: mpsc::Receiver<()>,
}

fn symbols_of(text: &str) -> Vec<String> {
    let frame: serde_json::Value = serde_json::from_str(text).expect("json");
    let data = &frame["data"];
    let batch = data["symbols"].as_array().into_iter().flatten();
    batch
        .chain(std::iter::once(&data["symbol"]))
        .filter_map(|s| s.as_str())
        .map(|s| s.trim_end_matches('x').to_string())
        .collect()
}

/// Authenticates every connection. The first is not read until
/// `read_first` says so; the others are read as they come.
fn server() -> Server {
    let listener = listener();
    let url = format!("ws://{}", listener.local_addr().expect("addr"));
    let later: Arc<Mutex<HashSet<String>>> = Arc::default();
    let first: Arc<Mutex<Vec<String>>> = Arc::default();
    let (read_first, held) = mpsc::channel::<()>();
    let (closed_tx, first_closed) = mpsc::channel::<()>();
    let (later_seen, first_seen) = (Arc::clone(&later), Arc::clone(&first));
    thread::spawn(move || {
        let mut held = Some(held);
        for tcp in listener.incoming() {
            let tcp = tcp.expect("accept");
            let held = held.take();
            let (later, first, closed) =
                (Arc::clone(&later_seen), Arc::clone(&first_seen), closed_tx.clone());
            thread::spawn(move || {
                let limits = WebSocketConfig::default()
                    .max_message_size(None)
                    .max_frame_size(None);
                let Ok(mut ws) = tungstenite::accept_with_config(tcp, Some(limits)) else { return };
                let _ = ws.read(); // auth
                let _ = ws.send(Message::Text(r#"{"event":"authenticated"}"#.into()));
                let is_first = held.is_some();
                if let Some(held) = held {
                    if held.recv().is_err() {
                        return;
                    }
                }
                loop {
                    match ws.read() {
                        Ok(Message::Text(text)) => {
                            let symbols = symbols_of(&text);
                            if is_first {
                                first.lock().unwrap().extend(symbols);
                            } else {
                                later.lock().unwrap().extend(symbols);
                            }
                        }
                        Ok(Message::Close(_)) => {
                            if is_first {
                                let _ = closed.send(());
                            }
                        }
                        Ok(_) => {}
                        Err(_) => return,
                    }
                }
            });
        }
    });
    Server { url, later, first, read_first, first_closed }
}

/// Callers waiting on the full queue at once. A stalled socket still takes a
/// frame now and then as the kernel grows its buffers, which lets one
/// caller through; the others stay.
const CALLERS: usize = 4;

/// Subscribes without pause on [`CALLERS`] threads.
struct Flood {
    sent: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    /// Each caller's first error, or `Ok` once stopped.
    ended: mpsc::Receiver<Result<(), MarketDataError>>,
}

fn flood(client: &Arc<WebSocketClient>) -> Flood {
    let (sent, stop) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicBool::new(false)));
    let (ended_tx, ended) = mpsc::channel();
    for caller in 0..CALLERS {
        let (client, count, stopped, ended) =
            (Arc::clone(client), Arc::clone(&sent), Arc::clone(&stop), ended_tx.clone());
        thread::spawn(move || {
            let padding = "x".repeat(PADDING);
            let mut result = Ok(());
            // Bounded, so that the replay frame stays within the server's
            // memory.
            for i in 0..500 {
                if result.is_err() || stopped.load(Ordering::SeqCst) {
                    break;
                }
                let symbol = format!("s{caller}-{i}-{padding}");
                result = client.subscribe(StockSubscription::new(Channel::Trades, symbol));
                if result.is_ok() {
                    count.fetch_add(1, Ordering::SeqCst);
                }
            }
            let _ = ended.send(result);
        });
    }
    Flood { sent, stop, ended }
}

impl Flood {
    /// Every caller's result, each within `limit` of the one before.
    fn results(&self, limit: Duration) -> Vec<Result<(), MarketDataError>> {
        (0..CALLERS)
            .map(|_| self.ended.recv_timeout(limit).expect("subscribe returned"))
            .collect()
    }

    /// Wait until the callers are stuck on the full queue.
    fn wait_blocked(&self) {
        let deadline = Instant::now() + WAIT;
        let (mut last, mut since) = (0, Instant::now());
        while last == 0 || since.elapsed() < Duration::from_secs(1) {
            assert!(Instant::now() < deadline, "the queue never filled");
            let now = self.sent.load(Ordering::SeqCst);
            if now != last {
                (last, since) = (now, Instant::now());
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(last < CALLERS * 500, "the writes never stalled");
    }
}

fn stalled() -> (Server, Arc<WebSocketClient>, Flood) {
    let server = server();
    let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
    let client = Arc::new(WebSocketClient::new(config));
    client.connect().expect("connect");
    let flood = flood(&client);
    flood.wait_blocked();
    (server, client, flood)
}

/// Run `call` on its own thread and return its result, failing if it takes
/// longer than `limit`.
fn within<T: Send + 'static>(limit: Duration, what: &str, call: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(call());
    });
    rx.recv_timeout(limit).unwrap_or_else(|_| panic!("{what} did not return within {limit:?}"))
}

#[test]
fn reconnect_abandons_a_connection_that_is_not_being_read() {
    let (server, client, flood) = stalled();

    let reconnecting = Arc::clone(&client);
    within(Duration::from_secs(10), "reconnect()", move || reconnecting.reconnect())
        .expect("reconnect");
    assert!(client.is_connected());

    // The blocked call, and the ones after it, succeed: the new connection
    // is sent the stored subscriptions.
    thread::sleep(Duration::from_millis(200));
    flood.stop.store(true, Ordering::SeqCst);
    for result in flood.results(WAIT) {
        result.expect("subscribe");
    }
    let sent = flood.sent.load(Ordering::SeqCst);
    let deadline = Instant::now() + WAIT;
    while server.later.lock().unwrap().len() < sent {
        assert!(Instant::now() < deadline, "subscriptions missing on the new connection");
        thread::sleep(Duration::from_millis(10));
    }
    client.force_close().expect("force_close");
}

#[test]
fn disconnect_releases_a_blocked_subscribe() {
    let (_server, client, flood) = stalled();

    within(Duration::from_secs(10), "disconnect()", move || client.disconnect())
        .expect("disconnect");

    // At most 5s after the last frame written.
    let ended = flood.results(Duration::from_secs(7));
    assert!(ended.iter().all(Result::is_err), "{ended:?}");
}

#[test]
fn a_disconnect_that_does_not_wait_still_releases_a_blocked_subscribe() {
    let (_server, client, flood) = stalled();

    within(Duration::from_secs(1), "shutdown_with_timeout(0)", move || {
        client.shutdown_with_timeout(Duration::ZERO)
    })
    .expect("disconnect");

    let ended = flood.results(Duration::from_secs(12));
    assert!(ended.iter().all(Result::is_err), "{ended:?}");
}

#[test]
fn force_close_releases_a_blocked_subscribe() {
    let (_server, client, flood) = stalled();

    client.force_close().expect("force_close");

    let ended = flood.results(Duration::from_secs(2));
    assert!(ended.iter().all(Result::is_err), "{ended:?}");
}

#[test]
fn dropping_a_stalled_client_returns() {
    let (_server, client, flood) = stalled();
    client.force_close().expect("force_close");
    flood.results(Duration::from_secs(2));

    // A second client, dropped while its writes are stuck.
    let server = server();
    let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
    let client = WebSocketClient::new(config);
    client.connect().expect("connect");
    let padding = "x".repeat(8 * 1024 * 1024);
    for i in 0..4 {
        let symbol = format!("d{i}-{padding}");
        client.subscribe(StockSubscription::new(Channel::Trades, symbol)).expect("subscribe");
    }
    within(Duration::from_secs(10), "drop", move || drop(client));
}

/// A server that pauses and then reads is sent everything that was queued,
/// whole, even by a `disconnect()` that did not wait for it.
#[test]
fn a_slow_server_loses_nothing_queued() {
    let (server, client, flood) = stalled();
    flood.stop.store(true, Ordering::SeqCst);

    client.shutdown_with_timeout(Duration::from_millis(100)).expect("disconnect");
    thread::sleep(Duration::from_secs(2));
    server.read_first.send(()).expect("read");

    server.first_closed.recv_timeout(WAIT).expect("a Close after the queued frames");
    // The blocked calls were let in as the queue drained, or refused.
    let ended = flood.results(WAIT);
    let sent = flood.sent.load(Ordering::SeqCst);
    let received = server.first.lock().unwrap().len();
    assert!(received >= sent, "{received} of {sent} arrived ({ended:?})");
}
