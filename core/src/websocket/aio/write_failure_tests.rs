//! What the dispatch loop still reads after a failed write (#574). It is run
//! here without a client around it, so that a test decides what has arrived,
//! and what tokio knows of it, when the write fails.

use super::*;
use crate::websocket::aio::dispatch::{dispatch_messages, Ended};
use crate::websocket::aio::socket::Socket;
use crate::websocket::inbound::{WRITE_FAILURE_DRAIN_LIMIT, WRITE_FAILURE_DRAIN_TIME};
use crate::websocket::{DisconnectIntent, StreamItem};
use crate::{AuthRequest, ErrorKind};
use futures_util::{FutureExt, StreamExt};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream, UdpSocket};
use std::sync::mpsc;
use std::task::{Context, Wake, Waker};
use std::time::Instant;
use tokio::runtime::{Builder, Runtime};
use tokio_tungstenite::{Connector, MaybeTlsStream};
use tungstenite::protocol::CloseFrame;
use tungstenite::Message;

const WRITE_ERROR: &str = "WebSocket write error: test";

/// A connection of which only the dispatch loop runs, and the server's end.
struct Connection {
    client: WebSocketClient,
    stop: Arc<Stop>,
    ws_read: WsStream,
    /// Keeps the write half: the socket stays open.
    _sink: WsSink,
    /// The client's socket.
    socket: TcpStream,
    server: tungstenite::WebSocket<TcpStream>,
}

/// How the dispatch loop ended.
struct Outcome {
    items: Vec<StreamItem>,
    after: Duration,
}

impl Connection {
    fn open(runtime: &Runtime) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let tcp = listener.accept().unwrap().0;
            tcp.set_nodelay(true).unwrap();
            tungstenite::accept(tcp).unwrap()
        });
        let socket = TcpStream::connect(address).unwrap();
        socket.set_nonblocking(true).unwrap();
        let tcp = socket.try_clone().unwrap();
        let (sink, ws_read) = runtime.block_on(async {
            let tcp = MaybeTlsStream::Plain(Socket::new(tokio::net::TcpStream::from_std(tcp).unwrap()));
            let url = format!("ws://{address}/");
            let (ws, _) = tokio_tungstenite::client_async(url, tcp).await.unwrap();
            let (sink, mut ws_read) = ws.split();
            // From here on tokio takes the socket for empty until its I/O
            // driver learns otherwise.
            assert!(ws_read.next().now_or_never().is_none());
            (sink, ws_read)
        });
        let config = ConnectionConfig::new(format!("ws://{address}/"), AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::with_reconnection_config(config, ReconnectionConfig::default());
        // Messages are accepted from here on.
        assert!(client.stream.authenticated(serde_json::Value::Null, Vec::new()));
        client.stream_receiver().try_receive().expect("Authenticated");
        let stop = Arc::new(Stop::new(
            Arc::clone(&client.shutdown_requested),
            Arc::clone(&client.shutdown_notify),
        ));
        let server = server.join().unwrap();
        Self { client, stop, ws_read, _sink: sink, socket, server }
    }

    fn send(&mut self, text: &str) {
        self.server.send(Message::Text(text.into())).unwrap();
    }

    fn close(&mut self) {
        self.server.close(Some(CloseFrame { code: 1000.into(), reason: "bye".into() })).unwrap();
    }

    /// Wait until `bytes` are in the client's socket, without tokio noticing.
    fn arrived(&self, bytes: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut buffer = vec![0; bytes];
        while self.socket.peek(&mut buffer).unwrap_or(0) < bytes {
            assert!(Instant::now() < deadline, "nothing arrived");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Run the dispatch loop with a write that has failed already, until it
    /// ends. `meanwhile` runs on a thread of its own.
    fn fail_write(self, runtime: &Runtime, meanwhile: impl FnOnce(Peer) + Send + 'static) -> Outcome {
        let Self { client, stop, mut ws_read, _sink, socket: _socket, server } = self;
        let peer = Peer { server, stop: Arc::clone(&stop), shutdown: Arc::clone(&client.shutdown_requested) };
        let started = Instant::now();
        let meanwhile = std::thread::spawn(move || meanwhile(peer));
        let ended = runtime.block_on(async {
            let ended = dispatch_after_failed_write(&client, &stop, &mut ws_read);
            timeout(Duration::from_secs(10), ended).await
        });
        let after = started.elapsed();
        assert!(matches!(ended, Ok(Ended::Lost(_))), "still running, or replaced");
        meanwhile.join().unwrap();
        let items = std::iter::from_fn(|| client.stream_receiver().try_receive()).collect();
        Outcome { items, after }
    }
}

/// Run the dispatch loop with a write that has failed already.
async fn dispatch_after_failed_write(client: &WebSocketClient, stop: &Stop, ws_read: &mut WsStream) -> Ended {
    let (failed, mut write_failed) = oneshot::channel();
    let reset = std::io::Error::from(std::io::ErrorKind::ConnectionReset);
    failed
        .send(WriteFailure {
            error: MarketDataError::from_tungstenite(tungstenite::Error::Io(reset)),
            message: WRITE_ERROR.to_string(),
        })
        .unwrap();
    dispatch(client, stop, ws_read, &HealthCheckConfig::disabled(), &mut write_failed).await
}

async fn dispatch(
    client: &WebSocketClient,
    stop: &Stop,
    ws_read: &mut WsStream,
    health: &HealthCheckConfig,
    write_failed: &mut oneshot::Receiver<WriteFailure>,
) -> Ended {
    dispatch_messages(
        ws_read,
        client.stream.clone(),
        health,
        &client.latency,
        Arc::clone(&client.subscriptions),
        Arc::clone(&client.write_tx),
        stop,
        Arc::clone(&client.reconnection),
        Arc::clone(&client.state),
        write_failed,
    )
    .await
}

/// What a test acts on while the dispatch loop runs.
struct Peer {
    server: tungstenite::WebSocket<TcpStream>,
    stop: Arc<Stop>,
    shutdown: Arc<std::sync::atomic::AtomicBool>,
}

impl Outcome {
    fn messages(&self) -> usize {
        self.items.iter().filter(|item| matches!(item, StreamItem::Message(_))).count()
    }

    fn events(&self) -> Vec<&ConnectionEvent> {
        self.items
            .iter()
            .filter_map(|item| match item {
                StreamItem::Event(event) => Some(event),
                _ => None,
            })
            .collect()
    }

    fn assert_closed_by_server(&self) {
        let closed = ConnectionEvent::Disconnected {
            code: Some(1000),
            reason: "bye".to_string(),
            intent: DisconnectIntent::Server,
            will_reconnect: false,
        };
        assert_eq!(self.events(), [&closed]);
    }

    /// `Error` and `Disconnected`, both with `message`, and a reconnect.
    fn assert_failed(&self, kind: ErrorKind, message: &str) {
        self.assert_ended(kind, message, true);
    }

    fn assert_ended(&self, kind: ErrorKind, message: &str, reconnects: bool) {
        let events = self.events();
        let [ConnectionEvent::Error(info), ConnectionEvent::Disconnected { code: None, reason, intent, will_reconnect }] =
            events[..]
        else {
            panic!("{events:?}");
        };
        assert_eq!((info.code, info.source_kind, info.message.as_str()), (3002, kind, message));
        assert_eq!((reason.as_str(), *intent), (message, DisconnectIntent::Network));
        assert_eq!(*will_reconnect, reconnects);
    }
}

/// Polls the I/O driver whenever its only task yields.
fn current_thread() -> Runtime {
    Builder::new_current_thread().enable_all().build().unwrap()
}

/// Blocks the thread that wakes it until told to go on.
struct Block {
    blocked: mpsc::Sender<()>,
    go_on: std::sync::Mutex<mpsc::Receiver<()>>,
}

impl Wake for Block {
    fn wake(self: Arc<Self>) {
        let _ = self.blocked.send(());
        let _ = self.go_on.lock().unwrap().recv();
    }
}

/// Hold up the runtime's I/O driver, in the middle of handling an event, until
/// the returned sender is used or dropped.
fn hold_io_driver(runtime: &Runtime) -> mpsc::Sender<()> {
    let _context = runtime.enter();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    let address = socket.local_addr().unwrap();
    let socket = Arc::new(tokio::net::UdpSocket::from_std(socket).unwrap());
    let (blocked_tx, blocked) = mpsc::channel();
    let (go_on, go_on_rx) = mpsc::channel();
    let waker = Waker::from(Arc::new(Block { blocked: blocked_tx, go_on: go_on_rx.into() }));
    let mut buffer = [0; 1];
    let mut buffer = tokio::io::ReadBuf::new(&mut buffer);
    assert!(socket.poll_recv(&mut Context::from_waker(&waker), &mut buffer).is_pending());
    UdpSocket::bind("127.0.0.1:0").unwrap().send_to(b"x", address).unwrap();
    blocked.recv_timeout(Duration::from_secs(5)).expect("the driver is held");
    go_on
}

/// The Close is in the socket, but the thread that is to tell tokio so has not
/// got to it: yielding once is not enough to find it.
#[test]
fn a_close_tokio_has_not_noticed_yet_is_reported() {
    let runtime = Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let mut connection = Connection::open(&runtime);
    let go_on = hold_io_driver(&runtime);
    connection.close();
    connection.arrived(7);

    let outcome = connection.fail_write(&runtime, move |peer| {
        std::thread::sleep(Duration::from_millis(100));
        drop(go_on);
        drop(peer);
    });
    outcome.assert_closed_by_server();
}

#[test]
fn nothing_arriving_is_waited_for_until_the_time_limit() {
    let runtime = current_thread();
    let outcome = Connection::open(&runtime).fail_write(&runtime, |peer| {
        std::thread::sleep(WRITE_FAILURE_DRAIN_TIME * 2);
        drop(peer);
    });
    outcome.assert_failed(ErrorKind::Network, WRITE_ERROR);
    assert!(outcome.after >= WRITE_FAILURE_DRAIN_TIME, "{:?}", outcome.after);
    assert!(outcome.after < WRITE_FAILURE_DRAIN_TIME * 2, "{:?}", outcome.after);
}

/// The limit is for all frames together, not for each.
#[test]
fn a_server_that_keeps_sending_does_not_extend_the_time_limit() {
    let runtime = current_thread();
    let outcome = Connection::open(&runtime).fail_write(&runtime, |mut peer| {
        let until = Instant::now() + WRITE_FAILURE_DRAIN_TIME * 3;
        while Instant::now() < until {
            let _ = peer.server.send(Message::Text(r#"{"event":"data"}"#.into()));
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    outcome.assert_failed(ErrorKind::Network, WRITE_ERROR);
    assert!((2..WRITE_FAILURE_DRAIN_LIMIT).contains(&outcome.messages()), "{}", outcome.messages());
    assert!(outcome.after < WRITE_FAILURE_DRAIN_TIME * 2, "{:?}", outcome.after);
}

/// A frame late in the wait leaves only the rest of it, not another 500 ms.
/// On a paused clock, which only this test moves: it never lets the runtime
/// go idle, as that would move the clock too.
#[test]
fn a_late_frame_does_not_start_the_time_limit_again() {
    async fn let_it_run() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }
    let runtime = current_thread();
    let mut connection = Connection::open(&runtime);
    runtime.block_on(async {
        tokio::time::pause();
        let Connection { client, stop, ws_read, server, .. } = &mut connection;
        let ended = dispatch_after_failed_write(client, stop, ws_read);
        tokio::pin!(ended);
        let margin = Duration::from_millis(10);
        let late = WRITE_FAILURE_DRAIN_TIME - Duration::from_millis(100);

        let until_just_before = async {
            let_it_run().await;
            tokio::time::advance(late).await;
            server.send(Message::Text(r#"{"event":"data"}"#.into())).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while client.stream_receiver().try_receive().is_none() {
                assert!(Instant::now() < deadline, "the frame was not read");
                tokio::task::yield_now().await;
            }
            tokio::time::advance(WRITE_FAILURE_DRAIN_TIME - late - margin).await;
            let_it_run().await;
        };
        tokio::select! {
            biased;
            _ = ended.as_mut() => panic!("ended before the time limit"),
            () = until_just_before => {}
        }
        let just_after = async {
            tokio::time::advance(margin * 2).await;
            let_it_run().await;
        };
        tokio::select! {
            biased;
            ended = ended.as_mut() => assert!(matches!(ended, Ended::Lost(_))),
            () = just_after => panic!("still waiting after the time limit"),
        }
    });
}

/// Even with frames there to be read: the thread is busy past the limit while
/// they arrive. The wait still takes the first one.
#[test]
fn what_arrived_is_not_read_after_the_time_limit() {
    let runtime = current_thread();
    let connection = Connection::open(&runtime);
    runtime.spawn(async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        std::thread::sleep(WRITE_FAILURE_DRAIN_TIME * 2);
    });
    let outcome = connection.fail_write(&runtime, |mut peer| {
        std::thread::sleep(WRITE_FAILURE_DRAIN_TIME / 2);
        peer.server.write(Message::Text(r#"{"event":"data"}"#.into())).unwrap();
        peer.server.close(Some(CloseFrame { code: 1000.into(), reason: "bye".into() })).unwrap();
        std::thread::sleep(WRITE_FAILURE_DRAIN_TIME * 2);
    });
    assert_eq!(outcome.messages(), 1);
    outcome.assert_failed(ErrorKind::Network, WRITE_ERROR);
}

#[test]
fn no_more_than_the_frame_limit_is_read() {
    let text = r#"{"event":"data"}"#;
    let runtime = current_thread();
    for (frames, closed) in [(WRITE_FAILURE_DRAIN_LIMIT - 1, true), (WRITE_FAILURE_DRAIN_LIMIT, false)] {
        let mut connection = Connection::open(&runtime);
        for _ in 0..frames {
            connection.send(text);
        }
        connection.close();
        connection.arrived(frames * (2 + text.len()) + 7);
        let outcome = connection.fail_write(&runtime, drop);
        assert_eq!(outcome.messages(), frames);
        if closed {
            outcome.assert_closed_by_server();
        } else {
            outcome.assert_failed(ErrorKind::Network, WRITE_ERROR);
        }
    }
}

/// `disconnect()`, `force_close()` and `reconnect()` do not wait for it, and
/// nothing is reported.
#[test]
fn a_client_being_closed_or_reconnected_ends_the_wait() {
    for replaced in [false, true] {
        let runtime = current_thread();
        let outcome = Connection::open(&runtime).fail_write(&runtime, move |peer| {
            std::thread::sleep(Duration::from_millis(100));
            if replaced {
                peer.stop.replace();
            } else {
                peer.shutdown.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            peer.stop.notify.notify_waiters();
            std::thread::sleep(WRITE_FAILURE_DRAIN_TIME);
        });
        assert!(outcome.items.is_empty(), "{:?}", outcome.items);
        assert!(outcome.after >= Duration::from_millis(100), "did not wait: {:?}", outcome.after);
        assert!(outcome.after < WRITE_FAILURE_DRAIN_TIME, "{:?}", outcome.after);
    }
}

/// A connection that is gone ends the wait, so the reconnect is not held up.
/// It is still the failed write that is reported, as without the wait.
#[test]
fn a_connection_that_ends_meanwhile_is_reported_as_the_failed_write() {
    let runtime = current_thread();
    let outcome = Connection::open(&runtime).fail_write(&runtime, |peer| {
        std::thread::sleep(Duration::from_millis(100));
        drop(peer);
    });
    outcome.assert_failed(ErrorKind::Network, WRITE_ERROR);
    assert!(outcome.after < WRITE_FAILURE_DRAIN_TIME, "{:?}", outcome.after);
}

/// Rejected credentials are final, also if no Close follows (#201).
#[test]
fn an_error_1000_arriving_meanwhile_rules_out_a_reconnect() {
    let runtime = current_thread();
    let outcome = Connection::open(&runtime).fail_write(&runtime, |mut peer| {
        std::thread::sleep(Duration::from_millis(100));
        let rejected = r#"{"event":"error","code":1000,"data":{"message":"Invalid token"}}"#;
        peer.server.send(Message::Text(rejected.into())).unwrap();
        drop(peer);
    });
    assert_eq!(outcome.messages(), 1);
    outcome.assert_ended(ErrorKind::Network, WRITE_ERROR, false);
}

/// One known to be gone when the write fails is reported as the failed read.
#[test]
fn a_connection_that_ended_before_is_reported_as_the_failed_read() {
    let runtime = current_thread();
    let connection = Connection::open(&runtime);
    connection.server.get_ref().shutdown(std::net::Shutdown::Write).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while connection.socket.peek(&mut [0]).is_err() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    let outcome = connection.fail_write(&runtime, drop);
    outcome.assert_failed(
        ErrorKind::Network,
        "WebSocket error: WebSocket protocol error: Connection reset without closing handshake",
    );
    assert!(outcome.after < WRITE_FAILURE_DRAIN_TIME, "{:?}", outcome.after);
}

trait Stream: Read + Write + Send {}
impl<S: Read + Write + Send> Stream for S {}
type Server = tungstenite::WebSocket<Box<dyn Stream>>;

/// Which write is the first to fail.
#[derive(Debug, Clone, Copy, PartialEq)]
enum First {
    /// One of the writer's: it has reported it before anything is read.
    Frame,
    /// The Pong for a Ping, while the writer has nothing to write.
    Pong,
}

/// Run the dispatch loop, and the writer, on a connection that cannot be
/// written to any more. The server has sent what `before` does by then, and
/// goes on with `meanwhile` (#584).
fn unwritable(
    tls: bool,
    first: First,
    before: impl FnOnce(&mut Server) + Send + 'static,
    meanwhile: impl FnOnce(Server) + Send + 'static,
) -> Outcome {
    let (server_tls, client_tls) = crate::tls::localhost_configs();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (connected, handshaken) = mpsc::channel::<()>();
    let (sent, received) = mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let tcp = listener.accept().unwrap().0;
        tcp.set_nodelay(true).unwrap();
        let stream: Box<dyn Stream> = if tls {
            let session = rustls::ServerConnection::new(server_tls).unwrap();
            Box::new(rustls::StreamOwned::new(session, tcp))
        } else {
            Box::new(tcp)
        };
        let mut server = tungstenite::accept(stream).unwrap();
        // Not together with the end of the handshake, which is read by now.
        handshaken.recv().unwrap();
        before(&mut server);
        server.flush().unwrap();
        sent.send(()).unwrap();
        meanwhile(server);
    });

    let runtime = current_thread();
    let socket = TcpStream::connect(("127.0.0.1", port)).unwrap();
    socket.set_nonblocking(true).unwrap();
    let tcp = socket.try_clone().unwrap();
    let url = format!("{}://localhost:{port}/", if tls { "wss" } else { "ws" });
    let (write_half, mut ws_read) = runtime.block_on(async {
        let tcp = Socket::new(tokio::net::TcpStream::from_std(tcp).unwrap());
        let connector = Connector::Rustls(client_tls);
        let opened =
            tokio_tungstenite::client_async_tls_with_config(&url, tcp, None, Some(connector)).await;
        split(opened.unwrap().0)
    });
    connected.send(()).unwrap();
    received.recv().unwrap();
    socket.shutdown(Shutdown::Write).unwrap();

    let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
    let client = WebSocketClient::with_reconnection_config(config, ReconnectionConfig::default());
    // Messages are accepted from here on.
    assert!(client.stream.authenticated(serde_json::Value::Null, Vec::new()));
    client.stream_receiver().try_receive().expect("Authenticated");
    let stop = Stop::new(Arc::clone(&client.shutdown_requested), Arc::clone(&client.shutdown_notify));
    let (ended, after) = runtime.block_on(async {
        let queue = || {
            let (write_tx, write_rx) = write_queue(0);
            (write_tx, write_rx, ())
        };
        let (mut write_failed, ()) = client.start_writer_task(write_half, queue).await;
        let started = Instant::now();
        let ended = async {
            match first {
                First::Frame => dispatch_after_failed_write(&client, &stop, &mut ws_read).await,
                First::Pong => dispatch(&client, &stop, &mut ws_read, &HealthCheckConfig::disabled(), &mut write_failed).await,
            }
        };
        (timeout(Duration::from_secs(10), ended).await, started.elapsed())
    });
    assert!(matches!(ended, Ok(Ended::Lost(_))), "still running, or replaced");
    let items = std::iter::from_fn(|| client.stream_receiver().try_receive()).collect();
    drop((ws_read, client, socket, runtime));
    server.join().unwrap();
    Outcome { items, after }
}

impl Outcome {
    /// As lost, by the failed write or by the read that ended it: which one is
    /// found first is a race.
    fn assert_lost(&self) {
        let events = self.events();
        let [ConnectionEvent::Error(info), ConnectionEvent::Disconnected { .. }] = events[..] else {
            panic!("{events:?}");
        };
        let expected = ["WebSocket write error: ", "WebSocket error: "];
        assert!(expected.iter().any(|start| info.message.starts_with(start)), "{info:?}");
        self.assert_failed(ErrorKind::Network, &info.message);
    }
}

fn ping(server: &mut Server) {
    server.write(Message::Ping("p".into())).unwrap();
}

/// Four times: with TLS or without, whichever write fails first.
fn each(scenario: impl Fn(bool, First)) {
    for tls in [false, true] {
        for first in [First::Frame, First::Pong] {
            println!("tls: {tls}, first: {first:?}");
            scenario(tls, first);
        }
    }
}

#[test]
fn a_ping_before_the_close_does_not_hide_it() {
    each(|tls, first| {
        // Two: once a write has failed, the next must not fail the read either.
        let ping_and_close = |server: &mut Server| {
            ping(server);
            ping(server);
            server.close(Some(CloseFrame { code: 1000.into(), reason: "bye".into() })).unwrap();
        };
        unwritable(tls, first, ping_and_close, drop).assert_closed_by_server();
    });
}

/// There is a frame to read every time, so the failed write must not wait for
/// a moment without one. Many are there from the start: how long the socket
/// then goes without a pause depends on the system.
#[test]
fn a_server_that_keeps_sending_does_not_hide_a_failed_pong() {
    const ARRIVED: usize = 3000;
    for tls in [false, true] {
        let (gone, was_gone) = mpsc::channel();
        let ping_and_data = |server: &mut Server| {
            ping(server);
            for _ in 0..ARRIVED {
                server.write(Message::Text(r#"{"event":"data"}"#.into())).unwrap();
            }
        };
        let outcome = unwritable(tls, First::Pong, ping_and_data, move |mut server| {
            let until = Instant::now() + Duration::from_secs(5);
            let mut sending = true;
            // Written many at a time: faster than they are read.
            while sending && Instant::now() < until {
                sending = server.write(Message::Text(r#"{"event":"data"}"#.into())).is_ok();
            }
            gone.send(!sending).unwrap();
        });
        outcome.assert_lost();
        assert!(outcome.after < WRITE_FAILURE_DRAIN_TIME * 3, "tls: {tls}, {:?}", outcome.after);
        assert!(outcome.messages() < ARRIVED / 2, "tls: {tls}, {}", outcome.messages());
        assert!(was_gone.recv().unwrap(), "tls: {tls}: the server had stopped sending");
    }
}

#[test]
fn a_failed_pong_with_nothing_behind_it_is_reported_after_the_time_limit() {
    for tls in [false, true] {
        let (done, wait) = mpsc::channel::<()>();
        let outcome = unwritable(tls, First::Pong, ping, move |server| {
            // Open until well after the limit.
            let _ = wait.recv_timeout(WRITE_FAILURE_DRAIN_TIME * 4);
            drop(server);
        });
        drop(done);
        outcome.assert_lost();
        assert!(outcome.after >= WRITE_FAILURE_DRAIN_TIME, "tls: {tls}, {:?}", outcome.after);
        assert!(outcome.after < WRITE_FAILURE_DRAIN_TIME * 3, "tls: {tls}, {:?}", outcome.after);
    }
}

#[test]
fn a_failed_pong_on_a_connection_that_is_gone_is_reported_at_once() {
    for tls in [false, true] {
        let outcome = unwritable(tls, First::Pong, ping, drop);
        outcome.assert_lost();
        assert!(outcome.after < WRITE_FAILURE_DRAIN_TIME, "tls: {tls}, {:?}", outcome.after);
    }
}

/// A failed write or a heartbeat timeout seen just as `reconnect()` replaces
/// the connection is followed by another one; once the client is being closed,
/// it is not (#607). The other ways to lose a connection are in
/// `closing_tests`.
#[test]
fn a_failed_write_or_heartbeat_timeout_racing_reconnect_is_not_final() {
    for heartbeat in [false, true] {
        for closing in [false, true] {
            let runtime = current_thread();
            let Connection { client, stop, mut ws_read, _sink, socket: _socket, server: _server } =
                Connection::open(&runtime);
            let (reached, resume) = stop.flags_read.arm();
            let (racing, shutdown) = (Arc::clone(&stop), Arc::clone(&client.shutdown_requested));
            let race = std::thread::spawn(move || {
                reached.recv_timeout(Duration::from_secs(10)).expect("the loss is seen");
                racing.replace();
                shutdown.store(closing, std::sync::atomic::Ordering::SeqCst);
                resume.send(()).expect("held");
            });
            let ended = runtime.block_on(async {
                let limit = Duration::from_secs(10);
                if heartbeat {
                    let health = HealthCheckConfig {
                        enabled: true,
                        heartbeat_timeout: Duration::from_millis(100),
                        ..HealthCheckConfig::default()
                    };
                    let (_running, mut write_failed) = oneshot::channel();
                    let ended = dispatch(&client, &stop, &mut ws_read, &health, &mut write_failed);
                    timeout(limit, ended).await
                } else {
                    timeout(limit, dispatch_after_failed_write(&client, &stop, &mut ws_read)).await
                }
            });
            race.join().unwrap();

            let case = format!("heartbeat: {heartbeat}, closing: {closing}");
            assert!(matches!(ended, Ok(Ended::Lost(_))), "{case}: still running, or replaced");
            let items: Vec<_> =
                std::iter::from_fn(|| client.stream_receiver().try_receive()).collect();
            let [StreamItem::Event(first), StreamItem::Event(ConnectionEvent::Disconnected { will_reconnect, .. })] =
                &items[..]
            else {
                panic!("{case}: {items:?}");
            };
            assert_eq!(matches!(first, ConnectionEvent::HeartbeatTimeout { .. }), heartbeat, "{case}");
            assert_eq!(*will_reconnect, !closing, "{case}");
        }
    }
}

/// The ack of a subscription cancelled meanwhile is delivered once its
/// `unsubscribe` is queued, also when that has to wait for room: whoever reads
/// the ack finds nothing left to send (#570).
#[test]
fn an_ack_is_delivered_after_the_cancel_it_calls_for() {
    let ack = r#"{"event":"subscribed","data":{"id":"A","channel":"trades","symbol":"2330"}}"#;
    for ack in [Message::Text(ack.into()), Message::Binary(ack.into())] {
        assert_cancel_queued_before_delivery(ack);
    }
}

fn assert_cancel_queued_before_delivery(ack: Message) {
    let runtime = current_thread();
    let mut connection = Connection::open(&runtime);
    let bytes = 2 + ack.len();
    connection.server.send(ack).unwrap();
    connection.arrived(bytes);
    let Connection { client, stop, mut ws_read, _sink, socket, server: _server } = connection;
    let request = crate::models::SubscribeRequest::new(crate::models::Channel::Trades, "2330");
    let key = request.key();
    client.subscriptions.subscribe(request);
    assert_eq!(client.subscriptions.resolve_unsubscribe(&key), None, "cancelled once acked");
    let (sender, mut queue) = tokio::sync::mpsc::channel(1);
    sender.try_send("fills the queue".to_string()).unwrap();

    runtime.block_on(async {
        *client.write_tx.lock().await = Some(sender);
        let health = HealthCheckConfig::disabled();
        let (_running, mut write_failed) = oneshot::channel();
        let mut running =
            std::pin::pin!(dispatch(&client, &stop, &mut ws_read, &health, &mut write_failed));
        let delivered = || client.stream_receiver().try_receive();
        let deadline = Instant::now() + Duration::from_secs(5);

        // The poll that takes the ack out of the socket goes on until it waits.
        while socket.peek(&mut [0]).is_ok() {
            assert!(Instant::now() < deadline, "the ack is not read");
            assert!(running.as_mut().now_or_never().is_none());
            assert!(delivered().is_none(), "delivered before its cancel is queued");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }

        assert_eq!(queue.try_recv().as_deref(), Ok("fills the queue"));
        let item = loop {
            assert!(running.as_mut().now_or_never().is_none());
            if let Some(item) = delivered() {
                break item;
            }
            assert!(Instant::now() < deadline, "the ack is not delivered");
            tokio::time::sleep(Duration::from_millis(1)).await;
        };
        assert!(matches!(&item, StreamItem::Message(ack) if ack.event == "subscribed"), "{item:?}");
        assert_eq!(queue.try_recv().as_deref(), Ok(r#"{"event":"unsubscribe","data":{"id":"A"}}"#));
    });
}

/// A loss waits for the reconnect policy, which something else has locked.
/// `disconnect()` or `reconnect()` called meanwhile is seen: whoever told the
/// task to stop reports the end, not this (#570).
#[test]
fn a_loss_is_not_reported_if_told_to_stop_while_waiting_for_the_policy() {
    for stopped in [None, Some("disconnect"), Some("reconnect")] {
        let runtime = current_thread();
        let mut connection = Connection::open(&runtime);
        connection.close();
        connection.arrived(7);
        let Connection { client, stop, mut ws_read, _sink, socket, server: _server } = connection;

        runtime.block_on(async {
            let policy = client.reconnection.lock().await;
            let health = HealthCheckConfig::disabled();
            let (_running, mut write_failed) = oneshot::channel();
            let mut running =
                std::pin::pin!(dispatch(&client, &stop, &mut ws_read, &health, &mut write_failed));
            // The poll that takes the Close out of the socket goes on until it
            // waits for the policy.
            let deadline = Instant::now() + Duration::from_secs(5);
            while socket.peek(&mut [0]).is_ok() {
                assert!(Instant::now() < deadline, "the Close is not read");
                assert!(running.as_mut().now_or_never().is_none());
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            match stopped {
                Some("disconnect") => {
                    client.shutdown_requested.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                Some(_) => stop.replace(),
                None => {}
            }
            assert!(running.as_mut().now_or_never().is_none(), "did not wait for the policy");
            drop(policy);

            let ended = timeout(Duration::from_secs(10), running).await;
            let Ok(Ended::Lost(after)) = ended else { panic!("still running, or replaced") };
            let expected = if stopped.is_some() { After::Stopped } else { After::Final };
            assert_eq!(after, expected, "{stopped:?}");
        });
        let reported = client.stream_receiver().try_receive();
        assert_eq!(reported.is_none(), stopped.is_some(), "{stopped:?}: {reported:?}");
    }
}

/// The read ends without a Close: not to be taken for the server's (#570). A
/// socket that breaks off fails the read instead, so the loop is made to see
/// this by reading the server's Close before it starts.
#[test]
fn a_connection_that_ends_without_a_close_is_a_network_loss() {
    let runtime = current_thread();
    let mut connection = Connection::open(&runtime);
    connection.close();
    connection.arrived(7);
    let Connection { client, stop, mut ws_read, mut _sink, socket: _socket, mut server } = connection;
    let ended = runtime.block_on(async {
        let close = ws_read.next().await;
        assert!(matches!(close, Some(Ok(Message::Close(_)))), "{close:?}");
        // The answer is read: left unread it resets the connection, which on
        // Windows fails the next read instead of ending it.
        _sink.flush().await.unwrap();
        while server.read().is_ok() {}
        drop(server);
        let (_running, mut write_failed) = oneshot::channel();
        let health = HealthCheckConfig::disabled();
        let ended = dispatch(&client, &stop, &mut ws_read, &health, &mut write_failed);
        timeout(Duration::from_secs(10), ended).await
    });

    assert!(matches!(ended, Ok(Ended::Lost(_))), "still running, or replaced");
    let items: Vec<_> = std::iter::from_fn(|| client.stream_receiver().try_receive()).collect();
    let [StreamItem::Event(event)] = &items[..] else { panic!("{items:?}") };
    let lost = ConnectionEvent::Disconnected {
        code: None,
        reason: "Connection closed".to_string(),
        intent: DisconnectIntent::Network,
        will_reconnect: true,
    };
    assert_eq!(event, &lost);
}
