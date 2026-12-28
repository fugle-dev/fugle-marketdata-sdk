//! The sync client connects and authenticates like the async one (#564).
//!
//! Each scenario runs against both clients:
//!
//! - a host name with several addresses is tried address by address (#526),
//!   and an IPv6 address in the URL works, with TLS too;
//! - a connection that fails, while authenticating or later, has the same
//!   `code`, `source_kind` and `is_retryable()`: `Network` where it was lost,
//!   `Protocol` where the server sent something invalid (#580);
//! - `auth_timeout` ends the wait whatever the server sends meanwhile: an
//!   unrelated frame, or one that arrives a byte at a time.

#![cfg(feature = "tokio-comp")]

use marketdata_core::tls::TlsConfig;
use marketdata_core::{
    error_code, AuthRequest, ConnectionConfig, ConnectionEvent, ErrorKind, MarketDataError, ReconnectionConfig,
    StreamItem, StreamReceiver,
};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};

const AUTH_TIMEOUT: Duration = Duration::from_secs(2);
/// How late a client may give up, on a busy machine. Less than an unrelated
/// frame near the end of `AUTH_TIMEOUT` used to add.
const SLACK: Duration = Duration::from_millis(1200);
/// Bounds everything that should not take long.
const WAIT: Duration = Duration::from_secs(10);

fn config(url: &str) -> ConnectionConfig {
    ConnectionConfig::builder(url, AuthRequest::with_api_key("test-key"))
        .connect_timeout(WAIT)
        .auth_timeout(AUTH_TIMEOUT)
        .proxy_config(marketdata_core::proxy::ProxyConfig::Disabled)
        .build()
}

/// What one client did with a server.
struct Outcome {
    client: &'static str,
    result: Result<(), MarketDataError>,
    elapsed: Duration,
    stream: Arc<StreamReceiver>,
    /// Keeps the connection open.
    _keep: Box<dyn std::any::Any>,
}

/// Connect each client to a server of its own: `server` returns its config.
fn both(server: impl Fn() -> ConnectionConfig) -> [Outcome; 2] {
    let sync = {
        let client = marketdata_core::WebSocketClient::with_reconnection_config(
            server(),
            ReconnectionConfig::disabled(),
        );
        let started = Instant::now();
        let result = client.connect();
        Outcome {
            client: "sync",
            result,
            elapsed: started.elapsed(),
            stream: client.stream_receiver(),
            _keep: Box::new(client),
        }
    };
    let aio = {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let client = {
            let _guard = runtime.enter();
            marketdata_core::aio::WebSocketClient::with_reconnection_config(
                server(),
                ReconnectionConfig::disabled(),
            )
        };
        let started = Instant::now();
        let result = runtime.block_on(client.connect());
        Outcome {
            client: "async",
            result,
            elapsed: started.elapsed(),
            stream: client.stream_receiver(),
            _keep: Box::new((client, runtime)),
        }
    };
    [sync, aio]
}

/// A server on `addr` that runs `serve` with its first connection, once
/// upgraded. Returns its port.
fn serve_on(addr: &str, serve: impl FnOnce(WebSocket<TcpStream>) + Send + 'static) -> u16 {
    let listener = TcpListener::bind(addr).unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        let (tcp, _) = listener.accept().unwrap();
        serve(tungstenite::accept(tcp).expect("upgrade"));
    });
    port
}

fn local(serve: impl FnOnce(WebSocket<TcpStream>) + Send + 'static) -> ConnectionConfig {
    config(&format!("ws://127.0.0.1:{}/", serve_on("127.0.0.1:0", serve)))
}

fn authenticate<S: Read + Write>(ws: &mut WebSocket<S>) {
    ws.read().expect("auth frame");
    ws.send(Message::Text(r#"{"event":"authenticated"}"#.into())).unwrap();
}

/// Accept the credentials and stay until the client goes away.
fn accept<S: Read + Write>(mut ws: WebSocket<S>) {
    authenticate(&mut ws);
    while ws.read().is_ok() {}
}

fn assert_connected(outcomes: [Outcome; 2]) {
    for Outcome { client, result, .. } in outcomes {
        assert!(result.is_ok(), "{client}: {result:?}");
    }
}

/// Whether this machine has an IPv6 loopback; some containers have none.
fn has_ipv6() -> bool {
    let has = TcpListener::bind("[::1]:0").is_ok();
    if !has {
        eprintln!("skipped: no IPv6 loopback");
    }
    has
}

/// Where `localhost` is `[::1, 127.0.0.1]`, a server that listens on only
/// one of them is reached all the same. Where it is only one address, as on
/// many Linux machines, this shows nothing.
#[test]
fn every_address_of_a_host_name_is_tried() {
    let addrs: Vec<_> = ("localhost", 0).to_socket_addrs().unwrap().collect();
    if !addrs.first().is_some_and(SocketAddr::is_ipv6) {
        eprintln!("not conclusive: localhost is {addrs:?}");
    }
    assert_connected(both(|| {
        config(&format!("ws://localhost:{}/", serve_on("127.0.0.1:0", accept)))
    }));
}

#[test]
fn an_ipv6_address_in_the_url_works() {
    if has_ipv6() {
        assert_connected(both(|| config(&format!("ws://[::1]:{}/", serve_on("[::1]:0", accept)))));
    }
}

/// A certificate for `names` and the PEM of the CA that signed it.
fn certificate(names: &[&str]) -> (Arc<rustls::ServerConfig>, String) {
    let ca_key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_pem = params.self_signed(&ca_key).unwrap().pem();
    let issuer = Issuer::new(params, ca_key);
    let key = KeyPair::generate().unwrap();
    let names: Vec<_> = names.iter().map(ToString::to_string).collect();
    let cert = CertificateParams::new(names).unwrap().signed_by(&key, &issuer).unwrap();
    let server = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![cert.der().clone()],
        rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
    )
    .unwrap();
    (Arc::new(server), ca_pem)
}

type TlsStream = rustls::StreamOwned<rustls::ServerConnection, TcpStream>;

/// [`both`] against a `wss://` server on `host`, with a certificate for
/// `names` from a CA the clients trust, that runs `serve` once upgraded.
fn both_with_tls(
    host: &str,
    names: &[&str],
    serve: impl FnOnce(WebSocket<TlsStream>) + Copy + Send + 'static,
) -> [Outcome; 2] {
    both_with_tls_stream(host, names, move |tls| {
        if let Ok(ws) = tungstenite::accept(tls) {
            serve(ws);
        }
    })
}

/// [`both_with_tls`], before the upgrade.
fn both_with_tls_stream(
    host: &str,
    names: &[&str],
    serve: impl FnOnce(TlsStream) + Copy + Send + 'static,
) -> [Outcome; 2] {
    let (server, ca_pem) = certificate(names);
    both(|| {
        let listener = TcpListener::bind(format!("{host}:0")).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = Arc::clone(&server);
        thread::spawn(move || {
            let (tcp, _) = listener.accept().unwrap();
            let session = rustls::ServerConnection::new(server).unwrap();
            serve(rustls::StreamOwned::new(session, tcp));
        });
        let mut config = config(&format!("wss://{host}:{port}/"));
        config.tls = TlsConfig::default();
        config.tls.root_cert_pem = Some(ca_pem.clone().into_bytes());
        config
    })
}

#[test]
fn an_ipv6_address_in_the_url_works_with_tls() {
    if has_ipv6() {
        assert_connected(both_with_tls("[::1]", &["::1"], accept));
    }
}

/// The address in the URL is the one the certificate has to be for.
#[test]
fn a_certificate_for_another_name_is_rejected_at_an_ipv6_address() {
    if !has_ipv6() {
        return;
    }
    let names = ["::2", "127.0.0.1", "localhost"];
    for Outcome { client, result, .. } in both_with_tls("[::1]", &names, accept) {
        let err = result.expect_err(client);
        assert_eq!(err.info().code, error_code::TLS_CERTIFICATE, "{client}: {err:?}");
        assert!(err.to_string().contains("not valid for name"), "{client}: {err}");
    }
}

/// `connect()` failed. Returns the two messages.
fn assert_failed_alike(outcomes: [Outcome; 2], kind: ErrorKind, retryable: bool) -> [String; 2] {
    outcomes.map(|Outcome { client, result, .. }| {
        let err = result.expect_err(client);
        assert_eq!(
            (err.info().code, err.source_kind(), err.is_retryable()),
            (error_code::WEBSOCKET, kind, retryable),
            "{client}: {err:?}"
        );
        err.to_string()
    })
}

/// The server resets the connection while the client waits for its answer.
#[test]
fn a_connection_reset_during_auth_is_the_same_error() {
    let outcomes = both(|| {
        local(|mut ws| {
            // Closing a socket with unread data in it sends a reset.
            ws.get_mut().peek(&mut [0]).unwrap();
        })
    });
    assert_failed_alike(outcomes, ErrorKind::Network, true);
}

/// When a server does what a test is about.
#[derive(Debug, Clone, Copy)]
enum When {
    /// `connect()` waits for the answer to its credentials.
    Authenticating,
    Connected,
}

impl When {
    const ALL: [Self; 2] = [Self::Authenticating, Self::Connected];

    fn wait<S: Read + Write>(self, ws: &mut WebSocket<S>) {
        match self {
            Self::Authenticating => drop(ws.read().expect("auth frame")),
            Self::Connected => authenticate(ws),
        }
    }
}

/// The connection failed at `when`: `connect()` did, or it was reported as an
/// `Error` event.
///
/// Returns the two messages.
fn assert_failed_at(
    when: When,
    what: &str,
    outcomes: [Outcome; 2],
    kind: ErrorKind,
) -> [String; 2] {
    outcomes.map(|Outcome { client, result, stream, _keep, .. }| {
        if let When::Authenticating = when {
            let err = result.expect_err(client);
            assert_eq!(
                (err.info().code, err.source_kind(), err.is_retryable()),
                (error_code::WEBSOCKET, kind, kind == ErrorKind::Network),
                "{client}, {what}: {err:?}"
            );
            return err.to_string();
        }
        assert!(result.is_ok(), "{client}, {what}: {result:?}");
        let deadline = Instant::now() + WAIT;
        let error = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match stream.receive_timeout(left) {
                Ok(Some(StreamItem::Event(ConnectionEvent::Error(error)))) => break error,
                Ok(Some(_)) => {}
                other => panic!("{client}, {what}: {other:?}"),
            }
        };
        assert_eq!(
            (error.code, error.source_kind),
            (error_code::WEBSOCKET, kind),
            "{client}, {what}: {error:?}"
        );
        error.message
    })
}

/// Whether the client saw the connection end, not a reset or a TLS error:
/// those are `Network` too.
fn is_plain_end(message: &str) -> bool {
    message.contains("without closing handshake")
}

/// The server ends the connection without a Close frame, between two frames
/// or inside one: the network's fault, like a reset (#580).
#[test]
fn a_connection_that_ends_without_a_close_is_a_network_failure() {
    let starts: [(&str, &[u8]); 2] = [
        ("between frames", &[]),
        // The header of a text frame of 50 bytes, and the first of them.
        ("inside a frame", &[0x81, 50, b'{']),
    ];
    for when in When::ALL {
        for (what, sent) in starts {
            let outcomes = both(|| {
                local(move |mut ws| {
                    when.wait(&mut ws);
                    ws.get_mut().write_all(sent).unwrap();
                })
            });
            let messages = assert_failed_at(when, what, outcomes, ErrorKind::Network);
            assert!(messages.iter().all(|m| is_plain_end(m)), "{when:?}, {what}: {messages:?}");
        }
    }
}

/// With TLS it makes no difference whether the server ends the TLS session
/// first (`close_notify`) or the connection is cut off (#580).
#[test]
fn a_tls_connection_that_ends_without_a_close_is_a_network_failure() {
    for when in When::ALL {
        for close_notify in [false, true] {
            let outcomes = both_with_tls("127.0.0.1", &["127.0.0.1"], move |mut ws| {
                when.wait(&mut ws);
                if close_notify {
                    let tls = ws.get_mut();
                    tls.conn.send_close_notify();
                    tls.flush().unwrap();
                }
            });
            let what = if close_notify { "close_notify" } else { "cut off" };
            let messages = assert_failed_at(when, what, outcomes, ErrorKind::Network);
            assert!(
                messages.iter().all(|m| is_plain_end(m) == close_notify),
                "{when:?}, {what}: {messages:?}"
            );
        }
    }
}

/// What the server sent is wrong, and would be again: not the network's fault.
#[test]
fn an_invalid_frame_is_a_protocol_failure() {
    let frames: [(&str, &[u8]); 7] = [
        ("reserved opcode", &[0x83, 0]),
        ("reserved bit", &[0xc1, 0]),
        ("masked", &[0x82, 0x80, 1, 2, 3, 4]),
        ("a continuation of nothing", &[0x80, 0]),
        ("a ping in fragments", &[0x09, 0]),
        // The header of a binary frame of 1 GiB; none of it follows.
        ("over the size limit", &[0x82, 127, 0, 0, 0, 0, 0x40, 0, 0, 0]),
        ("text that is not UTF-8", &[0x81, 1, 0xff]),
    ];
    for when in When::ALL {
        for (what, frame) in frames {
            let outcomes = both(|| {
                local(move |mut ws| {
                    when.wait(&mut ws);
                    ws.get_mut().write_all(frame).unwrap();
                    // Until the client gives up on the connection.
                    while ws.read().is_ok() {}
                })
            });
            assert_failed_at(when, what, outcomes, ErrorKind::Protocol);
        }
    }
}

/// All of the upgrade request: data left unread turns the end into a reset.
fn read_upgrade_request(stream: &mut impl Read) {
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        request.push(byte[0]);
    }
}

/// A server that runs `serve` with its first connection, not upgraded.
fn raw(serve: impl FnOnce(TcpStream) + Send + 'static) -> ConnectionConfig {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || serve(listener.accept().unwrap().0));
    config(&format!("ws://127.0.0.1:{port}/"))
}

/// A server that answers the upgrade request with `answer`, then ends the
/// connection.
fn answer_upgrade(answer: &'static [u8]) -> ConnectionConfig {
    raw(move |mut tcp| {
        read_upgrade_request(&mut tcp);
        tcp.write_all(answer).unwrap();
    })
}

/// An answer that is wrong stays wrong, also when the connection ends right
/// after it.
#[test]
fn an_invalid_upgrade_answer_is_a_protocol_failure() {
    for answer in [
        &b"this is not HTTP\r\n\r\n"[..],
        b"nor is this",
        b"HTTP/1.1 101 Switching Protocols\r\n\r\n",
        b"HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
          Sec-WebSocket-Accept: wrong\r\n\r\n",
    ] {
        assert_failed_alike(both(|| answer_upgrade(answer)), ErrorKind::Protocol, false);
    }
}

/// None of the answer to the upgrade request, or the start of a valid one.
const UNFINISHED_ANSWERS: [&[u8]; 2] = [b"", b"HTTP/1.1 101 Switch"];

/// [`is_plain_end`], before the connection is upgraded.
fn is_plain_end_of_upgrade(message: &str) -> bool {
    message.contains("Handshake not finished")
}

/// The server ends the connection before it has answered the upgrade: a lost
/// connection, as it is once upgraded (#580).
#[test]
fn a_connection_that_ends_during_the_upgrade_is_a_network_failure() {
    for answer in UNFINISHED_ANSWERS {
        let messages =
            assert_failed_alike(both(|| answer_upgrade(answer)), ErrorKind::Network, true);
        assert!(messages.iter().all(|m| is_plain_end_of_upgrade(m)), "{messages:?}");
    }
}

#[test]
fn a_connection_reset_during_the_upgrade_is_a_network_failure() {
    let outcomes = both(|| {
        raw(|tcp| {
            // Closing a socket with unread data in it sends a reset.
            tcp.peek(&mut [0]).unwrap();
        })
    });
    let messages = assert_failed_alike(outcomes, ErrorKind::Network, true);
    assert!(!messages.iter().any(|m| is_plain_end_of_upgrade(m)), "{messages:?}");
}

/// With and without the TLS `close_notify`, as once upgraded.
#[test]
fn a_tls_connection_that_ends_during_the_upgrade_is_a_network_failure() {
    for answer in UNFINISHED_ANSWERS {
        for close_notify in [false, true] {
            let outcomes = both_with_tls_stream("127.0.0.1", &["127.0.0.1"], move |mut tls| {
                read_upgrade_request(&mut tls);
                tls.write_all(answer).unwrap();
                if close_notify {
                    tls.conn.send_close_notify();
                }
                tls.flush().unwrap();
            });
            let messages = assert_failed_alike(outcomes, ErrorKind::Network, true);
            assert!(
                messages.iter().all(|m| is_plain_end_of_upgrade(m) == close_notify),
                "close_notify {close_notify}: {messages:?}"
            );
        }
    }
}

fn assert_timed_out_on_time(outcomes: [Outcome; 2]) {
    for Outcome { client, result, elapsed, .. } in outcomes {
        assert!(
            matches!(&result, Err(MarketDataError::TimeoutError { operation, .. })
                if operation == "WebSocket authentication"),
            "{client}: {result:?}"
        );
        assert!(elapsed >= AUTH_TIMEOUT, "{client} gave up early: {elapsed:?}");
        assert!(elapsed < AUTH_TIMEOUT + SLACK, "{client} gave up late: {elapsed:?}");
    }
}

#[test]
fn an_unrelated_frame_does_not_extend_auth_timeout() {
    assert_timed_out_on_time(both(|| {
        local(|mut ws| {
            ws.read().expect("auth frame");
            thread::sleep(AUTH_TIMEOUT * 9 / 10);
            let _ = ws.send(Message::Text(r#"{"event":"heartbeat","data":{"time":1}}"#.into()));
            while ws.read().is_ok() {}
        })
    }));
}

#[test]
fn a_frame_arriving_in_pieces_does_not_extend_auth_timeout() {
    assert_timed_out_on_time(both(|| {
        local(|mut ws| {
            ws.read().expect("auth frame");
            let tcp = ws.get_mut();
            // A text frame of 100 bytes, one every 50 ms: 5 s.
            let _ = tcp.write_all(&[0x81, 100]);
            for _ in 0..100 {
                thread::sleep(Duration::from_millis(50));
                if tcp.write_all(b" ").is_err() {
                    return;
                }
            }
        })
    }));
}

/// The limit is on authenticating, not on the connection.
#[test]
fn a_connection_outlives_auth_timeout() {
    let outcomes = both(|| {
        local(|mut ws| {
            authenticate(&mut ws);
            thread::sleep(AUTH_TIMEOUT + Duration::from_millis(300));
            ws.send(Message::Text(r#"{"event":"data","id":"late","data":{}}"#.into())).unwrap();
            while ws.read().is_ok() {}
        })
    });
    for Outcome { client, result, stream, _keep, .. } in outcomes {
        assert!(result.is_ok(), "{client}: {result:?}");
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match stream.receive_timeout(left) {
                Ok(Some(StreamItem::Message(m))) if m.event == "data" => break,
                Ok(Some(StreamItem::Message(_))) => {}
                Ok(Some(StreamItem::Event(e))) => {
                    assert!(!format!("{e:?}").starts_with("Disconnected"), "{client}: {e:?}");
                }
                other => panic!("{client}: {other:?}"),
            }
        }
    }
}
