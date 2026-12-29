//! A graceful close, on either client, sends what was queued before it and
//! only then its Close frame, and stays within its limits when the server
//! does not answer (#478).

#![cfg(feature = "tokio-comp")]

#[path = "common/pki.rs"]
mod pki;

use futures_util::FutureExt;
use marketdata_core::websocket::channels::StockSubscription;
use marketdata_core::websocket::{HealthCheckConfig, ReconnectionConfig};
use marketdata_core::{aio, AuthRequest, Channel, ConnectionConfig, TlsConfig, WebSocketClient};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::Message;

/// Longest any step may take before the test fails.
const WAIT: Duration = Duration::from_secs(20);

/// What a close may take on top of its limit on a busy machine.
const SLACK: Duration = Duration::from_secs(2);

/// How long the sync client waits for the server to answer its Close.
const ACK: Duration = Duration::from_secs(2);

/// Fewer than the outbound queue holds.
const FRAMES: usize = 50;

/// More than the socket buffers of both ends hold.
const BIG: usize = 32 * 1024 * 1024;

/// What the server does with each connection, once it is authenticated.
#[derive(Debug, Clone, Copy, Default)]
struct Behaviour {
    /// Send data without pause until the client's Close, or, never answering
    /// that, until the connection is gone.
    pushes: bool,
    /// Once `hold` fires, stop sending and go on not reading for this long.
    silence: Option<Duration>,
    /// Take this long over each frame received.
    per_frame: Duration,
    /// Wait this long before answering the Close; `None`: never answer, and
    /// keep the connection.
    answers_after: Option<Duration>,
}

const QUIET: Behaviour =
    Behaviour { pushes: false, silence: None, per_frame: Duration::ZERO, answers_after: Some(Duration::ZERO) };

/// What a connection received.
#[derive(Debug)]
struct Received {
    symbols: Vec<String>,
    /// What ended it: `Close`, or the read error.
    end: String,
    /// Whether the client still had its socket open when the answer was due.
    waited: bool,
}

/// Serves every connection with `behaviour`, reporting each as it ends. With
/// `hold`, nothing after the auth frame is read until it fires.
fn server(behaviour: Behaviour, hold: Option<mpsc::Receiver<()>>) -> (String, mpsc::Receiver<Received>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("ws://{}", listener.local_addr().expect("addr"));
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut hold = hold;
        for tcp in listener.incoming() {
            let (tcp, tx, hold) = (tcp.expect("accept"), tx.clone(), hold.take());
            thread::spawn(move || serve(tcp, behaviour, hold, &tx));
        }
    });
    (url, rx)
}

fn serve(tcp: TcpStream, behaviour: Behaviour, hold: Option<mpsc::Receiver<()>>, tx: &mpsc::Sender<Received>) {
    let raw = tcp.try_clone().expect("clone");
    let limits = WebSocketConfig::default().max_message_size(None).max_frame_size(None);
    let mut ws = tungstenite::accept_with_config(tcp, Some(limits)).expect("handshake");
    let _ = ws.read(); // auth
    ws.send(Message::Text(r#"{"event":"authenticated"}"#.into())).expect("authenticated");
    let closing = Arc::new(AtomicBool::new(false));
    if behaviour.pushes {
        // Few enough for the client to be done with them when they stop.
        let every = Duration::from_micros(if behaviour.silence.is_some() { 5000 } else { 50 });
        push_data(raw.try_clone().expect("clone"), Arc::clone(&closing), every);
    }
    if let Some(hold) = hold {
        let _ = hold.recv();
    }
    if let Some(silence) = behaviour.silence {
        closing.store(true, Ordering::SeqCst);
        thread::sleep(silence);
    }
    let mut symbols = Vec::new();
    let end = loop {
        match ws.read() {
            // The health check's probe, left unanswered.
            Ok(Message::Text(text)) if text.contains(r#""event":"ping""#) => {}
            Ok(Message::Text(text)) => {
                symbols.push(symbol_of(&text));
                thread::sleep(behaviour.per_frame);
            }
            Ok(Message::Close(_)) => break "Close".to_string(),
            Ok(_) => {}
            Err(e) => break e.to_string(),
        }
    };
    closing.store(behaviour.answers_after.is_some(), Ordering::SeqCst);
    thread::sleep(behaviour.answers_after.unwrap_or_default());
    raw.set_nonblocking(true).expect("nonblocking");
    let waited = raw.peek(&mut [0]).is_err_and(|e| e.kind() == ErrorKind::WouldBlock);
    raw.set_nonblocking(false).expect("blocking");
    let _ = tx.send(Received { symbols, end, waited });
    if behaviour.answers_after.is_some() {
        let _ = ws.flush();
    } else {
        std::mem::forget(ws);
    }
}

/// Write `data` frames past `tungstenite`, which is busy reading.
fn push_data(mut tcp: TcpStream, stop: Arc<AtomicBool>, every: Duration) {
    let body = br#"{"event":"data","channel":"trades","id":"x","data":{"symbol":"2330","price":1}}"#;
    let mut frame = vec![0x81, u8::try_from(body.len()).expect("a short frame")];
    frame.extend_from_slice(body);
    thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) && tcp.write_all(&frame).is_ok() {
            thread::sleep(every);
        }
    });
}

fn symbol_of(text: &str) -> String {
    let frame: serde_json::Value = serde_json::from_str(text).expect("json");
    frame["data"]["symbol"].as_str().expect("symbol").to_string()
}

fn config(url: &str) -> ConnectionConfig {
    ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"))
}

fn trades(symbol: impl Into<String>) -> StockSubscription {
    StockSubscription::new(Channel::Trades, symbol.into())
}

/// All of the queued frames arrived, in order, and then the Close.
fn assert_all_arrived(received: &mpsc::Receiver<Received>, round: usize) {
    let received = received.recv_timeout(WAIT).expect("the connection ended");
    let expected: Vec<_> = (0..FRAMES).map(|i| format!("s{i}")).collect();
    assert_eq!(received.symbols, expected, "round {round}, ended by {}", received.end);
    assert_eq!(received.end, "Close", "round {round}");
}

mod aio_client {
    use super::*;

    async fn sends_everything(behaviour: Behaviour, rounds: usize) {
        for round in 0..rounds {
            let (url, received) = server(behaviour, None);
            let client = aio::WebSocketClient::new(config(&url));
            client.connect().await.expect("connect");
            for i in 0..FRAMES {
                client.subscribe(trades(format!("s{i}"))).await.expect("subscribe");
            }
            client.disconnect().await.expect("disconnect");
            assert_all_arrived(&received, round);
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_sends_everything_queued_first() {
        sends_everything(QUIET, 50).await;
    }

    #[tokio::test]
    async fn disconnect_sends_everything_queued_first_on_one_thread() {
        sends_everything(QUIET, 20).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_sends_everything_to_a_busy_server() {
        sends_everything(Behaviour { pushes: true, per_frame: Duration::from_micros(500), ..QUIET }, 20).await;
    }

    /// The queue is full and the server not reading when `disconnect()` is
    /// called; it reads on before the timeout. The calls waiting for room get
    /// it, and are sent. A subscription is recorded once its call has found the
    /// client open, right before it is queued: one that has not is refused.
    #[tokio::test(flavor = "multi_thread")]
    async fn calls_waiting_for_room_are_sent_once_the_server_reads() {
        const CALLERS: usize = 80;
        let (read, hold) = mpsc::channel();
        let (url, received) = server(QUIET, Some(hold));
        let client = Arc::new(aio::WebSocketClient::new(config(&url)));
        client.connect().await.expect("connect");
        client.subscribe(trades("x".repeat(BIG))).await.expect("queued");
        let calls: Vec<_> = (0..CALLERS)
            .map(|i| {
                let client = Arc::clone(&client);
                tokio::spawn(async move { client.subscribe(trades(format!("s{i}"))).await })
            })
            .collect();
        let deadline = Instant::now() + WAIT;
        while client.subscription_count() < 1 + CALLERS {
            assert!(Instant::now() < deadline, "{} calls begun", client.subscription_count());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(calls.iter().any(|call| !call.is_finished()), "the queue is not full");

        let closing = tokio::spawn({
            let client = Arc::clone(&client);
            async move { client.disconnect().await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!closing.is_finished());
        read.send(()).expect("server");

        for call in calls {
            tokio::time::timeout(WAIT, call).await.expect("still waiting").expect("call").expect("subscribe");
        }
        tokio::time::timeout(WAIT, closing).await.expect("still closing").expect("call").expect("disconnect");
        let received = received.recv_timeout(WAIT).expect("the connection ended");
        assert_eq!(received.symbols.len(), 1 + CALLERS);
        assert_eq!(received.end, "Close");
    }

    /// A `disconnect()` given up while it waits for the queue to be sent
    /// closes the socket, also in the middle of a write.
    #[tokio::test(flavor = "multi_thread")]
    async fn giving_up_while_the_queue_is_sent_closes_the_socket() {
        let (read, hold) = mpsc::channel();
        let (url, received) = server(QUIET, Some(hold));
        let client = aio::WebSocketClient::new(config(&url));
        client.connect().await.expect("connect");
        client.subscribe(trades("x".repeat(BIG))).await.expect("queued");
        tokio::time::timeout(Duration::from_millis(300), client.disconnect())
            .await
            .expect_err("the server is not reading");
        read.send(()).expect("server");
        // The client is kept: it is not its drop that closes the socket.
        let received = received.recv_timeout(WAIT).expect("the socket is still open");
        assert_ne!(received.end, "Close");
        assert!(received.symbols.is_empty(), "the whole frame arrived");
        client.disconnect().await.expect("disconnect");
    }

    /// The server falls silent, and does not read, for longer than the health
    /// check allows. It does so only once `disconnect()` has begun, however
    /// long queueing took: it can then no longer be probed, and is not to be
    /// taken for dead.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_health_check_does_not_cut_the_queue_off() {
        const LIMIT: Duration = Duration::from_secs(1);
        let mut probe = HealthCheckConfig::default();
        probe.probe_enabled = true;
        probe.idle_probe_after = Some(LIMIT * 4 / 5);
        probe.probe_timeout = Some(LIMIT / 5);
        let mut passive = HealthCheckConfig::default();
        passive.heartbeat_timeout = LIMIT;
        for health in [probe, passive] {
            let (fall_silent, hold) = mpsc::channel();
            let behaviour = Behaviour { pushes: true, silence: Some(LIMIT * 3 / 2), ..QUIET };
            let (url, received) = server(behaviour, Some(hold));
            let client =
                aio::WebSocketClient::with_full_config(config(&url), ReconnectionConfig::disabled(), health);
            client.connect().await.expect("connect");
            // Still being sent when the server reads again: a server that does
            // not read takes far less.
            client.subscribe(trades("x".repeat(BIG / 4))).await.expect("queued");
            for i in 1..FRAMES {
                client.subscribe(trades(format!("s{i}"))).await.expect("subscribe");
            }

            let mut closing = std::pin::pin!(client.shutdown_with_timeout(WAIT));
            // The first poll tells the client to stop.
            assert!(closing.as_mut().now_or_never().is_none(), "nothing left to send");
            fall_silent.send(()).expect("server");
            closing.await.expect("shutdown");
            let received = received.recv_timeout(WAIT).expect("the connection ended");
            assert_eq!((received.symbols.len(), received.end.as_str()), (FRAMES, "Close"));
        }
    }

    /// The server reads, but not fast enough: the timeout still ends it.
    /// It starts reading only once the timeout runs, however long queueing took:
    /// it could otherwise have read most of the queue by then.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_queue_too_long_for_the_timeout_is_cut_off() {
        let limit = Duration::from_secs(1);
        let (read, hold) = mpsc::channel();
        let behaviour = Behaviour { per_frame: Duration::from_millis(200), ..QUIET };
        let (url, received) = server(behaviour, Some(hold));
        let client = aio::WebSocketClient::new(config(&url));
        client.connect().await.expect("connect");
        let padding = "x".repeat(1024 * 1024);
        for i in 0..FRAMES {
            client.subscribe(trades(format!("s{i}-{padding}"))).await.expect("subscribe");
        }
        let at = Instant::now();
        let mut closing = std::pin::pin!(client.shutdown_with_timeout(limit));
        // The first poll starts the timeout.
        assert!(closing.as_mut().now_or_never().is_none(), "nothing left to send");
        read.send(()).expect("server");
        closing.await.expect("shutdown");
        assert!(at.elapsed() < limit + SLACK, "{:?}", at.elapsed());
        let received = received.recv_timeout(WAIT).expect("the connection ended");
        assert!(received.symbols.len() < FRAMES, "the server was fast enough");
    }
}

mod sync_client {
    use super::*;

    const SILENT: Behaviour = Behaviour { answers_after: None, ..QUIET };

    fn connected(url: &str) -> Arc<WebSocketClient> {
        let client = WebSocketClient::new(config(url));
        client.connect().expect("connect");
        Arc::new(client)
    }

    /// Run `call` on its own thread and return how long it took, failing if
    /// that is longer than `limit`.
    fn within(limit: Duration, what: &str, call: impl FnOnce() + Send + 'static) -> Duration {
        let (tx, rx) = mpsc::channel();
        let at = Instant::now();
        thread::spawn(move || {
            call();
            let _ = tx.send(at.elapsed());
        });
        rx.recv_timeout(limit).unwrap_or_else(|_| panic!("{what} did not return within {limit:?}"))
    }

    fn sends_everything(behaviour: Behaviour, rounds: usize) {
        for round in 0..rounds {
            let (url, received) = server(behaviour, None);
            let client = connected(&url);
            for i in 0..FRAMES {
                client.subscribe(trades(format!("s{i}"))).expect("subscribe");
            }
            client.disconnect().expect("disconnect");
            assert_all_arrived(&received, round);
        }
    }

    #[test]
    fn disconnect_sends_everything_queued_first() {
        sends_everything(QUIET, 10);
    }

    /// Closing the socket with data unread resets the connection, and on
    /// Linux the server then loses what it had not read yet.
    #[test]
    fn disconnect_sends_everything_to_a_busy_server() {
        let behaviour = Behaviour { pushes: true, per_frame: Duration::from_micros(500), ..QUIET };
        let workers: Vec<_> = (0..4).map(|_| thread::spawn(move || sends_everything(behaviour, 40))).collect();
        for worker in workers {
            worker.join().expect("rounds");
        }
    }

    /// Callers waiting for room when `disconnect()` is called: each one that
    /// returns `Ok` was sent, and none is refused, as the server reads on. As
    /// above, `disconnect()` comes once their subscriptions are recorded.
    #[test]
    fn calls_waiting_for_room_are_sent_once_the_server_reads() {
        const CALLERS: usize = 120;
        let (read, hold) = mpsc::channel();
        let (url, received) = server(QUIET, Some(hold));
        let client = connected(&url);
        client.subscribe(trades("x".repeat(BIG))).expect("queued");
        let calls: Vec<_> = (0..CALLERS)
            .map(|i| {
                let client = Arc::clone(&client);
                thread::spawn(move || client.subscribe(trades(format!("s{i}"))))
            })
            .collect();
        let deadline = Instant::now() + WAIT;
        while client.subscription_count() < 1 + CALLERS {
            assert!(Instant::now() < deadline, "{} calls begun", client.subscription_count());
            thread::sleep(Duration::from_millis(5));
        }
        // Recorded is not yet queued, and nothing tells when the calls are: one
        // that gets there more than a moment after the queue has run empty is
        // refused, as it should be. This gives them time to.
        thread::sleep(Duration::from_millis(800));
        assert!(calls.iter().any(|call| !call.is_finished()), "the queue is not full");
        let closing = Arc::clone(&client);
        let closed = thread::spawn(move || closing.disconnect());
        thread::sleep(Duration::from_millis(100));
        read.send(()).expect("server");

        for call in calls {
            call.join().expect("call").expect("subscribe");
        }
        closed.join().expect("call").expect("disconnect");
        let received = received.recv_timeout(WAIT).expect("the connection ended");
        assert_eq!(received.symbols.len(), 1 + CALLERS);
        assert_eq!(received.end, "Close");
    }

    #[test]
    fn disconnect_waits_for_the_answer_to_its_close() {
        let answer = Duration::from_millis(300);
        let (url, received) = server(Behaviour { answers_after: Some(answer), ..QUIET }, None);
        let client = connected(&url);
        // Until the client is waiting for the server to send something.
        thread::sleep(Duration::from_millis(50));
        let took = within(WAIT, "disconnect()", move || client.disconnect().expect("disconnect"));
        let received = received.recv_timeout(WAIT).expect("the connection ended");
        assert_eq!(received.end, "Close");
        assert!(received.waited, "the client closed its socket without the answer");
        assert!((answer..answer + SLACK).contains(&took), "{took:?}");
    }

    /// Everything that waits for the connection to end does so for at most
    /// [`ACK`] on a server that never answers, whether or not it goes on
    /// sending.
    #[test]
    fn closing_on_a_server_that_never_answers_is_bounded() {
        type Close = fn(Arc<WebSocketClient>);
        let closes: [(&str, Close); 4] = [
            ("disconnect()", |client| client.disconnect().expect("disconnect")),
            ("reconnect()", |client| {
                client.reconnect().expect("reconnect");
                client.force_close().expect("force_close");
            }),
            ("drop", drop),
            // The first one leaves the supervisor waiting; so does the drop.
            ("shutdown_with_timeout(0), then drop", |client| {
                client.shutdown_with_timeout(Duration::ZERO).expect("shutdown");
            }),
        ];
        let running: Vec<_> = [false, true]
            .into_iter()
            .flat_map(|pushes| closes.map(|(what, close)| (pushes, what, close)))
            .map(|(pushes, what, close)| {
                thread::spawn(move || {
                    let (url, _received) = server(Behaviour { pushes, ..SILENT }, None);
                    let client = connected(&url);
                    within(ACK + SLACK, what, move || close(client));
                })
            })
            .collect();
        for case in running {
            case.join().expect("a close");
        }
    }

    /// Authenticates each connection, then sends one large frame a byte at a
    /// time: from the start, or once it has the client's Close.
    fn trickling_server(tls: Option<Arc<rustls::ServerConfig>>, from_the_start: bool) -> u16 {
        fn trickle(stream: impl Read + Write, from_the_start: bool) {
            let mut ws = tungstenite::accept(stream).expect("handshake");
            let _ = ws.read(); // auth
            ws.send(Message::Text(r#"{"event":"authenticated"}"#.into())).expect("authenticated");
            while !from_the_start && !matches!(ws.read(), Ok(Message::Close(_)) | Err(_)) {}
            let stream = ws.get_mut();
            let mut frame = vec![0x81, 127];
            frame.extend_from_slice(&10_000_000_u64.to_be_bytes());
            while stream.write_all(&frame).and_then(|()| stream.flush()).is_ok() {
                frame = vec![b'x'];
                thread::sleep(Duration::from_millis(10));
            }
        }
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        thread::spawn(move || {
            for tcp in listener.incoming() {
                let (tcp, tls) = (tcp.expect("accept"), tls.clone());
                thread::spawn(move || match tls {
                    Some(tls) => {
                        let session = rustls::ServerConnection::new(tls).expect("session");
                        trickle(rustls::StreamOwned::new(session, tcp), from_the_start);
                    }
                    None => trickle(tcp, from_the_start),
                });
            }
        });
        port
    }

    /// [`ACK`] holds in the middle of a frame too, one that would take the
    /// server a day to send.
    #[test]
    fn closing_during_an_endless_frame_is_bounded() {
        type Close = fn(WebSocketClient);
        let closes: [(&str, Close); 3] = [
            ("disconnect()", |client| client.disconnect().expect("disconnect")),
            ("reconnect()", |client| {
                client.reconnect().expect("reconnect");
                client.force_close().expect("force_close");
            }),
            ("drop", drop),
        ];
        let (ca, tls) = pki::pki("127.0.0.1");
        let mut running = Vec::new();
        for secure in [false, true] {
            for from_the_start in [false, true] {
                let port = trickling_server(secure.then(|| Arc::clone(&tls)), from_the_start);
                for (what, close) in closes {
                    let ca = ca.clone();
                    running.push(thread::spawn(move || {
                        let scheme = if secure { "wss" } else { "ws" };
                        let mut trust = TlsConfig::default();
                        trust.root_cert_pem = Some(ca);
                        let auth = AuthRequest::with_api_key("test-key");
                        let client = WebSocketClient::new(
                            ConnectionConfig::builder(format!("{scheme}://127.0.0.1:{port}"), auth)
                                .tls(trust)
                                .build(),
                        );
                        client.connect().expect("connect");
                        thread::sleep(Duration::from_millis(50));
                        let what = format!("{what} ({scheme}, from the start: {from_the_start})");
                        let took = within(WAIT, &what, move || close(client));
                        (what, took)
                    }));
                }
            }
        }
        let took: Vec<_> = running.into_iter().map(|case| case.join().expect("a close")).collect();
        assert!(took.iter().all(|(_, took)| *took < ACK + SLACK), "{took:#?}");
    }

    #[test]
    fn force_close_does_not_wait_for_the_answer() {
        let (url, received) = server(SILENT, None);
        let client = connected(&url);
        // On its own, and during a `disconnect()` that waits, which it ends.
        let closing = Arc::clone(&client);
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || tx.send(closing.disconnect()));
        assert_eq!(received.recv_timeout(WAIT).expect("a Close").end, "Close");
        let at = Instant::now();
        client.force_close().expect("force_close");
        assert!(at.elapsed() < Duration::from_millis(500), "{:?}", at.elapsed());
        rx.recv_timeout(Duration::from_secs(1)).expect("disconnect() goes on waiting").expect("disconnect");

        let client = connected(&url);
        let at = Instant::now();
        client.force_close().expect("force_close");
        assert!(at.elapsed() < Duration::from_millis(500), "{:?}", at.elapsed());
    }

    /// The thread that reads the stream may close the client, or drop it,
    /// while the supervisor it waits for is still delivering.
    #[test]
    fn closing_from_the_thread_that_reads_the_stream_returns() {
        for drops in [false, true] {
            let (url, _received) = server(Behaviour { pushes: true, ..SILENT }, None);
            let client = connected(&url);
            within(ACK + SLACK, "a close by the reader", move || {
                let stream = client.stream_receiver();
                while !matches!(stream.receive(), Ok(marketdata_core::StreamItem::Message(_))) {}
                if !drops {
                    client.disconnect().expect("disconnect");
                }
                drop(client);
                // It ends: nothing is left that could deliver.
                while stream.receive().is_ok() {}
            });
        }
    }
}
