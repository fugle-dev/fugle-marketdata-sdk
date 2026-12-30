//! What is stored after an `unsubscribe()` is what the server still sends, and
//! how the unsubscribe the client owes for an ack is queued (#623).

use super::*;
use crate::models::futopt::FutOptChannel;
use crate::websocket::channels::{FutOptSubscription, StockSubscription};
use crate::{AuthRequest, StreamItem};
use futures_util::StreamExt;
use std::collections::BTreeSet;
use std::sync::Mutex as StdMutex;
use std::task::Poll;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_tungstenite::tungstenite::Message;

const WAIT: Duration = Duration::from_secs(10);

/// The id the server issues for `symbol`. It encodes what is streamed (#136),
/// so subscribing again gets the same one, and so do a continuous-contract
/// alias and the contract it resolves to. The ack names the symbol as asked.
fn id_of(symbol: &str) -> String {
    let contract = if symbol == "TXF1!" { "TXFA7" } else { symbol };
    format!("id-{contract}")
}

/// What the server has been asked, and what it streams as a result.
#[derive(Default)]
struct Log {
    /// The frames of each connection.
    frames: Vec<Vec<String>>,
    /// Of the latest connection.
    active: BTreeSet<String>,
}

/// Applies the frames of each connection in order. The ack of each subscribe
/// waits for a permit of `ack`, without holding up later frames, and is
/// followed by one `data` message.
struct Server {
    url: String,
    log: Arc<StdMutex<Log>>,
    ack: Arc<Notify>,
}

impl Server {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        let log: Arc<StdMutex<Log>> = Arc::default();
        let ack = Arc::new(Notify::new());
        let (server_log, server_ack) = (Arc::clone(&log), Arc::clone(&ack));
        tokio::spawn(async move {
            loop {
                let (tcp, _) = listener.accept().await.expect("accept");
                tokio::spawn(Self::serve(tcp, Arc::clone(&server_log), Arc::clone(&server_ack)));
            }
        });
        Self { url, log, ack }
    }

    async fn serve(tcp: tokio::net::TcpStream, server_log: Arc<StdMutex<Log>>, server_ack: Arc<Notify>) {
        let ws = tokio_tungstenite::accept_async(tcp).await.expect("handshake");
        let (mut sink, mut stream) = ws.split();
        stream.next().await; // auth
        let authenticated = Message::Text(r#"{"event":"authenticated"}"#.into());
        sink.send(authenticated).await.expect("authenticated");
        let connection = {
            let mut log = server_log.lock().unwrap();
            log.frames.push(Vec::new());
            log.active.clear();
            log.frames.len() - 1
        };
        let (acks_tx, mut acks) = tokio_mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(frame) = acks.recv().await {
                server_ack.notified().await;
                let _ = sink.send(Message::Text(frame.into())).await;
                let data = r#"{"event":"data","data":{"symbol":"2317"},"channel":"trades"}"#;
                let _ = sink.send(Message::Text(data.into())).await;
            }
        });
        while let Some(Ok(message)) = stream.next().await {
            let Message::Text(text) = message else { continue };
            let frame: serde_json::Value = serde_json::from_str(&text).expect("json");
            let data = &frame["data"];
            let named = |one: &str, many: &str| -> Vec<String> {
                let many = data[many].as_array().into_iter().flatten();
                many.chain([&data[one]]).filter_map(|v| v.as_str()).map(String::from).collect()
            };
            let mut log = server_log.lock().unwrap();
            log.frames[connection].push(text.to_string());
            match frame["event"].as_str() {
                Some("subscribe") => {
                    let symbols = named("symbol", "symbols");
                    log.active.extend(symbols.iter().map(|s| id_of(s)));
                    let rows: Vec<_> = symbols
                        .iter()
                        .map(|s| serde_json::json!({"id": id_of(s), "channel": data["channel"], "symbol": s}))
                        .collect();
                    let ack = serde_json::json!({"event": "subscribed", "data": rows});
                    let _ = acks_tx.send(ack.to_string());
                }
                Some("unsubscribe") => {
                    for id in named("id", "ids") {
                        log.active.remove(&id);
                    }
                }
                _ => {}
            }
        }
    }

    async fn connect(&self) -> WebSocketClient {
        self.connect_with_health(HealthCheckConfig::default()).await
    }

    async fn connect_with_health(&self, health: HealthCheckConfig) -> WebSocketClient {
        let config = ConnectionConfig::new(self.url.clone(), AuthRequest::with_api_key("test-key"));
        let client =
            WebSocketClient::with_full_config(config, ReconnectionConfig::disabled(), health);
        client.connect().await.expect("connect");
        client
    }

    async fn read_subscribe_of(&self, symbol: &str) {
        wait_until("the server reads the subscribe", || {
            self.log.lock().unwrap().active.contains(&id_of(symbol))
        })
        .await;
    }

    /// Every stored subscription is streamed, and nothing else is. Call it
    /// once the server has read `last`, the last symbol subscribed.
    async fn assert_in_step(&self, client: &WebSocketClient, last: &str) {
        self.read_subscribe_of(last).await;
        let stored: BTreeSet<String> =
            client.subscriptions().iter().filter_map(|row| row.symbol.as_deref()).map(id_of).collect();
        let log = self.log.lock().unwrap();
        assert_eq!(
            stored, log.active,
            "stored (left) differs from what the server streams (right); frames: {:#?}",
            log.frames
        );
    }

    /// The `event` of each frame of a connection.
    fn events(&self, connection: usize) -> Vec<String> {
        self.log.lock().unwrap().frames[connection]
            .iter()
            .map(|frame| {
                let frame: serde_json::Value = serde_json::from_str(frame).expect("json");
                frame["event"].as_str().unwrap_or_default().to_string()
            })
            .collect()
    }
}

async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(WAIT, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out: {what}"));
}

/// The events of the messages queued up to and including `data`, the one that
/// follows an ack. `authenticated` is left out.
fn messages_through_data(client: &WebSocketClient) -> Vec<String> {
    let stream = client.stream_receiver();
    let mut events = Vec::new();
    while events.last().is_none_or(|event| event != "data") {
        match stream.receive_timeout(WAIT).expect("receive").expect("an item") {
            StreamItem::Message(message) if message.event != "authenticated" => {
                events.push(message.event);
            }
            _ => {}
        }
    }
    events
}

/// The next `subscribed` message queued.
fn read_subscribed(client: &WebSocketClient) {
    let stream = client.stream_receiver();
    loop {
        match stream.receive_timeout(WAIT).expect("receive").expect("the `subscribed`") {
            StreamItem::Message(message) if message.event == "subscribed" => return,
            _ => {}
        }
    }
}

/// An alias and its contract share one server id, so unsubscribing one of them
/// by key must not leave the other stored but no longer streamed.
#[tokio::test]
async fn unsubscribing_an_alias_keeps_its_contract_in_step() {
    let server = Server::start().await;
    let client = server.connect().await;
    server.ack.notify_one();
    client
        .subscribe_futopt(FutOptSubscription::new(FutOptChannel::Trades, ["TXF1!", "TXFA7", "MXFA7"]))
        .await
        .expect("subscribe");
    // Rows of an ack are recorded in order: the others are by now.
    wait_until("the ack", || client.subscriptions.take_server_id("trades:MXFA7").is_some()).await;
    server.assert_in_step(&client, "MXFA7").await;

    client.unsubscribe(["trades:TXF1!"]).await.expect("unsubscribe");

    client
        .subscribe_futopt(FutOptSubscription::new(FutOptChannel::Trades, "TMFA7"))
        .await
        .expect("subscribe");
    server.assert_in_step(&client, "TMFA7").await;
    client.force_close().await.expect("force_close");
}

/// Subscribe, unsubscribe before the ack, and subscribe again while the
/// unsubscribe the ack calls for is decided and not yet queued: it must not
/// follow the new subscribe (#623).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn subscribing_again_as_the_ack_arrives_is_not_cancelled() {
    let server = Server::start().await;
    let client = server.connect().await;
    client
        .subscribe(StockSubscription::new(Channel::Trades, "2330"))
        .await
        .expect("subscribe");
    client.unsubscribe(["trades:2330"]).await.expect("unsubscribe");

    let (due, resume) = client.subscriptions.cancel_due.arm();
    server.ack.notify_one();
    due.recv_timeout(WAIT).expect("a cancel is due");
    let mut again = Box::pin(client.subscribe(StockSubscription::new(Channel::Trades, "2330")));
    // Pending: the dispatch loop holds the write slot.
    let polled = futures_util::poll!(&mut again);
    resume.send(()).expect("resume");
    match polled {
        Poll::Ready(sent) => sent,
        Poll::Pending => again.await,
    }
    .expect("subscribe again");
    assert!(client.is_subscribed(&Channel::Trades, "2330"));

    client
        .subscribe(StockSubscription::new(Channel::Trades, "2454"))
        .await
        .expect("subscribe");
    server.assert_in_step(&client, "2454").await;
    assert_eq!(server.events(0), ["subscribe", "unsubscribe", "subscribe", "subscribe"]);
    client.force_close().await.expect("force_close");
}

/// Connected, with `2317` subscribed and `2330` unsubscribed before the ack,
/// which the server has yet to send.
async fn cancel_awaiting_ack(server: &Server, health: HealthCheckConfig) -> WebSocketClient {
    let client = server.connect_with_health(health).await;
    client
        .subscribe(StockSubscription::new(Channel::Trades, ["2330", "2317"]))
        .await
        .expect("subscribe");
    client.unsubscribe(["trades:2330"]).await.expect("unsubscribe");
    server.read_subscribe_of("2317").await;
    client
}

/// Have the server send the ack with the write queue full and nothing taking
/// from it: the writer is replaced by a channel only the test reads, holding
/// `filler`. Returns once the dispatch loop waits for room.
async fn ack_with_full_queue(
    server: &Server,
    client: &WebSocketClient,
) -> tokio_mpsc::Receiver<String> {
    let (stuck_tx, stuck_rx) = tokio_mpsc::channel(1);
    stuck_tx.try_send("filler".to_string()).expect("fill");
    *client.write_tx.lock().await = Some(stuck_tx);
    server.ack.notify_one();
    // The slot's sender is the only one until the ack is waiting.
    wait_until("the ack is held", || stuck_rx.sender_strong_count() > 1).await;
    stuck_rx
}

async fn frame_of(queue: &mut tokio_mpsc::Receiver<String>) -> String {
    tokio::time::timeout(WAIT, queue.recv()).await.expect("a frame in time").expect("a frame")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_close_is_not_held_up_by_a_cancel_waiting_for_room() {
    let server = Server::start().await;
    let client = cancel_awaiting_ack(&server, HealthCheckConfig::default()).await;
    let _queue = ack_with_full_queue(&server, &client).await;

    tokio::time::timeout(WAIT, client.shutdown_with_timeout(Duration::from_secs(60)))
        .await
        .expect("the close does not wait for room")
        .expect("disconnect");

    read_subscribed(&client);
    assert!(client.subscriptions.take_server_id("trades:2317").is_some(), "ack not recorded");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_waiting_for_room_does_not_hold_the_heartbeat_timeout_back() {
    let server = Server::start().await;
    let health = HealthCheckConfig {
        heartbeat_timeout: Duration::from_secs(4),
        ..HealthCheckConfig::default()
    };
    let client = cancel_awaiting_ack(&server, health).await;
    let _queue = ack_with_full_queue(&server, &client).await;

    let stream = client.stream_receiver();
    let mut delivered = false;
    loop {
        match stream.receive_timeout(WAIT).expect("receive").expect("a heartbeat timeout") {
            StreamItem::Message(message) => delivered |= message.event == "subscribed",
            StreamItem::Event(ConnectionEvent::HeartbeatTimeout { .. }) => break,
            StreamItem::Event(_) => {}
        }
    }
    assert!(delivered, "the `subscribed` was not delivered ahead of the report");
    client.force_close().await.expect("force_close");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancel_waiting_for_room_goes_out_ahead_of_a_later_subscribe() {
    let server = Server::start().await;
    let client = cancel_awaiting_ack(&server, HealthCheckConfig::default()).await;
    let mut queue = ack_with_full_queue(&server, &client).await;

    // Behind the cancel in line for room.
    let mut later = Box::pin(client.subscribe(StockSubscription::new(Channel::Trades, "2454")));
    assert!(futures_util::poll!(&mut later).is_pending(), "the queue is full");
    while let Some(item) = client.stream_receiver().try_receive() {
        assert!(
            !matches!(&item, StreamItem::Message(m) if m.event != "authenticated"),
            "delivered ahead of its turn: {item:?}"
        );
    }

    assert_eq!(frame_of(&mut queue).await, "filler");
    let (sent, frames) = tokio::join!(later, async {
        [frame_of(&mut queue).await, frame_of(&mut queue).await]
    });
    sent.expect("subscribe");
    assert_eq!(frames[0], frame_unsubscribe(vec![id_of("2330")]).expect("frame"));
    assert!(frames[1].contains("2454"), "{frames:?}");
    assert_eq!(messages_through_data(&client), ["subscribed", "data"]);
    client.force_close().await.expect("force_close");
}

/// The ids of an ack of a connection that `reconnect()` replaces are not
/// recorded, and nothing is unsubscribed for it on the new one.
async fn assert_replaced_ack_is_dropped(server: &Server, client: Arc<WebSocketClient>, resume: impl FnOnce()) {
    let stop = Arc::clone(&client.dispatch_handle.lock().await.as_ref().expect("task").stop);
    let (ended, go_on) = client.waiters.previous_ended.arm();
    let reconnecting = Arc::clone(&client);
    let reconnect = tokio::spawn(async move { reconnecting.reconnect().await });
    wait_until("reconnect() has begun", || stop.replaced()).await;
    resume();

    tokio::time::timeout(WAIT, ended).await.expect("in time").expect("previous ended");
    assert_eq!(client.subscriptions.take_server_id("trades:2317"), None);
    read_subscribed(&client);
    go_on.send(()).expect("go on");
    reconnect.await.expect("join").expect("reconnect");

    client
        .subscribe(StockSubscription::new(Channel::Trades, "2454"))
        .await
        .expect("subscribe");
    server.read_subscribe_of("2454").await;
    assert_eq!(server.events(1), ["subscribe", "subscribe"]);
    client.force_close().await.expect("force_close");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ack_read_as_reconnect_replaces_the_connection_is_not_recorded() {
    let server = Server::start().await;
    let client = Arc::new(cancel_awaiting_ack(&server, HealthCheckConfig::default()).await);
    let (read, resume) = client.subscriptions.ack_read.arm();
    server.ack.notify_one();
    read.recv_timeout(WAIT).expect("the ack is read");

    assert_replaced_ack_is_dropped(&server, client, move || resume.send(()).expect("resume")).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ack_waiting_for_room_as_reconnect_replaces_the_connection_is_not_recorded() {
    let server = Server::start().await;
    let client = Arc::new(cancel_awaiting_ack(&server, HealthCheckConfig::default()).await);
    let _queue = ack_with_full_queue(&server, &client).await;

    assert_replaced_ack_is_dropped(&server, client, || {}).await;
}
