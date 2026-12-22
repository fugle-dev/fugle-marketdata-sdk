//! `subscribe()` / `unsubscribe()` while an automatic reconnect hands the
//! stored subscriptions over to its new connection (#409).

use super::*;
use crate::websocket::channels::StockSubscription;
use crate::websocket::StreamItem;
use crate::AuthRequest;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex as StdMutex;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

const WAIT: Duration = Duration::from_secs(10);

/// One connection of [`Server`]: the frames read after authentication, and
/// its task, aborted to drop the socket.
struct Connection {
    frames: Vec<String>,
    task: Option<tokio::task::AbortHandle>,
}

/// Authenticates every connection, records what each one sends and acks each
/// single-symbol subscribe with the id `c{connection}-{symbol}`.
struct Server {
    url: String,
    log: Arc<StdMutex<Vec<Connection>>>,
}

impl Server {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        let log: Arc<StdMutex<Vec<Connection>>> = Arc::default();
        let accepted = Arc::clone(&log);
        tokio::spawn(async move {
            loop {
                let (tcp, _) = listener.accept().await.expect("accept");
                let index = {
                    let mut log = accepted.lock().unwrap();
                    log.push(Connection { frames: Vec::new(), task: None });
                    log.len() - 1
                };
                let log = Arc::clone(&accepted);
                let task = tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(tcp).await else { return };
                    ws.next().await; // auth
                    let _ = ws
                        .send(Message::Text(r#"{"event":"authenticated"}"#.into()))
                        .await;
                    while let Some(Ok(msg)) = ws.next().await {
                        let Message::Text(text) = msg else { continue };
                        log.lock().unwrap()[index].frames.push(text.to_string());
                        let frame: serde_json::Value = serde_json::from_str(&text).expect("json");
                        let symbol = frame["data"]["symbol"].as_str();
                        if let (Some("subscribe"), Some(symbol)) = (frame["event"].as_str(), symbol) {
                            let ack = format!(
                                r#"{{"event":"subscribed","data":{{"id":"c{index}-{symbol}","channel":"trades","symbol":"{symbol}"}}}}"#
                            );
                            let _ = ws.send(Message::Text(ack.into())).await;
                        }
                    }
                });
                accepted.lock().unwrap()[index].task = Some(task.abort_handle());
            }
        });
        Self { url, log }
    }

    fn drop_connection(&self, index: usize) {
        self.log.lock().unwrap()[index].task.take().expect("connected").abort();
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

    async fn wait_subscribed(&self, index: usize, symbol: &str) {
        tokio::time::timeout(WAIT, async {
            while !self.subscribed(index).contains_key(symbol) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{symbol} not subscribed on connection {index}"));
    }
}

async fn connected(server: &Server) -> Arc<WebSocketClient> {
    let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
    let delay = Duration::from_millis(100);
    let reconnection = ReconnectionConfig::new(100, delay, delay).expect("valid");
    let client = Arc::new(WebSocketClient::with_reconnection_config(config, reconnection));
    client.connect().await.expect("connect");
    client
}

async fn wait_for(client: &WebSocketClient, wanted: impl Fn(&StreamItem) -> bool + Send + 'static) {
    let receiver = client.stream_receiver();
    tokio::task::spawn_blocking(move || loop {
        let item = receiver.receive_timeout(WAIT).expect("stream").expect("item in time");
        if wanted(&item) {
            break;
        }
    })
    .await
    .expect("reader");
}

fn authenticated(item: &StreamItem) -> bool {
    matches!(item, StreamItem::Event(ConnectionEvent::Authenticated { .. }))
}

async fn subscribe(client: &WebSocketClient, symbol: &str) {
    client
        .subscribe(StockSubscription::new(Channel::Trades, symbol))
        .await
        .expect("subscribe");
}

fn once(symbols: &[&str]) -> HashMap<String, usize> {
    symbols.iter().map(|s| (s.to_string(), 1)).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn subscribe_during_the_reconnect_handoff_is_sent_once() {
    let server = Server::start().await;
    let client = connected(&server).await;
    wait_for(&client, authenticated).await;
    subscribe(&client, "2330").await;
    server.wait_subscribed(0, "2330").await;

    let (reached, resume) = client.waiters.replay_hold.arm();
    server.drop_connection(0);
    reached.await.expect("held");
    subscribe(&client, "2317").await;
    resume.send(()).expect("resume");

    wait_for(&client, authenticated).await;
    subscribe(&client, "2454").await;
    server.wait_subscribed(1, "2454").await;
    assert_eq!(server.subscribed(1), once(&["2330", "2317", "2454"]), "{:?}", server.frames(1));
    client.force_close().await.expect("force_close");
}

/// The id the lost connection issued is not sent on the new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unsubscribe_during_the_reconnect_handoff_sends_no_stale_id() {
    let server = Server::start().await;
    let client = connected(&server).await;
    subscribe(&client, "2330").await;
    wait_for(&client, |item| {
        matches!(item, StreamItem::Message(message) if message.event == "subscribed")
    })
    .await;

    let (reached, resume) = client.waiters.replay_hold.arm();
    server.drop_connection(0);
    reached.await.expect("held");
    client.unsubscribe(["trades:2330"]).await.expect("unsubscribe");
    resume.send(()).expect("resume");

    wait_for(&client, authenticated).await;
    subscribe(&client, "2454").await;
    server.wait_subscribed(1, "2454").await;
    assert_eq!(server.frames(1).len(), 1, "{:?}", server.frames(1));
    client.force_close().await.expect("force_close");
}

/// A connection lost between picking its sender and sending: another
/// connection re-sends the subscription, so only without one is it an error.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_lost_connection_fails_a_subscribe_only_when_none_follows() {
    let server = Server::start().await;
    let delay = Duration::from_millis(100);
    for (reconnection, restored) in
        [(ReconnectionConfig::new(5, delay, delay).expect("valid"), true), (ReconnectionConfig::disabled(), false)]
    {
        let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::with_reconnection_config(config, reconnection);
        client.connect().await.expect("connect");
        // The writer is gone and the loss not reported yet.
        let (dead, _) = tokio_mpsc::channel(1);
        *client.write_tx.lock().await = Some(dead);

        let sent = client.subscribe(StockSubscription::new(Channel::Trades, "2330")).await;
        assert_eq!(sent.is_ok(), restored, "{sent:?}");
        client.force_close().await.expect("force_close");
    }
}

/// Recording a subscription and reading whether to send it are one step: a
/// handoff cannot read the row in between and have the caller send it too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_handoff_cannot_come_between_recording_and_sending() {
    let server = Server::start().await;
    let client = connected(&server).await;
    wait_for(&client, authenticated).await;

    let (reached, resume) = client.waiters.recorded.arm();
    let subscriber = {
        let (client, runtime) = (Arc::clone(&client), tokio::runtime::Handle::current());
        // Its own thread: the hook blocks.
        std::thread::spawn(move || runtime.block_on(subscribe(&client, "2317")))
    };
    reached.recv_timeout(WAIT).expect("recorded");

    let (at_handoff, hand_over) = client.waiters.replay_hold.arm();
    server.drop_connection(0);
    at_handoff.await.expect("held");
    hand_over.send(()).expect("resume");
    // Long enough for a handoff nothing holds back.
    let receiver = client.stream_receiver();
    let handed_over = tokio::task::spawn_blocking(move || {
        let deadline = std::time::Instant::now() + Duration::from_millis(500);
        while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
            match receiver.receive_timeout(left).expect("stream") {
                Some(item) if authenticated(&item) => return true,
                Some(_) => {}
                None => break,
            }
        }
        false
    })
    .await
    .expect("reader");
    resume.send(()).expect("resume");
    subscriber.join().expect("subscribe");

    if !handed_over {
        wait_for(&client, authenticated).await;
    }
    subscribe(&client, "2454").await;
    server.wait_subscribed(1, "2454").await;
    assert_eq!(server.subscribed(1), once(&["2317", "2454"]), "{:?}", server.frames(1));
    client.force_close().await.expect("force_close");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_send_failing_during_disconnect_is_an_error() {
    let server = Server::start().await;
    let client = connected(&server).await;
    // `disconnect()` under way: flagged, the writer gone, nothing reported.
    client.shutdown_requested.store(true, Ordering::SeqCst);
    let (dead, _) = tokio_mpsc::channel(1);
    *client.write_tx.lock().await = Some(dead);

    let sent = client.subscribe(StockSubscription::new(Channel::Trades, "2330")).await;

    assert!(sent.is_err(), "{sent:?}");
    client.force_close().await.expect("force_close");
}

/// Subscribing without pause across several reconnects: none fails, and each
/// connection is sent every subscription exactly once.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn concurrent_subscribes_across_reconnects_are_each_sent_once() {
    const ROUNDS: usize = 8;
    let server = Server::start().await;
    let client = connected(&server).await;
    // Read by a test to stop every subscriber at once.
    let gate = Arc::new(tokio::sync::RwLock::new(Vec::<String>::new()));
    let done: Arc<StdMutex<Vec<String>>> = Arc::default();
    let stop = Arc::new(AtomicBool::new(false));
    let workers: Vec<_> = (0..3)
        .map(|worker| {
            let (client, gate, done, stop) =
                (Arc::clone(&client), Arc::clone(&gate), Arc::clone(&done), Arc::clone(&stop));
            tokio::spawn(async move {
                for i in 0.. {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let symbol = format!("w{worker}-{i}");
                    let running = gate.read().await;
                    subscribe(&client, &symbol).await;
                    done.lock().unwrap().push(symbol);
                    drop(running);
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            })
        })
        .collect();

    for round in 0..=ROUNDS {
        tokio::time::timeout(WAIT, async {
            while server.connections() <= round {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            client.wait_connected().await.expect("connected");
        })
        .await
        .expect("reconnected");
        tokio::time::sleep(Duration::from_millis(30)).await;

        let quiet = gate.write().await;
        let expected = done.lock().unwrap().clone();
        let deadline = tokio::time::Instant::now() + WAIT;
        let counts = loop {
            let counts = server.subscribed(round);
            if expected.iter().all(|symbol| counts.contains_key(symbol)) {
                break counts;
            }
            assert!(tokio::time::Instant::now() < deadline, "connection {round} is missing subscriptions");
            tokio::time::sleep(Duration::from_millis(5)).await;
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
        worker.await.expect("no subscribe failed");
    }
    client.force_close().await.expect("force_close");
}
