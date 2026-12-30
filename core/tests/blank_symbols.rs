//! A `subscribe` that names nothing but blanks, or nothing at all, is
//! `InvalidParameter` on both clients: it used to return `Ok` after sending
//! `"symbols": []` (#526). Nothing is sent and the stored subscriptions are
//! left as they are.

#![cfg(feature = "tokio-comp")]

#[path = "common/mod.rs"]
mod common;

use marketdata_core::aio::WebSocketClient as AsyncWebSocketClient;
use marketdata_core::websocket::channels::{FutOptSubscription, StockSubscription};
use marketdata_core::{
    error_code, AuthRequest, Channel, ConnectionConfig, FutOptChannel, MarketDataError,
    ReconnectionConfig, Symbols, WebSocketClient,
};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::mpsc;

const LIMIT: Duration = Duration::from_secs(5);

fn blank_symbols() -> Vec<Symbols> {
    vec![
        "".into(),
        "  ".into(),
        "\t\n".into(),
        "\u{3000}".into(),
        vec!["", " "].into(),
        Vec::<String>::new().into(),
    ]
}

fn assert_no_symbol(result: Result<(), MarketDataError>) {
    let err = result.expect_err("a call that names no symbol must fail");
    assert_eq!(err.to_error_code(), error_code::INVALID_PARAMETER, "{err}");
    assert_eq!(
        err.to_string(),
        "Invalid parameter 'symbols': at least one symbol is required"
    );
}

/// One acking connection, and the frames it receives.
async fn server() -> (common::MockServerHandle, mpsc::UnboundedReceiver<String>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let server = common::spawn(common::AfterAuth::AckSubscribes {
        echo: false,
        frames: tx,
        id_prefix: "srv".into(),
    })
    .await;
    (server, rx)
}

/// The `(event, data)` of the next `count` subscribe frames.
/// Frames arrive in order, so one sent by a refused call would be among them.
async fn next_frames(
    frames: &mut mpsc::UnboundedReceiver<String>,
    count: usize,
) -> Vec<(String, Value)> {
    let mut seen = Vec::new();
    while seen.len() < count {
        let frame = tokio::time::timeout(LIMIT, frames.recv())
            .await
            .expect("timed out waiting for a frame")
            .expect("server gone");
        let frame: Value = serde_json::from_str(&frame).unwrap();
        let event = frame["event"].as_str().unwrap_or_default().to_owned();
        if event == "subscribe" {
            seen.push((event, frame["data"].clone()));
        }
    }
    seen
}

fn expected_frames() -> Vec<(String, Value)> {
    vec![
        (
            "subscribe".into(),
            json!({"channel": "trades", "symbol": "2330"}),
        ),
        (
            "subscribe".into(),
            json!({"channel": "trades", "symbol": "TXFA4"}),
        ),
    ]
}

#[tokio::test(flavor = "multi_thread")]
async fn async_blank_calls_are_refused_and_send_nothing() {
    let (server, mut frames) = server().await;
    let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
    let client =
        AsyncWebSocketClient::with_reconnection_config(config, ReconnectionConfig::disabled());

    // Before `connect()`: nothing is recorded to be sent later.
    for symbols in blank_symbols() {
        let stock = StockSubscription::new(Channel::Trades, symbols.clone());
        assert_no_symbol(client.subscribe(stock).await);
        let futopt = FutOptSubscription::new(FutOptChannel::Trades, symbols);
        assert_no_symbol(client.subscribe_futopt(futopt).await);
    }
    assert_eq!(client.subscription_count(), 0);

    client.connect().await.expect("connect");
    for symbols in blank_symbols() {
        let stock = StockSubscription::new(Channel::Trades, symbols.clone());
        assert_no_symbol(client.subscribe(stock).await);
        let futopt = FutOptSubscription::new(FutOptChannel::Trades, symbols);
        assert_no_symbol(client.subscribe_futopt(futopt).await);
    }
    // The field is public: blank after `new()` is refused too.
    let mut stock = StockSubscription::new(Channel::Trades, "2330");
    stock.symbols = Symbols::Single(" ".into());
    assert_no_symbol(client.subscribe(stock).await);
    assert_eq!(client.subscription_count(), 0);

    let stock = StockSubscription::new(Channel::Trades, ["", "2330", " "]);
    client.subscribe(stock).await.expect("subscribe");
    let futopt = FutOptSubscription::new(FutOptChannel::Trades, [" ", "TXFA4"]);
    client
        .subscribe_futopt(futopt)
        .await
        .expect("subscribe futopt");

    // A refused call leaves the subscriptions there are alone.
    let blank = StockSubscription::new(Channel::Trades, "");
    assert_no_symbol(client.subscribe(blank).await);
    assert_eq!(client.subscription_count(), 2);
    assert_eq!(next_frames(&mut frames, 2).await, expected_frames());
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_blank_calls_are_refused_and_send_nothing() {
    let (server, mut frames) = server().await;
    let url = server.url.clone();
    let client = tokio::task::spawn_blocking(move || {
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        let client =
            WebSocketClient::with_reconnection_config(config, ReconnectionConfig::disabled());
        let refused = || {
            for symbols in blank_symbols() {
                let stock = StockSubscription::new(Channel::Trades, symbols.clone());
                assert_no_symbol(client.subscribe(stock));
                let futopt = FutOptSubscription::new(FutOptChannel::Trades, symbols);
                assert_no_symbol(client.subscribe_futopt(futopt));
            }
            let mut stock = StockSubscription::new(Channel::Trades, "2330");
            stock.symbols = Symbols::Single(" ".into());
            assert_no_symbol(client.subscribe(stock));
        };

        // Before `connect()`: nothing is recorded to be sent later.
        refused();
        assert_eq!(client.subscription_count(), 0);

        client.connect().expect("connect");
        refused();
        assert_eq!(client.subscription_count(), 0);

        let stock = StockSubscription::new(Channel::Trades, ["", "2330", " "]);
        client.subscribe(stock).expect("subscribe");
        let futopt = FutOptSubscription::new(FutOptChannel::Trades, [" ", "TXFA4"]);
        client.subscribe_futopt(futopt).expect("subscribe futopt");

        // A refused call leaves the subscriptions there are alone.
        refused();
        assert_eq!(client.subscription_count(), 2);
        client
    })
    .await
    .expect("sync client thread");
    assert_eq!(next_frames(&mut frames, 2).await, expected_frames());
    tokio::task::spawn_blocking(move || drop(client))
        .await
        .expect("drop client");
}
