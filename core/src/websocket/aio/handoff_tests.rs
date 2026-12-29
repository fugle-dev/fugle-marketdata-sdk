//! `subscribe()` / `unsubscribe()` while an automatic reconnect hands the
//! stored subscriptions over to its new connection (#409), and the events of
//! a handoff, on a first connection too (#570).

use super::*;
use futures_util::StreamExt;
use crate::models::futopt::FutOptChannel;
use crate::websocket::channels::{FutOptSubscription, StockSubscription};
use crate::websocket::queue_reader::{
    assert_authenticated_with_its_frame, assert_closed_last, assert_failed_replay, authentications,
    Batch, QueueReader,
};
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

    /// Wait until connection `index` has sent `count` frames.
    async fn wait_frames(&self, index: usize, count: usize) {
        tokio::time::timeout(WAIT, async {
            while self.frames(index).len() < count {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{:?}", self.frames(index)));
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

    server.drop_connection(0);
    // It may get no further than closing the lost connection, which takes the
    // write slot too (#573).
    wait_for(&client, |item| {
        matches!(item, StreamItem::Event(ConnectionEvent::Disconnected { .. }))
    })
    .await;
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

/// The frame of a sender picked before `disconnect()`, whose writer has ended
/// by the time it is used, is an error, reconnection enabled or not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_send_failing_during_disconnect_is_an_error() {
    let server = Server::start().await;
    let client = connected(&server).await;
    client.shutdown_requested.store(true, Ordering::SeqCst);
    let (dead, _) = tokio_mpsc::channel(1);

    let sent = client.send_recorded(Some(dead), "{}".to_string()).await;

    assert!(matches!(sent, Err(MarketDataError::ConnectionError { .. })), "{sent:?}");
    client.force_close().await.expect("force_close");
}

/// Every call that changes the stored subscriptions; `trades:2330` is stored.
const CALLS: [&str; 4] = ["subscribe", "batch", "futopt", "unsubscribe"];

async fn call(client: &WebSocketClient, name: &str) -> Result<(), MarketDataError> {
    match name {
        "subscribe" => client.subscribe(StockSubscription::new(Channel::Trades, "2317")).await,
        "batch" => client.subscribe(StockSubscription::new(Channel::Trades, ["2317", "2454"])).await,
        "futopt" => client.subscribe_futopt(FutOptSubscription::new(FutOptChannel::Trades, "TXFA4")).await,
        _ => client.unsubscribe(["trades:2330"]).await,
    }
}

/// A client with `trades:2330` stored, in `state`.
async fn client_in(state: ConnectionState) -> Arc<WebSocketClient> {
    let config = ConnectionConfig::new("ws://127.0.0.1:1", AuthRequest::with_api_key("test-key"));
    let client = Arc::new(WebSocketClient::new(config));
    subscribe(&client, "2330").await;
    *write_state(&client.state) = state;
    client
}

fn assert_refused(name: &str, client: &WebSocketClient, result: Result<(), MarketDataError>) {
    assert!(matches!(result, Err(MarketDataError::ClientClosed)), "{name}: {result:?}");
    assert_eq!(client.subscription_keys(), ["trades:2330"], "{name}");
}

/// A client closed while a call waits for its turn refuses it, instead of
/// taking the client for one not connected yet (#502).
#[tokio::test]
async fn a_call_waiting_while_the_client_is_closed_is_refused() {
    for name in CALLS {
        let client = client_in(ConnectionState::Connected).await;
        let slot = client.write_tx.lock().await;
        let calling = {
            let client = Arc::clone(&client);
            tokio::spawn(async move { call(&client, name).await })
        };
        // Runs the call, on this thread, up to its wait for `write_tx`.
        tokio::task::yield_now().await;
        client.stream.client_closed(&client.state, 1000, "bye".into());
        drop(slot);

        let result = calling.await.expect("task");
        assert_refused(name, &client, result);
    }
}

/// A close between reading the sender and the check after it: the check has
/// to come last, or the sender, or its absence, is taken for a usable one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_closed_after_the_sender_was_read_refuses_the_call() {
    let server = Server::start().await;
    for name in CALLS {
        for connect in [false, true] {
            let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
            let client = Arc::new(WebSocketClient::new(config));
            subscribe(&client, "2330").await;
            if connect {
                client.connect().await.expect("connect");
            }

            let (reached, resume) = client.waiters.sender_read.arm();
            let calling = {
                let (client, runtime) = (Arc::clone(&client), tokio::runtime::Handle::current());
                // Its own thread: the hook blocks.
                std::thread::spawn(move || runtime.block_on(call(&client, name)))
            };
            reached.recv_timeout(WAIT).expect("read");
            let closing = {
                let client = Arc::clone(&client);
                tokio::spawn(async move { client.disconnect().await })
            };
            // It then waits for `write_tx`, which the call holds.
            let deadline = std::time::Instant::now() + WAIT;
            while !client.stopping() {
                assert!(std::time::Instant::now() < deadline, "disconnect() has not started");
                tokio::task::yield_now().await;
            }
            resume.send(()).expect("resume");

            let result = calling.join().expect("thread");
            assert_refused(name, &client, result);
            closing.await.expect("task").expect("disconnect");
        }
    }
}

/// `disconnect()` has begun and the state does not read `Closed` yet, with
/// the connection up or being replaced.
#[tokio::test]
async fn a_call_made_while_the_client_is_closing_is_refused() {
    for name in CALLS {
        for state in [ConnectionState::Connected, ConnectionState::Reconnecting { attempt: 1 }] {
            let client = client_in(state).await;
            client.shutdown_requested.store(true, Ordering::SeqCst);

            assert_refused(name, &client, call(&client, name).await);
        }
    }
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

/// A client that has not connected yet, and the reader of its queue.
fn read_queue(server: &Server) -> (Arc<WebSocketClient>, Arc<QueueReader>) {
    let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
    let delay = Duration::from_millis(100);
    let reconnection = ReconnectionConfig::new(100, delay, delay).expect("valid");
    let client = Arc::new(WebSocketClient::with_reconnection_config(config, reconnection));
    let rx = client.stream_rx.lock().unwrap().take().expect("not taken");
    let reader = QueueReader::start(rx, Arc::clone(&client.state));
    (client, reader)
}

/// [`QueueReader::since_authenticated`], which blocks.
fn since_authenticated(reader: &QueueReader, connections: usize, more: usize) -> Vec<Batch> {
    tokio::task::block_in_place(|| reader.since_authenticated(connections, more))
}

async fn subscribe_books(client: &WebSocketClient, symbol: &str) {
    client.subscribe(StockSubscription::new(Channel::Books, symbol)).await.expect("subscribe");
}

/// On a first connection and on an automatic reconnect (#570).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn authenticated_and_its_frame_are_queued_together() {
    let server = Server::start().await;
    let (client, reader) = read_queue(&server);
    client.connect().await.expect("connect");
    assert_authenticated_with_its_frame(&since_authenticated(&reader, 1, 0)[0]);

    server.drop_connection(0);
    assert_authenticated_with_its_frame(&since_authenticated(&reader, 2, 0)[0]);
    client.force_close().await.expect("force_close");
}

/// The other subscriptions are sent, on a first connection and on an
/// automatic reconnect.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_subscription_that_cannot_be_sent_again_is_an_error_after_authenticated() {
    let server = Server::start().await;
    let (client, reader) = read_queue(&server);
    client.subscriptions.fail_resubscribe("books:2317");
    // First, so that the other one is still to be sent.
    subscribe_books(&client, "2317").await;
    subscribe(&client, "2330").await;
    client.connect().await.expect("connect");

    for index in 0..2 {
        assert_failed_replay(&since_authenticated(&reader, index + 1, 1), "books:2317");
        // Sent last: whatever was replayed has arrived before it.
        client.send(WebSocketRequest::ping(Some("last".into()))).await.expect("send");
        server.wait_frames(index, 2).await;
        assert_eq!(server.subscribed(index), once(&["2330"]), "{:?}", server.frames(index));
        if index == 0 {
            server.drop_connection(0);
        }
    }
    client.force_close().await.expect("force_close");
}

/// What `force_close()` does last. The whole of it cannot run inside a
/// handoff: it waits for the write slot, which the handoff holds.
fn report_close(client: &WebSocketClient) -> impl FnOnce() + Send + 'static {
    let (stream, state) = (client.stream.clone(), Arc::clone(&client.state));
    move || stream.client_closed(&state, 1006, "Force closed".to_string())
}

/// Closed between `Authenticated` and the `Error` of a first connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_close_during_the_first_handoff_is_the_last_event() {
    let server = Server::start().await;
    let (client, reader) = read_queue(&server);
    client.subscriptions.fail_resubscribe("books:2317");
    subscribe_books(&client, "2317").await;
    reader.at_authenticated(report_close(&client));

    // The close is only reported, not requested, so what `connect()` returns
    // says nothing.
    let _ = client.connect().await;
    client.force_close().await.expect("force_close");
    tokio::time::timeout(WAIT, client.dispatching.closed()).await.expect("ends");
    let batches = reader.batches();
    assert_closed_last(&batches);
    assert_eq!(authentications(&batches), 1, "{batches:#?}");
}

/// When the close of [`a_close_during_the_reconnect_handoff_is_the_last_event`]
/// comes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Close {
    /// Before the new connection is reported, by `force_close()`.
    Forced,
    /// Likewise, but it has been reported only: `force_close()` cannot stop
    /// the task while it runs.
    Reported,
    /// Between `Authenticated` and the `Error`.
    AfterAuthenticated,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_close_during_the_reconnect_handoff_is_the_last_event() {
    for close in [Close::Forced, Close::Reported, Close::AfterAuthenticated] {
        let server = Server::start().await;
        let (client, reader) = read_queue(&server);
        subscribe_books(&client, "2317").await;
        client.connect().await.expect("connect");
        since_authenticated(&reader, 1, 0);
        client.subscriptions.fail_resubscribe("books:2317");

        let report = report_close(&client);
        if close == Close::AfterAuthenticated {
            let (closed_tx, closed) = oneshot::channel();
            reader.at_authenticated(move || {
                report();
                closed_tx.send(()).expect("send");
            });
            server.drop_connection(0);
            tokio::time::timeout(WAIT, closed).await.expect("in time").expect("authenticated");
        } else {
            let (reached, resume) = client.waiters.replay_hold.arm();
            server.drop_connection(0);
            tokio::time::timeout(WAIT, reached).await.expect("in time").expect("held");
            if close == Close::Forced {
                client.force_close().await.expect("force_close");
                // The task may be gone.
                let _ = resume.send(());
            } else {
                report();
                resume.send(()).expect("resume");
                // It gives up by itself.
                tokio::time::timeout(WAIT, client.dispatching.closed()).await.expect("ends");
            }
        }

        client.force_close().await.expect("force_close");
        tokio::time::timeout(WAIT, client.dispatching.closed()).await.expect("ends");
        let batches = reader.batches();
        assert_closed_last(&batches);
        let expected = if close == Close::AfterAuthenticated { 2 } else { 1 };
        assert_eq!(authentications(&batches), expected, "{close:?}: {batches:#?}");
        assert!(matches!(client.state(), ConnectionState::Closed { .. }), "{:?}", client.state());
    }
}
