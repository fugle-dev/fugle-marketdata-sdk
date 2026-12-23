//! How a certificate the client cannot accept is reported (#456).

#[path = "common/proxy.rs"]
mod proxy_server;

use marketdata_core::proxy::ProxyConfig;
use marketdata_core::tls::TlsConfig;
use marketdata_core::websocket::{
    ConnectionConfig, ConnectionEvent, ReconnectionConfig, StreamItem,
    StreamReceiver, WebSocketClient,
};
use marketdata_core::{Auth, AuthRequest, ErrorKind, MarketDataError, RestClient, RetryPolicy, WebSocketErrorKind};
use proxy_server::{Mode, TestProxy};
use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
use rustls::ServerConfig;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use tungstenite::Message;

/// The names every certificate here is for, unless a test wants another.
const NAMES: &[&str] = &["127.0.0.1", "proxied.test"];

struct Ca {
    issuer: Issuer<'static, KeyPair>,
    pem: String,
}

impl Ca {
    fn new(name: &str) -> Self {
        let key = KeyPair::generate().unwrap();
        let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let cert = params.self_signed(&key).unwrap();
        Self { pem: cert.pem(), issuer: Issuer::new(params, key) }
    }

    fn server(&self, names: &[&str], expired: bool) -> Arc<ServerConfig> {
        let key = KeyPair::generate().unwrap();
        let names: Vec<String> = names.iter().map(ToString::to_string).collect();
        let mut params = CertificateParams::new(names).unwrap();
        if expired {
            params.not_before = rcgen::date_time_ymd(2020, 1, 1);
            params.not_after = rcgen::date_time_ymd(2021, 1, 1);
        }
        let cert = params.signed_by(&key, &self.issuer).unwrap();
        let key = rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap();
        let config = ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], key)
        .unwrap();
        Arc::new(config)
    }
}

/// A `wss://` server that accepts any credential. Connection `n` gets the
/// `n`th of `certificates`, later ones the last; when there are several, the
/// first connection is cut right after authenticating.
fn wss_server(certificates: Vec<Arc<ServerConfig>>) -> u16 {
    fn serve(stream: impl Read + Write, cut: bool) {
        let Ok(mut ws) = tungstenite::accept(stream) else { return };
        if ws.read().is_err() {
            return;
        }
        let _ = ws.send(Message::Text(r#"{"event":"authenticated"}"#.into()));
        if cut {
            thread::sleep(Duration::from_millis(100));
            return;
        }
        while ws.read().is_ok() {}
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for (index, tcp) in listener.incoming().flatten().enumerate() {
            let config = Arc::clone(&certificates[index.min(certificates.len() - 1)]);
            let cut = index == 0 && certificates.len() > 1;
            thread::spawn(move || {
                let Ok(session) = rustls::ServerConnection::new(config) else { return };
                serve(rustls::StreamOwned::new(session, tcp), cut);
            });
        }
    });
    port
}

fn trusting(pem: impl Into<Vec<u8>>) -> TlsConfig {
    let mut tls = TlsConfig::default();
    tls.root_cert_pem = Some(pem.into());
    tls
}

fn config(url: &str, tls: TlsConfig, proxy: ProxyConfig) -> ConnectionConfig {
    let mut config = ConnectionConfig::builder(url, AuthRequest::with_api_key("test-key"))
        .connect_timeout(Duration::from_secs(5))
        .proxy_config(proxy)
        .build();
    config.tls = tls;
    config
}

/// The first `Error` event queued on the stream.
fn first_error(stream: &StreamReceiver) -> Option<marketdata_core::ErrorInfo> {
    while let Ok(Some(item)) = stream.receive_timeout(Duration::from_millis(200)) {
        if let StreamItem::Event(ConnectionEvent::Error(info)) = item {
            return Some(info);
        }
    }
    None
}

type Connected = (Result<(), MarketDataError>, Arc<StreamReceiver>);

/// Certificates a client trusting `ca` rejects.
fn rejected_certificates(ca: &Ca) -> [(&'static str, Arc<ServerConfig>); 3] {
    [
        ("expired", ca.server(NAMES, true)),
        ("other host", ca.server(&["other.example"], false)),
        ("unknown issuer", Ca::new("other CA").server(NAMES, false)),
    ]
}

fn a_rejected_certificate_is_a_tls_error(connect: impl Fn(ConnectionConfig) -> Connected) {
    let ca = Ca::new("trusted CA");
    for (case, certificate) in rejected_certificates(&ca) {
        let port = wss_server(vec![certificate]);
        let tunnel = TestProxy::start(Mode::Tunnel);
        let through =
            ProxyConfig::Vars { http: None, https: Some(tunnel.url("")), no_proxy: None };
        for (host, proxy) in [("127.0.0.1", ProxyConfig::Disabled), ("proxied.test", through)] {
            let url = format!("wss://{host}:{port}/");
            let (result, stream) = connect(config(&url, trusting(ca.pem.clone()), proxy));
            let error = result.expect_err(case);
            assert!(
                matches!(
                    &error,
                    MarketDataError::WebSocketError { kind: WebSocketErrorKind::TlsCertificate, .. }
                ),
                "{case} at {host}: {error:?}"
            );
            assert!(!error.is_retryable(), "{case} at {host}");
            assert_eq!((error.info().code, error.info().source_kind), (2013, ErrorKind::Auth));
            assert!(error.to_string().contains("invalid peer certificate"), "{error}");
            assert_eq!(first_error(&stream), Some(error.info()), "{case} at {host}");
        }
        assert_eq!(tunnel.lines().len(), 1, "{case}");
    }
}

/// The URL of a server that answers a TLS handshake with `answer` and closes.
fn not_tls(scheme: &str, answer: &'static [u8]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("{scheme}://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for mut tcp in listener.incoming().flatten() {
            let _ = tcp.read(&mut [0; 4096]);
            let _ = tcp.write_all(answer);
        }
    });
    url
}

/// Not a certificate the client turned down: the connection just failed.
fn other_handshake_failures_stay_io_errors(connect: impl Fn(ConnectionConfig) -> Connected) {
    for answer in [&b"HTTP/1.1 400 Bad Request\r\n\r\n"[..], b""] {
        let url = not_tls("wss", answer);
        let error = connect(config(&url, TlsConfig::default(), ProxyConfig::Disabled))
            .0
            .expect_err("no TLS");
        assert!(
            matches!(&error, MarketDataError::WebSocketError { kind: WebSocketErrorKind::Io, .. }),
            "{error:?}"
        );
        assert!(error.is_retryable());
        assert_eq!((error.info().code, error.info().source_kind), (3002, ErrorKind::Network));
    }
}

/// The automatic reconnect goes on after a rejected certificate, so it is
/// back once the server's certificate is good again.
fn reconnect_outlasts_a_rejected_certificate(
    connect: impl Fn(ConnectionConfig, ReconnectionConfig, &dyn Fn(&StreamReceiver)),
) {
    let ca = Ca::new("trusted CA");
    let (good, expired) = (ca.server(NAMES, false), ca.server(NAMES, true));
    let port = wss_server(vec![good.clone(), expired.clone(), expired, good]);
    let config =
        config(&format!("wss://127.0.0.1:{port}/"), trusting(ca.pem.clone()), ProxyConfig::Disabled);
    let reconnection =
        ReconnectionConfig::new(0, Duration::from_millis(100), Duration::from_millis(200)).unwrap();
    connect(config, reconnection, &|stream| {
        let deadline = Instant::now() + Duration::from_secs(10);
        let (mut authenticated, mut rejected) = (0, 0);
        while authenticated < 2 {
            assert!(Instant::now() < deadline, "not reconnected; {rejected} rejected");
            match stream.receive_timeout(Duration::from_millis(100)) {
                Ok(Some(StreamItem::Event(ConnectionEvent::Authenticated { .. }))) => authenticated += 1,
                Ok(Some(StreamItem::Event(ConnectionEvent::Error(info))))
                    if info.source_kind == ErrorKind::Auth =>
                {
                    assert_eq!(info.code, 2013);
                    rejected += 1;
                }
                _ => {}
            }
        }
        assert_eq!(rejected, 2);
    });
}

fn quote(url: &str, tls: TlsConfig, proxy: ProxyConfig) -> MarketDataError {
    RestClient::with_tls(Auth::ApiKey("test-key".into()), tls)
        .unwrap()
        .base_url(url)
        .proxy_config(proxy)
        // Only a retryable error is sent again.
        .with_retry(RetryPolicy::new(3, Duration::from_millis(1), Duration::from_millis(5)))
        .stock()
        .intraday()
        .quote()
        .symbol("2330")
        .send()
        .expect_err("the request fails")
}

#[test]
fn rest_rejected_certificate_is_a_tls_error() {
    let ca = Ca::new("trusted CA");
    for (case, certificate) in rejected_certificates(&ca) {
        let port = wss_server(vec![certificate]);
        let tunnel = TestProxy::start(Mode::Tunnel);
        let through =
            ProxyConfig::Vars { http: None, https: Some(tunnel.url("")), no_proxy: None };
        for (host, proxy) in [("127.0.0.1", ProxyConfig::Disabled), ("proxied.test", through)] {
            let error = quote(&format!("https://{host}:{port}"), trusting(ca.pem.clone()), proxy);
            assert!(
                matches!(&error, MarketDataError::TlsCertificate { .. }),
                "{case} at {host}: {error:?}"
            );
            assert!(!error.is_retryable(), "{case} at {host}");
            assert_eq!((error.info().code, error.info().source_kind), (2013, ErrorKind::Auth));
            assert!(error.to_string().contains("invalid peer certificate"), "{error}");
        }
        assert_eq!(tunnel.lines().len(), 1, "{case}: not retried");
    }
}

#[test]
fn rest_other_handshake_failures_stay_connection_errors() {
    for answer in [&b"HTTP/1.1 400 Bad Request\r\n\r\n"[..], b""] {
        let error = quote(&not_tls("https", answer), TlsConfig::default(), ProxyConfig::Disabled);
        assert!(matches!(&error, MarketDataError::ConnectionError { .. }), "{error:?}");
        assert!(error.is_retryable());
        assert_eq!((error.info().code, error.info().source_kind), (2001, ErrorKind::Network));
    }
}

/// Name each scenario as a test of one client.
macro_rules! scenarios {
    ($connect:path, $with_stream:path) => {
        #[test]
        fn a_rejected_certificate_is_a_tls_error() {
            super::a_rejected_certificate_is_a_tls_error($connect);
        }
        #[test]
        fn other_handshake_failures_stay_io_errors() {
            super::other_handshake_failures_stay_io_errors($connect);
        }
        #[test]
        fn reconnect_outlasts_a_rejected_certificate() {
            super::reconnect_outlasts_a_rejected_certificate($with_stream);
        }
    };
}

mod sync_client {
    use super::*;

    fn connect(config: ConnectionConfig) -> Connected {
        let client = WebSocketClient::with_reconnection_config(config, ReconnectionConfig::disabled());
        let stream = client.stream_receiver();
        let result = client.connect();
        client.force_close().unwrap();
        (result, stream)
    }

    fn with_stream(
        config: ConnectionConfig,
        reconnection: ReconnectionConfig,
        check: &dyn Fn(&StreamReceiver),
    ) {
        let client = WebSocketClient::with_reconnection_config(config, reconnection);
        client.connect().expect("first connection");
        check(&client.stream_receiver());
        client.force_close().unwrap();
    }

    scenarios!(connect, with_stream);
}

#[cfg(feature = "tokio-comp")]
mod async_client {
    use super::*;
    use marketdata_core::aio::WebSocketClient;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap()
    }

    fn connect(config: ConnectionConfig) -> Connected {
        runtime().block_on(async {
            let client =
                WebSocketClient::with_reconnection_config(config, ReconnectionConfig::disabled());
            let stream = client.stream_receiver();
            let result = client.connect().await;
            client.force_close().await.unwrap();
            (result, stream)
        })
    }

    fn with_stream(
        config: ConnectionConfig,
        reconnection: ReconnectionConfig,
        check: &dyn Fn(&StreamReceiver),
    ) {
        let runtime = runtime();
        let client = WebSocketClient::with_reconnection_config(config, reconnection);
        runtime.block_on(client.connect()).expect("first connection");
        check(&client.stream_receiver());
        runtime.block_on(client.force_close()).unwrap();
    }

    scenarios!(connect, with_stream);
}
