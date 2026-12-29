//! A close, a `reconnect()` or a drop that arrives while a connection is being
//! ended (#573), at points only a hook can hold.

use super::*;
use futures_util::StreamExt;
use crate::websocket::channels::StockSubscription;
use crate::websocket::{DisconnectIntent, StreamItem};
use crate::AuthRequest;
use std::future::Future;
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::Message;

const WAIT: Duration = Duration::from_secs(10);
/// Far below any limit that involves the server.
const PROMPT: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq)]
enum Behaviour {
    /// Authenticates every connection and answers its Close.
    Normal,
    /// Authenticates, and answers nothing after that.
    Mute,
    /// Does not authenticate the second connection.
    SecondHangs,
    /// Drops the first connection instead of sending it a Close.
    Drops,
    /// Closes the first connection with code 1000 instead of 1001.
    ClosesNormally,
    /// Sends an `error` with code 1000, for rejected credentials, before that
    /// Close.
    Rejects,
}

/// Connections so far.
#[derive(Default)]
struct Counts {
    accepted: usize,
    /// Those whose auth request has arrived.
    authenticating: usize,
    /// Those whose socket the client has closed.
    gone: usize,
}

/// The first connection is sent a Close with code 1001 once `close` fires.
struct Server {
    url: String,
    close: Option<oneshot::Sender<()>>,
    counts: watch::Receiver<Counts>,
}

impl Server {
    async fn start(behaviour: Behaviour) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let url = format!("ws://{}", listener.local_addr().expect("addr"));
        let (close, closed) = oneshot::channel::<()>();
        let (count, counts) = watch::channel(Counts::default());
        let count = Arc::new(count);
        tokio::spawn(async move {
            let mut closed = Some(closed);
            for n in 1.. {
                let Ok((tcp, _)) = listener.accept().await else { return };
                let (count, closed) = (Arc::clone(&count), closed.take());
                tokio::spawn(async move {
                    count.send_modify(|counts| counts.accepted += 1);
                    let mut tcp = serve(tcp, behaviour, n, closed, &count).await;
                    if behaviour == Behaviour::Drops && n == 1 {
                        return;
                    }
                    // A Close frame ends the WebSocket, not the socket.
                    let mut buffer = [0; 1024];
                    while matches!(tcp.read(&mut buffer).await, Ok(read) if read > 0) {}
                    count.send_modify(|counts| counts.gone += 1);
                });
            }
        });
        Self { url, close: Some(close), counts }
    }

    fn close(&mut self) {
        self.close.take().expect("once").send(()).expect("the first connection");
    }

    /// An accepted connection may still be in its handshake; one counted here
    /// waits for the answer to its auth request.
    async fn wait_authenticating(&mut self, n: usize) {
        timeout(WAIT, self.counts.wait_for(|counts| counts.authenticating >= n))
            .await
            .expect("no auth request")
            .expect("server");
    }

    async fn wait_gone(&mut self, n: usize) {
        timeout(PROMPT, self.counts.wait_for(|counts| counts.gone >= n))
            .await
            .expect("the socket is still open")
            .expect("server");
    }

    fn accepted(&self) -> usize {
        self.counts.borrow().accepted
    }
}

/// Serve connection `n` until its Close frame or its end.
async fn serve(
    tcp: TcpStream,
    behaviour: Behaviour,
    n: usize,
    closed: Option<oneshot::Receiver<()>>,
    count: &watch::Sender<Counts>,
) -> TcpStream {
    let mut ws = tokio_tungstenite::accept_async(tcp).await.expect("handshake");
    if let Some(Ok(_)) = ws.next().await {
        count.send_modify(|counts| counts.authenticating += 1);
    }
    if behaviour == Behaviour::SecondHangs && n == 2 {
        return ws.into_inner();
    }
    let _ = ws.send(Message::Text(r#"{"event":"authenticated"}"#.into())).await;
    if behaviour == Behaviour::Mute {
        return ws.into_inner();
    }
    let (mut sink, mut stream) = ws.split();
    let send = async {
        if let Some(closed) = closed {
            if closed.await.is_ok() {
                if behaviour == Behaviour::Drops {
                    return;
                }
                if behaviour == Behaviour::Rejects {
                    let rejected = r#"{"event":"error","code":1000,"data":{"message":"Invalid token"}}"#;
                    let _ = sink.send(Message::Text(rejected.into())).await;
                }
                let code: u16 = if behaviour == Behaviour::ClosesNormally { 1000 } else { 1001 };
                let frame = CloseFrame { code: code.into(), reason: "bye".into() };
                let _ = sink.send(Message::Close(Some(frame))).await;
            }
        }
        std::future::pending::<()>().await;
    };
    let read = async { while let Some(Ok(_)) = stream.next().await {} };
    tokio::select! {
        () = send => {}
        () = read => {}
    }
    sink.reunite(stream).expect("one socket").into_inner()
}

async fn connected(server: &Server, reconnection: ReconnectionConfig) -> Arc<WebSocketClient> {
    let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
    let client = Arc::new(WebSocketClient::with_full_config(
        config,
        reconnection,
        HealthCheckConfig::disabled(),
    ));
    client.connect().await.expect("connect");
    events(&client);
    client
}

fn quick() -> ReconnectionConfig {
    let delay = Duration::from_millis(100);
    ReconnectionConfig::new(5, delay, delay).expect("valid")
}

/// The events queued up to now.
fn events(client: &WebSocketClient) -> Vec<ConnectionEvent> {
    let stream = client.stream_receiver();
    std::iter::from_fn(|| stream.try_receive())
        .filter_map(|item| match item {
            StreamItem::Event(event) => Some(event),
            StreamItem::Message(_) => None,
        })
        .collect()
}

fn assert_closed_by_client(client: &WebSocketClient) {
    let state = client.state();
    assert!(
        matches!(state, ConnectionState::Closed { intent: DisconnectIntent::Client, .. }),
        "{state:?}"
    );
}

async fn assert_nothing_left(client: &WebSocketClient) {
    assert!(client.write_tx.lock().await.is_none(), "sender left");
    assert!(client.writer_handle.lock().await.is_none(), "writer left");
    assert!(client.ws_sink.lock().await.is_none(), "write half left");
}

/// A client whose connection the server has closed, held with the writer gone
/// and the write half yet to be taken.
async fn held_closing() -> (Server, Arc<WebSocketClient>, oneshot::Sender<()>) {
    let mut server = Server::start(Behaviour::Normal).await;
    let client = connected(&server, quick()).await;
    let (reached, resume) = client.writers.before_close.arm();
    server.close();
    timeout(WAIT, reached).await.expect("closing").expect("held");
    assert!(
        matches!(
            events(&client).as_slice(),
            [ConnectionEvent::Disconnected { code: Some(1001), will_reconnect: true, .. }]
        ),
        "reported before it is closed"
    );
    assert_eq!(client.state(), ConnectionState::Disconnected);
    (server, client, resume)
}

/// `close` a client held closing: it returns without waiting for that, the
/// socket is closed, and its event is the last.
async fn assert_close_interrupts<F>(close: impl FnOnce(Arc<WebSocketClient>) -> F)
where
    F: std::future::Future<Output = Result<(), MarketDataError>>,
{
    let (mut server, client, _resume) = held_closing().await;

    timeout(PROMPT, close(Arc::clone(&client))).await.expect("prompt").expect("close");

    server.wait_gone(1).await;
    assert_nothing_left(&client).await;
    assert_closed_by_client(&client);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let events = events(&client);
    assert!(
        matches!(
            events.as_slice(),
            [ConnectionEvent::Disconnected { intent: DisconnectIntent::Client, will_reconnect: false, .. }]
        ),
        "{events:?}"
    );
    assert_eq!(server.accepted(), 1, "reconnected");
}

#[tokio::test(flavor = "multi_thread")]
async fn disconnect_interrupts_the_closing_of_a_lost_connection() {
    assert_close_interrupts(|client| async move { client.disconnect().await }).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn force_close_interrupts_the_closing_of_a_lost_connection() {
    assert_close_interrupts(|client| async move { client.force_close().await }).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnect_interrupts_the_closing_of_a_lost_connection() {
    let (mut server, client, _resume) = held_closing().await;

    timeout(PROMPT, client.reconnect()).await.expect("prompt").expect("reconnect");

    server.wait_gone(1).await;
    assert_eq!(client.state(), ConnectionState::Connected);
    assert_eq!(server.accepted(), 2);
    client.force_close().await.expect("force_close");
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_client_while_a_lost_connection_closes_closes_the_socket() {
    let (mut server, client, _resume) = held_closing().await;
    drop(Arc::into_inner(client).expect("the only one"));
    server.wait_gone(1).await;
}

/// A `connect()` made while a lost connection closes waits for the reconnect,
/// as it does once that has begun (#230).
#[tokio::test(flavor = "multi_thread")]
async fn connect_while_a_lost_connection_closes_waits_for_the_reconnect() {
    let (server, client, resume) = held_closing().await;
    assert!(client.waiters.reconnecting(), "before anything is waited for");
    let connecting = Arc::clone(&client);
    let connect = tokio::spawn(async move { connecting.connect().await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!connect.is_finished(), "did not wait");

    resume.send(()).expect("held");

    timeout(WAIT, connect).await.expect("returns").expect("join").expect("reconnected");
    assert_eq!(server.accepted(), 2);
    client.force_close().await.expect("force_close");
}

/// A failed write ends the connection, which has to be closed as well.
#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_failed_a_write_is_closed() {
    let slow = ReconnectionConfig::new(5, Duration::from_secs(60), Duration::from_secs(60));
    for reconnection in [ReconnectionConfig::disabled(), slow.expect("valid")] {
        // It would answer the Close this breaks the write half with.
        let mut server = Server::start(Behaviour::Mute).await;
        let client = connected(&server, reconnection).await;
        // The next write fails.
        client.ws_sink.lock().await.as_mut().expect("sink").close().await.expect("close");
        let (reached, resume) = client.writers.before_close.arm();
        client
            .subscribe(StockSubscription::new(crate::models::Channel::Trades, "2330"))
            .await
            .expect("queued");
        timeout(WAIT, reached).await.expect("closing").expect("held");
        let events = events(&client);
        assert!(
            matches!(
                events.as_slice(),
                [ConnectionEvent::Error { .. }, ConnectionEvent::Disconnected { code: None, .. }]
            ),
            "not a failed write: {events:?}"
        );
        resume.send(()).expect("held");

        server.wait_gone(1).await;
        assert_nothing_left(&client).await;
        client.force_close().await.expect("force_close");
    }
}

/// `disconnect()` completes after `reconnect()` has ended the old connection
/// and before it goes on: the client stays closed.
#[tokio::test(flavor = "multi_thread")]
async fn a_disconnect_between_two_connections_is_final() {
    let mut server = Server::start(Behaviour::Normal).await;
    let client = connected(&server, quick()).await;
    let (reached, resume) = client.waiters.previous_ended.arm();
    let reconnecting = Arc::clone(&client);
    let reconnect = tokio::spawn(async move { reconnecting.reconnect().await });
    timeout(WAIT, reached).await.expect("ended").expect("held");
    server.wait_gone(1).await;
    assert_nothing_left(&client).await;

    timeout(PROMPT, client.disconnect()).await.expect("prompt").expect("disconnect");
    let closed = client.state();
    assert_closed_by_client(&client);
    assert_eq!(events(&client).len(), 1);
    resume.send(()).expect("held");

    let result = timeout(WAIT, reconnect).await.expect("returns").expect("join");
    assert!(matches!(result, Err(MarketDataError::ConnectionAborted)), "{result:?}");
    assert_eq!(client.state(), closed);
    assert_eq!(events(&client), []);
    assert_eq!(server.accepted(), 1);
}

/// A `connect()` dropped once connected leaves a connection without a
/// dispatch task. The next one closes it first.
#[tokio::test(flavor = "multi_thread")]
async fn connect_closes_what_a_dropped_connect_left() {
    let mut server = Server::start(Behaviour::Normal).await;
    let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
    let client = Arc::new(WebSocketClient::new(config));
    let (reached, _resume) = client.waiters.installed.arm();
    let connecting = Arc::clone(&client);
    let connect = tokio::spawn(async move { connecting.connect().await });
    timeout(WAIT, reached).await.expect("installed").expect("held");
    connect.abort();
    let _ = connect.await;

    let (reached, resume) = client.waiters.previous_ended.arm();
    let connecting = Arc::clone(&client);
    let connect = tokio::spawn(async move { connecting.connect().await });
    timeout(WAIT, reached).await.expect("ended").expect("held");
    server.wait_gone(1).await;
    assert_eq!(server.accepted(), 1, "two connections");
    resume.send(()).expect("held");

    timeout(WAIT, connect).await.expect("returns").expect("join").expect("connect");
    assert_eq!(client.state(), ConnectionState::Connected);
    client.force_close().await.expect("force_close");
}

/// `reconnect()` while an automatic reconnect waits to be authenticated: that
/// connection is closed, and does not become a second one.
#[tokio::test(flavor = "multi_thread")]
async fn reconnect_replaces_an_automatic_reconnect_being_authenticated() {
    let mut server = Server::start(Behaviour::SecondHangs).await;
    let client = connected(&server, quick()).await;
    server.close();
    server.wait_authenticating(2).await;

    timeout(PROMPT, client.reconnect()).await.expect("prompt").expect("reconnect");

    server.wait_gone(2).await;
    assert_eq!(client.state(), ConnectionState::Connected);
    assert_eq!(server.accepted(), 3);
    client.force_close().await.expect("force_close");
}

/// The same once it is authenticated, and about to be installed.
#[tokio::test(flavor = "multi_thread")]
async fn reconnect_replaces_an_automatic_reconnect_about_to_be_installed() {
    let mut server = Server::start(Behaviour::Normal).await;
    let client = connected(&server, quick()).await;
    let (reached, resume) = client.waiters.replay_hold.arm();
    server.close();
    timeout(WAIT, reached).await.expect("authenticated").expect("held");
    let reconnecting = Arc::clone(&client);
    let reconnect = tokio::spawn(async move { reconnecting.reconnect().await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(server.accepted(), 2, "did not wait for it to end");

    resume.send(()).expect("held");

    timeout(PROMPT, reconnect).await.expect("prompt").expect("join").expect("reconnect");
    server.wait_gone(2).await;
    assert_eq!(client.state(), ConnectionState::Connected);
    assert_eq!(server.accepted(), 3);
    client.force_close().await.expect("force_close");
}

/// A waiter woken while the gate is still held would go on waiting, with
/// nobody left to wake it.
#[tokio::test]
async fn the_gate_is_free_when_those_waiting_for_it_are_woken() {
    struct Woken(Arc<WebSocketClient>, std::sync::Mutex<Vec<bool>>);
    impl std::task::Wake for Woken {
        fn wake(self: Arc<Self>) {
            self.1.lock().unwrap().push(self.0.connect_gate.is_busy());
        }
    }
    let config = ConnectionConfig::new("ws://127.0.0.1:1", AuthRequest::with_api_key("test-key"));
    let client = Arc::new(WebSocketClient::new(config));
    let opening = client.claim_opening().expect("free");
    let mut waiting = std::pin::pin!(client.wait_connected());
    let woken = Arc::new(Woken(Arc::clone(&client), std::sync::Mutex::default()));
    let waker = std::task::Waker::from(Arc::clone(&woken));
    let mut context = std::task::Context::from_waker(&waker);
    assert!(waiting.as_mut().poll(&mut context).is_pending());

    drop(opening);

    // Woken on this thread, by the drop itself.
    assert_eq!(*woken.1.lock().unwrap(), [false], "still held");
    assert!(waiting.as_mut().poll(&mut context).is_ready());
}

/// A client whose first connection was just lost, held where the dispatch task
/// has seen that nobody asked it to stop, and has yet to work out whether a
/// connection follows.
async fn held_loss(
    behaviour: Behaviour,
    reconnection: ReconnectionConfig,
) -> (Server, Arc<WebSocketClient>, Arc<Stop>, std::sync::mpsc::Sender<()>) {
    let mut server = Server::start(behaviour).await;
    let client = connected(&server, reconnection).await;
    let stop = Arc::clone(&client.dispatch_handle.lock().await.as_ref().expect("a task").stop);
    let (reached, resume) = stop.flags_read.arm();
    server.close();
    tokio::task::spawn_blocking(move || reached.recv_timeout(WAIT).expect("the loss is seen"))
        .await
        .expect("held");
    (server, client, stop, resume)
}

/// Call `reconnect()`, and return once it has begun to replace the connection
/// of `stop`.
async fn begin_reconnect(
    client: &Arc<WebSocketClient>,
    stop: &Stop,
) -> JoinHandle<Result<(), MarketDataError>> {
    let client = Arc::clone(client);
    let call = tokio::spawn(async move { timeout(WAIT, client.reconnect()).await.expect("returns") });
    wait_until("reconnect() has begun", || stop.replaced()).await;
    call
}

async fn wait_until(what: &str, reached: impl Fn() -> bool) {
    let wait = async {
        while !reached() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    timeout(WAIT, wait).await.expect(what);
}

/// The `will_reconnect` of each `Disconnected`.
fn losses(events: &[ConnectionEvent]) -> Vec<bool> {
    events
        .iter()
        .filter_map(|event| match event {
            ConnectionEvent::Disconnected { will_reconnect, .. } => Some(*will_reconnect),
            _ => None,
        })
        .collect()
}

/// The connection is lost just as `reconnect()` replaces it. A connection
/// follows, so the loss is not the client's final close (#607), as on the sync
/// client. It is the only one: no automatic reconnect opens another.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_loss_racing_reconnect_is_not_final() {
    for behaviour in [Behaviour::Normal, Behaviour::Drops] {
        let (server, client, stop, resume) = held_loss(behaviour, quick()).await;
        let reconnect = begin_reconnect(&client, &stop).await;
        resume.send(()).expect("held");
        let result = reconnect.await.expect("reconnect");
        // Well past the delay of an automatic reconnect.
        tokio::time::sleep(Duration::from_millis(400)).await;

        let events = events(&client);
        assert!(result.is_ok(), "{behaviour:?}: {result:?}, {events:?}");
        assert_eq!(client.state(), ConnectionState::Connected, "{behaviour:?}");
        assert_eq!(losses(&events), [true], "{behaviour:?}: {events:?}");
        assert!(
            !events.iter().any(|event| matches!(event, ConnectionEvent::Reconnecting { .. })),
            "{behaviour:?}: {events:?}"
        );
        assert_eq!(server.accepted(), 2, "{behaviour:?}");
        client.force_close().await.expect("force_close");
    }
}

/// The client is closed while `reconnect()` replaces a connection just lost:
/// that is final, and no connection is opened.
async fn assert_close_beats_reconnect<F>(close: impl Fn(Arc<WebSocketClient>) -> F)
where
    F: Future<Output = Result<(), MarketDataError>> + Send + 'static,
{
    for behaviour in [Behaviour::Normal, Behaviour::Drops] {
        let (server, client, stop, resume) = held_loss(behaviour, quick()).await;
        let reconnect = begin_reconnect(&client, &stop).await;
        let closing = tokio::spawn(close(Arc::clone(&client)));
        wait_until("the close has begun", || client.stopping()).await;
        resume.send(()).expect("held");

        timeout(WAIT, closing).await.expect("returns").expect("close").expect("closed");
        let result = reconnect.await.expect("reconnect");
        tokio::time::sleep(Duration::from_millis(400)).await;

        let events = events(&client);
        assert!(
            matches!(result, Err(MarketDataError::ConnectionAborted)),
            "{behaviour:?}: {result:?}"
        );
        let state = client.state();
        assert!(matches!(state, ConnectionState::Closed { .. }), "{behaviour:?}: {state:?}");
        assert_eq!(losses(&events), [false], "{behaviour:?}: {events:?}");
        assert_eq!(server.accepted(), 1, "{behaviour:?}: reconnected");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn disconnect_during_a_reconnect_racing_a_loss_is_final() {
    assert_close_beats_reconnect(|client| async move { client.disconnect().await }).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn force_close_during_a_reconnect_racing_a_loss_is_final() {
    assert_close_beats_reconnect(|client| async move { client.force_close().await }).await;
}

/// A loss that no automatic reconnect follows closes the client for good,
/// whether `reconnect()` is called just as it happens or afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_loss_not_retried_racing_reconnect_is_final() {
    for (behaviour, reconnection) in [
        (Behaviour::Normal, ReconnectionConfig::disabled()),
        (Behaviour::Drops, ReconnectionConfig::disabled()),
        (Behaviour::ClosesNormally, quick()),
        (Behaviour::Rejects, quick()),
    ] {
        for races in [false, true] {
            let case = format!("{behaviour:?}, races: {races}");
            let (server, client, stop, resume) = held_loss(behaviour, reconnection.clone()).await;
            let result = if races {
                let reconnect = begin_reconnect(&client, &stop).await;
                resume.send(()).expect("held");
                reconnect.await.expect("reconnect")
            } else {
                resume.send(()).expect("held");
                wait_until("closed", || matches!(client.state(), ConnectionState::Closed { .. })).await;
                client.reconnect().await
            };

            let events = events(&client);
            assert!(matches!(result, Err(MarketDataError::ClientClosed)), "{case}: {result:?}");
            let state = client.state();
            assert!(matches!(state, ConnectionState::Closed { .. }), "{case}: {state:?}");
            assert_eq!(losses(&events), [false], "{case}: {events:?}");
            assert_eq!(server.accepted(), 1, "{case}");
        }
    }
}
