//! The async client while its socket writes are stuck: the server has
//! authenticated it and reads nothing further (#458).

#![cfg(feature = "tokio-comp")]

use marketdata_core::aio::WebSocketClient;
use marketdata_core::websocket::channels::StockSubscription;
use marketdata_core::websocket::{ConnectionEvent, ConnectionState, DisconnectIntent, StreamItem};
use marketdata_core::{AuthRequest, Channel, ConnectionConfig, MarketDataError, ReconnectionConfig};
use std::net::TcpListener;
use std::sync::{mpsc, Arc};
use std::task::Poll;
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;
use tungstenite::Message;

#[path = "common/socket.rs"]
mod socket;
use socket::{socket_open, ClientSocket};

/// Longest any step may take before the test fails.
const WAIT: Duration = Duration::from_secs(20);

/// What a close may take on top of its timeout on a busy machine.
const SLACK: Duration = Duration::from_secs(2);

/// More than the socket buffers of both ends hold.
const BIG: usize = 32 * 1024 * 1024;

/// What the outbound queue holds, and more than that.
const QUEUE: usize = 64;
const CALLERS: usize = 80;

#[derive(Debug, Clone, Copy)]
enum Close {
    Disconnect,
    Shutdown(Duration),
    Force,
}

impl Close {
    async fn run(self, client: &WebSocketClient) -> Result<(), MarketDataError> {
        match self {
            Close::Disconnect => client.disconnect().await,
            Close::Shutdown(limit) => client.shutdown_with_timeout(limit).await,
            Close::Force => client.force_close().await,
        }
    }

    fn limit(self) -> Duration {
        match self {
            Close::Disconnect => Duration::from_secs(5),
            Close::Shutdown(limit) => limit,
            Close::Force => Duration::ZERO,
        }
    }
}

/// Authenticates its one connection, then never reads from it again and
/// keeps it open. Sends the client's socket.
///
/// With `hangs_up`, it ends its own half of the connection after that long.
fn deaf_server(hangs_up: Option<Duration>) -> (String, mpsc::Receiver<ClientSocket>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("ws://{}", listener.local_addr().expect("addr"));
    let (seen, socket) = mpsc::channel();
    std::thread::spawn(move || {
        let (tcp, _) = listener.accept().expect("accept");
        let client = ClientSocket::of(&tcp);
        let mut ws = tungstenite::accept(tcp).expect("handshake");
        let _ = ws.read(); // auth
        let _ = seen.send(client);
        let _ = ws.send(Message::Text(r#"{"event":"authenticated"}"#.into()));
        if let Some(after) = hangs_up {
            std::thread::sleep(after);
            ws.get_ref().shutdown(std::net::Shutdown::Write).expect("shutdown");
        }
        std::mem::forget(ws);
    });
    (url, socket)
}

fn trades(symbol: String) -> StockSubscription {
    StockSubscription::new(Channel::Trades, symbol)
}

/// A connected client, and its end of the connection.
async fn connected() -> (Arc<WebSocketClient>, ClientSocket) {
    let (url, socket) = deaf_server(None);
    let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
    let client = Arc::new(WebSocketClient::new(config));
    client.connect().await.expect("connect");
    (client, socket.recv_timeout(WAIT).expect("a connection"))
}

type Call = JoinHandle<Result<(), MarketDataError>>;

/// Get the client's writer stuck in a frame. Returns those of `callers`
/// subscribes made behind it that wait for room in the outbound queue.
async fn stall(client: &Arc<WebSocketClient>, callers: usize) -> Vec<Call> {
    client.subscribe(trades("x".repeat(BIG))).await.expect("queued");
    let mut calls: Vec<Call> = Vec::new();
    for i in 0..callers {
        let client = Arc::clone(client);
        let mut call = Box::pin(async move { client.subscribe(trades(format!("s{i}"))).await });
        // Begun here: a task may get to it only once the client is closed.
        match futures_util::poll!(call.as_mut()) {
            Poll::Ready(result) => result.expect("queued"),
            Poll::Pending => calls.push(tokio::spawn(call)),
        }
        tokio::task::yield_now().await;
    }
    // The big frame leaves the queue and fills the socket buffers.
    tokio::time::sleep(Duration::from_millis(500)).await;
    if callers > 0 {
        // Its room in the queue goes to one of those waiting. It may take the
        // writer longer to get to it, and nobody else gets any after that.
        let deadline = Instant::now() + WAIT;
        while callers - calls.len() < QUEUE {
            assert!(Instant::now() < deadline, "{} calls wait for room", calls.len());
            tokio::time::sleep(Duration::from_millis(5)).await;
            calls.retain(|call| !call.is_finished());
        }
        assert_eq!(callers - calls.len(), QUEUE, "queued");
    }
    calls
}

/// The client is closed, and its stream ends with its one `Disconnected`
/// (#441).
async fn assert_closed(client: &WebSocketClient) {
    let state = client.state();
    assert!(
        matches!(state, ConnectionState::Closed { intent: DisconnectIntent::Client, .. }),
        "{state:?}"
    );
    let late = client.subscribe(trades("2330".into())).await;
    assert!(matches!(late, Err(MarketDataError::ClientClosed)), "{late:?}");

    let mut stream = client.stream();
    let mut items = Vec::new();
    while let Some(item) = tokio::time::timeout(WAIT, stream.recv()).await.expect("the stream goes on") {
        items.push(item);
    }
    let closes = items
        .iter()
        .filter(|item| matches!(item, StreamItem::Event(ConnectionEvent::Disconnected { .. })))
        .count();
    assert_eq!(closes, 1, "{items:?}");
    assert!(
        matches!(
            items.last(),
            Some(StreamItem::Event(ConnectionEvent::Disconnected {
                intent: DisconnectIntent::Client,
                will_reconnect: false,
                ..
            }))
        ),
        "{items:?}"
    );
}

/// Close a stalled client with `how`, and check everything it leaves.
async fn closes(how: Close, callers: usize) {
    let (client, socket) = connected().await;
    let waiting = stall(&client, callers).await;
    let latency = {
        let client = Arc::clone(&client);
        tokio::spawn(async move { client.measure_latency(Some(Duration::from_secs(60))).await })
    };
    tokio::task::yield_now().await;
    assert!(socket_open(socket));

    let at = Instant::now();
    tokio::time::timeout(WAIT, how.run(&client))
        .await
        .unwrap_or_else(|_| panic!("{how:?} has not returned"))
        .expect("close");
    let took = at.elapsed();
    assert!(took < how.limit() + SLACK, "{how:?} took {took:?}");
    if matches!(how, Close::Force) {
        // It does not wait for the tasks it aborts.
        let deadline = Instant::now() + WAIT;
        while socket_open(socket) {
            assert!(Instant::now() < deadline, "the client's socket is still open");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    } else {
        assert!(!socket_open(socket), "{how:?} left the client's socket open");
    }

    for call in waiting {
        let result = tokio::time::timeout(WAIT, call).await.expect("still waiting").expect("call");
        assert!(matches!(result, Err(MarketDataError::ConnectionError { .. })), "{result:?}");
    }
    tokio::time::timeout(WAIT, latency)
        .await
        .expect("still measuring")
        .expect("call")
        .expect_err("no pong came");
    assert_closed(&client).await;
}

/// Make `hows` 100 ms apart, on a client with an idle writer and on a
/// stalled one: all return once the first limit has passed, no sooner, and
/// the graceful ones find the socket closed.
async fn close_together(hows: &[Close]) {
    let step = Duration::from_millis(100);
    let due = (0u32..).zip(hows).map(|(i, how)| step * i + how.limit()).min().expect("a close");
    for stuck in [false, true] {
        let (client, socket) = connected().await;
        let waiting = if stuck { stall(&client, CALLERS).await } else { Vec::new() };
        let at = Instant::now();
        let mut closes = Vec::new();
        for how in hows.iter().copied() {
            let client = Arc::clone(&client);
            closes.push(tokio::spawn(async move {
                let result = how.run(&client).await;
                (how, result, at.elapsed(), socket_open(socket))
            }));
            tokio::time::sleep(step).await;
        }
        for close in closes {
            let (how, result, took, open) =
                tokio::time::timeout(WAIT, close).await.expect("has not returned").expect("close");
            result.expect("close");
            assert!(took + step / 2 >= due, "stuck: {stuck}, {how:?} returned after {took:?}");
            assert!(took < due + SLACK, "stuck: {stuck}, {how:?} returned after {took:?}");
            assert!(!open || matches!(how, Close::Force), "{how:?} left the socket open");
        }
        for call in waiting {
            let result = tokio::time::timeout(WAIT, call).await.expect("still waiting").expect("call");
            assert!(matches!(result, Err(MarketDataError::ConnectionError { .. })), "{result:?}");
        }
        assert_closed(&client).await;
    }
}

const fn shutdown(ms: u64) -> Close {
    Close::Shutdown(Duration::from_millis(ms))
}

#[tokio::test(flavor = "multi_thread")]
async fn disconnect_returns_within_its_timeout() {
    closes(Close::Disconnect, CALLERS).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_returns_within_its_timeout() {
    for limit in [Duration::from_secs(1), Duration::ZERO] {
        closes(Close::Shutdown(limit), 0).await;
        closes(Close::Shutdown(limit), CALLERS).await;
    }
}

/// Everything on one thread, the caller included.
#[tokio::test]
async fn shutdown_returns_on_a_current_thread_runtime() {
    closes(Close::Shutdown(Duration::from_secs(1)), CALLERS).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn force_close_returns_at_once() {
    closes(Close::Force, CALLERS).await;
}

/// A close given up by its caller leaves nothing in the way of the next one.
#[tokio::test(flavor = "multi_thread")]
async fn a_close_after_a_cancelled_one_returns_within_its_timeout() {
    let (client, socket) = connected().await;
    let waiting = stall(&client, CALLERS).await;
    tokio::time::timeout(Duration::from_millis(300), client.disconnect())
        .await
        .expect_err("the server is not reading");
    let at = Instant::now();
    tokio::time::timeout(WAIT, shutdown(500).run(&client)).await.expect("has not returned").expect("close");
    assert!(at.elapsed() < Duration::from_millis(500) + SLACK, "{:?}", at.elapsed());
    assert!(!socket_open(socket), "the client's socket is still open");
    for call in waiting {
        tokio::time::timeout(WAIT, call).await.expect("still waiting").expect("call").expect_err("closed");
    }
    assert_closed(&client).await;
}

// ---- several closes at once: the first limit to pass counts for all ----

#[tokio::test(flavor = "multi_thread")]
async fn a_later_shorter_shutdown_ends_the_first() {
    close_together(&[Close::Disconnect, shutdown(500)]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_later_longer_shutdown_ends_with_the_first() {
    close_together(&[shutdown(1000), shutdown(10_000)]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn force_close_ends_a_disconnect() {
    close_together(&[Close::Disconnect, Close::Force]).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn many_closes_end_with_the_first_limit() {
    close_together(&[shutdown(10_000), Close::Disconnect, shutdown(500), shutdown(8000)]).await;
    close_together(&[shutdown(10_000), Close::Disconnect, Close::Force, shutdown(8000)]).await;
}

// ---- the client's tasks take a while to go ----

/// A client connected on a runtime of its own, whose only thread is then
/// kept busy for half a second: a task aborted there stays that long, and
/// the client's socket with it.
fn on_a_busy_runtime() -> (tokio::runtime::Runtime, Arc<WebSocketClient>, ClientSocket) {
    let busy = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("runtime");
    let (client, socket) = busy.block_on(connected());
    let (started, begun) = mpsc::channel();
    busy.spawn(async move {
        let _ = started.send(());
        std::thread::sleep(Duration::from_millis(500));
    });
    begun.recv_timeout(WAIT).expect("busy");
    (busy, client, socket)
}

#[test]
fn a_shutdown_waits_for_the_tasks_it_aborts() {
    let (_busy, client, socket) = on_a_busy_runtime();
    let caller = tokio::runtime::Runtime::new().expect("runtime");
    caller.block_on(shutdown(50).run(&client)).expect("close");
    assert!(!socket_open(socket), "the client's socket is still open");
}

#[test]
fn a_shutdown_waits_for_the_tasks_a_force_close_aborts() {
    let (_busy, client, socket) = on_a_busy_runtime();
    let caller = tokio::runtime::Runtime::new().expect("runtime");
    caller.block_on(async {
        let graceful = {
            let client = Arc::clone(&client);
            tokio::spawn(async move {
                client.disconnect().await.expect("close");
                socket_open(socket)
            })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        let at = Instant::now();
        client.force_close().await.expect("close");
        assert!(at.elapsed() < Duration::from_millis(300), "force_close() waited: {:?}", at.elapsed());
        let open = tokio::time::timeout(WAIT, graceful).await.expect("has not returned").expect("close");
        assert!(!open, "the client's socket is still open");
    });
}

// ---- calls made while a close waits for the server ----

/// Wait until a close of the connected `client` made in another task has
/// begun: `connect()` is then aborted, and no longer refused.
async fn close_begun(client: &WebSocketClient) {
    let deadline = Instant::now() + WAIT;
    loop {
        match client.connect().await {
            Err(MarketDataError::ConnectionAborted) => return,
            Err(MarketDataError::AlreadyConnected) => {}
            other => panic!("{other:?}"),
        }
        assert!(Instant::now() < deadline, "the close has not begun");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn connecting_during_a_close_is_aborted() {
    for _ in 0..10 {
        let (client, _) = connected().await;
        let closing = {
            let client = Arc::clone(&client);
            tokio::spawn(async move { Close::Shutdown(WAIT).run(&client).await })
        };
        close_begun(&client).await;
        for result in [client.connect().await, client.reconnect().await] {
            assert!(matches!(result, Err(MarketDataError::ConnectionAborted)), "{result:?}");
        }
        // It waits for the server until then, however late the calls above are.
        client.force_close().await.expect("close");
        closing.await.expect("close").expect("close");
        assert_closed(&client).await;
    }
}

/// The connection stays the close's to end: it goes on waiting for the server
/// to answer.
#[tokio::test(flavor = "multi_thread")]
async fn reconnecting_during_a_close_does_not_cut_it_short() {
    let limit = Duration::from_secs(1);
    let (client, _) = connected().await;
    let at = Instant::now();
    let closing = {
        let client = Arc::clone(&client);
        tokio::spawn(async move {
            shutdown(1000).run(&client).await.expect("close");
            at.elapsed()
        })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    let result = client.reconnect().await;
    assert!(matches!(result, Err(MarketDataError::ConnectionAborted)), "{result:?}");
    let took = closing.await.expect("close");
    assert!(took >= limit, "the close took {took:?}");
    assert_closed(&client).await;
}

/// The connection is lost while its writer is stuck, and the client waits to
/// reconnect: nothing is left to close gracefully.
#[tokio::test(flavor = "multi_thread")]
async fn a_disconnect_does_not_wait_for_the_writer_of_a_lost_connection() {
    let (url, socket) = deaf_server(Some(Duration::from_secs(1)));
    let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
    let minute = Duration::from_secs(60);
    let client = Arc::new(WebSocketClient::with_reconnection_config(
        config,
        ReconnectionConfig::new(5, minute, minute).expect("valid"),
    ));
    client.connect().await.expect("connect");
    let socket = socket.recv_timeout(WAIT).expect("a connection");
    stall(&client, 0).await;
    let deadline = Instant::now() + WAIT;
    while !matches!(client.state(), ConnectionState::Reconnecting { .. }) {
        assert!(Instant::now() < deadline, "{:?}", client.state());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let at = Instant::now();
    client.disconnect().await.expect("close");
    assert!(at.elapsed() < SLACK, "{:?}", at.elapsed());
    assert!(!socket_open(socket), "the client's socket is still open");
}
