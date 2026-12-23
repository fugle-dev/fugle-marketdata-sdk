//! WebSocket connections through an HTTP proxy, on the sync and async clients.

#[path = "common/proxy.rs"]
mod proxy_server;

use marketdata_core::proxy::ProxyConfig;
use marketdata_core::tls::TlsConfig;
use marketdata_core::websocket::{
    ConnectionConfig, ReconnectionConfig, StreamItem, StreamReceiver, WebSocketClient,
};
use marketdata_core::{AuthRequest, MarketDataError, WebSocketErrorKind};
use proxy_server::{Mode, TestProxy};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::Message;

/// `Basic` for `proxyuser:sekret#pass`.
const AUTHORIZATION: &str = "Basic cHJveHl1c2VyOnNla3JldCNwYXNz";
const USERINFO: &str = "proxyuser:sekret%23pass";

/// A WebSocket server that accepts any credential. The first `drops`
/// connections are cut right after authenticating.
fn ws_server(tls: Option<Arc<rustls::ServerConfig>>, drops: usize) -> u16 {
    fn serve<S: Read + Write>(stream: S, drop_after_auth: bool) {
        let Ok(mut ws) = tungstenite::accept(stream) else { return };
        if ws.read().is_err() {
            return;
        }
        let _ = ws.send(Message::Text(r#"{"event":"authenticated"}"#.into()));
        if drop_after_auth {
            thread::sleep(Duration::from_millis(100));
            return;
        }
        while ws.read().is_ok() {}
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for (index, tcp) in listener.incoming().flatten().enumerate() {
            let tls = tls.clone();
            thread::spawn(move || match tls {
                Some(config) => {
                    let Ok(session) = rustls::ServerConnection::new(config) else { return };
                    serve(rustls::StreamOwned::new(session, tcp), index < drops);
                }
                None => serve(tcp, index < drops),
            });
        }
    });
    port
}

/// A throwaway CA, as PEM, and a server certificate for `name` it signed.
fn pki(name: &str) -> (Vec<u8>, Arc<rustls::ServerConfig>) {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::new(ca_params, ca_key);
    let key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec![name.into()]).unwrap().signed_by(&key, &issuer).unwrap();
    let key = rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![leaf.der().clone()], key)
    .unwrap();
    (ca_cert.pem().into_bytes(), Arc::new(config))
}

fn through(proxy_url: String, no_proxy: Option<&str>) -> ProxyConfig {
    ProxyConfig::Vars {
        http: Some(proxy_url.clone()),
        https: Some(proxy_url),
        no_proxy: no_proxy.map(str::to_string),
    }
}

fn config(url: &str, proxy: ProxyConfig, connect_timeout: Duration) -> ConnectionConfig {
    ConnectionConfig::builder(url, AuthRequest::with_api_key("test-key"))
        .connect_timeout(connect_timeout)
        .proxy_config(proxy)
        .build()
}

fn default_config(url: &str, proxy: ProxyConfig) -> ConnectionConfig {
    config(url, proxy, Duration::from_secs(5))
}

/// Everything queued on the stream, as text.
fn drain(stream: &StreamReceiver) -> String {
    let mut text = String::new();
    while let Ok(Some(item)) = stream.receive_timeout(Duration::from_millis(200)) {
        if let StreamItem::Event(event) = item {
            text.push_str(&format!("{event:?}\n"));
        }
    }
    text
}

fn assert_no_secret(text: &str) {
    for secret in ["sekret", "proxyuser", "cHJveHl1c2Vy"] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
}

/// Every way of showing an error.
fn shown(error: &MarketDataError) -> String {
    format!("{error}\n{error:?}\n{:?}", error.info())
}

fn wait_for_connects(proxy: &TestProxy, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while proxy.lines().len() < count {
        assert!(Instant::now() < deadline, "CONNECT seen: {:?}", proxy.lines());
        thread::sleep(Duration::from_millis(10));
    }
}

fn fast_reconnect() -> ReconnectionConfig {
    ReconnectionConfig::new(3, Duration::from_millis(100), Duration::from_millis(200)).unwrap()
}

/// The scenarios, run by both clients through `connect`, which connects,
/// returns the outcome and everything the client showed, and disconnects.
fn connects_through_the_proxy(connect: impl Fn(ConnectionConfig) -> (Result<(), MarketDataError>, String)) {
    let port = ws_server(None, 0);
    let proxy = TestProxy::start(Mode::Require(AUTHORIZATION.to_string()));
    let url = format!("ws://proxied.test:{port}/");
    let config = default_config(&url, through(proxy.url(USERINFO), None));
    let debug = format!("{config:?}");
    let (result, events) = connect(config);
    result.expect("connect through the proxy");
    assert_eq!(proxy.lines(), [format!("CONNECT proxied.test:{port} HTTP/1.1")]);
    assert_eq!(proxy.authorizations(), [Some(AUTHORIZATION.to_string())]);
    assert_no_secret(&(debug + &events));
}

fn wss_is_verified_against_the_target(
    connect: impl Fn(ConnectionConfig) -> (Result<(), MarketDataError>, String),
) {
    for (certificate_for, trusted) in [("proxied.test", true), ("127.0.0.1", false)] {
        let (root_ca, server) = pki(certificate_for);
        let port = ws_server(Some(server), 0);
        let proxy = TestProxy::start(Mode::Tunnel);
        let mut config =
            default_config(&format!("wss://proxied.test:{port}/"), through(proxy.url(""), None));
        let mut tls = TlsConfig::default();
        tls.root_cert_pem = Some(root_ca);
        config.tls = tls;
        let (result, _) = connect(config);
        assert_eq!(result.is_ok(), trusted, "{certificate_for}: {result:?}");
        assert_eq!(proxy.lines().len(), 1);
    }
}

fn excluded_and_loopback_targets_are_direct(
    connect: impl Fn(ConnectionConfig) -> (Result<(), MarketDataError>, String),
) {
    let proxy = TestProxy::start(Mode::Reject(502));
    let port = ws_server(None, 0);
    // A loopback custom URL needs no `NO_PROXY`.
    let loopback = default_config(&format!("ws://127.0.0.1:{port}/"), through(proxy.url(""), None));
    connect(loopback).0.expect("loopback is direct");
    // Excluded and unresolvable: the direct attempt fails on its own.
    let excluded =
        default_config("ws://proxied.invalid:1/", through(proxy.url(""), Some(".invalid")));
    let error = connect(excluded).0.expect_err("no such host");
    assert!(!error.to_string().contains("proxy"), "{error}");
    assert!(proxy.lines().is_empty(), "{:?}", proxy.lines());
}

fn refusals_keep_the_status(
    connect: impl Fn(ConnectionConfig) -> (Result<(), MarketDataError>, String),
) {
    for status in [407, 403, 502] {
        let proxy = TestProxy::start(Mode::Reject(status));
        let config = default_config("wss://proxied.test/", through(proxy.url(USERINFO), None));
        let (result, events) = connect(config);
        let error = result.expect_err("refused");
        match &error {
            MarketDataError::WebSocketError { kind: WebSocketErrorKind::Http(got), msg, .. } => {
                assert_eq!(*got, status);
                let expected = format!("proxy CONNECT to proxied.test:443 via http://127.0.0.1:{}", proxy.port);
                assert!(msg.starts_with(&expected), "{msg}");
                assert!(msg.contains(&status.to_string()), "{msg}");
            }
            other => panic!("expected Http({status}), got {other:?}"),
        }
        assert_eq!(error.info().status, Some(status));
        assert_no_secret(&(shown(&error) + &events));
    }
}

fn a_silent_proxy_times_out(
    connect: impl Fn(ConnectionConfig) -> (Result<(), MarketDataError>, String),
) {
    let proxy = TestProxy::start(Mode::Silent);
    let config = config(
        "wss://proxied.test/",
        through(proxy.url(USERINFO), None),
        Duration::from_millis(500),
    );
    let started = Instant::now();
    let (result, events) = connect(config);
    let error = result.expect_err("no answer");
    assert!(matches!(error, MarketDataError::TimeoutError { .. }), "{error:?}");
    assert!(started.elapsed() < Duration::from_secs(5), "{:?}", started.elapsed());
    assert_no_secret(&(shown(&error) + &events));
}

fn a_closed_port_and_a_bad_url(
    connect: impl Fn(ConnectionConfig) -> (Result<(), MarketDataError>, String),
) {
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let url = format!("http://{USERINFO}@127.0.0.1:{closed}");
    let (result, events) = connect(default_config("wss://proxied.test/", through(url, None)));
    let error = result.expect_err("nothing listens");
    assert!(
        matches!(&error, MarketDataError::WebSocketError { kind: WebSocketErrorKind::Io, .. }),
        "{error:?}"
    );
    assert_no_secret(&(shown(&error) + &events));

    let url = "socks5://proxyuser:sekret@127.0.0.1:1".to_string();
    let (result, events) = connect(default_config("wss://proxied.test/", through(url, None)));
    let error = result.expect_err("unsupported");
    assert!(matches!(error, MarketDataError::ConfigError(_)), "{error:?}");
    assert_no_secret(&(shown(&error) + &events));
}

/// A user name and password in the endpoint's own URL (#494).
fn url_credentials_are_not_shown(
    connect: impl Fn(ConnectionConfig) -> (Result<(), MarketDataError>, String),
) {
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let proxy = TestProxy::start(Mode::Reject(502));
    let direct = || ProxyConfig::Disabled;
    for (url, proxy) in [
        (format!("ws://{USERINFO}@127.0.0.1:{closed}/"), direct()),
        (format!("wss://{USERINFO}@127.0.0.1:{closed}/"), direct()),
        (format!("ws://{USERINFO}@proxied.test/"), through(proxy.url(USERINFO), None)),
        (format!("ws://{USERINFO}@127.0.0.1:99999/"), direct()),
        (format!("ws://{USERINFO}@/"), direct()),
        (format!("{USERINFO}@127.0.0.1:{closed}/"), direct()),
        (format!("//{USERINFO}@127.0.0.1:{closed}/"), direct()),
        (format!("ftp://{USERINFO}@127.0.0.1:{closed}/"), direct()),
    ] {
        let config = default_config(&url, proxy);
        let settings = format!("{config:?}");
        let (result, events) = connect(config);
        let error = result.expect_err(&url);
        assert_no_secret(&(shown(&error) + &events + &settings));
    }
}

/// Name each scenario as a test of one client.
macro_rules! scenarios {
    ($connect:path) => {
        #[test]
        fn connects_through_the_proxy() {
            super::connects_through_the_proxy($connect);
        }
        #[test]
        fn wss_is_verified_against_the_target() {
            super::wss_is_verified_against_the_target($connect);
        }
        #[test]
        fn excluded_and_loopback_targets_are_direct() {
            super::excluded_and_loopback_targets_are_direct($connect);
        }
        #[test]
        fn refusals_keep_the_status() {
            super::refusals_keep_the_status($connect);
        }
        #[test]
        fn a_silent_proxy_times_out() {
            super::a_silent_proxy_times_out($connect);
        }
        #[test]
        fn a_closed_port_and_a_bad_url() {
            super::a_closed_port_and_a_bad_url($connect);
        }
        #[test]
        fn url_credentials_are_not_shown() {
            super::url_credentials_are_not_shown($connect);
        }
    };
}

mod sync_client {
    use super::*;

    fn connect(config: ConnectionConfig) -> (Result<(), MarketDataError>, String) {
        let client = WebSocketClient::with_reconnection_config(config, ReconnectionConfig::disabled());
        let stream = client.stream_receiver();
        let result = client.connect();
        client.force_close().unwrap();
        (result, drain(&stream))
    }

    scenarios!(connect);

    #[test]
    fn every_reconnect_opens_a_new_tunnel() {
        let port = ws_server(None, 1);
        let proxy = TestProxy::start(Mode::Tunnel);
        let config =
            default_config(&format!("ws://proxied.test:{port}/"), through(proxy.url(""), None));
        let client = WebSocketClient::with_reconnection_config(config, fast_reconnect());
        client.connect().unwrap();
        wait_for_connects(&proxy, 2);
        client.force_close().unwrap();
    }

    /// `disconnect()` from another thread does not wait for the proxy.
    #[test]
    fn disconnect_aborts_a_connect_in_progress() {
        let proxy = TestProxy::start(Mode::Silent);
        let config = config(
            "wss://proxied.test/",
            through(proxy.url(""), None),
            Duration::from_secs(60),
        );
        let client = Arc::new(WebSocketClient::new(config));
        let connecting = {
            let client = Arc::clone(&client);
            thread::spawn(move || client.connect())
        };
        wait_for_connects(&proxy, 1);
        let started = Instant::now();
        client.disconnect().unwrap();
        let result = connecting.join().unwrap();
        assert!(matches!(result, Err(MarketDataError::ConnectionAborted)), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
        assert!(client.is_closed());
        proxy.abandoned.recv_timeout(Duration::from_secs(3)).expect("socket closed");
    }

    /// A peer that answers nothing after the TCP connection is open: the
    /// target behind a tunnel, or the server itself.
    fn silent_targets() -> [(String, ProxyConfig, Option<TestProxy>, Option<TcpListener>); 4] {
        ["ws", "wss"]
            .into_iter()
            .flat_map(|scheme| {
                let proxy = TestProxy::start(Mode::Deaf);
                let settings = through(proxy.url(""), None);
                // Accepts into the backlog and never reads.
                let listener = TcpListener::bind("127.0.0.1:0").unwrap();
                let port = listener.local_addr().unwrap().port();
                [
                    (format!("{scheme}://proxied.test/"), settings, Some(proxy), None),
                    (
                        format!("{scheme}://127.0.0.1:{port}/"),
                        ProxyConfig::Disabled,
                        None,
                        Some(listener),
                    ),
                ]
            })
            .collect::<Vec<_>>()
            .try_into()
            .unwrap_or_else(|_| unreachable!("two schemes, two targets"))
    }

    #[test]
    fn a_silent_target_times_out() {
        for (url, settings, _proxy, _listener) in silent_targets() {
            let started = Instant::now();
            let (result, _) = connect(config(&url, settings, Duration::from_millis(500)));
            assert!(
                matches!(result, Err(MarketDataError::TimeoutError { .. })),
                "{url}: {result:?}"
            );
            assert!(started.elapsed() < Duration::from_secs(5), "{url}: {:?}", started.elapsed());
        }
    }

    #[test]
    fn disconnect_aborts_a_handshake_with_a_silent_target() {
        for (url, settings, proxy, listener) in silent_targets() {
            let client = Arc::new(WebSocketClient::new(config(
                &url,
                settings,
                Duration::from_secs(60),
            )));
            let connecting = {
                let client = Arc::clone(&client);
                thread::spawn(move || client.connect())
            };
            // The connect is under way once the peer has heard from it.
            let _accepted = listener.map(|listener| listener.accept().unwrap());
            while proxy.as_ref().is_some_and(|proxy| proxy.lines().is_empty()) {
                assert!(!connecting.is_finished(), "{url}: connect() returned");
                thread::sleep(Duration::from_millis(5));
            }
            let started = Instant::now();
            client.disconnect().unwrap();
            let result = connecting.join().unwrap();
            assert!(
                matches!(result, Err(MarketDataError::ConnectionAborted)),
                "{url}: {result:?}"
            );
            assert!(started.elapsed() < Duration::from_secs(3), "{url}: {:?}", started.elapsed());
        }
    }

    /// Nor does a reconnect stuck on the proxy hold `disconnect()`.
    #[test]
    fn disconnect_aborts_a_reconnect_in_progress() {
        let port = ws_server(None, 1);
        let first = TestProxy::start(Mode::Tunnel);
        // The proxy answers the first connection only.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let gate = listener.local_addr().unwrap().port();
        let upstream = first.port;
        let (stuck_tx, stuck) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let mut held = Vec::new();
            for (index, client) in listener.incoming().flatten().enumerate() {
                if index == 0 {
                    let server = std::net::TcpStream::connect(("127.0.0.1", upstream)).unwrap();
                    let (mut a, mut b) = (client.try_clone().unwrap(), server.try_clone().unwrap());
                    thread::spawn(move || std::io::copy(&mut a, &mut b));
                    let (mut a, mut b) = (server, client);
                    thread::spawn(move || {
                        let _ = std::io::copy(&mut a, &mut b);
                        let _ = b.shutdown(std::net::Shutdown::Both);
                    });
                } else {
                    held.push(client);
                    let _ = stuck_tx.send(());
                }
            }
        });
        let config = config(
            &format!("ws://proxied.test:{port}/"),
            through(format!("http://127.0.0.1:{gate}"), None),
            Duration::from_secs(60),
        );
        let client = WebSocketClient::with_reconnection_config(config, fast_reconnect());
        client.connect().unwrap();
        stuck.recv_timeout(Duration::from_secs(10)).expect("a reconnect");
        thread::sleep(Duration::from_millis(100));
        let started = Instant::now();
        drop(client);
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    }
}

#[cfg(feature = "tokio-comp")]
mod async_client {
    use super::*;
    use marketdata_core::aio::WebSocketClient;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap()
    }

    fn connect(config: ConnectionConfig) -> (Result<(), MarketDataError>, String) {
        runtime().block_on(async {
            let client = WebSocketClient::with_full_config(
                config,
                ReconnectionConfig::disabled(),
                Default::default(),
            );
            let stream = client.stream_receiver();
            let result = client.connect().await;
            client.force_close().await.unwrap();
            (result, drain(&stream))
        })
    }

    scenarios!(connect);

    #[test]
    fn every_reconnect_opens_a_new_tunnel() {
        let port = ws_server(None, 1);
        let proxy = TestProxy::start(Mode::Tunnel);
        let config =
            default_config(&format!("ws://proxied.test:{port}/"), through(proxy.url(""), None));
        runtime().block_on(async {
            let client = WebSocketClient::with_reconnection_config(config, fast_reconnect());
            client.connect().await.unwrap();
            wait_for_connects(&proxy, 2);
            client.force_close().await.unwrap();
        });
    }

    fn silent() -> (TestProxy, ConnectionConfig) {
        let proxy = TestProxy::start(Mode::Silent);
        let config = config(
            "wss://proxied.test/",
            through(proxy.url(""), None),
            Duration::from_secs(60),
        );
        (proxy, config)
    }

    #[test]
    fn disconnect_aborts_a_connect_in_progress() {
        let (proxy, config) = silent();
        runtime().block_on(async {
            let client = Arc::new(WebSocketClient::new(config));
            let connecting = {
                let client = Arc::clone(&client);
                tokio::spawn(async move { client.connect().await })
            };
            wait_for_connects(&proxy, 1);
            let started = Instant::now();
            client.disconnect().await.unwrap();
            let result = connecting.await.unwrap();
            assert!(matches!(result, Err(MarketDataError::ConnectionAborted)), "{result:?}");
            assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
            proxy.abandoned.recv_timeout(Duration::from_secs(3)).expect("socket closed");
        });
    }

    #[test]
    fn cancelling_connect_closes_the_proxy_connection() {
        let (proxy, config) = silent();
        runtime().block_on(async {
            let client = Arc::new(WebSocketClient::new(config));
            let connecting = {
                let client = Arc::clone(&client);
                tokio::spawn(async move { client.connect().await })
            };
            // Not after a fixed time: loading the system's certificates may
            // take longer, and there is no connection to close before that.
            wait_for_connects(&proxy, 1);
            connecting.abort();
            assert!(connecting.await.unwrap_err().is_cancelled());
            proxy.abandoned.recv_timeout(Duration::from_secs(3)).expect("socket closed");
        });
    }
}
