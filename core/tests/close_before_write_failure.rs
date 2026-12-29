//! A write that fails when the server's Close has already arrived (#574): the
//! Close decides what is reported and whether to reconnect.
//!
//! The server makes the write fail by resetting the connection. On Windows
//! that also discards what the client has not read yet, so there the Close can
//! be gone before either client gets to it; see [`lost_on_windows`]. The unit
//! tests of the owner thread do without a reset, and are the same everywhere.

#![cfg(feature = "tokio-comp")]

#[path = "common/pair.rs"]
mod pair;

use marketdata_core::{
    aio, AuthRequest, ConnectionConfig, ConnectionEvent, HealthCheckConfig, StreamItem, TlsConfig,
    WebSocketRequest,
};
use pair::*;
use rcgen::{CertificateParams, KeyPair};
use serde_json::json;
use std::net::TcpListener;
use std::sync::Arc;
use std::thread;
use tungstenite::protocol::CloseFrame;
use tungstenite::Message;

/// More than the socket buffers of both ends hold, and than the server reads
/// as one frame.
const TOO_LARGE: usize = 32 * 1024 * 1024;

/// A Close without a code. Frames before it go out in the same write: a second
/// small one could be held back by the kernel, and lost with the connection.
const CLOSE: &[u8] = &[0x88, 0];

/// While the client is in the middle of writing a frame, the server sends
/// what `last` does and drops the connection. Returns the events from the
/// loss on, up to the end of the stream or the next connection, and how many
/// connections there were. A subscription that was still queued is sent on the
/// next one.
fn lose_mid_write(kind: Kind, last: impl FnOnce(&mut Connection)) -> (Vec<String>, usize) {
    let server = Server::start([]);
    let client = kind.client(&server, quick());
    client.connect().unwrap();
    let mut connection = server.accept();
    client.read_until_message("authenticated");

    client.send(WebSocketRequest::ping(Some("x".repeat(TOO_LARGE)))).unwrap();
    // The server refuses the frame at its header, so the rest of it stays
    // unread: from here on the write cannot finish.
    assert!(matches!(connection.read(), Sent::Gone(_)));
    client.subscribe("2330");
    last(&mut connection);
    drop(connection);

    let mut items = client.read_until_event(|e| matches!(e, ConnectionEvent::Disconnected { .. }));
    let Some(StreamItem::Event(ConnectionEvent::Disconnected { will_reconnect, .. })) = items.last()
    else {
        unreachable!()
    };
    if *will_reconnect {
        items.extend(client.read_until_event(|e| matches!(e, ConnectionEvent::Authenticated { .. })));
        let next = server.accept().read_subscribe();
        assert_eq!(next, json!({"channel": "trades", "symbol": "2330"}), "{kind:?}");
    } else {
        items.extend(client.read_to_end());
    }
    (shown(&items), server.accepted())
}

/// The events in short, those that tell of the loss in full.
fn shown(items: &[StreamItem]) -> Vec<String> {
    items
        .iter()
        .filter_map(|item| match item {
            StreamItem::Event(ConnectionEvent::Disconnected { .. } | ConnectionEvent::Error(_)) => {
                Some(format!("{item:?}"))
            }
            StreamItem::Event(_) => names(std::slice::from_ref(item)).pop(),
            _ => None,
        })
        .collect()
}

fn disconnected(code: &str, reason: &str, will_reconnect: bool) -> String {
    format!(
        "Event(Disconnected {{ code: {code}, reason: {reason:?}, intent: Server, \
         will_reconnect: {will_reconnect} }})"
    )
}

/// Whether `events` are those of a connection lost without a Close, `error`
/// being how the message starts, up to them or up to the next connection.
fn is_lost(events: &[String], error: &str) -> bool {
    let [first, second, rest @ ..] = events else { return false };
    first.starts_with("Event(Error(ErrorInfo { code: 3002, source_kind: ")
        && first.contains(&format!("message: \"{error}"))
        && second.starts_with(&format!("Event(Disconnected {{ code: None, reason: \"{error}"))
        && second.ends_with("intent: Network, will_reconnect: true })")
        && (rest.is_empty() || rest == ["Reconnecting 1", "Connecting", "Connected", "Authenticated"])
}

/// Whether Windows discarded the Close, so that `kind` reports a lost
/// connection. **What happens there, not what is wanted**; elsewhere `false`.
///
/// Seen in 160 runs on GitHub's Windows runners:
/// - the async client reads while it writes, so it is a race between the Close
///   and the reset right behind it. It lost all but one of 640, with TLS or
///   without;
/// - the sync client with TLS always loses the Close: it writes record by
///   record, and is still at it when the reset arrives;
/// - the sync client without TLS gets to the Close in most runs, not in all.
///   Windows may take the whole frame at once, however large. The client then
///   goes on to read, and that is a race too. The failure may be the write's or
///   the read's.
fn lost_on_windows(kind: Kind, tls: bool, events: &[String]) -> bool {
    if cfg!(not(windows)) {
        return false;
    }
    let (errors, always): (&[&str], bool) = match (kind, tls) {
        (Kind::Async, _) => (&["WebSocket error: ", "WebSocket write error: "], false),
        (Kind::Sync, true) => (&["WebSocket write error: "], true),
        (Kind::Sync, false) => (&["WebSocket write error: ", "WebSocket read error: "], false),
    };
    let lost = errors.iter().any(|error| is_lost(events, error));
    assert!(lost || !always, "{kind:?} got to the Close on Windows: {events:#?}");
    lost
}

#[test]
fn a_normal_close_is_final() {
    both(|kind| {
        let seen = lose_mid_write(kind, |server| server.close(Some(1000)));
        if lost_on_windows(kind, false, &seen.0) {
            return assert_eq!(seen.1, 2, "{kind:?}");
        }
        assert_eq!(seen, (vec![disconnected("Some(1000)", "bye", false)], 1), "{kind:?}");
    });
}

#[test]
fn rejected_credentials_are_final() {
    both(|kind| {
        let seen = lose_mid_write(kind, |server| {
            let error = error(1000).to_string();
            let text = [&[0x81, error.len() as u8], error.as_bytes()].concat();
            server.send_raw(&[&text[..], CLOSE].concat());
        });
        if lost_on_windows(kind, false, &seen.0) {
            return assert_eq!(seen.1, 2, "{kind:?}");
        }
        let end = disconnected("None", "Server initiated close", false);
        assert_eq!(seen, (vec![end], 1), "{kind:?}");
    });
}

/// The connection is then lost like any other, but the server's error decides
/// on the reconnect.
#[test]
fn rejected_credentials_are_final_without_a_close() {
    both(|kind| {
        let (events, connections) = lose_mid_write(kind, |server| {
            let error = error(1000).to_string();
            server.send_raw(&[&[0x81, error.len() as u8], error.as_bytes()].concat());
        });
        if lost_on_windows(kind, false, &events) {
            return assert_eq!(connections, 2, "{kind:?}");
        }
        assert_eq!((events.len(), connections), (2, 1), "{kind:?}: {events:#?}");
        assert!(events[0].starts_with("Event(Error(ErrorInfo { code: 3002, "), "{kind:?}: {events:#?}");
        assert!(events[1].starts_with("Event(Disconnected { code: None, "), "{kind:?}: {events:#?}");
        let end = "intent: Network, will_reconnect: false })";
        assert!(events[1].ends_with(end), "{kind:?}: {events:#?}");
    });
}

#[test]
fn another_close_is_reported_with_its_code() {
    both(|kind| {
        let (events, connections) = lose_mid_write(kind, |server| server.close(Some(1001)));
        assert_eq!(connections, 2, "{kind:?}");
        if lost_on_windows(kind, false, &events) {
            return;
        }
        assert_eq!(events[0], disconnected("Some(1001)", "bye", true), "{kind:?}: {events:#?}");
    });
}

/// The Pong for it cannot be written either (#584).
#[test]
fn a_ping_before_the_close_does_not_hide_it() {
    both(|kind| {
        let seen = lose_mid_write(kind, |server| {
            server.send_raw(&[&b"\x89\x01p"[..], b"\x88\x05\x03\xe8bye"].concat());
        });
        if lost_on_windows(kind, false, &seen.0) {
            return assert_eq!(seen.1, 2, "{kind:?}");
        }
        assert_eq!(seen, (vec![disconnected("Some(1000)", "bye", false)], 1), "{kind:?}");
    });
}

/// Only the sync client: the async one names the failed read instead. So may
/// the sync one on Windows, for the reason given at [`lost_on_windows`].
#[test]
fn without_a_close_the_failed_write_is_reported() {
    let (events, connections) = lose_mid_write(Kind::Sync, |_| {});
    let reported = is_lost(&events, "WebSocket write error: ")
        || (cfg!(windows) && is_lost(&events, "WebSocket read error: "));
    assert!(reported && events.len() == 6, "{events:#?}");
    assert_eq!(connections, 2);
}

/// Over TLS, what is left of the failed frame must not be written before the
/// Close is read.
#[test]
fn a_normal_close_is_final_with_tls() {
    normal_close_with_tls(false);
}

#[test]
fn a_ping_before_the_close_does_not_hide_it_with_tls() {
    normal_close_with_tls(true);
}

fn normal_close_with_tls(ping: bool) {
    let key = KeyPair::generate().unwrap();
    let cert = CertificateParams::new(vec!["localhost".into()]).unwrap().self_signed(&key).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let server_config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
        )
        .unwrap();
    let server_config = Arc::new(server_config);

    both(|kind| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("wss://localhost:{}/", listener.local_addr().unwrap().port());
        let session = rustls::ServerConnection::new(Arc::clone(&server_config)).unwrap();
        let server = thread::spawn(move || {
            let (tcp, _) = listener.accept().unwrap();
            let mut ws = tungstenite::accept(rustls::StreamOwned::new(session, tcp)).unwrap();
            ws.read().unwrap();
            ws.send(Message::Text(r#"{"event":"authenticated"}"#.into())).unwrap();
            // As in `lose_mid_write`.
            assert!(ws.read().is_err());
            if ping {
                ws.write(Message::Ping("p".into())).unwrap();
            }
            ws.close(Some(CloseFrame { code: 1000.into(), reason: "bye".into() })).unwrap();
        });

        let mut tls = TlsConfig::default();
        tls.root_cert_pem = Some(cert.pem().into_bytes());
        let config = ConnectionConfig::builder(&url, AuthRequest::with_api_key("test-key"))
            .tls(tls)
            .proxy_config(marketdata_core::proxy::ProxyConfig::Disabled)
            .build();
        let health = HealthCheckConfig::disabled();
        let client = match kind {
            Kind::Sync => Client::Sync(marketdata_core::WebSocketClient::with_full_config(
                config,
                quick(),
                health,
            )),
            Kind::Async => Client::Async(
                aio::WebSocketClient::with_full_config(config, quick(), health),
                tokio::runtime::Runtime::new().unwrap(),
            ),
        };
        client.connect().unwrap();
        client.read_until_message("authenticated");
        client.send(WebSocketRequest::ping(Some("x".repeat(TOO_LARGE)))).unwrap();

        let events =
            client.read_until_event(|e| matches!(e, ConnectionEvent::Disconnected { .. }));
        server.join().unwrap();
        let events = shown(&events);
        if lost_on_windows(kind, true, &events) {
            return;
        }
        assert_eq!(events, [disconnected("Some(1000)", "bye", false)], "{kind:?}");
    });
}
