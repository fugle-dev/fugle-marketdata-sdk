//! When a client's stream ends, and what is left of the client then (#441).
//!
//! The stream ends once the client's close is final and what was queued has
//! been read. Whether a connection is closed is read from the client's own
//! socket, not from what the server has noticed.

#![cfg(feature = "tokio-comp")]

use marketdata_core::aio;
use marketdata_core::websocket::{ConnectionState, ConnectionStream, StreamItem, StreamReceiver};
use marketdata_core::{
    AuthRequest, ConnectionConfig, MarketDataError, ReconnectionConfig, WebSocketClient,
};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::protocol::{frame::coding::CloseCode, CloseFrame};
use tungstenite::Message;

#[path = "common/socket.rs"]
mod socket;
use socket::{socket_open, ClientSocket};

const WAIT: Duration = Duration::from_secs(5);

/// What the server does with a connection once it has read the auth frame.
#[derive(Clone, Copy, PartialEq)]
enum Conn {
    /// Authenticate it and answer its Close.
    Up,
    /// Authenticate it, then never read again: no answer to a Close.
    Deaf,
    /// Never answer the auth frame.
    Unanswered,
    /// Authenticate it when [`Server::answer`] says so.
    AnswerLater,
    /// Refuse its credentials.
    Reject,
    /// Drop the socket instead of answering the auth frame.
    HangUp,
    /// Authenticate it, then drop the socket.
    Lose,
    /// Authenticate it, then close it with code 1000, which is final.
    Finish,
}

struct Server {
    url: String,
    /// The client's socket of each connection, once its auth frame is read.
    seen: Mutex<mpsc::Receiver<ClientSocket>>,
    accepted: Arc<AtomicUsize>,
    answer: mpsc::Sender<()>,
}

impl Server {
    /// Treats its connections as `plan` says, and the ones after as `Up`.
    fn start(plan: &[Conn]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        let (seen_tx, seen) = mpsc::channel();
        let (answer, answers) = mpsc::channel::<()>();
        let answers = Arc::new(Mutex::new(answers));
        let accepted = Arc::new(AtomicUsize::new(0));
        let (count, plan) = (Arc::clone(&accepted), plan.to_vec());
        thread::spawn(move || {
            for (index, tcp) in listener.incoming().enumerate() {
                count.fetch_add(1, Ordering::SeqCst);
                let conn = plan.get(index).copied().unwrap_or(Conn::Up);
                let (seen, answers) = (seen_tx.clone(), Arc::clone(&answers));
                thread::spawn(move || {
                    let tcp = tcp.expect("accept");
                    let client = ClientSocket::of(&tcp);
                    let Ok(mut ws) = tungstenite::accept(tcp) else { return };
                    let _ = ws.read(); // auth
                    let _ = seen.send(client);
                    match conn {
                        Conn::HangUp => return,
                        Conn::Unanswered => {}
                        Conn::Reject => {
                            let _ = ws.send(Message::Text(
                                r#"{"event":"error","code":1000,"data":{"message":"no"}}"#.into(),
                            ));
                        }
                        _ => {
                            if conn == Conn::AnswerLater {
                                let _ = answers.lock().unwrap().recv();
                            }
                            let _ = ws.send(Message::Text(r#"{"event":"authenticated"}"#.into()));
                        }
                    }
                    match conn {
                        Conn::Lose => return,
                        // Kept open for the rest of the test.
                        Conn::Deaf => return std::mem::forget(ws),
                        Conn::Finish => {
                            let _ = ws.close(Some(CloseFrame {
                                code: CloseCode::Normal,
                                reason: "done".into(),
                            }));
                        }
                        _ => {}
                    }
                    while ws.read().is_ok() {}
                });
            }
        });
        Self { url, seen: Mutex::new(seen), accepted, answer }
    }

    fn next_client(&self) -> ClientSocket {
        self.seen.lock().unwrap().recv_timeout(WAIT).expect("a connection")
    }

    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }

    fn config(&self) -> ConnectionConfig {
        ConnectionConfig::builder(self.url.clone(), AuthRequest::with_api_key("test-key"))
            .auth_timeout(Duration::from_secs(60))
            .build()
    }

    fn aio(&self, reconnection: ReconnectionConfig) -> aio::WebSocketClient {
        aio::WebSocketClient::with_reconnection_config(self.config(), reconnection)
    }

    fn sync(&self, reconnection: ReconnectionConfig) -> WebSocketClient {
        WebSocketClient::with_reconnection_config(self.config(), reconnection)
    }
}

fn retry(attempts: u32, delay: Duration) -> ReconnectionConfig {
    ReconnectionConfig::new(attempts, delay, delay).expect("valid")
}

fn quick() -> ReconnectionConfig {
    retry(5, Duration::from_millis(100))
}

fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

fn name(item: &StreamItem) -> String {
    match item {
        StreamItem::Message(m) => format!("m:{}", m.event),
        StreamItem::Event(e) => {
            format!("{e:?}").split([' ', '(']).next().unwrap_or_default().to_string()
        }
        _ => "unknown".to_string(),
    }
}

/// Read to the end of the stream, which has to come.
async fn read_to_end(stream: &mut ConnectionStream) -> Vec<String> {
    let mut items = Vec::new();
    loop {
        match tokio::time::timeout(WAIT, stream.recv()).await {
            Ok(Some(item)) => items.push(name(&item)),
            Ok(None) => return items,
            Err(_) => panic!("the stream did not end after {items:?}"),
        }
    }
}

fn receive_to_end(stream: &StreamReceiver) -> Vec<String> {
    let mut items = Vec::new();
    loop {
        match stream.receive_timeout(WAIT) {
            Ok(Some(item)) => items.push(name(&item)),
            Ok(None) => panic!("the stream did not end after {items:?}"),
            Err(_) => return items,
        }
    }
}

/// Read up to and including the first item called `last`.
async fn read_until(stream: &mut ConnectionStream, last: &str) {
    loop {
        let item = tokio::time::timeout(WAIT, stream.recv())
            .await
            .unwrap_or_else(|_| panic!("no {last}"))
            .unwrap_or_else(|| panic!("ended before {last}"));
        if name(&item) == last {
            return;
        }
    }
}

fn receive_until(stream: &StreamReceiver, last: &str) {
    loop {
        let item = stream.receive_timeout(WAIT).expect("open").unwrap_or_else(|| panic!("no {last}"));
        if name(&item) == last {
            return;
        }
    }
}

fn last(items: &[String]) -> &str {
    items.last().map_or("", String::as_str)
}

#[derive(Debug, Clone, Copy)]
enum Close {
    Disconnect,
    ShutdownNow,
    Force,
}

const CLOSES: [Close; 3] = [Close::Disconnect, Close::ShutdownNow, Close::Force];

async fn close(client: &aio::WebSocketClient, how: Close) {
    match how {
        Close::Disconnect => client.disconnect().await,
        Close::ShutdownNow => client.shutdown_with_timeout(Duration::ZERO).await,
        Close::Force => client.force_close().await,
    }
    .expect("close");
}

fn close_sync(client: &WebSocketClient, how: Close) {
    match how {
        Close::Disconnect => client.disconnect(),
        Close::ShutdownNow => client.shutdown_with_timeout(Duration::ZERO),
        Close::Force => client.force_close(),
    }
    .expect("close");
}

async fn assert_over(client: &aio::WebSocketClient) {
    for result in [client.connect().await, client.reconnect().await] {
        assert!(matches!(result, Err(MarketDataError::ClientClosed)), "{result:?}");
    }
}

fn assert_over_sync(client: &WebSocketClient) {
    for result in [client.connect(), client.reconnect()] {
        assert!(matches!(result, Err(MarketDataError::ClientClosed)), "{result:?}");
    }
}

// ---- closed by the caller ----

#[tokio::test(flavor = "multi_thread")]
async fn aio_stream_ends_after_the_callers_close() {
    for how in CLOSES {
        let server = Server::start(&[]);
        let client = server.aio(quick());
        let mut stream = client.stream();
        client.connect().await.expect("connect");
        // Already waiting when the close is reported.
        let reader = tokio::spawn(async move {
            let items = read_to_end(&mut stream).await;
            (items, stream)
        });
        close(&client, how).await;

        let (items, mut stream) = reader.await.expect("reader");
        assert_eq!(last(&items), "Disconnected", "{how:?}: {items:?}");
        // It stays ended, whatever the client is asked to do.
        assert_over(&client).await;
        close(&client, how).await;
        assert!(stream.recv().await.is_none());
        assert!(matches!(stream.try_recv(), Err(TryRecvError::Disconnected)));
        assert!(futures_util::StreamExt::next(&mut stream).await.is_none());
    }
}

#[test]
fn sync_stream_ends_after_the_callers_close() {
    for how in CLOSES {
        let server = Server::start(&[]);
        let client = server.sync(quick());
        let stream = client.stream_receiver();
        client.connect().expect("connect");
        // Two blocked readers: both are released.
        let readers: Vec<_> = (0..2)
            .map(|_| {
                let stream = Arc::clone(&stream);
                let (tx, rx) = mpsc::channel();
                thread::spawn(move || {
                    while stream.receive().is_ok() {}
                    let _ = tx.send(());
                });
                rx
            })
            .collect();
        close_sync(&client, how);

        for reader in readers {
            reader.recv_timeout(WAIT).unwrap_or_else(|_| panic!("{how:?}: receive() still waits"));
        }
        assert_over_sync(&client);
        assert!(stream.receive().is_err());
        assert!(stream.receive_timeout(Duration::from_secs(60)).is_err());
        assert!(stream.try_receive().is_none());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_closed_before_connecting_ends_its_stream() {
    let server = Server::start(&[]);
    let client = server.aio(quick());
    let mut stream = client.stream();
    client.disconnect().await.expect("disconnect");
    assert_eq!(read_to_end(&mut stream).await, ["Disconnected"]);
    assert_over(&client).await;

    let client = server.sync(quick());
    client.disconnect().expect("disconnect");
    assert_eq!(receive_to_end(&client.stream_receiver()), ["Disconnected"]);
    assert_over_sync(&client);
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_while_reconnecting_ends_the_stream() {
    let minute = retry(5, Duration::from_secs(60));
    for how in CLOSES {
        let server = Server::start(&[Conn::Lose]);
        let client = server.aio(minute.clone());
        let mut stream = client.stream();
        client.connect().await.expect("connect");
        read_until(&mut stream, "Reconnecting").await;
        close(&client, how).await;
        assert_eq!(read_to_end(&mut stream).await, ["Disconnected"], "{how:?}");

        let server = Server::start(&[Conn::Lose]);
        let client = server.sync(minute.clone());
        let stream = client.stream_receiver();
        client.connect().expect("connect");
        receive_until(&stream, "Reconnecting");
        close_sync(&client, how);
        assert_eq!(receive_to_end(&stream), ["Disconnected"], "{how:?}");
    }
}

// ---- closed otherwise ----

#[tokio::test(flavor = "multi_thread")]
async fn a_close_no_reconnect_follows_ends_the_stream() {
    for (conn, reconnection) in
        [(Conn::Finish, quick()), (Conn::Lose, ReconnectionConfig::disabled())]
    {
        let server = Server::start(&[conn, conn]);
        let client = server.aio(reconnection.clone());
        let mut stream = client.stream();
        client.connect().await.expect("connect");
        assert_eq!(last(&read_to_end(&mut stream).await), "Disconnected");
        assert_over(&client).await;

        let client = server.sync(reconnection);
        let stream = client.stream_receiver();
        client.connect().expect("connect");
        assert_eq!(last(&receive_to_end(&stream)), "Disconnected");
        assert_over_sync(&client);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reconnect_given_up_ends_the_stream() {
    // Out of attempts, then rejected credentials.
    for second in [Conn::HangUp, Conn::Reject] {
        let plan = [Conn::Lose, second, Conn::Lose, second];
        let server = Server::start(&plan);
        let once = retry(1, Duration::from_millis(100));

        let client = server.aio(once.clone());
        let mut stream = client.stream();
        client.connect().await.expect("connect");
        assert_eq!(last(&read_to_end(&mut stream).await), "ReconnectFailed");
        assert_over(&client).await;

        let client = server.sync(once);
        let stream = client.stream_receiver();
        client.connect().expect("connect");
        assert_eq!(last(&receive_to_end(&stream)), "ReconnectFailed");
        assert_over_sync(&client);
    }
}

// ---- still open ----

/// A `connect()` that failed or was rejected, a `reconnect()` and an
/// automatic reconnect leave the stream open for the connection after.
#[tokio::test(flavor = "multi_thread")]
async fn the_stream_goes_on_while_the_client_can_connect() {
    let plan = [Conn::Reject, Conn::Up, Conn::Reject, Conn::Lose, Conn::Up];

    let server = Server::start(&plan);
    let client = server.aio(quick());
    let mut stream = client.stream();
    client.connect().await.expect_err("rejected");
    client.connect().await.expect("connect");
    client.reconnect().await.expect_err("rejected");
    client.connect().await.expect("connect");
    for _ in 0..3 {
        read_until(&mut stream, "Authenticated").await;
    }
    read_until(&mut stream, "m:authenticated").await;
    assert!(matches!(stream.try_recv(), Err(TryRecvError::Empty)));
    client.disconnect().await.expect("disconnect");
    assert_eq!(read_to_end(&mut stream).await, ["Disconnected"]);

    let server = Server::start(&plan);
    let client = server.sync(quick());
    let stream = client.stream_receiver();
    client.connect().expect_err("rejected");
    client.connect().expect("connect");
    client.reconnect().expect_err("rejected");
    client.connect().expect("connect");
    for _ in 0..3 {
        receive_until(&stream, "Authenticated");
    }
    receive_until(&stream, "m:authenticated");
    assert!(matches!(stream.receive_timeout(Duration::from_millis(50)), Ok(None)));
    client.disconnect().expect("disconnect");
    assert_eq!(receive_to_end(&stream), ["Disconnected"]);
}

// ---- the async client dropped ----

/// The stream ends with what was queued, no `Disconnected` added, the
/// socket is closed and no connection follows.
async fn assert_gone(server: &Server, mut stream: ConnectionStream, socket: Option<ClientSocket>) {
    let items = read_to_end(&mut stream).await;
    assert_ne!(last(&items), "Disconnected", "{items:?}");
    if let Some(socket) = socket {
        until("the client's socket is still open", || !socket_open(socket));
    }
    let accepted = server.accepted();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(server.accepted(), accepted, "connected again");
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_a_connected_client_closes_it() {
    for conn in [Conn::Up, Conn::Deaf] {
        let server = Server::start(&[conn]);
        let client = server.aio(quick());
        let (stream, state) = (client.stream(), client.state_handle());
        client.connect().await.expect("connect");
        let socket = server.next_client();
        assert!(socket_open(socket), "the check sees an open socket");

        drop(client);

        assert!(matches!(state.state(), ConnectionState::Closed { .. }), "{:?}", state.state());
        assert_gone(&server, stream, Some(socket)).await;
        assert!(state.is_closed(), "{:?}", state.state());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_a_client_between_attempts_stops_the_reconnect() {
    let server = Server::start(&[Conn::Lose]);
    let client = server.aio(retry(5, Duration::from_millis(200)));
    let (mut stream, state) = (client.stream(), client.state_handle());
    client.connect().await.expect("connect");
    read_until(&mut stream, "Reconnecting").await;

    drop(client);

    assert_gone(&server, stream, None).await;
    assert!(state.is_closed(), "{:?}", state.state());
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_a_client_while_a_reconnect_authenticates_closes_it() {
    let server = Server::start(&[Conn::Lose, Conn::Unanswered]);
    let client = server.aio(quick());
    let (stream, state) = (client.stream(), client.state_handle());
    client.connect().await.expect("connect");
    server.next_client();
    let socket = server.next_client();
    assert!(socket_open(socket));

    drop(client);

    assert_gone(&server, stream, Some(socket)).await;
    assert!(state.is_closed(), "{:?}", state.state());
}

/// The task that is connecting is aborted, and the client with it.
#[tokio::test(flavor = "multi_thread")]
async fn aborting_the_task_that_is_connecting_closes_it() {
    let server = Server::start(&[Conn::Unanswered]);
    let client = server.aio(quick());
    let (stream, state) = (client.stream(), client.state_handle());
    let connecting = tokio::spawn(async move { client.connect().await });
    let socket = server.next_client();
    assert!(socket_open(socket));

    connecting.abort();

    assert_gone(&server, stream, Some(socket)).await;
    assert_eq!(state.state(), ConnectionState::Disconnected);
}

/// A client that never had a connection up keeps the state it ended in.
#[tokio::test]
async fn dropping_a_client_that_failed_to_connect_changes_no_state() {
    let server = Server::start(&[Conn::Reject]);
    let client = server.aio(quick());
    let (mut stream, state) = (client.stream(), client.state_handle());
    client.connect().await.expect_err("rejected");
    drop(client);
    assert_eq!(state.state(), ConnectionState::Disconnected);
    assert!(read_to_end(&mut stream).await.iter().any(|item| item == "Unauthenticated"));
}

#[test]
fn a_client_can_be_dropped_outside_a_runtime() {
    // On a thread without a runtime, while the runtime runs and after it.
    for runtime_first in [false, true] {
        let server = Server::start(&[]);
        let rt = tokio::runtime::Runtime::new().expect("runtime");
        let client = server.aio(quick());
        let stream = client.stream_receiver();
        rt.block_on(client.connect()).expect("connect");
        let socket = server.next_client();
        let rt = if runtime_first {
            drop(rt);
            None
        } else {
            Some(rt)
        };

        drop(client);

        let items = receive_to_end(&stream);
        assert_eq!(last(&items), "m:authenticated", "{items:?}");
        until("the client's socket is still open", || !socket_open(socket));
        drop(rt);
    }
}

// ---- found on the way ----

/// `disconnect()` gives up on a server that does not answer its Close, and
/// closes the socket itself.
#[tokio::test(flavor = "multi_thread")]
async fn disconnect_closes_the_socket_of_a_server_that_does_not_answer() {
    // The timeout inside `disconnect()`, and one around it.
    for cancelled in [false, true] {
        let server = Server::start(&[Conn::Deaf]);
        let client = server.aio(ReconnectionConfig::disabled());
        client.connect().await.expect("connect");
        let socket = server.next_client();
        assert!(socket_open(socket));

        if cancelled {
            tokio::time::timeout(Duration::from_millis(300), client.disconnect())
                .await
                .expect_err("still waiting for the server");
        } else {
            client.shutdown_with_timeout(Duration::from_millis(300)).await.expect("shutdown");
        }

        // With the client still there.
        until("the client's socket is still open", || !socket_open(socket));
        drop(client);
    }
}

/// The server accepts the credentials after the client was closed: the
/// `connect()` fails, as on the async client, instead of returning a
/// connection that delivers nothing.
#[test]
fn sync_connect_fails_when_the_client_is_closed_meanwhile() {
    for how in CLOSES {
        let server = Server::start(&[Conn::AnswerLater]);
        let client = Arc::new(server.sync(quick()));
        let stream = client.stream_receiver();
        let connecting = {
            let client = Arc::clone(&client);
            thread::spawn(move || client.connect())
        };
        let socket = server.next_client();
        close_sync(&client, how);
        let closed = client.state();
        assert!(matches!(closed, ConnectionState::Closed { .. }), "{closed:?}");
        server.answer.send(()).expect("answer");

        let result = connecting.join().expect("thread");
        assert!(matches!(result, Err(MarketDataError::ConnectionAborted)), "{how:?}: {result:?}");
        assert_eq!(client.state(), closed);
        assert_eq!(receive_to_end(&stream), ["Connecting", "Connected", "Disconnected"]);
        until("the client's socket is still open", || !socket_open(socket));
        assert_over_sync(&client);
    }
}

// ---- the check itself ----

/// A connection from `from` to a server of its own: both ends.
async fn connection(from: &str) -> (tokio::net::TcpStream, TcpStream) {
    let server = TcpListener::bind("127.0.0.1:0").expect("bind");
    let socket = tokio::net::TcpSocket::new_v4().expect("socket");
    socket.set_reuseaddr(true).expect("reuse");
    #[cfg(unix)]
    socket.set_reuseport(true).expect("reuse");
    socket.bind(from.parse().expect("addr")).expect("bind");
    let client = socket.connect(server.local_addr().expect("addr")).await.expect("connect");
    (client, server.accept().expect("accept").0)
}

/// Another connection on the same local port, as Linux may choose for one to
/// another server, is not taken for one that was closed.
#[tokio::test]
async fn the_check_tells_connections_on_one_port_apart() {
    let (first, at_first) = connection("127.0.0.1:0").await;
    let port = first.local_addr().expect("addr").to_string();
    let (second, at_second) = connection(&port).await;
    let (one, two) = (ClientSocket::of(&at_first), ClientSocket::of(&at_second));
    assert!(socket_open(one) && socket_open(two));

    drop(first);
    assert!(!socket_open(one), "took the second for the first");
    assert!(socket_open(two));

    drop(second);
    assert!(!socket_open(two));
}

/// A client's socket still has to be closed once the server has reset the
/// connection.
#[tokio::test]
async fn the_check_sees_a_socket_whose_connection_was_reset() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut client, server) = connection("127.0.0.1:0").await;
    let socket = ClientSocket::of(&server);
    client.write_all(b"unread").await.expect("write");
    // Closed with data unread, which resets the connection.
    server.peek(&mut [0; 1]).expect("peek");
    drop(server);
    client.read(&mut [0; 1]).await.expect_err("reset");
    assert!(socket_open(socket));

    drop(client);
    assert!(!socket_open(socket));
}
