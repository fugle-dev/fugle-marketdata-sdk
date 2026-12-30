//! Subscription replay after a reconnect (#82, #111), and after the first
//! `connect()` for what was subscribed before it (#407).
//!
//! A reconnect must re-send every stored subscription on all four paths:
//! auto-reconnect and manual `reconnect()` of both clients. Acknowledged ones
//! are batched into one frame per channel and modifier; ones never
//! acknowledged are sent as their `subscribe` calls were (#621). The acks for
//! the batched frames must refresh the server ids, so unsubscribing one symbol
//! afterwards sends the new id. Failures to re-send are covered by the unit tests next to each replay helper. The
//! replayed frames reach the wire, and a failure to replay one is reported,
//! only after the reconnect's `Authenticated` on both clients (#174).
//!
//! Once reconnect attempts run out the client is closed: `reconnect()`
//! returns `ClientClosed` on both clients.
//!
//! The scenarios a server acks run against one that echoes the `requestId` of
//! a subscribe (#624) and one that does not: the frames are the same.

#![cfg(feature = "tokio-comp")]

#[path = "common/mod.rs"]
mod common;

use marketdata_core::aio::WebSocketClient as AsyncWebSocketClient;
use marketdata_core::websocket::{ConnectionEvent, StockSubscription};
use marketdata_core::{
    AuthRequest, Channel, ConnectionConfig, ConnectionState, FutOptChannel, FutOptSubscription, MarketDataError,
    ReconnectionConfig, StreamItem, StreamReceiver, WebSocketClient,
};
use serde_json::json;
use std::time::Duration;
use tokio::sync::mpsc;

/// Collect subscribe frames from `frames` until `count` arrived or `limit` elapsed.
async fn subscribe_frames(
    frames: &mut mpsc::UnboundedReceiver<String>,
    count: usize,
    limit: Duration,
) -> Vec<String> {
    let mut seen = Vec::new();
    let _ = tokio::time::timeout(limit, async {
        while seen.len() < count {
            match frames.recv().await {
                Some(frame) if frame.contains("\"subscribe\"") => seen.push(frame),
                Some(_) => continue,
                None => break,
            }
        }
    })
    .await;
    seen
}

/// Subscribe calls in this order: trades batch, books batch, odd-lot
/// trades, then another trades symbol that must join the first batch.
fn stock_subscriptions() -> Vec<StockSubscription> {
    vec![
        StockSubscription::new(Channel::Trades, vec!["2330", "2454"]),
        StockSubscription::new(Channel::Books, vec!["2317", "0050"]),
        StockSubscription::new(Channel::Trades, "2603").with_odd_lot(true),
        StockSubscription::new(Channel::Trades, "2881"),
    ]
}

/// The `data` of each resubscribe frame for [`stock_subscriptions`], none of
/// them acknowledged: one per call.
fn unacknowledged_resubscribe_data() -> Vec<serde_json::Value> {
    vec![
        json!({"channel": "trades", "symbols": ["2330", "2454"]}),
        json!({"channel": "books", "symbols": ["2317", "0050"]}),
        json!({"channel": "trades", "symbol": "2603", "intradayOddLot": true}),
        json!({"channel": "trades", "symbol": "2881"}),
    ]
}

/// The `data` of each resubscribe frame for [`stock_subscriptions`], all of
/// them acknowledged.
fn expected_resubscribe_data() -> Vec<serde_json::Value> {
    vec![
        json!({"channel": "trades", "symbols": ["2330", "2454", "2881"]}),
        json!({"channel": "books", "symbols": ["2317", "0050"]}),
        json!({"channel": "trades", "symbol": "2603", "intradayOddLot": true}),
    ]
}

/// Assert `frames` are exactly the resubscribe frames `expected`.
async fn assert_resubscribe(
    frames: &mut mpsc::UnboundedReceiver<String>,
    expected: Vec<serde_json::Value>,
) {
    let seen = subscribe_frames(frames, expected.len(), Duration::from_secs(5)).await;
    let data: Vec<serde_json::Value> = seen
        .iter()
        .map(|frame| serde_json::from_str::<serde_json::Value>(frame).unwrap()["data"].clone())
        .collect();
    assert_eq!(data, expected, "these frames, in order");
    let extra = subscribe_frames(frames, 1, Duration::from_millis(300)).await;
    assert!(extra.is_empty(), "no frames beyond these, got {extra:?}");
}

/// Block until `count` `subscribed` acks have been read off `stream`.
fn wait_for_acks(stream: &StreamReceiver, count: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let mut acks = 0;
    while acks < count {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match stream.receive_timeout(left) {
            Ok(Some(StreamItem::Message(m))) if m.event == "subscribed" => acks += 1,
            Ok(Some(_)) => continue,
            other => panic!("expected {count} subscribed acks, got {acks} then {other:?}"),
        }
    }
}

/// The unsubscribe frame's `data`, skipping other frames.
async fn unsubscribe_data(frames: &mut mpsc::UnboundedReceiver<String>) -> serde_json::Value {
    let frame = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let frame = frames.recv().await.expect("frame stream open");
            if frame.contains("\"unsubscribe\"") {
                return frame;
            }
        }
    })
    .await
    .expect("unsubscribe frame");
    serde_json::from_str::<serde_json::Value>(&frame).unwrap()["data"].clone()
}

/// Two acking connections: `old` for `connect()`, `new` for `reconnect()`.
async fn acking_servers(echo: bool) -> (
    common::MockServerHandle,
    mpsc::UnboundedReceiver<String>,
    mpsc::UnboundedReceiver<String>,
) {
    let (old_tx, old_rx) = mpsc::unbounded_channel();
    let (new_tx, new_rx) = mpsc::unbounded_channel();
    let server = common::spawn_sequence(vec![
        common::AfterAuth::AckSubscribes { frames: old_tx, id_prefix: "old".into(), echo },
        common::AfterAuth::AckSubscribes { frames: new_tx, id_prefix: "new".into(), echo },
    ])
    .await;
    (server, old_rx, new_rx)
}

fn remaining_keys() -> Vec<String> {
    ["trades:2330", "trades:2881", "books:2317", "books:0050", "trades:2603:oddlot"]
        .map(String::from)
        .to_vec()
}

fn sorted(mut keys: Vec<String>) -> Vec<String> {
    keys.sort();
    keys
}

#[tokio::test(flavor = "multi_thread")]
async fn async_manual_reconnect_batches_and_unsubscribe_uses_new_id() {
    for echo in [false, true] {
        let (server, _old_rx, mut new_rx) = acking_servers(echo).await;
        let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
        let client = AsyncWebSocketClient::with_reconnection_config(config, ReconnectionConfig::disabled());
        let stream = client.stream_receiver();
        client.connect().await.expect("connect");
        for sub in stock_subscriptions() {
            client.subscribe(sub).await.expect("subscribe");
        }
        tokio::task::block_in_place(|| wait_for_acks(&stream, 4));

        client.reconnect().await.expect("reconnect");
        assert_resubscribe(&mut new_rx, expected_resubscribe_data()).await;
        tokio::task::block_in_place(|| wait_for_acks(&stream, 3));

        client.unsubscribe(["trades:2454"]).await.expect("unsubscribe");
        assert_eq!(unsubscribe_data(&mut new_rx).await, json!({"id": "new:trades:2454"}));
        assert_eq!(sorted(client.subscription_keys()), sorted(remaining_keys()));
    }
}

#[tokio::test]
async fn sync_manual_reconnect_batches_and_unsubscribe_uses_new_id() {
    for echo in [false, true] {
        let (server, _old_rx, mut new_rx) = acking_servers(echo).await;
        let url = server.url.clone();
        let client = tokio::task::spawn_blocking(move || {
            let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
            let client =
                WebSocketClient::with_reconnection_config(config, ReconnectionConfig::disabled());
            let stream = client.stream_receiver();
            client.connect().expect("connect");
            for sub in stock_subscriptions() {
                client.subscribe(sub).expect("subscribe");
            }
            wait_for_acks(&stream, 4);
            client.reconnect().expect("reconnect");
            // Stopping the supervisor recorded `Closed { Client }`, which
            // `reconnect()` reopened (#82, #93).
            assert!(client.is_connected(), "{:?}", client.state());
            wait_for_acks(&stream, 3);
            client
        })
        .await
        .expect("sync client thread");
        assert_resubscribe(&mut new_rx, expected_resubscribe_data()).await;

        let client = tokio::task::spawn_blocking(move || {
            client.unsubscribe(["trades:2454"]).expect("unsubscribe");
            client
        })
        .await
        .expect("sync client thread");
        assert_eq!(unsubscribe_data(&mut new_rx).await, json!({"id": "new:trades:2454"}));
        assert_eq!(sorted(client.subscription_keys()), sorted(remaining_keys()));

        tokio::task::spawn_blocking(move || drop(client)).await.expect("drop client");
    }
}

/// One connection that drops shortly after auth, then one recording frames.
async fn server_that_drops_then_records() -> (common::MockServerHandle, mpsc::UnboundedReceiver<String>) {
    let (frames_tx, frames_rx) = mpsc::unbounded_channel();
    let server = common::spawn_sequence(vec![
        common::AfterAuth::ServerDropAfter { delay_ms: 200 },
        common::AfterAuth::RecordFrames { frames: frames_tx },
    ])
    .await;
    (server, frames_rx)
}

fn quick_reconnect() -> ReconnectionConfig {
    ReconnectionConfig::new(3, Duration::from_millis(100), Duration::from_millis(200))
        .expect("reconnection config")
}

#[tokio::test(flavor = "multi_thread")]
async fn async_auto_reconnect_resends_unacknowledged_subscriptions_by_call() {
    let (server, mut frames_rx) = server_that_drops_then_records().await;
    let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
    let client = AsyncWebSocketClient::with_reconnection_config(config, quick_reconnect());
    // The first connection sends these too, unrecorded; the reconnect is recorded.
    for sub in stock_subscriptions() {
        client.subscribe(sub).await.expect("subscribe");
    }
    client.connect().await.expect("connect");

    assert_resubscribe(&mut frames_rx, unacknowledged_resubscribe_data()).await;
}

#[tokio::test]
async fn sync_auto_reconnect_resends_unacknowledged_subscriptions_by_call() {
    let (server, mut frames_rx) = server_that_drops_then_records().await;
    let url = server.url.clone();
    let client = tokio::task::spawn_blocking(move || {
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::with_reconnection_config(config, quick_reconnect());
        // The first connection sends these too, unrecorded; the reconnect is recorded.
        for sub in stock_subscriptions() {
            client.subscribe(sub).expect("subscribe");
        }
        client.connect().expect("connect");
        client
    })
    .await
    .expect("sync client thread");

    // A stuck owner thread would make dropping the client (which joins it)
    // hang the test instead of failing it.
    let expected = unacknowledged_resubscribe_data().len();
    let seen = subscribe_frames(&mut frames_rx, expected, Duration::from_secs(10)).await;
    if seen.len() != expected {
        std::mem::forget(client);
        panic!("expected {expected} resubscribe frames, got {seen:?}");
    }
    let data: Vec<serde_json::Value> = seen
        .iter()
        .map(|frame| serde_json::from_str::<serde_json::Value>(frame).unwrap()["data"].clone())
        .collect();
    assert_eq!(data, unacknowledged_resubscribe_data(), "one frame per call, in order");

    tokio::task::spawn_blocking(move || drop(client)).await.expect("drop client");
}

/// The events queued so far, as `Debug` labels, and whether the last one
/// is the reconnect's `Authenticated`: a second `Authenticated` with nothing
/// after it.
fn ends_with_second_authenticated(events: &common::EventReceiver) -> (Vec<String>, bool) {
    let events: Vec<ConnectionEvent> = events.try_iter().collect();
    let authenticated = |e: &ConnectionEvent| matches!(e, ConnectionEvent::Authenticated { .. });
    let ends = events.iter().filter(|e| authenticated(e)).count() == 2
        && events.last().is_some_and(authenticated);
    (events.iter().map(|e| format!("{e:?}")).collect(), ends)
}

/// The replayed frames reach the wire only after the reconnect's
/// `Authenticated` is reported, on both clients (#174): when the first one
/// reaches the server, the stream already ends with that `Authenticated`
/// and the state reads `Connected`. A failure to replay one is reported
/// after `Authenticated` too. That failure cannot be reached
/// deterministically from here (a stored subscription always serializes,
/// and the writer the replay queues to is alive), so these two tests pin
/// the observable order, which held before #174 as well; the order of the
/// `Error` itself is pinned by the unit test next to the sync replay, which
/// injects one.
#[tokio::test(flavor = "multi_thread")]
async fn async_auto_reconnect_replays_after_authenticated_is_reported() {
    let (server, mut frames_rx) = server_that_drops_then_records().await;
    let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
    let client = AsyncWebSocketClient::with_reconnection_config(config, quick_reconnect());
    let events = common::EventReceiver::of_async(&client);
    client.subscribe(StockSubscription::new(Channel::Trades, "2330")).await.expect("subscribe");
    client.connect().await.expect("connect");

    let seen = subscribe_frames(&mut frames_rx, 1, Duration::from_secs(5)).await;
    assert_eq!(seen.len(), 1, "the replayed frame reaches the server: {seen:?}");
    assert_eq!(client.state(), ConnectionState::Connected);
    let (labels, ends) = ends_with_second_authenticated(&events);
    assert!(ends, "the reconnect's Authenticated is reported before the replay: {labels:?}");
}

#[tokio::test]
async fn sync_auto_reconnect_replays_after_authenticated_is_reported() {
    let (server, mut frames_rx) = server_that_drops_then_records().await;
    let url = server.url.clone();
    let client = tokio::task::spawn_blocking(move || {
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::with_reconnection_config(config, quick_reconnect());
        client.subscribe(StockSubscription::new(Channel::Trades, "2330")).expect("subscribe");
        client.connect().expect("connect");
        client
    })
    .await
    .expect("sync client thread");
    let events = common::EventReceiver::of_sync(&client);

    // A stuck owner thread would make dropping the client (which joins it)
    // hang the test instead of failing it.
    let seen = subscribe_frames(&mut frames_rx, 1, Duration::from_secs(10)).await;
    if seen.len() != 1 {
        std::mem::forget(client);
        panic!("the replayed frame reaches the server: {seen:?}");
    }
    assert_eq!(client.state(), ConnectionState::Connected);
    let (labels, ends) = ends_with_second_authenticated(&events);
    assert!(ends, "the reconnect's Authenticated is reported before the replay: {labels:?}");

    tokio::task::spawn_blocking(move || drop(client)).await.expect("drop client");
}

#[tokio::test]
async fn sync_auto_reconnect_resends_a_large_batch_as_one_frame() {
    const SYMBOLS: usize = 1000;
    let (server, mut frames_rx) = server_that_drops_then_records().await;
    let url = server.url.clone();
    let client = tokio::task::spawn_blocking(move || {
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::with_reconnection_config(config, quick_reconnect());
        let symbols: Vec<String> = (0..SYMBOLS).map(|i| format!("{}", 10000 + i)).collect();
        client
            .subscribe(StockSubscription::new(Channel::Trades, symbols))
            .expect("subscribe");
        client.connect().expect("connect");
        client
    })
    .await
    .expect("sync client thread");

    let seen = subscribe_frames(&mut frames_rx, 1, Duration::from_secs(10)).await;
    if seen.len() != 1 {
        std::mem::forget(client);
        panic!("the batch must be re-sent without blocking the owner thread");
    }
    let data = serde_json::from_str::<serde_json::Value>(&seen[0]).unwrap()["data"].clone();
    assert_eq!(data["symbols"].as_array().map(Vec::len), Some(SYMBOLS));
    let extra = subscribe_frames(&mut frames_rx, 1, Duration::from_millis(300)).await;
    assert!(extra.is_empty(), "one frame for the whole batch, got {} more", extra.len());

    tokio::task::spawn_blocking(move || drop(client)).await.expect("drop client");
}

/// One connection that drops shortly after auth; later connects are refused.
async fn server_that_drops_once() -> common::MockServerHandle {
    common::spawn(common::AfterAuth::ServerDropAfter { delay_ms: 100 }).await
}

fn single_attempt() -> ReconnectionConfig {
    ReconnectionConfig::new(1, Duration::from_millis(100), Duration::from_millis(100))
        .expect("reconnection config")
}

fn saw_reconnect_failed(rx: &common::EventReceiver) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if let Ok(ConnectionEvent::ReconnectFailed { .. }) = rx.recv_timeout(Duration::from_millis(200)) {
            return true;
        }
    }
    false
}

#[tokio::test]
async fn sync_reconnect_after_attempts_exhausted_is_client_closed() {
    let server = server_that_drops_once().await;
    let url = server.url.clone();
    let result = tokio::task::spawn_blocking(move || {
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::with_reconnection_config(config, single_attempt());
        client.connect().expect("connect");
        let rx = common::EventReceiver::of_sync(&client);
        assert!(saw_reconnect_failed(&rx), "reconnect attempts should run out");
        assert!(client.is_closed());
        client.reconnect()
    })
    .await
    .expect("sync client thread");

    assert!(matches!(result, Err(MarketDataError::ClientClosed)), "got {result:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn async_reconnect_after_attempts_exhausted_is_client_closed() {
    let server = server_that_drops_once().await;
    let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
    let client = AsyncWebSocketClient::with_reconnection_config(config, single_attempt());
    client.connect().await.expect("connect");
    let rx = common::EventReceiver::of_async(&client);
    let exhausted = tokio::task::block_in_place(|| saw_reconnect_failed(&rx));
    assert!(exhausted, "reconnect attempts should run out");
    assert!(client.is_closed().await);

    let result = client.reconnect().await;
    assert!(matches!(result, Err(MarketDataError::ClientClosed)), "got {result:?}");
}

/// Subscriptions made before `connect()`: a single stock symbol, a batch and
/// an after-hours FutOpt one.
fn early_stock() -> Vec<StockSubscription> {
    vec![
        StockSubscription::new(Channel::Trades, "2330"),
        StockSubscription::new(Channel::Books, vec!["2317", "0050"]),
    ]
}

fn early_futopt() -> FutOptSubscription {
    FutOptSubscription::new(FutOptChannel::Trades, "TXFA4").with_after_hours(true)
}

fn early_data() -> Vec<serde_json::Value> {
    vec![
        json!({"channel": "trades", "symbol": "2330"}),
        json!({"channel": "books", "symbols": ["2317", "0050"]}),
        json!({"channel": "trades", "symbol": "TXFA4", "afterHours": true}),
    ]
}

/// Assert `frames` got exactly the subscribe frames for the early
/// subscriptions, once each.
async fn assert_sent_once(frames: &mut mpsc::UnboundedReceiver<String>) {
    let expected = early_data();
    let seen = subscribe_frames(frames, expected.len(), Duration::from_secs(5)).await;
    let data: Vec<serde_json::Value> = seen
        .iter()
        .map(|frame| serde_json::from_str::<serde_json::Value>(frame).unwrap()["data"].clone())
        .collect();
    assert_eq!(data, expected);
    let extra = subscribe_frames(frames, 1, Duration::from_millis(300)).await;
    assert!(extra.is_empty(), "sent once, got also {extra:?}");
}

/// A connection that rejects the credentials, then one that acks.
async fn server_that_rejects_then_acks(echo: bool) -> (common::MockServerHandle, mpsc::UnboundedReceiver<String>) {
    let (frames_tx, frames_rx) = mpsc::unbounded_channel();
    let server = common::spawn_sequence(vec![
        common::AfterAuth::RejectAuth {
            code: 1000,
            message: "Invalid token".into(),
            close: true,
            ended_by_close: None,
        },
        common::AfterAuth::AckSubscribes { frames: frames_tx, id_prefix: "new".into(), echo },
    ])
    .await;
    (server, frames_rx)
}

async fn async_early_client(url: &str) -> AsyncWebSocketClient {
    let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
    let client = AsyncWebSocketClient::with_reconnection_config(config, ReconnectionConfig::disabled());
    for sub in early_stock() {
        client.subscribe(sub).await.expect("subscribe");
    }
    client.subscribe_futopt(early_futopt()).await.expect("subscribe futopt");
    client
}

fn sync_early_client(url: &str) -> WebSocketClient {
    let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
    let client = WebSocketClient::with_reconnection_config(config, ReconnectionConfig::disabled());
    for sub in early_stock() {
        client.subscribe(sub).expect("subscribe");
    }
    client.subscribe_futopt(early_futopt()).expect("subscribe futopt");
    client
}

/// Run `f` on a thread of its own: the sync client blocks.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f).await.expect("sync client thread")
}

#[tokio::test(flavor = "multi_thread")]
async fn async_subscriptions_made_before_connect_are_sent_once() {
    for echo in [false, true] {
        let (server, mut frames, _) = acking_servers(echo).await;
        let client = async_early_client(&server.url).await;
        client.connect().await.expect("connect");
        assert_sent_once(&mut frames).await;
    }
}

#[tokio::test]
async fn sync_subscriptions_made_before_connect_are_sent_once() {
    for echo in [false, true] {
        let (server, mut frames, _) = acking_servers(echo).await;
        let url = server.url.clone();
        let client = blocking(move || {
            let client = sync_early_client(&url);
            client.connect().expect("connect");
            client
        })
        .await;
        assert_sent_once(&mut frames).await;
        blocking(move || drop(client)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn async_subscriptions_are_sent_when_connect_is_retried() {
    for echo in [false, true] {
        let (server, mut frames) = server_that_rejects_then_acks(echo).await;
        let client = async_early_client(&server.url).await;
        client.connect().await.expect_err("rejected");
        client.connect().await.expect("retry");
        assert_sent_once(&mut frames).await;
    }
}

#[tokio::test]
async fn sync_subscriptions_are_sent_when_connect_is_retried() {
    for echo in [false, true] {
        let (server, mut frames) = server_that_rejects_then_acks(echo).await;
        let url = server.url.clone();
        let client = blocking(move || {
            let client = sync_early_client(&url);
            client.connect().expect_err("rejected");
            client.connect().expect("retry");
            client
        })
        .await;
        assert_sent_once(&mut frames).await;
        blocking(move || drop(client)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn async_reconnect_after_early_subscribe_sends_once_per_connection() {
    for echo in [false, true] {
        let (server, mut old, mut new) = acking_servers(echo).await;
        let client = async_early_client(&server.url).await;
        client.connect().await.expect("connect");
        assert_sent_once(&mut old).await;
        client.reconnect().await.expect("reconnect");
        assert_sent_once(&mut new).await;
    }
}

#[tokio::test]
async fn sync_reconnect_after_early_subscribe_sends_once_per_connection() {
    for echo in [false, true] {
        let (server, mut old, mut new) = acking_servers(echo).await;
        let url = server.url.clone();
        let client = blocking(move || {
            let client = sync_early_client(&url);
            client.connect().expect("connect");
            client
        })
        .await;
        assert_sent_once(&mut old).await;
        let client = blocking(move || {
            client.reconnect().expect("reconnect");
            client
        })
        .await;
        assert_sent_once(&mut new).await;
        blocking(move || drop(client)).await;
    }
}

/// Symbols subscribed one by one while another task or thread connects.
const RACING: usize = 300;

/// Assert each of the [`RACING`] symbols reaches the server in exactly one
/// subscribe frame.
async fn assert_each_symbol_sent_once(frames: &mut mpsc::UnboundedReceiver<String>) {
    let mut sent = std::collections::HashMap::<String, usize>::new();
    loop {
        let limit = if sent.len() < RACING { Duration::from_secs(5) } else { Duration::from_millis(300) };
        let Some(frame) = subscribe_frames(frames, 1, limit).await.pop() else {
            break;
        };
        let data = serde_json::from_str::<serde_json::Value>(&frame).unwrap()["data"].clone();
        let symbols = data["symbols"].as_array().cloned().unwrap_or_else(|| vec![data["symbol"].clone()]);
        for symbol in symbols {
            *sent.entry(symbol.as_str().expect("symbol").to_string()).or_default() += 1;
        }
    }
    assert_eq!(sent.len(), RACING, "none lost");
    let repeated: Vec<_> = sent.iter().filter(|(_, n)| **n != 1).collect();
    assert!(repeated.is_empty(), "none sent twice: {repeated:?}");
}

fn racing_subscription(i: usize) -> StockSubscription {
    StockSubscription::new(Channel::Trades, format!("{}", 10000 + i))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn async_subscribe_during_connect_is_sent_exactly_once() {
    for echo in [false, true] {
        let (server, mut frames, _) = acking_servers(echo).await;
        let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
        let client = std::sync::Arc::new(AsyncWebSocketClient::with_reconnection_config(
            config,
            ReconnectionConfig::disabled(),
        ));
        let subscriber = {
            let client = std::sync::Arc::clone(&client);
            tokio::spawn(async move {
                for i in 0..RACING {
                    client.subscribe(racing_subscription(i)).await.expect("subscribe");
                    // Spread the calls across the handshake and past it.
                    tokio::time::sleep(Duration::from_micros(20)).await;
                }
            })
        };
        tokio::time::sleep(Duration::from_millis(5)).await;
        client.connect().await.expect("connect");
        subscriber.await.expect("subscriber");
        assert_each_symbol_sent_once(&mut frames).await;
    }
}

#[tokio::test]
async fn sync_subscribe_during_connect_is_sent_exactly_once() {
    for echo in [false, true] {
        let (server, mut frames, _) = acking_servers(echo).await;
        let url = server.url.clone();
        let client = blocking(move || {
            let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
            let client =
                WebSocketClient::with_reconnection_config(config, ReconnectionConfig::disabled());
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    for i in 0..RACING {
                        client.subscribe(racing_subscription(i)).expect("subscribe");
                        std::thread::sleep(Duration::from_micros(20));
                    }
                });
                std::thread::sleep(Duration::from_millis(2));
                client.connect().expect("connect");
            });
            client
        })
        .await;
        assert_each_symbol_sent_once(&mut frames).await;
        blocking(move || drop(client)).await;
    }
}

/// A connection that records frames and drops when told to, then one that
/// records.
async fn server_that_records_then_drops_on_notify() -> (
    common::MockServerHandle,
    mpsc::UnboundedReceiver<String>,
    mpsc::UnboundedReceiver<String>,
    std::sync::Arc<tokio::sync::Notify>,
) {
    let (old_tx, old_rx) = mpsc::unbounded_channel();
    let (new_tx, new_rx) = mpsc::unbounded_channel();
    let drop_it = std::sync::Arc::new(tokio::sync::Notify::new());
    let server = common::spawn_sequence(vec![
        common::AfterAuth::RecordFramesThenDrop {
            frames: old_tx,
            notify: std::sync::Arc::clone(&drop_it),
        },
        common::AfterAuth::RecordFrames { frames: new_tx },
    ])
    .await;
    (server, old_rx, new_rx, drop_it)
}

#[tokio::test(flavor = "multi_thread")]
async fn async_auto_reconnect_after_early_subscribe_sends_once_per_connection() {
    let (server, mut old, mut new, drop_it) = server_that_records_then_drops_on_notify().await;
    let config = ConnectionConfig::new(server.url.clone(), AuthRequest::with_api_key("test-key"));
    let client = AsyncWebSocketClient::with_reconnection_config(config, quick_reconnect());
    for sub in early_stock() {
        client.subscribe(sub).await.expect("subscribe");
    }
    client.subscribe_futopt(early_futopt()).await.expect("subscribe futopt");
    client.connect().await.expect("connect");

    assert_sent_once(&mut old).await;
    drop_it.notify_one();
    assert_sent_once(&mut new).await;
}

#[tokio::test]
async fn sync_auto_reconnect_after_early_subscribe_sends_once_per_connection() {
    let (server, mut old, mut new, drop_it) = server_that_records_then_drops_on_notify().await;
    let url = server.url.clone();
    let client = blocking(move || {
        let config = ConnectionConfig::new(url, AuthRequest::with_api_key("test-key"));
        let client = WebSocketClient::with_reconnection_config(config, quick_reconnect());
        for sub in early_stock() {
            client.subscribe(sub).expect("subscribe");
        }
        client.subscribe_futopt(early_futopt()).expect("subscribe futopt");
        client.connect().expect("connect");
        client
    })
    .await;

    assert_sent_once(&mut old).await;
    drop_it.notify_one();
    assert_sent_once(&mut new).await;
    blocking(move || drop(client)).await;
}

#[tokio::test]
async fn sync_closing_right_after_connect_reports_no_error() {
    for echo in [false, true] {
        for force in [false, true] {
            let (server, _old, _new) = acking_servers(echo).await;
            let url = server.url.clone();
            let events = blocking(move || {
                let client = sync_early_client(&url);
                client.connect().expect("connect");
                if force {
                    client.force_close().expect("force_close");
                } else {
                    client.disconnect().expect("disconnect");
                }
                common::EventReceiver::of_sync(&client).try_iter().collect::<Vec<_>>()
            })
            .await;
            assert!(
                !events.iter().any(|event| matches!(event, ConnectionEvent::Error(_))),
                "force {force}: {events:?}"
            );
        }
    }
}
