//! End-to-end behaviour of the REST transport against a local HTTP server.
//!
//! These pin down what callers observe for each kind of HTTP outcome, so the
//! underlying HTTP client can change without silently changing error variants,
//! resend behaviour, headers or proxy handling.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::errors::MarketDataError;
use crate::rest::{Auth, RestClient};
use crate::tls::TlsConfig;

const QUOTE: &str = r#"{"date":"2026-01-30","type":"EQUITY","exchange":"TWSE","market":"TSE","symbol":"2330","name":"台積電"}"#;

fn raw(status: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn gzip_raw(body: &str) -> Vec<u8> {
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(body.as_bytes()).unwrap();
    let payload = enc.finish().unwrap();
    let mut out = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
        payload.len()
    )
    .into_bytes();
    out.extend_from_slice(&payload);
    out
}

/// Scripted reply that closes the connection as soon as the request head
/// has been read, the way a server drops an idle keep-alive connection that
/// the client has just reused.
fn hang_up() -> Option<Vec<u8>> {
    Some(Vec::new())
}

/// A scripted server: the n-th request gets `responses[n]` (the last one
/// repeats). `None` means accept the request and never answer;
/// [`hang_up`] means close without answering.
struct Server {
    base: String,
    heads: Arc<Mutex<Vec<String>>>,
}

fn server(responses: Vec<Option<Vec<u8>>>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let heads = Arc::new(Mutex::new(Vec::new()));
    let responses = Arc::new(responses);
    let seen = heads.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (responses, seen) = (responses.clone(), seen.clone());
            thread::spawn(move || handle(stream, &responses, &seen));
        }
    });
    Server { base: format!("http://127.0.0.1:{port}/marketdata"), heads }
}

fn handle(mut stream: TcpStream, responses: &[Option<Vec<u8>>], seen: &Mutex<Vec<String>>) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        while let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..end]).into_owned();
            buf.drain(..end + 4);
            let index = {
                let mut seen = seen.lock().unwrap();
                seen.push(head);
                seen.len() - 1
            };
            match &responses[index.min(responses.len() - 1)] {
                Some(bytes) if bytes.is_empty() => return,
                Some(bytes) => {
                    if stream.write_all(bytes).is_err() {
                        return;
                    }
                }
                None => {
                    thread::sleep(Duration::from_secs(5));
                    return;
                }
            }
        }
    }
}

fn client(base: &str) -> RestClient {
    RestClient::new(Auth::ApiKey("test-key".into())).base_url(base)
}

fn quote(client: &RestClient) -> Result<serde_json::Value, MarketDataError> {
    client.stock().intraday().quote().symbol("2330").send()
}

#[test]
fn success_decodes_json() {
    let srv = server(vec![Some(raw("200 OK", QUOTE))]);
    let q = quote(&client(&srv.base)).expect("200 should decode");
    assert_eq!(q["symbol"], "2330");
}

#[test]
fn gzip_success_decodes_json() {
    let srv = server(vec![Some(gzip_raw(QUOTE))]);
    let q = quote(&client(&srv.base)).expect("gzip 200 should decode");
    assert_eq!(q["symbol"], "2330");
}

#[test]
fn sends_auth_header_and_accepts_gzip() {
    for (auth, header) in [
        (Auth::ApiKey("k-123".into()), "x-api-key: k-123"),
        (Auth::BearerToken("t-456".into()), "authorization: bearer t-456"),
        (Auth::SdkToken("s-789".into()), "x-sdk-token: s-789"),
    ] {
        let srv = server(vec![Some(raw("200 OK", QUOTE))]);
        let c = RestClient::new(auth).base_url(&srv.base);
        quote(&c).unwrap();
        let head = srv.heads.lock().unwrap()[0].to_ascii_lowercase();
        assert!(head.contains(header), "missing `{header}` in:\n{head}");
        assert!(head.contains("accept-encoding:") && head.contains("gzip"), "missing gzip accept-encoding in:\n{head}");
        assert!(head.starts_with("get /marketdata/v1.0/stock/intraday/quote/2330 "), "unexpected request line:\n{head}");
    }
}

#[test]
fn set_credentials_changes_the_header_of_later_requests_on_every_clone() {
    let srv = server(vec![Some(raw("200 OK", QUOTE))]);
    let c = RestClient::new(Auth::ApiKey("k-123".into())).base_url(&srv.base);
    let clone = c.clone();
    quote(&c).unwrap();

    c.set_credentials(Auth::SdkToken("s-789".into())).unwrap();
    quote(&c).unwrap();
    quote(&clone).unwrap();

    let heads: Vec<String> =
        srv.heads.lock().unwrap().iter().map(|h| h.to_ascii_lowercase()).collect();
    assert!(heads[0].contains("x-api-key: k-123"), "{}", heads[0]);
    for head in &heads[1..] {
        assert!(head.contains("x-sdk-token: s-789"), "{head}");
        assert!(!head.contains("x-api-key"), "{head}");
    }
}

#[test]
fn set_credentials_refuses_a_bad_credential_and_keeps_the_held_one() {
    let srv = server(vec![Some(raw("200 OK", QUOTE))]);
    let c = RestClient::new(Auth::BearerToken("t-456".into())).base_url(&srv.base);

    for auth in [Auth::SdkToken("  ".into()), Auth::ApiKey("bad\nkey".into())] {
        assert!(matches!(c.set_credentials(auth), Err(MarketDataError::ConfigError(_))));
    }
    quote(&c).unwrap();

    let head = srv.heads.lock().unwrap()[0].to_ascii_lowercase();
    assert!(head.contains("authorization: bearer t-456"), "{head}");
}

#[test]
fn set_credentials_repairs_a_client_built_with_a_blank_credential() {
    let srv = server(vec![Some(raw("200 OK", QUOTE))]);
    let c = RestClient::new(Auth::ApiKey(String::new())).base_url(&srv.base);
    assert!(matches!(quote(&c), Err(MarketDataError::ConfigError(_))));

    c.set_credentials(Auth::ApiKey("k-123".into())).unwrap();
    quote(&c).unwrap();
}

#[test]
fn credential_with_invalid_header_characters_is_config_error() {
    let srv = server(vec![Some(raw("200 OK", QUOTE))]);
    let c = RestClient::new(Auth::ApiKey("bad\nkey".into())).base_url(&srv.base);
    assert!(matches!(quote(&c), Err(MarketDataError::ConfigError(_))));
    assert!(srv.heads.lock().unwrap().is_empty(), "must not reach the network");
}

#[test]
fn blank_credential_is_config_error_without_network() {
    for auth in [
        Auth::ApiKey(String::new()),
        Auth::BearerToken("   ".into()),
        Auth::SdkToken("\t".into()),
    ] {
        let srv = server(vec![Some(raw("200 OK", QUOTE))]);
        let c = RestClient::new(auth).base_url(&srv.base);
        match quote(&c) {
            Err(MarketDataError::ConfigError(msg)) => {
                assert!(msg.contains("exactly one non-empty credential"), "{msg}")
            }
            other => panic!("expected ConfigError, got {other:?}"),
        }
        assert!(srv.heads.lock().unwrap().is_empty(), "must not reach the network");
    }
}

#[test]
fn status_401_and_403_are_auth_errors_with_body() {
    for status in ["401 Unauthorized", "403 Forbidden"] {
        let srv = server(vec![Some(raw(status, r#"{"message":"Unauthorized"}"#))]);
        match quote(&client(&srv.base)) {
            Err(MarketDataError::AuthError { msg, .. }) => assert!(msg.contains("Unauthorized"), "{msg}"),
            other => panic!("{status}: expected AuthError, got {other:?}"),
        }
    }
}

#[test]
fn error_info_carries_status_body_and_headers() {
    let body = r#"{"message":"Unauthorized","statusCode":401}"#;
    for status in ["401 Unauthorized", "404 Not Found"] {
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nX-Request-Id: req-1\r\nX-RateLimit-Remaining: 0\r\nSet-Cookie: session=secret\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let srv = server(vec![Some(response.into_bytes())]);
        let info = quote(&client(&srv.base)).unwrap_err().info();
        assert_eq!(info.status, Some(status[..3].parse().unwrap()), "{status}");
        assert_eq!(info.body.as_deref(), Some(body), "{status}");
        assert_eq!(info.request_id.as_deref(), Some("req-1"), "{status}");
        assert_eq!(info.headers.get("x-ratelimit-remaining").map(String::as_str), Some("0"), "{status}");
        assert_eq!(info.headers.get("content-type").map(String::as_str), Some("application/json"), "{status}");
        assert!(!info.headers.contains_key("set-cookie"), "{status}: set-cookie must not be kept");
    }
}

#[test]
fn other_statuses_are_api_errors_with_body() {
    for (status, code) in [("404 Not Found", 404), ("429 Too Many Requests", 429), ("500 Internal Server Error", 500)] {
        let srv = server(vec![Some(raw(status, r#"{"message":"nope"}"#))]);
        match quote(&client(&srv.base)) {
            Err(MarketDataError::ApiError { status, message, .. }) => {
                assert_eq!(status, code);
                assert_eq!(message, r#"{"message":"nope"}"#);
            }
            other => panic!("{status}: expected ApiError, got {other:?}"),
        }
    }
}

#[test]
fn invalid_json_is_other_error() {
    let srv = server(vec![Some(raw("200 OK", "not json"))]);
    assert!(matches!(quote(&client(&srv.base)), Err(MarketDataError::Other(_))));
}

/// `full` cut in the middle of its body; the header still announces all of it.
fn cut_body(mut full: Vec<u8>) -> Vec<u8> {
    let body = full.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    full.truncate(body + (full.len() - body) / 2);
    full
}

/// Serves `response` and then closes the connection, `hold` later. The first
/// request gets it, the following ones get a complete quote.
fn cut_server(response: Vec<u8>, hold: Duration) -> (String, Arc<Mutex<usize>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}/marketdata", listener.local_addr().unwrap().port());
    let count = Arc::new(Mutex::new(0));
    let seen = count.clone();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let (response, seen) = (response.clone(), seen.clone());
            thread::spawn(move || {
                // Read the whole request: closing with unread data resets
                // the connection instead of ending it.
                let mut request = Vec::new();
                let mut buf = [0u8; 4096];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => request.extend_from_slice(&buf[..n]),
                    }
                }
                let first = {
                    let mut n = seen.lock().unwrap();
                    *n += 1;
                    *n == 1
                };
                if first {
                    let _ = stream.write_all(&response);
                    thread::sleep(hold);
                } else {
                    let _ = stream.write_all(&raw("200 OK", QUOTE));
                }
            });
        }
    });
    (base, count)
}

#[test]
fn connection_lost_in_the_body_is_connection_error() {
    for full in [raw("200 OK", QUOTE), gzip_raw(QUOTE)] {
        let (base, count) = cut_server(cut_body(full), Duration::ZERO);
        let err = quote(&client(&base)).unwrap_err();
        assert!(matches!(err, MarketDataError::ConnectionError { .. }), "got {err:?}");
        assert!(err.to_string().contains("/stock/intraday/quote/2330"), "{err}");
        assert_eq!(*count.lock().unwrap(), 1, "resent");
    }
}

#[test]
fn body_that_stops_arriving_times_out() {
    for full in [raw("200 OK", QUOTE), gzip_raw(QUOTE)] {
        let (base, _) = cut_server(cut_body(full), Duration::from_secs(5));
        let c = RestClient::new(Auth::ApiKey("k".into()))
        .with_request_timeout(Duration::from_millis(200))
        .unwrap()
        .base_url(&base);
        let err = quote(&c).unwrap_err();
        assert!(matches!(err, MarketDataError::TimeoutError { .. }), "got {err:?}");
    }
}

#[test]
fn corrupt_gzip_is_other_error() {
    // Once in the gzip header, once in the compressed data.
    for at in [0, 12] {
        let mut response = gzip_raw(QUOTE);
        let body = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        response[body + at..body + at + 4].fill(0xff);
        let srv = server(vec![Some(response)]);
        let err = quote(&client(&srv.base)).unwrap_err();
        assert!(matches!(err, MarketDataError::Other(_)), "at {at}: got {err:?}");
    }
}

#[test]
fn connection_refused_is_connection_error() {
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let c = client(&format!("http://127.0.0.1:{port}/marketdata"));
    match quote(&c) {
        Err(e @ MarketDataError::ConnectionError { .. }) => assert!(e.is_retryable()),
        other => panic!("expected ConnectionError, got {other:?}"),
    }
}

#[test]
fn unanswered_request_times_out() {
    let srv = server(vec![None]);
    let c = RestClient::new(Auth::ApiKey("k".into()))
        .with_request_timeout(Duration::from_millis(300))
        .unwrap()
        .base_url(&srv.base);
    let started = Instant::now();
    match quote(&c) {
        Err(e @ MarketDataError::TimeoutError { .. }) => assert!(e.is_retryable()),
        other => panic!("expected TimeoutError, got {other:?}"),
    }
    assert!(started.elapsed() < Duration::from_secs(4), "timeout was not applied");
}

#[test]
fn connection_closed_before_response_is_resent_once() {
    let srv = server(vec![hang_up(), Some(raw("200 OK", QUOTE))]);
    let q = quote(&client(&srv.base)).expect("resend should succeed");
    assert_eq!(q["symbol"], "2330");
    assert_eq!(srv.heads.lock().unwrap().len(), 2);
}

#[test]
fn connection_closed_again_after_resend_is_connection_error() {
    let srv = server(vec![hang_up()]);
    match quote(&client(&srv.base)) {
        Err(MarketDataError::ConnectionError { .. }) => {}
        other => panic!("expected ConnectionError, got {other:?}"),
    }
    assert_eq!(srv.heads.lock().unwrap().len(), 2, "resent more than once");
}

#[test]
fn server_error_is_not_resent() {
    let srv = server(vec![Some(raw("503 Service Unavailable", "busy")), Some(raw("200 OK", QUOTE))]);
    assert!(matches!(quote(&client(&srv.base)), Err(MarketDataError::ApiError { status: 503, .. })));
    assert_eq!(srv.heads.lock().unwrap().len(), 1);
}

// ---------------------------------------------------------------------------
// HTTPS: trust store, extra root CA, and disabled verification.

struct Pki {
    ca_pem: String,
    server_config: Arc<rustls::ServerConfig>,
}

/// A throwaway CA plus a `127.0.0.1` / `localhost` server certificate it signed.
fn pki() -> Pki {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();
    let ca_issuer = rcgen::Issuer::new(ca_params, ca_key);

    let leaf_key = KeyPair::generate().unwrap();
    let names = vec!["127.0.0.1".into(), "localhost".into(), "proxied.test".into()];
    let leaf_params = CertificateParams::new(names).unwrap();
    let leaf_cert = leaf_params.signed_by(&leaf_key, &ca_issuer).unwrap();

    let key_der = rustls::pki_types::PrivateKeyDer::try_from(leaf_key.serialize_der()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let server_config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf_cert.der().clone()], key_der)
        .unwrap();
    Pki { ca_pem: ca_cert.pem(), server_config: Arc::new(server_config) }
}

/// HTTPS server answering every request with `QUOTE`.
fn https_server(config: Arc<rustls::ServerConfig>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for tcp in listener.incoming().flatten() {
            let config = config.clone();
            thread::spawn(move || {
                let Ok(conn) = rustls::ServerConnection::new(config) else { return };
                let mut tls = rustls::StreamOwned::new(conn, tcp);
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                loop {
                    let n = match tls.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&chunk[..n]);
                    while let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        buf.drain(..end + 4);
                        if tls.write_all(&raw("200 OK", QUOTE)).is_err() || tls.flush().is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    format!("https://127.0.0.1:{port}/marketdata")
}

fn https_client(tls: TlsConfig, base: &str) -> RestClient {
    RestClient::with_tls(Auth::ApiKey("k".into()), tls).unwrap().base_url(base)
}

#[test]
fn https_rejects_certificate_from_unknown_ca() {
    let pki = pki();
    let base = https_server(pki.server_config);
    match quote(&https_client(TlsConfig::default(), &base)) {
        Err(MarketDataError::TlsCertificate { .. }) => {}
        other => panic!("expected a TLS verification failure, got {other:?}"),
    }
}

#[test]
fn https_accepts_certificate_from_extra_root_ca() {
    let pki = pki();
    let base = https_server(pki.server_config);
    let tls = TlsConfig { root_cert_pem: Some(pki.ca_pem.into_bytes()), ..Default::default() };
    let q = quote(&https_client(tls, &base)).expect("extra root CA should be trusted");
    assert_eq!(q["symbol"], "2330");
}

#[test]
fn https_accept_invalid_certs_skips_verification() {
    let pki = pki();
    let base = https_server(pki.server_config);
    let tls = TlsConfig { accept_invalid_certs: true, ..Default::default() };
    let q = quote(&https_client(tls, &base)).expect("verification disabled");
    assert_eq!(q["symbol"], "2330");
}

/// Talks to the real API, so it is ignored by default:
/// `cargo test -p fugle-marketdata-core --lib live_https -- --ignored`.
/// Without credentials the API answers 401, which proves the TLS handshake
/// succeeded against the OS trust store.
#[test]
#[ignore = "requires network access to api.fugle.tw"]
fn live_https_uses_os_trust_store() {
    let c = RestClient::new(Auth::ApiKey("invalid".into()));
    match quote(&c) {
        Err(MarketDataError::AuthError { .. }) => {}
        other => panic!("expected 401 AuthError from the live API, got {other:?}"),
    }
}


// ---------------------------------------------------------------------------
// HTTP proxy.

#[path = "../../tests/common/proxy.rs"]
mod proxy_server;

use crate::proxy::ProxyConfig;
use proxy_server::{Mode, TestProxy};

fn proxied(base: &str, proxy_url: String, no_proxy: Option<&str>) -> RestClient {
    client(base).proxy_config(all_through(proxy_url, no_proxy))
}

/// The fake server's address under a name only the proxy "resolves".
fn renamed(base: &str) -> (String, String) {
    let base = base.replace("127.0.0.1", "proxied.test");
    let authority = base.split('/').nth(2).unwrap().to_string();
    (base, authority)
}

/// `Basic` for `proxyuser:sekretpass`.
const AUTHORIZATION: &str = "Basic cHJveHl1c2VyOnNla3JldHBhc3M=";
const USERINFO: &str = "proxyuser:sekretpass";

fn assert_no_secret(text: &str) {
    for secret in ["sekret", "proxyuser", "cHJveHl1c2Vy"] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
}

fn shown(error: &MarketDataError) -> String {
    format!("{error}\n{error:?}\n{:?}", error.info())
}

#[test]
fn requests_go_through_the_proxy_on_one_connection() {
    let srv = server(vec![Some(raw("200 OK", QUOTE)), Some(raw("200 OK", QUOTE))]);
    let (base, authority) = renamed(&srv.base);
    let proxy = TestProxy::start(Mode::Require(AUTHORIZATION.to_string()));
    let c = proxied(&base, proxy.url(USERINFO), None);
    quote(&c).expect("through the proxy");
    // A clone shares the settings and the pooled tunnel.
    quote(&c.clone()).expect("through the same tunnel");
    assert_eq!(proxy.lines(), [format!("CONNECT {authority} HTTP/1.1")]);
    assert_eq!(proxy.authorizations(), [Some(AUTHORIZATION.to_string())]);
}

#[test]
fn https_through_the_proxy_is_verified_against_the_target() {
    let pki = pki();
    let (base, authority) = renamed(&https_server(pki.server_config));
    let proxy = TestProxy::start(Mode::Tunnel);
    let tls = TlsConfig { root_cert_pem: Some(pki.ca_pem.into_bytes()), ..Default::default() };
    let c = https_client(tls, &base).proxy_config(ProxyConfig::Vars {
        http: None,
        https: Some(proxy.url("")),
        no_proxy: None,
    });
    quote(&c).expect("the certificate names proxied.test");
    assert_eq!(proxy.lines(), [format!("CONNECT {authority} HTTP/1.1")]);
}

#[test]
fn excluded_and_loopback_targets_skip_the_proxy() {
    let proxy = TestProxy::start(Mode::Reject(502));
    let srv = server(vec![Some(raw("200 OK", QUOTE))]);
    quote(&proxied(&srv.base, proxy.url(""), None)).expect("loopback is direct");
    let excluded = proxied("http://proxied.invalid:1/marketdata", proxy.url(""), Some(".invalid"));
    let error = quote(&excluded).expect_err("no such host");
    assert!(!error.to_string().contains("proxy"), "{error}");
    assert!(proxy.lines().is_empty(), "{:?}", proxy.lines());
}

#[test]
fn a_proxy_refusal_is_a_connection_error() {
    let proxy = TestProxy::start(Mode::Reject(407));
    let error = quote(&proxied("https://proxied.test/marketdata", proxy.url(USERINFO), None))
        .expect_err("407");
    assert!(matches!(error, MarketDataError::ConnectionError { .. }), "{error:?}");
    let text = error.to_string();
    assert!(text.contains("407"), "{text}");
    assert!(text.contains(&format!("via proxy http://127.0.0.1:{}", proxy.port)), "{text}");
    assert_no_secret(&shown(&error));
}

#[test]
fn an_unreachable_or_silent_proxy_fails() {
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let url = format!("http://{USERINFO}@127.0.0.1:{closed}");
    let error = quote(&proxied("https://proxied.test/marketdata", url, None)).expect_err("closed");
    assert!(matches!(error, MarketDataError::ConnectionError { .. }), "{error:?}");
    assert_no_secret(&shown(&error));

    let proxy = TestProxy::start(Mode::Silent);
    let c = RestClient::new(Auth::ApiKey("k".into()))
        .with_request_timeout(Duration::from_millis(500))
        .unwrap()
    .base_url("https://proxied.test/marketdata")
    .proxy_config(ProxyConfig::Vars { http: None, https: Some(proxy.url(USERINFO)), no_proxy: None });
    let error = quote(&c).expect_err("no answer");
    assert!(matches!(error, MarketDataError::TimeoutError { .. }), "{error:?}");
    assert_no_secret(&shown(&error));
}

/// A proxy that takes only `user:password`, asked with both percent-encoded.
fn check_proxy_credentials(user: &str, password: &str) {
    use base64::Engine as _;
    let srv = server(vec![Some(raw("200 OK", QUOTE))]);
    let (base, _) = renamed(&srv.base);
    let encode = |s: &str| s.bytes().map(|b| format!("%{b:02X}")).collect::<String>();
    let expected =
        base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
    let proxy = TestProxy::start(Mode::Require(format!("Basic {expected}")));
    let userinfo = format!("{}:{}", encode(user), encode(password));
    quote(&proxied(&base, proxy.url(&userinfo), None))
        .unwrap_or_else(|e| panic!("{user} {password}: {e}"));
}

#[test]
fn proxy_credentials_are_sent_exactly() {
    check_proxy_credentials("u:s", "a!$%&'()*+,-.:;=@_~z");
    // Decoded once: what looks like an escape is part of the password.
    check_proxy_credentials("us%41er", "p%41%2Fw%");
    check_proxy_credentials("DOMAIN\\user", "# / ? \" < > ^ { | } ` [ ]");
    check_proxy_credentials("使用者", "é密碼");
}

#[test]
fn proxy_credentials_that_are_not_utf8_are_a_config_error() {
    let url = "http://proxyuser:sekret%FF@127.0.0.1:1".to_string();
    let error = quote(&proxied("https://proxied.test/marketdata", url, None)).unwrap_err();
    assert!(matches!(error, MarketDataError::ConfigError(_)), "{error:?}");
    assert_no_secret(&shown(&error));
}

#[test]
fn an_unsupported_proxy_is_a_config_error_unless_excluded() {
    let url = "socks5://proxyuser:sekret@127.0.0.1:1".to_string();
    let error = quote(&proxied("https://proxied.test/marketdata", url.clone(), None))
        .expect_err("socks");
    assert!(matches!(error, MarketDataError::ConfigError(_)), "{error:?}");
    assert_no_secret(&shown(&error));
    let excluded = proxied("http://proxied.invalid:1/marketdata", url, Some("proxied.invalid"));
    assert!(matches!(quote(&excluded), Err(MarketDataError::ConnectionError { .. })));
}

// ---------------------------------------------------------------------------
// Redirects (#421).

/// A redirect with `status` to `location`, on a connection that stays open.
fn redirect(status: u16, location: &str) -> Vec<u8> {
    format!("HTTP/1.1 {status} Moved\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n")
        .into_bytes()
}

/// Every kind of credential, with a header value unique to it.
fn every_auth() -> [Auth; 3] {
    [
        Auth::ApiKey("sekret-api-key".into()),
        Auth::BearerToken("sekret-bearer".into()),
        Auth::SdkToken("sekret-sdk-token".into()),
    ]
}

fn carries_credential(head: &str) -> bool {
    head.contains("sekret-")
}

fn credentials_seen(srv: &Server) -> Vec<bool> {
    srv.heads.lock().unwrap().iter().map(|h| carries_credential(h)).collect()
}

#[test]
fn a_redirect_to_another_origin_gets_no_credential() {
    for auth in every_auth() {
        // Another port, then another host name for the same address.
        for host in ["127.0.0.1", "localhost"] {
            let target = server(vec![Some(raw("200 OK", QUOTE))]);
            let location = format!("{}/moved", target.base.replace("127.0.0.1", host));
            let origin = server(vec![Some(redirect(302, &location))]);
            let c = RestClient::new(auth.clone()).base_url(&origin.base);
            quote(&c).expect("followed");
            assert_eq!(credentials_seen(&origin), [true], "{auth:?} {host}");
            assert_eq!(credentials_seen(&target), [false], "{auth:?} {host}");
        }
    }
}

#[test]
fn a_redirect_within_the_origin_keeps_the_credential() {
    for status in [301, 302, 303, 307, 308] {
        for auth in every_auth() {
            let srv = server(vec![
                Some(redirect(status, "moved?again=1")),
                Some(redirect(status, "/elsewhere")),
                Some(raw("200 OK", QUOTE)),
            ]);
            quote(&RestClient::new(auth.clone()).base_url(&srv.base)).expect("followed");
            assert_eq!(credentials_seen(&srv), [true; 3], "{status} {auth:?}");
            let heads = srv.heads.lock().unwrap();
            assert!(
                heads[1].starts_with("GET /marketdata/v1.0/stock/intraday/quote/moved?again=1 "),
                "{}",
                heads[1]
            );
            assert!(heads[2].starts_with("GET /elsewhere "), "{}", heads[2]);
        }
    }
}

/// A user name and password in the base URL follow the same rule.
#[test]
fn base_url_userinfo_is_kept_within_the_origin_only() {
    let other = server(vec![Some(raw("200 OK", QUOTE))]);
    let srv = server(vec![
        Some(redirect(302, "/here")),
        Some(redirect(302, &format!("{}/away", other.base))),
    ]);
    let base = srv.base.replace("http://", "http://gw:pw%40x@");
    quote(&RestClient::new(Auth::ApiKey("k".into())).base_url(&base)).expect("followed");
    let basic = |srv: &Server| -> Vec<bool> {
        let heads = srv.heads.lock().unwrap();
        heads.iter().map(|h| h.to_ascii_lowercase().contains("authorization: basic ")).collect()
    };
    assert_eq!(basic(&srv), [true, true]);
    assert_eq!(basic(&other), [false]);
}

/// A redirect whose body stalls ends the request instead of holding every hop.
#[test]
fn a_stalled_redirect_body_times_out() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/marketdata", listener.local_addr().unwrap());
    thread::spawn(move || {
        let mut held = Vec::new();
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(
                b"HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 100\r\n\r\nabc",
            );
            held.push(stream);
        }
    });
    let c = RestClient::new(Auth::ApiKey("k".into()))
        .with_request_timeout(Duration::from_millis(300))
        .unwrap()
    .base_url(&base);
    let started = Instant::now();
    assert!(matches!(quote(&c), Err(MarketDataError::TimeoutError { .. })));
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
}

/// A server that keeps its connections open. It answers `/ok` with a quote and
/// anything else with `response`; the number of connections it was made.
fn keep_alive_server(response: &'static [u8]) -> (String, Arc<Mutex<usize>>) {
    slow_keep_alive_server(response, Duration::ZERO)
}

/// The same, taking `pause` for every answer.
fn slow_keep_alive_server(response: &'static [u8], pause: Duration) -> (String, Arc<Mutex<usize>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/marketdata", listener.local_addr().unwrap());
    let connections = Arc::new(Mutex::new(0));
    let count = Arc::clone(&connections);
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            *count.lock().unwrap() += 1;
            thread::spawn(move || {
                let (mut head, mut byte) = (Vec::new(), [0]);
                while matches!(stream.read(&mut byte), Ok(1)) {
                    head.push(byte[0]);
                    if head.ends_with(b"\r\n\r\n") {
                        let quote = raw("200 OK", QUOTE);
                        let answer = if head.starts_with(b"GET /ok ") { &quote } else { response };
                        thread::sleep(pause);
                        if stream.write_all(answer).is_err() {
                            return;
                        }
                        head.clear();
                    }
                }
            });
        }
    });
    (base, connections)
}

fn client_with_timeout(base: &str, timeout: Duration) -> RestClient {
    client(base).with_request_timeout(timeout).unwrap()
}

/// Without a length a redirect has no body, though the connection stays open:
/// ureq 3.6 would wait for the server to close it (#464).
#[test]
fn a_redirect_without_a_length_is_followed_at_once() {
    for (response, reused) in [
        (&b"HTTP/1.1 302 Found\r\nLocation: /ok\r\n\r\n"[..], false),
        // What follows the header must not answer the next request.
        (b"HTTP/1.1 302 Found\r\nLocation: /ok\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]", false),
        (b"HTTP/1.1 302 Found\r\nLocation: /ok\r\nTransfer-Encoding: identity\r\n\r\n", false),
        (b"HTTP/1.0 302 Found\r\nLocation: /ok\r\nTransfer-Encoding: chunked\r\n\r\n", false),
        (b"HTTP/1.1 302 Found\r\nLocation: /ok\r\nContent-Length: 3\r\n\r\nabc", true),
        (b"HTTP/1.1 302 Found\r\nLocation: /ok\r\nTransfer-Encoding: gzip, Chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n", true),
        (b"HTTP/1.1 302 Found\r\nLocation: /ok\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n", true),
    ] {
        let shown = String::from_utf8_lossy(response);
        let (base, connections) = keep_alive_server(response);
        let c = client_with_timeout(&base, Duration::from_secs(3));
        let started = Instant::now();
        for _ in 0..3 {
            let answer = quote(&c).unwrap_or_else(|e| panic!("{shown}: {e:?}"));
            assert_eq!(answer["symbol"], "2330", "{shown}");
        }
        assert!(started.elapsed() < Duration::from_secs(2), "{shown}: {:?}", started.elapsed());
        // The connection of a redirect without a length is not used again;
        // the one that gave the answer is.
        assert_eq!(*connections.lock().unwrap(), if reused { 1 } else { 4 }, "{shown}");
    }
}

/// The time of every hop counts toward the one limit (#444).
#[test]
fn redirects_without_a_length_share_the_request_timeout() {
    let pause = Duration::from_millis(300);
    // To itself, so that only the timeout ends it before the tenth hop.
    let (base, connections) =
        slow_keep_alive_server(b"HTTP/1.1 302 Found\r\nLocation: /again\r\n\r\n", pause);
    assert_times_out_after(Duration::from_millis(1000), "redirects", client(&base));
    let hops = *connections.lock().unwrap();
    assert!((2..=4).contains(&hops), "{hops} hops");

    let (base, _) = slow_keep_alive_server(b"HTTP/1.1 302 Found\r\nLocation: /ok\r\n\r\n", pause);
    let answer = quote(&client_with_timeout(&base, Duration::from_secs(5))).expect("within the limit");
    assert_eq!(answer["symbol"], "2330");
}

/// The same for one that is reported as an error: its body is empty.
#[test]
fn an_unfollowed_redirect_without_a_length_has_an_empty_body() {
    for (status, response, body) in [
        (300, &b"HTTP/1.1 300 Choices\r\n\r\n"[..], ""),
        (302, b"HTTP/1.1 302 Found\r\n\r\n", ""),
        (304, b"HTTP/1.1 304 Not Modified\r\n\r\n", ""),
        (302, b"HTTP/1.1 302 Found\r\nTransfer-Encoding: identity\r\n\r\n", ""),
        (302, b"HTTP/1.1 302 Found\r\nContent-Length: 3\r\n\r\nabc", "abc"),
    ] {
        let (base, _) = keep_alive_server(response);
        let started = Instant::now();
        let error = quote(&client_with_timeout(&base, Duration::from_secs(3))).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(2), "{status}: {:?}", started.elapsed());
        assert!(matches!(error, MarketDataError::ApiError { status: got, .. } if got == status), "{error:?}");
        assert_eq!(error.info().body.as_deref(), Some(body), "{status}");
    }

    // ureq hides the length of a gzip body, so it cannot be told from none.
    let mut gzip = gzip_raw("moved");
    gzip.splice(..b"HTTP/1.1 200 OK".len(), *b"HTTP/1.1 302 Found");
    let srv = server(vec![Some(gzip)]);
    let error = quote(&client(&srv.base)).unwrap_err();
    assert_eq!(error.info().body.as_deref(), Some(""));
}

#[test]
fn a_dropped_credential_is_not_sent_again() {
    let origin_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin_port = origin_listener.local_addr().unwrap().port();
    let back = format!("http://127.0.0.1:{origin_port}/back");
    let other = server(vec![Some(redirect(302, &back))]);
    let heads = Arc::new(Mutex::new(Vec::new()));
    let responses = Arc::new(vec![
        Some(redirect(302, &format!("{}/away", other.base))),
        Some(raw("200 OK", QUOTE)),
    ]);
    let seen = Arc::clone(&heads);
    thread::spawn(move || {
        for stream in origin_listener.incoming().flatten() {
            let (responses, seen) = (responses.clone(), seen.clone());
            thread::spawn(move || handle(stream, &responses, &seen));
        }
    });
    let origin = Server { base: format!("http://127.0.0.1:{origin_port}/marketdata"), heads };
    quote(&client_with_secret(&origin.base)).expect("followed there and back");
    assert_eq!(credentials_seen(&other), [false]);
    assert_eq!(credentials_seen(&origin), [true, false]);
}

fn client_with_secret(base: &str) -> RestClient {
    RestClient::new(Auth::ApiKey("sekret-api-key".into())).base_url(base)
}

#[test]
fn an_https_to_http_redirect_gets_no_credential() {
    let pki = pki();
    let target = server(vec![Some(raw("200 OK", QUOTE))]);
    let origin = https_redirector(pki.server_config, &format!("{}/plain", target.base));
    let tls = TlsConfig { root_cert_pem: Some(pki.ca_pem.into_bytes()), ..Default::default() };
    let c = RestClient::with_tls(Auth::ApiKey("sekret-api-key".into()), tls).unwrap();
    quote(&c.base_url(&origin)).expect("followed");
    assert_eq!(credentials_seen(&target), [false]);
}

/// HTTPS server redirecting every request to `location`.
fn https_redirector(config: Arc<rustls::ServerConfig>, location: &str) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let response = redirect(302, location);
    thread::spawn(move || {
        for tcp in listener.incoming().flatten() {
            let (config, response) = (config.clone(), response.clone());
            thread::spawn(move || {
                let Ok(conn) = rustls::ServerConnection::new(config) else { return };
                let mut tls = rustls::StreamOwned::new(conn, tcp);
                let mut chunk = [0u8; 4096];
                while matches!(tls.read(&mut chunk), Ok(n) if n > 0) {
                    if tls.write_all(&response).is_err() || tls.flush().is_err() {
                        return;
                    }
                }
            });
        }
    });
    format!("https://127.0.0.1:{port}/marketdata")
}

#[test]
fn a_redirect_loop_ends_after_ten_hops() {
    let srv = server(vec![Some(redirect(302, "/again"))]);
    let error = quote(&client(&srv.base)).expect_err("loop");
    assert!(matches!(error, MarketDataError::ConnectionError { .. }), "{error:?}");
    assert!(error.is_retryable());
    let text = error.to_string();
    assert!(text.contains(&format!("{}/v1.0/stock/intraday/quote/2330: too many redirects", srv.base)), "{text}");
    assert_eq!(srv.heads.lock().unwrap().len(), 11);
}

#[test]
fn ten_redirects_are_followed() {
    let mut script = vec![Some(redirect(302, "/again")); 10];
    script.push(Some(raw("200 OK", QUOTE)));
    let srv = server(script);
    quote(&client(&srv.base)).expect("the tenth hop answers");
}

#[test]
fn a_redirect_that_cannot_be_followed_is_an_api_error() {
    let cases: [(u16, &[u8]); 4] = [
        (300, b"HTTP/1.1 300 Choices\r\nLocation: /x\r\nContent-Length: 0\r\n\r\n"),
        (302, b"HTTP/1.1 302 Found\r\nContent-Length: 0\r\n\r\n"),
        (302, b"HTTP/1.1 302 Found\r\nLocation: ftp://proxyuser:sekret@example.com/\r\nContent-Length: 0\r\n\r\n"),
        (304, b"HTTP/1.1 304 Not Modified\r\n\r\n"),
    ];
    for (status, response) in cases {
        let srv = server(vec![Some(response.to_vec())]);
        let error = quote(&client(&srv.base)).expect_err("not followed");
        assert!(
            matches!(error, MarketDataError::ApiError { status: got, .. } if got == status),
            "{status}: {error:?}"
        );
        assert_no_secret(&shown(&error));
        assert_eq!(srv.heads.lock().unwrap().len(), 1);
    }
}

/// Credentials in a `Location` are neither sent nor quoted in an error.
#[test]
fn userinfo_in_a_location_is_dropped() {
    let target = server(vec![Some(raw("200 OK", QUOTE))]);
    let location = target.base.replace("//", "//proxyuser:sekret@");
    let origin = server(vec![Some(redirect(302, &location))]);
    quote(&client(&origin.base)).expect("followed");
    assert!(!target.heads.lock().unwrap()[0].contains("Authorization"));

    let origin = server(vec![Some(redirect(302, "http://proxyuser:sekret@127.0.0.1:1/"))]);
    let error = quote(&client(&origin.base)).expect_err("closed port");
    assert!(matches!(error, MarketDataError::ConnectionError { .. }), "{error:?}");
    assert_no_secret(&shown(&error));
}

/// Each hop picks its own route: proxy, `NO_PROXY` or loopback.
#[test]
fn every_hop_is_routed_on_its_own() {
    // Through the proxy, then to loopback: direct.
    let target = server(vec![Some(raw("200 OK", QUOTE))]);
    let origin = server(vec![Some(redirect(302, &format!("{}/x", target.base)))]);
    let (base, authority) = renamed(&origin.base);
    let proxy = TestProxy::start(Mode::Tunnel);
    let c = client_with_secret(&base).proxy_config(all_through(proxy.url(""), None));
    quote(&c).expect("followed");
    assert_eq!(proxy.lines(), [format!("CONNECT {authority} HTTP/1.1")]);
    assert_eq!(credentials_seen(&target), [false]);

    // Through the proxy, then to an excluded host: the direct attempt fails.
    let origin = server(vec![Some(redirect(302, "http://proxied.invalid:1/x"))]);
    let (base, _) = renamed(&origin.base);
    let proxy = TestProxy::start(Mode::Tunnel);
    let c = client(&base).proxy_config(all_through(proxy.url(""), Some(".invalid")));
    let error = quote(&c).expect_err("no such host");
    assert!(!error.to_string().contains("via proxy"), "{error}");
    assert_eq!(proxy.lines().len(), 1, "{:?}", proxy.lines());

    // Direct, then to a host behind the proxy.
    let target = server(vec![Some(raw("200 OK", QUOTE))]);
    let (location, authority) = renamed(&target.base);
    let origin = server(vec![Some(redirect(302, &location))]);
    let proxy = TestProxy::start(Mode::Tunnel);
    let c = client_with_secret(&origin.base).proxy_config(all_through(proxy.url(""), None));
    quote(&c).expect("followed");
    assert_eq!(proxy.lines(), [format!("CONNECT {authority} HTTP/1.1")]);
    assert_eq!(credentials_seen(&target), [false]);
}

/// A closed connection is still retried once, from the first URL.
#[test]
fn a_connection_dropped_after_a_redirect_is_resent_once() {
    let srv = server(vec![Some(redirect(302, "/moved")), hang_up(), Some(redirect(302, "/moved")), Some(raw("200 OK", QUOTE))]);
    quote(&client(&srv.base)).expect("resent");
    assert_eq!(srv.heads.lock().unwrap().len(), 4);
}

fn all_through(proxy_url: String, no_proxy: Option<&str>) -> ProxyConfig {
    ProxyConfig::Vars {
        http: Some(proxy_url.clone()),
        https: Some(proxy_url),
        no_proxy: no_proxy.map(str::to_string),
    }
}

#[test]
fn the_credential_stays_with_the_origin_except_to_upgrade_it() {
    let url = |u: &str| url::Url::parse(u).unwrap();
    for (original, current, next, sent) in [
        ("http://a.test/x", "http://a.test/x", "https://a.test/y", true),
        ("http://a.test:80/x", "http://a.test/x", "https://a.test:443/y", true),
        ("http://a.test/x", "https://a.test/x", "https://a.test/y", true),
        ("http://a.test:8080/x", "http://a.test:8080/x", "https://a.test/y", false),
        ("http://a.test/x", "http://a.test/x", "https://a.test:8443/y", false),
        ("http://a.test/x", "http://a.test/x", "https://b.test/y", false),
        ("http://a.test/x", "https://a.test/x", "http://a.test/y", false),
        ("https://a.test/x", "https://a.test/x", "http://a.test/y", false),
        ("https://a.test/x", "https://a.test/x", "https://A.TEST:443/y", true),
        ("https://a.test/x", "https://a.test/x", "https://sub.a.test/y", false),
    ] {
        let got = super::client::may_send_credential(&url(original), &url(current), &url(next));
        assert_eq!(got, sent, "{original} {current} -> {next}");
    }
}

#[test]
fn several_hosts_each_keep_their_tunnel() {
    let srv = server(vec![Some(raw("200 OK", QUOTE))]);
    let port = srv.base.split(':').nth(2).unwrap().split('/').next().unwrap().to_string();
    let proxy = TestProxy::start(Mode::Require(AUTHORIZATION.to_string()));
    let first = client(&srv.base).proxy_config(all_through(proxy.url(USERINFO), None));
    let clients: Vec<_> = ["a", "b", "c"]
        .iter()
        .map(|h| first.clone().base_url(&format!("http://{h}.test:{port}/marketdata")))
        .collect();
    for _ in 0..3 {
        for c in &clients {
            quote(c).expect("through the proxy");
        }
    }
    let expected: Vec<_> =
        ["a", "b", "c"].iter().map(|h| format!("CONNECT {h}.test:{port} HTTP/1.1")).collect();
    assert_eq!(proxy.lines(), expected);
}

/// Connections opened after the first one resume its TLS session.
#[test]
fn https_through_the_proxy_resumes_the_tls_session() {
    let pki = pki();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let kinds = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&kinds);
    let config = pki.server_config;
    thread::spawn(move || {
        for tcp in listener.incoming().flatten() {
            let (config, seen) = (config.clone(), seen.clone());
            thread::spawn(move || {
                let Ok(conn) = rustls::ServerConnection::new(config) else { return };
                let mut tls = rustls::StreamOwned::new(conn, tcp);
                let mut chunk = [0u8; 4096];
                if !matches!(tls.read(&mut chunk), Ok(n) if n > 0) {
                    return;
                }
                seen.lock().unwrap().push(tls.conn.handshake_kind());
                // One response per connection.
                let response = String::from_utf8(raw("200 OK", QUOTE)).unwrap();
                let response = response.replace("keep-alive", "close");
                let _ = tls.write_all(response.as_bytes());
                tls.conn.send_close_notify();
                let _ = tls.flush();
            });
        }
    });
    let proxy = TestProxy::start(Mode::Tunnel);
    let tls = TlsConfig { root_cert_pem: Some(pki.ca_pem.into_bytes()), ..Default::default() };
    let c = https_client(tls, &format!("https://proxied.test:{port}/marketdata"))
        .proxy_config(all_through(proxy.url(""), None));
    for _ in 0..3 {
        quote(&c).expect("through the proxy");
    }
    let kinds = kinds.lock().unwrap();
    assert_eq!(proxy.lines().len(), 3);
    assert_eq!(kinds[1..], [Some(rustls::HandshakeKind::Resumed); 2], "{kinds:?}");
}

// ---------------------------------------------------------------------------
// Signals (#464).

#[cfg(unix)]
mod signals {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Clone, Copy, Debug)]
    enum Pause {
        BeforeHeader,
        InBody,
        Forever,
    }

    trait Stream: Read + Write {}
    impl<T: Read + Write> Stream for T {}

    /// A server that pauses at one point of its response, and how many
    /// requests it was sent.
    fn pausing_server(
        tls: Option<Arc<rustls::ServerConfig>>,
        response: Vec<u8>,
        pause: Pause,
    ) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let scheme = if tls.is_some() { "https" } else { "http" };
        let base = format!("{scheme}://{}/marketdata", listener.local_addr().unwrap());
        let requests = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&requests);
        let body = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        thread::spawn(move || {
            for tcp in listener.incoming().flatten() {
                let (tls, response, count) = (tls.clone(), response.clone(), Arc::clone(&count));
                thread::spawn(move || {
                    let mut stream: Box<dyn Stream> = match tls {
                        Some(config) => {
                            let conn = rustls::ServerConnection::new(config).unwrap();
                            Box::new(rustls::StreamOwned::new(conn, tcp))
                        }
                        None => Box::new(tcp),
                    };
                    if !matches!(stream.read(&mut [0; 4096]), Ok(n) if n > 0) {
                        return;
                    }
                    count.fetch_add(1, Ordering::SeqCst);
                    let sent = match pause {
                        Pause::BeforeHeader => 0,
                        Pause::InBody => body + 5,
                        Pause::Forever => {
                            thread::sleep(Duration::from_secs(5));
                            return;
                        }
                    };
                    let _ = stream.write_all(&response[..sent]).and_then(|()| stream.flush());
                    thread::sleep(Duration::from_millis(600));
                    let _ = stream.write_all(&response[sent..]).and_then(|()| stream.flush());
                });
            }
        });
        (base, requests)
    }

    /// Make a request on a thread that a handled signal interrupts every
    /// 50 ms, once it has had 200 ms to send the request.
    fn interrupted(c: RestClient) -> Result<serde_json::Value, MarketDataError> {
        extern "C" fn ignore(_: libc::c_int) {}
        // SAFETY: the handler does nothing, and nothing else here uses SIGUSR1.
        // No SA_RESTART, so that macOS interrupts the read as Linux does.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = ignore as *const () as usize;
            assert_eq!(libc::sigaction(libc::SIGUSR1, &action, std::ptr::null_mut()), 0);
        }
        let (send_id, id) = std::sync::mpsc::channel();
        let (send_result, result) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let caller = thread::spawn(move || {
            // SAFETY: no preconditions.
            send_id.send(unsafe { libc::pthread_self() } as usize).unwrap();
            send_result.send(quote(&c)).unwrap();
            // Alive until no more signals are sent to it.
            let _ = released.recv();
        });
        let id = id.recv().unwrap();
        thread::sleep(Duration::from_millis(200));
        let outcome = loop {
            // SAFETY: the thread is alive, as it waits for `release`.
            unsafe { libc::pthread_kill(id as libc::pthread_t, libc::SIGUSR1) };
            match result.recv_timeout(Duration::from_millis(50)) {
                Ok(outcome) => break outcome,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(e) => panic!("{e}"),
            }
        };
        drop(release);
        caller.join().unwrap();
        outcome
    }

    fn check(pause: Pause) {
        for https in [false, true] {
            for response in [raw("200 OK", QUOTE), gzip_raw(QUOTE)] {
                let pki = pki();
                let (base, requests) =
                    pausing_server(https.then_some(pki.server_config), response, pause);
                let tls =
                    TlsConfig { root_cert_pem: Some(pki.ca_pem.into_bytes()), ..Default::default() };
                let q = interrupted(https_client(tls, &base))
                    .unwrap_or_else(|e| panic!("https={https} {pause:?}: {e:?}"));
                assert_eq!(q["symbol"], "2330");
                assert_eq!(requests.load(Ordering::SeqCst), 1, "https={https}: sent once");
            }
        }
    }

    #[test]
    fn a_signal_while_waiting_for_the_header_does_not_fail_the_request() {
        check(Pause::BeforeHeader);
    }

    #[test]
    fn a_signal_while_reading_the_body_does_not_fail_the_request() {
        check(Pause::InBody);
    }

    #[test]
    fn signals_do_not_extend_the_timeout() {
        let (base, requests) = pausing_server(None, raw("200 OK", QUOTE), Pause::Forever);
        let c = RestClient::new(Auth::ApiKey("k".into()))
        .with_request_timeout(Duration::from_millis(500))
        .unwrap()
        .base_url(&base);
        let started = Instant::now();
        let error = interrupted(c).unwrap_err();
        assert!(matches!(error, MarketDataError::TimeoutError { .. }), "{error:?}");
        assert!(started.elapsed() < Duration::from_millis(1500), "{:?}", started.elapsed());
        assert_eq!(requests.load(Ordering::SeqCst), 1);
    }

    /// A server that reads what it is sent and answers with `drip`, one byte
    /// every 100 ms, then nothing.
    fn dripping_server(drip: &'static [u8]) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                thread::spawn(move || {
                    let _ = stream.read(&mut [0; 4096]);
                    for byte in drip {
                        if stream.write_all(&[*byte]).is_err() {
                            return;
                        }
                        thread::sleep(Duration::from_millis(100));
                    }
                    thread::sleep(Duration::from_secs(5));
                });
            }
        });
        address
    }

    fn check_times_out(what: &str, c: RestClient) {
        let started = Instant::now();
        let error = interrupted(c).unwrap_err();
        assert!(matches!(error, MarketDataError::TimeoutError { .. }), "{what}: {error:?}");
        assert!(started.elapsed() < Duration::from_millis(2500), "{what}: {:?}", started.elapsed());
    }

    /// The start of a TLS record of 16 KB, which never gets complete.
    const TLS_DRIP: &[u8] = &{
        let mut record = [0; 50];
        record[0] = 0x16;
        record[1] = 3;
        record[2] = 3;
        record[3] = 0x40;
        record
    };

    #[test]
    fn a_tls_handshake_without_an_answer_times_out() {
        for (what, drip) in [("silent", &[][..]), ("slow", TLS_DRIP)] {
            let base = format!("https://{}/marketdata", dripping_server(drip));
            check_times_out(what, client_with_timeout(&base, Duration::from_millis(500)));
        }
    }

    #[test]
    fn a_proxy_without_an_answer_times_out() {
        const HEAD: &[u8] = b"HTTP/1.1 200 Connection established\r\nX-Slow: yes\r\n";
        for (what, drip) in [("silent", &[][..]), ("slow", HEAD)] {
            for base in ["http://proxied.test/marketdata", "https://proxied.test/marketdata"] {
                let url = Some(format!("http://{}", dripping_server(drip)));
                let c = client_with_timeout(base, Duration::from_millis(500)).proxy_config(
                    ProxyConfig::Vars { http: url.clone(), https: url, no_proxy: None },
                );
                check_times_out(&format!("{what} {base}"), c);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The request timeout covers the whole request (#444).

/// A server that runs `script` on each connection, given how many came before.
fn scripted(script: fn(usize, TcpStream)) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/marketdata", listener.local_addr().unwrap());
    let connections = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&connections);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let index = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            thread::spawn(move || script(index, stream));
        }
    });
    (base, connections)
}

/// `bytes`, one every 100 ms.
fn drip(mut stream: TcpStream, bytes: &[u8]) {
    for byte in bytes {
        if stream.write_all(&[*byte]).is_err() {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// A request that has 600 ms fails with a `TimeoutError` after about that.
fn assert_times_out(case: &str, c: RestClient) {
    assert_times_out_after(Duration::from_millis(600), case, c);
}

fn assert_times_out_after(timeout: Duration, case: &str, c: RestClient) {
    let c = c.with_request_timeout(timeout).unwrap();
    let started = Instant::now();
    let error = quote(&c).expect_err(case);
    let elapsed = started.elapsed();
    assert!(matches!(error, MarketDataError::TimeoutError { .. }), "{case}: {error:?}");
    let late = timeout + Duration::from_millis(900);
    assert!((timeout..late).contains(&elapsed), "{case}: {elapsed:?}");
}

#[test]
fn the_timeout_covers_a_response_that_trickles_in() {
    let (base, _) = scripted(|_, mut stream| {
        let _ = stream.read(&mut [0; 4096]);
        drip(stream, &raw("200 OK", QUOTE));
    });
    assert_times_out("header", client(&base));

    let (base, _) = scripted(|_, mut stream| {
        let _ = stream.read(&mut [0; 4096]);
        thread::sleep(Duration::from_millis(400));
        let response = raw("200 OK", QUOTE);
        let body = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
        let _ = stream.write_all(&response[..body]);
        drip(stream, &response[body..]);
    });
    assert_times_out("late header, then body", client(&base));
}

#[test]
fn the_timeout_covers_every_redirect() {
    let (base, connections) = scripted(|_, mut stream| {
        while matches!(stream.read(&mut [0; 4096]), Ok(n) if n > 0) {
            thread::sleep(Duration::from_millis(250));
            let _ = stream.write_all(&redirect(302, "/again"));
        }
    });
    assert_times_out("redirects", client(&base));
    assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 1, "hops share a connection");
}

#[test]
fn the_timeout_covers_the_resend() {
    let (base, connections) = scripted(|index, mut stream| {
        let _ = stream.read(&mut [0; 4096]);
        thread::sleep(if index == 0 { Duration::from_millis(1100) } else { Duration::from_secs(4) });
    });
    // The resend with a time of its own would end after 2.6 seconds.
    assert_times_out_after(Duration::from_millis(1500), "resend", client(&base));
    assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 2, "resent once");
}

#[test]
fn the_timeout_covers_the_proxy_and_the_tls_handshake() {
    let (silent, _) = scripted(|_, _stream| thread::sleep(Duration::from_secs(3)));
    assert_times_out("handshake", client(&silent.replace("http:", "https:")));

    let (slow, _) = scripted(|_, mut stream| {
        let _ = stream.read(&mut [0; 4096]);
        drip(stream, b"HTTP/1.1 200 Connection established\r\n\r\n");
    });
    let proxy_url = slow.trim_end_matches("/marketdata").to_string();
    for scheme in ["http", "https"] {
        let c = proxied(&format!("{scheme}://proxied.test/marketdata"), proxy_url.clone(), None);
        assert_times_out(&format!("{scheme} through a slow proxy"), c);
    }
}

/// Read one request, which may come in several writes.
fn read_head(stream: &mut TcpStream) {
    let (mut head, mut byte) = (Vec::new(), [0]);
    while !head.ends_with(b"\r\n\r\n") && matches!(stream.read(&mut byte), Ok(1)) {
        head.push(byte[0]);
    }
}

/// A new timeout also applies to a proxy the client has used before.
#[test]
fn a_new_timeout_applies_to_a_proxy_already_used() {
    // The tunnel ends at the proxy, which answers the first connection only.
    let (proxy, _) = scripted(|index, mut stream| {
        read_head(&mut stream);
        if index == 0 {
            let _ = stream.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n");
            read_head(&mut stream);
            let _ = stream.write_all(&raw("200 OK", QUOTE));
        } else {
            thread::sleep(Duration::from_secs(3));
        }
    });
    let proxy_url = proxy.trim_end_matches("/marketdata").to_string();
    let c = proxied("http://proxied.test/marketdata", proxy_url, None);
    quote(&c).expect("through the proxy");
    assert_times_out_after(Duration::from_millis(500), "a used proxy", c.clone());
}

/// The status is known, so it is the error; only the body is missing.
#[test]
fn an_http_error_whose_body_stalls_is_reported_at_the_timeout() {
    let (base, _) = scripted(|_, mut stream| {
        let _ = stream.read(&mut [0; 4096]);
        let _ = stream.write_all(b"HTTP/1.1 503 Busy\r\nContent-Length: 100\r\n\r\nabc");
        thread::sleep(Duration::from_secs(3));
    });
    let c = client(&base).with_request_timeout(Duration::from_millis(600)).unwrap();
    let started = Instant::now();
    let error = quote(&c).unwrap_err();
    assert!(matches!(error, MarketDataError::ApiError { status: 503, .. }), "{error:?}");
    assert_eq!(error.info().body, None);
    assert!(started.elapsed() < Duration::from_millis(1800), "{:?}", started.elapsed());
}

#[test]
fn a_timeout_below_one_millisecond_is_a_config_error() {
    for timeout in [Duration::ZERO, Duration::from_micros(999)] {
        let error = client("http://127.0.0.1:1").with_request_timeout(timeout).err().unwrap();
        assert!(matches!(error, MarketDataError::ConfigError(_)), "{error:?}");
        assert_eq!(error.to_error_code(), 1004);
    }
    assert!(client("http://127.0.0.1:1").with_request_timeout(Duration::from_millis(1)).is_ok());
}

#[test]
fn the_longest_timeout_is_accepted() {
    let srv = server(vec![Some(redirect(302, "/moved")), Some(raw("200 OK", QUOTE))]);
    let c = client(&srv.base).with_request_timeout(Duration::MAX).unwrap();
    quote(&c).expect("answered");
}

/// The timeout can be set before or after the other settings, and a clone
/// made earlier keeps its own.
#[test]
fn setting_the_timeout_keeps_the_other_settings() {
    let pki = pki();
    let base = https_server(pki.server_config);
    let tls = TlsConfig { root_cert_pem: Some(pki.ca_pem.into_bytes()), ..Default::default() };
    let first = https_client(tls, &base);
    let second = first.clone().with_request_timeout(Duration::from_secs(5)).unwrap();
    quote(&second).expect("same root CA and base URL");
    quote(&first).expect("unchanged");
}

/// A user name and password in the base URL are in no error (#494). The rest
/// of the URL still says where the request went.
#[test]
fn errors_do_not_show_the_base_url_userinfo() {
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let with_userinfo = |base: &str| base.replace("http://", &format!("http://{USERINFO}@"));
    let client = |base: &str| {
        RestClient::new(Auth::ApiKey("k".into()))
            .with_request_timeout(Duration::from_millis(500))
            .unwrap()
            .base_url(base)
    };

    let refused = quote(&client(&with_userinfo(&format!("http://127.0.0.1:{closed}/marketdata"))))
        .expect_err("nothing listens");
    assert!(matches!(refused, MarketDataError::ConnectionError { .. }), "{refused:?}");
    assert_no_secret(&shown(&refused));
    let text = refused.to_string();
    let rest = format!("http://***@127.0.0.1:{closed}/marketdata/v1.0/stock/intraday/quote/2330: ");
    assert!(text.contains(&rest), "{text}");

    let query = format!("http://127.0.0.1:{closed}/md?mail=a@b.c&token=sekret");
    let refused = quote(&client(&query)).expect_err("nothing listens");
    assert_no_secret(&shown(&refused));

    let silent = server(vec![None]);
    let late = quote(&client(&with_userinfo(&silent.base))).expect_err("no answer");
    assert!(matches!(late, MarketDataError::TimeoutError { .. }), "{late:?}");
    assert_no_secret(&shown(&late));

    // Cut off inside the body.
    let cut = b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{".to_vec();
    let srv = server(vec![Some([cut, b"\r\n".to_vec()].concat())]);
    let body = quote(&client(&with_userinfo(&srv.base))).expect_err("a body cut short");
    assert_no_secret(&shown(&body));

    // The failure comes after a redirect that keeps the user name.
    let srv = server(vec![Some(redirect(302, "/next")), None]);
    let hop = quote(&client(&with_userinfo(&srv.base))).expect_err("no answer to the second hop");
    assert_no_secret(&shown(&hop));

    let proxy = TestProxy::start(Mode::Reject(407));
    let base = format!("http://{USERINFO}@proxied.test/marketdata");
    let rejected = quote(&proxied(&base, proxy.url(USERINFO), None)).expect_err("407");
    assert!(rejected.to_string().contains("via proxy http://127.0.0.1:"), "{rejected}");
    assert_no_secret(&shown(&rejected));
}

/// URLs that cannot be requested at all, some repeated by ureq in its error.
/// Some are read as a request to the user name, hence `.invalid` there too.
#[test]
fn errors_about_an_unusable_base_url_do_not_show_its_userinfo() {
    for base in [
        "//proxyuser.invalid:sekret@host.invalid/marketdata",
        "proxyuser.invalid:sekret@host.invalid/marketdata",
        "ftp://proxyuser.invalid:sekret@host.invalid/marketdata",
        "http://proxyuser.invalid:sekret@host.invalid:99999/marketdata",
        "http://proxyuser.invalid:sekret@/marketdata",
        "http://proxyuser.invalid:se kret/sekret@host.invalid/marketdata",
        "http://proxyuser.invalid:pa#sekret@host.invalid/marketdata",
        "http://proxyuser.invalid:pa?sekret@host.invalid/marketdata",
        "http://proxyuser.invalid:pa@sekret@/marketdata",
    ] {
        let error = quote(&RestClient::new(Auth::ApiKey("k".into())).base_url(base)).expect_err(base);
        assert_no_secret(&shown(&error));
    }
}
