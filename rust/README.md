# fugle-marketdata

Rust SDK for [Fugle](https://developer.fugle.tw) market data. Provides REST API and WebSocket clients for Taiwan stock and futures/options market data.

## Features

- **REST Client**: Synchronous HTTP client for market data queries
  - Stock intraday data (quote, ticker, candles, trades, volumes)
  - FutOpt (futures/options) intraday data
- **WebSocket Client**: real-time streaming, **sync by default**, optional
  tokio variant under `aio::` behind the `tokio-comp` feature
  - Stock channels: trades, candles, books, aggregates, indices
  - FutOpt channels: trades, candles, books, aggregates
  - Automatic reconnection with exponential backoff
  - Health check monitoring
- **Authentication**: API key, bearer token, or SDK token
- **Optional `tokio-comp` feature** — opt in for the async client. Sync
  consumers pay zero tokio in their `Cargo.lock`.

## Installation

The crates go from 0.9 straight to 3.0 and from then on carry the same version
number as the Python, Node.js, C#, Go and C++ packages. Cargo selects a release
candidate only when it is named, so pin it exactly with `=`. The first one
published under the shared number is the one after 3.0.0-rc.17.

```bash
# sync (no tokio in the dependency tree)
cargo add fugle-marketdata@=3.0.0-rc.25

# async (tokio + tokio-tungstenite)
cargo add fugle-marketdata@=3.0.0-rc.25 --features tokio-comp

# opt in to structured tracing (no-op when off; zero binary cost)
cargo add fugle-marketdata@=3.0.0-rc.25 --features tokio-comp,tracing

# opt in to the `metrics` crate integration for Prometheus / OTLP / statsd
# exporters. Registers `fugle_marketdata_ws_messages_dropped_total` +
# `fugle_marketdata_ws_events_dropped_total` counters automatically.
cargo add fugle-marketdata@=3.0.0-rc.25 --features tokio-comp,metrics
```

`metrics` is a 0.x dependency. A minor release of this crate may move to a
newer `metrics` version, and your recorder has to be built against the same
one for the counters to reach it.

Upgrading from 0.x? Version 3.0 follows 0.9: read the
[Rust 0.9 to 3.0 changes](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/MIGRATION.md#per-release-migration-guides-rust-crates).
That list links the notes for every release;
[Older upgrades](#older-upgrades) below only summarizes upgrading from 0.6
and 0.3.

## Quick Start

### REST API

```rust,no_run
use fugle_marketdata::{models::futopt::FutOptType, Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
let client = RestClient::new(Auth::ApiKey(
    std::env::var("FUGLE_API_KEY").expect("FUGLE_API_KEY not set")
));

// Requests return the server's JSON body as `serde_json::Value`, so a
// field the API adds later is available without an SDK update.
let quote = client.stock().intraday().quote().symbol("2330").send()?;
println!("TSMC close price: {:?}", quote["closePrice"].as_f64());

// Intraday candles (5-minute)
let candles = client.stock().intraday().candles()
    .symbol("2330")
    .timeframe("5")
    .send()?;
println!("Candles: {} entries", candles["data"].as_array().map_or(0, |a| a.len()));

// FutOpt quote. Contract symbols expire, so look up the TAIEX futures (TXF)
// contracts listed today and take the nearest month.
let txf = client.futopt().intraday().tickers()
    .typ(FutOptType::Future)
    .product("TXF")
    .is_spread(false)
    .send()?;
// The list can be empty, for example early in the morning.
let front = txf["data"].as_array().into_iter().flatten()
    .min_by_key(|t| t["settlementDate"].as_str())
    .and_then(|t| t["symbol"].as_str());
if let Some(front) = front {
    let futopt_quote = client.futopt().intraday().quote().symbol(front).send()?;
    println!("{front} close price: {:?}", futopt_quote["closePrice"].as_f64());
} else {
    println!("No TXF contracts listed now");
}

// Prefer static types? Declare your own with the fields you use and decode
// into it (this example needs `cargo add serde --features derive` and
// `cargo add serde_json`).
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Quote {
    symbol: String,
    close_price: Option<f64>,
}
let typed: Quote = serde_json::from_value(quote)?;
println!("{}: {:?}", typed.symbol, typed.close_price);
Ok(())
}
```

#### Calling REST from async code

`RestClient` is blocking: `send()` holds its thread until the response has
arrived. Called directly in a tokio task, it keeps every other task on that
thread waiting. Run it on tokio's blocking threads instead; a clone of the
client is cheap and shares its connections:

```rust,ignore
use fugle_marketdata::{Auth, RestClient};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey(std::env::var("FUGLE_API_KEY")?));

    let rest = client.clone();
    let quote = tokio::task::spawn_blocking(move || {
        rest.stock().intraday().quote().symbol("2330").send()
    })
    .await??; // the task's error, then the request's
    println!("TSMC close price: {:?}", quote["closePrice"].as_f64());
    Ok(())
}
```

A request already sent is not cancelled when its task is dropped or aborted; it
ends by itself, at the latest after the [REST timeout](#rest-timeout).

### WebSocket Streaming (sync, default)

```rust,no_run
use fugle_marketdata::{
    AuthRequest, Channel, StreamItem, WebSocketClient,
    websocket::{ConnectionConfig, StockSubscription},
};
use std::time::Duration;

fn main() -> Result<(), fugle_marketdata::MarketDataError> {
let config = ConnectionConfig::fugle_stock(
    AuthRequest::with_api_key(
        std::env::var("FUGLE_API_KEY").expect("FUGLE_API_KEY not set")
    )
);
let client = WebSocketClient::new(config);
// Subscribing before this call works too: the subscription is recorded and
// sent once the connection is up.
client.connect()?;

// Single symbol
client.subscribe(StockSubscription::new(Channel::Trades, "2330"))?;

// Batch — one frame subscribes N symbols
client.subscribe(StockSubscription::new(
    Channel::Aggregates,
    vec!["2330", "0050", "2603"],
))?;

// Odd-lot session: builder modifier applies to every symbol
client.subscribe(
    StockSubscription::new(Channel::Trades, "2330").with_odd_lot(true)
)?;

// Messages and connection events arrive on one stream, in order.
let stream = client.stream_receiver();
for _ in 0..10 {
    if let Ok(Some(StreamItem::Message(msg))) = stream.receive_timeout(Duration::from_secs(5)) {
        if msg.is_data() {
            println!("Data: {:?} - {:?}", msg.channel, msg.symbol);
        }
    }
}

// Unsubscribe with the subscription's keys, or with the ids the server sent in
// `subscribed`. Takes a list either way: put a single id in an array.
client.unsubscribe(StockSubscription::new(Channel::Trades, "2330").keys())?;
client.unsubscribe(["server-id"])?;

client.disconnect()?;
Ok(())
}
```

### WebSocket Streaming (async, `features = ["tokio-comp"]`)

Same API surface — replace `WebSocketClient` with `aio::WebSocketClient`
and add `.await` (this example also needs
`cargo add tokio --features macros,rt-multi-thread,time`):

```rust,ignore
use fugle_marketdata::aio::WebSocketClient;
use fugle_marketdata::{AuthRequest, Channel, StreamItem, websocket::{ConnectionConfig, StockSubscription}};

#[tokio::main]
async fn main() -> Result<(), fugle_marketdata::MarketDataError> {
let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("your-api-key"));
let client = WebSocketClient::new(config);
let mut stream = client.stream();
let reader = tokio::spawn(async move {
    // Ends after `disconnect()`, or once no reconnect follows.
    while let Some(item) = stream.recv().await {
        if let StreamItem::Message(msg) = item {
            if msg.is_data() { /* ... */ }
        }
    }
});

client.connect().await?;
client.subscribe(StockSubscription::new(Channel::Trades, "2330")).await?;

tokio::time::sleep(std::time::Duration::from_secs(60)).await;

client.disconnect().await?;
let _ = reader.await; // everything queued has been read
Ok(())
}
```

`aio::WebSocketClient` has two ways to read, and you pick one per client:
`stream()` to `.await` items in a task, or `stream_receiver()`, which blocks,
for a plain thread (the only one on the sync client). Calling the second after
the first panics.

Keep the client for as long as you want the connection: dropping it closes
the connection at once, without a Close frame. Call `disconnect()` first to
close it gracefully.

### Connection events

The stream carries the connection lifecycle as `StreamItem::Event`, in order
with the messages: every message of a connection comes after its
`Authenticated` and before its `Disconnected`. The stream exists from
construction, so events emitted during `connect()` are waiting when you start
reading. A consumer that stops reading loses events once 1024 are unread
(`events_dropped_total()`; tune with `.event_buffer(N)`), except
`Authenticated`, `Unauthenticated`, `Disconnected` and `ReconnectFailed`,
which are always delivered:

```rust,no_run
use fugle_marketdata::{
    AuthRequest, StreamItem, WebSocketClient,
    websocket::{ConnectionConfig, ConnectionEvent},
};

fn main() -> Result<(), fugle_marketdata::MarketDataError> {
let client = WebSocketClient::new(ConnectionConfig::fugle_stock(AuthRequest::with_api_key("your-api-key")));
client.connect()?;

let stream = client.stream_receiver();
while let Ok(item) = stream.receive() {
    let StreamItem::Event(event) = item else { continue };
    match event {
        ConnectionEvent::Connected => println!("socket open, authenticating"),
        ConnectionEvent::Authenticated { data, .. } => println!("authenticated: {data}"),
        ConnectionEvent::Unauthenticated { message, .. } => eprintln!("rejected: {message}"),
        ConnectionEvent::Disconnected { code, reason, will_reconnect, .. } => {
            println!("closed {code:?}: {reason}");
            if !will_reconnect {
                break; // no reconnect follows; this client is done
            }
        }
        ConnectionEvent::Reconnecting { attempt, .. } => println!("reconnect attempt {attempt}"),
        ConnectionEvent::ReconnectFailed { attempts, .. } => {
            eprintln!("gave up after {attempts} attempts");
            break;
        }
        _ => {}
    }
}
Ok(())
}
```

`HeartbeatTimeout` and `Error` are diagnostic: a heartbeat timeout or
transport error is always followed by `Disconnected`, which is the event to
act on.

The stream ends by itself once the client is closed for good and everything
queued has been read, so the `break`s above are optional. The same holds for
the sync and the async client:

| What happened | Does the stream end? |
|---|---|
| `disconnect()`, `shutdown_with_timeout()` or `force_close()` | Yes, after `Disconnected` |
| The connection closed and no reconnect follows | Yes, after `Disconnected` with `will_reconnect: false` |
| Automatic reconnect gave up | Yes, after `ReconnectFailed` |
| The client was dropped | Yes, with no event for it |
| `connect()` or `reconnect()` failed to open a connection of its own, or its credentials were rejected | No, you can try again |
| `aio` `connect()` failed after waiting for an automatic reconnect that gave up | Yes, the client is closed |
| `reconnect()` or an automatic reconnect is in progress | No |

A client whose stream has ended this way cannot connect again: `connect()`
and `reconnect()` return `ClientClosed` (2010). Create a new client instead.

The async client lives under `fugle_marketdata::aio::` and is only available
when the `tokio-comp` feature is enabled. Upgrading from 0.2: see
[MIGRATION-0.3.md](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/MIGRATION-0.3.md).

### Futures and options over WebSocket

Connect with `ConnectionConfig::fugle_futopt` and subscribe with
`subscribe_futopt` (`unsubscribe` takes the keys or ids, as for stocks).
Contract symbols expire, so look them up with `tickers()`.

### Futures and options after hours

FutOpt requests and subscriptions are for the regular session unless you set
`.after_hours(true)` on the request and `.with_after_hours(true)` on the
subscription. Leaving it out is not an error: you just get regular-session
data.

```rust,no_run
use fugle_marketdata::{
    models::futopt::FutOptType, websocket::ConnectionConfig, Auth, AuthRequest, FutOptChannel,
    FutOptSubscription, RestClient, StreamItem, WebSocketClient,
};
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
let api_key = std::env::var("FUGLE_API_KEY")?;
let rest = RestClient::new(Auth::ApiKey(api_key.clone()));
let txf = rest.futopt().intraday().tickers()
    .typ(FutOptType::Future)
    .product("TXF")
    .is_spread(false)
    .after_hours(true)
    .send()?;
let front = txf["data"].as_array().into_iter().flatten()
    .min_by_key(|t| t["settlementDate"].as_str())
    .and_then(|t| t["symbol"].as_str());
let Some(front) = front else {
    println!("No TXF contracts listed now");
    return Ok(());
};
let quote = rest.futopt().intraday().quote().symbol(front).after_hours(true).send()?;
println!("{quote}");

let client = WebSocketClient::new(ConnectionConfig::fugle_futopt(AuthRequest::with_api_key(api_key)));
client.connect()?;
client.subscribe_futopt(
    FutOptSubscription::new(FutOptChannel::Trades, front).with_after_hours(true),
)?;
let stream = client.stream_receiver();
for _ in 0..10 {
    if let Ok(Some(StreamItem::Message(msg))) = stream.receive_timeout(Duration::from_secs(5)) {
        println!("{} {:?}", msg.event, msg.symbol);
    }
}
client.disconnect()?;
Ok(())
}
```

## Authentication

```rust,no_run
use fugle_marketdata::{Auth, AuthRequest};

fn main() {
// REST authentication
let _ = Auth::ApiKey("your-api-key".to_string());
let _ = Auth::BearerToken("your-bearer-token".to_string());
let _ = Auth::SdkToken("your-sdk-token".to_string());

// WebSocket authentication
let _ = AuthRequest::with_api_key("your-api-key");
let _ = AuthRequest::with_token("your-bearer-token");
let _ = AuthRequest::with_sdk_token("your-sdk-token");
}
```

### Changing credentials

A token that expires can be replaced on a live client with
`set_credentials`, which takes an `Auth` of any kind and refuses a blank one
with `ConfigError` (1004). On a `WebSocketClient` (sync or `aio`) it applies
from the next connection attempt — the next `connect()`, an automatic
reconnect, a `reconnect()` — and the current connection is not authenticated
again; on a `RestClient` it applies to the next request of the client and of
every clone of it.

```rust,no_run
use fugle_marketdata::{Auth, AuthRequest, ConnectionConfig, RestClient, WebSocketClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
let ws = WebSocketClient::new(ConnectionConfig::fugle_stock(AuthRequest::with_sdk_token("token-1")));
ws.connect()?;
// Before token-1 expires: the next reconnect authenticates with token-2.
ws.set_credentials(Auth::SdkToken("token-2".into()))?;

let rest = RestClient::new(Auth::SdkToken("token-1".into()));
rest.set_credentials(Auth::SdkToken("token-2".into()))?;
Ok(())
}
```

Rejected credentials still end automatic reconnection and leave the client
closed. To go on, build a new client, hand it the old one's
`credentials_handle()` with `use_credentials_handle()`, set the new
credential, connect and subscribe again.

## Configuration

### Reconnection

`ReconnectionConfig::default()` has auto-reconnect **on** with **unlimited
attempts** (`max_attempts == 0`), each wait capped at `max_delay` (60 s).
`WebSocketClient::new(config)` uses it, and so does every binding (Python /
Node / Go / Java / C++ / C#) when the caller configures nothing (#149).
`ConnectionEvent::ReconnectFailed` is only emitted when you set a non-zero
`max_attempts`.

After a reconnect the SDK restores the stored subscriptions itself. There is
no need to subscribe again on `ConnectionEvent::Authenticated`; see
[Subscriptions after a reconnect](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#subscriptions-after-a-reconnect).

On the sync client, `send()` returns `ConnectionError` (2001) during a
reconnect, until the stored subscriptions have been queued on the new
connection, and the frame is not sent later. Wait for `Authenticated` before
sending again instead of retrying in a loop. `subscribe()` and `unsubscribe()`
succeed meanwhile, and take effect on the new connection.

```rust,no_run
use fugle_marketdata::websocket::ReconnectionConfig;
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
// Default — auto-reconnect enabled (unlimited attempts, 1 s → 60 s exponential).
let reconnect = ReconnectionConfig::default();

// Custom — explicit `new()` also enables auto-reconnect.
let reconnect = ReconnectionConfig::new(
    10,                              // max_attempts (0 = unlimited)
    Duration::from_millis(2_000),    // initial_delay (min 100ms)
    Duration::from_millis(120_000),  // max_delay
)?;

// Opt out — no reconnect after a drop.
let reconnect = ReconnectionConfig::disabled();
Ok(())
}
```

### Health Check

Liveness is checked at the WebSocket read site — no background task. By
default it is passive: when no inbound frame arrives within
`heartbeat_timeout`, the client emits `ConnectionEvent::HeartbeatTimeout`
followed by `Disconnected { intent: Network, .. }`, which then triggers the
auto-reconnect path.

With `probe_enabled`, a silent connection is asked before it is declared dead:
after `idle_probe_after` (default 30s, the server's heartbeat period) one JSON
`ping` is sent, and only if nothing arrives within `probe_timeout` (default 5s)
is it declared dead. `heartbeat_timeout` does not apply then. The defaults keep
detection at 35s and send no ping while the server's heartbeat is on time;
lower `idle_probe_after` for faster detection at the cost of a ping in every
quiet gap. Probing does not detect a half-open connection (the server still
sends, our writes no longer arrive). See
[docs/configuration.md](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#healthcheckconfig--healthcheckoptions)
for the trade-offs and the server cost.

```rust,no_run
use fugle_marketdata::websocket::HealthCheckConfig;
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
// Default: enabled=true, heartbeat_timeout=35s (server's 30s + 5s buffer)
let health = HealthCheckConfig::default();

// Custom timeout (the floor is 5s, but values below the live server's 30s
// heartbeat period will cause repeated false disconnects)
let health = HealthCheckConfig::with_timeout(Duration::from_secs(45))?;

// Opt out (discouraged — stalled connections won't surface until the OS
// times out the underlying TCP, typically hours later)
let health = HealthCheckConfig::disabled();

// Confirm with a ping before disconnecting; know within 10s
let health = HealthCheckConfig::with_probe(Duration::from_secs(5), Duration::from_secs(5))?;
Ok(())
}
```

`measure_latency(timeout)` on either client sends one ping and returns the
round trip as a `Duration` (`None` waits up to 5s), whether or not probing is
enabled. The fire-and-forget `send(WebSocketRequest::ping(state))` is
unchanged; its pong arrives on the stream, while the pongs of the SDK's own
pings do not.

### Full Configuration

For complete control over connection, reconnection, and health-check
parameters, use `WebSocketClient::with_full_config`:

```rust,no_run
use fugle_marketdata::{
    AuthRequest, WebSocketClient,
    websocket::{ConnectionConfig, HealthCheckConfig, ReconnectionConfig},
};
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
let auth = AuthRequest::with_api_key("your-api-key");
let connection = ConnectionConfig::builder(
    "wss://api.fugle.tw/marketdata/v1.0/stock/streaming",
    auth,
)
// Auth handshake limit once the WebSocket is open (default 10 s); applies
// to the first connect() and to every reconnect. The server allows 60 s.
.auth_timeout(Duration::from_secs(15))
.build();
let reconnect = ReconnectionConfig::new(
    10,
    Duration::from_secs(2),
    Duration::from_secs(120),
)?;
let health = HealthCheckConfig::with_timeout(Duration::from_secs(45))?;
let client = WebSocketClient::with_full_config(connection, reconnect, health);
Ok(())
}
```

### Custom endpoints (staging / proxy / mock server)

Both transports accept a custom base URL. It carries the **host and path
prefix only** — the SDK appends the version segment. A base URL that already
ends in a version segment is rejected.

> **Changed in 0.8.0.** 0.6.0–0.7.x required the opposite (the version segment
> had to be included). See [MIGRATION-0.8.md](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/MIGRATION-0.8.md).

REST — chainable setter:

```rust,no_run
use fugle_marketdata::{Auth, RestClient};

fn main() {
let client = RestClient::new(Auth::SdkToken("t".into()))
    .base_url("https://staging.example.com/marketdata");

assert_eq!(
    client.resolved_base_url(),
    "https://staging.example.com/marketdata/v1.0"
);
}
```

WebSocket — `WebSocketFactory` mirrors the JS / Python SDK shape:
supply one base URL, get both stock and futopt endpoints.

```rust,no_run
use fugle_marketdata::{AuthRequest, WebSocketClient, WebSocketFactory};

fn main() -> Result<(), fugle_marketdata::MarketDataError> {
let factory = WebSocketFactory::new()
    .base_url("wss://staging.example.com/marketdata")
    .auth(AuthRequest::with_api_key("k"));

let stock_client  = WebSocketClient::new(factory.stock()?.build());
let futopt_client = WebSocketClient::new(factory.futopt()?.build());
Ok(())
}
```

Streaming versions are per-product options, not something written into the
base URL. futopt defaults to `v1.1`, which delivers trial-matching (試撮)
frames — branch on `is_trial` before acting on a price, or pin `V1_0`:

```rust,no_run
use fugle_marketdata::{AuthRequest, WebSocketFactory};
use fugle_marketdata::websocket::FutOptVersion;

fn main() -> Result<(), fugle_marketdata::MarketDataError> {
let cfg = WebSocketFactory::new()
    .futopt_version(FutOptVersion::V1_0)
    .auth(AuthRequest::with_api_key("k"))
    .futopt()?
    .build();
Ok(())
}
```

For full control, `ConnectionConfig::new(url, auth)` accepts the
fully-qualified WebSocket URL. The `urls` module exposes the canonical
constants and roots:

```rust,no_run
use fugle_marketdata::urls;

fn main() {
let _ = urls::STOCK_WS;        // wss://api.fugle.tw/marketdata/v1.0/stock/streaming
let _ = urls::WS_BASE_ROOT;    // wss://api.fugle.tw/marketdata
let _ = urls::API_VERSION;     // v1.0
}
```

### REST timeout

A request may take 30 seconds in all, from the call to the last byte of the
response, redirects and a proxy included. Then it fails with
`MarketDataError::TimeoutError`. To change it:

```rust,no_run
use fugle_marketdata::{Auth, RestClient};
use std::time::Duration;

fn main() -> Result<(), fugle_marketdata::MarketDataError> {
let client = RestClient::new(Auth::SdkToken("t".into()))
    .with_request_timeout(Duration::from_secs(60))?;
Ok(())
}
```

### REST retry

The client reports every failure and does not retry it. To retry, ask
`MarketDataError::is_retryable()`, which is true for HTTP 429, HTTP 5xx,
timeouts and connection errors:

```rust,no_run
use fugle_marketdata::{Auth, MarketDataError, RestClient};
use std::{thread, time::Duration};

/// Up to `attempts` tries, waiting 100 ms, 200 ms, 400 ms, ... in between.
fn retry<T>(
    attempts: u32,
    mut request: impl FnMut() -> Result<T, MarketDataError>,
) -> Result<T, MarketDataError> {
    let mut delay = Duration::from_millis(100);
    for _ in 1..attempts {
        match request() {
            Err(e) if e.is_retryable() => thread::sleep(delay),
            done => return done,
        }
        delay = (delay * 2).min(Duration::from_secs(2));
    }
    request()
}

fn main() -> Result<(), MarketDataError> {
let client = RestClient::new(Auth::SdkToken("t".into()));
let quote = retry(3, || client.stock().intraday().quote().symbol("2330").send())?;
Ok(())
}
```

There is one exception: a GET whose connection the server closes
before a full response header arrives — typically a pooled keep-alive
connection that hit the server's idle timeout — is sent once more
automatically. See the
[error reference](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/errors.md)
for the I/O errors that count as such a close.

### Graceful shutdown

`WebSocketClient::disconnect()` (both sync and async) defaults to a
**5 second drain timeout**: it signals the dispatch loop to stop, drops
the writer-side sender so any queued frames flush, sends the WebSocket
Close frame, awaits the peer's Close acknowledgement, and only then
forcibly aborts the background tasks. Pass an explicit budget for
SIGTERM-style scenarios:

```rust,no_run
use fugle_marketdata::{AuthRequest, ConnectionConfig, WebSocketClient};
use std::time::Duration;

fn main() -> Result<(), fugle_marketdata::MarketDataError> {
let client = WebSocketClient::new(ConnectionConfig::fugle_stock(AuthRequest::with_api_key("your-api-key")));
client.connect()?;
client.shutdown_with_timeout(Duration::from_millis(100))?;  // tight budget
Ok(())
}
```

`Duration::ZERO` is valid — same fire-and-forget shape as 0.3.

The sync client waits for the server to answer the Close frame for at most 2
seconds, or until the timeout. `reconnect()`, and dropping a client that was not
disconnected, also wait up to 2 seconds for that answer. Frames the server has
not read by then may be lost, although they were sent.

`reconnect()` on the async client closes the old connection the same way: it
writes what is queued, then waits up to 2 seconds for the answer. A server that
has stopped reading holds it up for 5 seconds. Until the new connection is
authenticated, `send()` returns `ConnectionError` (2001), also one that was
waiting for room in the outbound queue.

On the async client the timeout covers the whole call, also when the server
has stopped reading; only sending the Close frame may take up to 50 ms of a
shorter timeout. When it elapses the socket is closed, and frames not yet
written are lost. A `subscribe()`, `unsubscribe()` or `send()` waiting for room
in the outbound queue is sent too if the server makes room in time; otherwise it
returns `ConnectionError` (2001). Of several
closes made at once, the timeout that elapses first closes the connection for
all of them, and `force_close()` does so at once. Drop the future of a close
you gave up on, for example one that lost a `select!`: polled and then set
aside, it may hold up every later close, `force_close()` included. Drop that of a
waiting `subscribe()`, `unsubscribe()` or `send()` too: set aside, it makes
`disconnect()` wait out its timeout.

This relies on the runtime the client connected on running its tasks. If that
runtime is blocked, for example by synchronous work on its only thread, a close
may take up to a second longer and return before the socket is closed; if a
write is stuck as well, it returns only once the runtime runs again, and so does
`force_close()`.

### Tracing

Opt in via the `tracing` feature. Hot-path `debug!` for received frames,
lifecycle `info!` / `warn!` for connect / auth / reconnect /
heartbeat / saturation, `error!` for runtime-init / close-frame
failures. `#[tracing::instrument]` spans on
`ws.connect` / `ws.subscribe` / `ws.unsubscribe` / `ws.disconnect`
(cold path only — zero overhead per frame).

Install a subscriber in your program (`cargo add tracing-subscriber`):

```rust,ignore
fn main() {
    tracing_subscriber::fmt::init();
    // ... existing client code unchanged
}
```

### Backpressure & introspection

```rust,no_run
use fugle_marketdata::{AuthRequest, Channel, ConnectionConfig, WebSocketClient};

fn main() {
let client = WebSocketClient::new(ConnectionConfig::fugle_stock(AuthRequest::with_api_key("your-api-key")));
let dropped: u64 = client.messages_dropped_total();
let count: usize = client.subscription_count();
let on:    bool  = client.is_subscribed(&Channel::Trades, "2330");
}
```

Up to 4096 unread messages are queued; while the queue is full new messages
are dropped, counted by `messages_dropped_total()` and reported with
`ConnectionEvent::MessagesDropped` (at most once per second). Tune the cap
with `ConnectionConfig::builder(...).message_buffer(N)`, or never drop with
`.message_overflow(MessageOverflow::Unbounded)` if you accept the queue
growing while your consumer lags. To stay close to the latest data instead,
drop the oldest unread message with `.message_overflow(MessageOverflow::DropOldest)`,
or bound how long a message may wait with `.message_max_age(Duration)`; see
[Receiving messages and backpressure](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#receiving-messages-and-backpressure).

## Error Handling

All operations return `Result<T, MarketDataError>`:

```rust,no_run
use fugle_marketdata::{MarketDataError, RestClient, Auth};

fn main() {
let client = RestClient::new(Auth::ApiKey("your-api-key".into()));
match client.stock().intraday().quote().symbol("2330").send() {
    Ok(quote) => println!("Price: {:?}", quote["closePrice"].as_f64()),
    Err(MarketDataError::AuthError { msg, .. }) => eprintln!("Auth failed: {}", msg),
    Err(e @ MarketDataError::ApiError { .. }) => {
        let info = e.info();
        eprintln!("API {:?}: {:?} (headers: {:?})", info.status, info.body, info.headers)
    }
    Err(MarketDataError::TimeoutError { operation, .. }) => eprintln!("Timeout: {}", operation),
    Err(e) => eprintln!("Error: {}", e),
}
}
```

`MarketDataError::info()` returns an `ErrorInfo` with the fields every
binding exposes under the same names (`code`, `source_kind`, `message`,
`status`, `body`, `request_id`, `headers`); codes are in `error_code`. See the
[error reference](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/errors.md) for all error codes.

## API Reference

See the [API documentation on docs.rs](https://docs.rs/fugle-marketdata) for the full type catalogue.

### What 3.x keeps compatible

The public API of this crate is the list of items it exports by name:

- at the crate root, the REST and WebSocket clients, their configuration,
  connection events and stream, subscriptions, `AuthRequest` and the request
  and message types, `MarketDataError` with `ErrorInfo` and `error_code`, and
  the default / minimum constants;
- `rest`, with the sub-clients and every request builder under `rest::stock`
  and `rest::futopt`;
- `websocket`, `models` and `urls`;
- `aio::WebSocketClient` (feature `tokio-comp`).

REST responses are `serde_json::Value`: the response structs of the core crate
are not exported, and neither are the streaming data models, the frame parsers
or a mock server. Anything you can only reach through
`fugle-marketdata-core` is outside the compatibility promise, and so are
`#[doc(hidden)]` items. The `DEFAULT_*` and `MIN_*` constants keep their names
and types. A minor release may change a `DEFAULT_*` value and may lower a
`MIN_*` value, but not raise one.

### REST Endpoints

**Stock intraday** — `client.stock().intraday()`:
- `.quote()` — real-time quote
- `.ticker()` — symbol information
- `.tickers()` — symbol list
- `.candles()` — OHLCV candles
- `.trades()` — trade history
- `.volumes()` — volume by price

**Other stock data** — `client.stock()`:
- `.historical()`: `.candles()`, `.stats()`
- `.snapshot()`: `.quotes()`, `.movers()`, `.actives()`
- `.technical()`: `.sma()`, `.rsi()`, `.kdj()`, `.macd()`, `.bb()`
- `.corporate_actions()`: `.capital_changes()`, `.dividends()`, `.listing_applicants()`
- `.ownership()`: `.etf_holdings()`, `.institutional_trades()`, `.director_holdings()`, `.tdcc_distribution()`

**FutOpt intraday** — `client.futopt().intraday()`:
- `.quote()`, `.ticker()`, `.tickers()`, `.candles()`, `.trades()`, `.volumes()`, `.products()`

**FutOpt historical** — `client.futopt().historical()`:
- `.candles()`, `.daily()`

### WebSocket Channels

| Channel | Description |
|---------|-------------|
| `Trades` | Real-time trade executions |
| `Candles` | Real-time candlestick updates |
| `Books` | Order book (5 levels bid/ask) |
| `Aggregates` | Aggregated market data |
| `Indices` | Index values (stock only) |

## Older upgrades

Upgrading from 0.6? See [MIGRATION-0.7.md](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/MIGRATION-0.7.md). Zero
breaking changes; four opt-in additions (`metrics` feature, multi-client
mock, transport-drop intent injection, REST/WebSocket dual-host docs)
plus doc/hygiene improvements (`WebSocketErrorKind::Http` mapping table,
`tracing_compat` internal-macro doc, `cargo public-api` snapshot).

Upgrading from 0.3? See [MIGRATION-0.4.md](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/MIGRATION-0.4.md). The
notable defaults that changed: `ReconnectionConfig::default().enabled` is
now `true`, `disconnect()` is now a graceful 5 s drain (not
fire-and-forget), `message_buffer` default is 4096, `Auth` /
`ConnectionConfig` `Debug` redact secrets, and `SubscribeRequest::trades`
/ `::candles` / `::books` / `::aggregates` were removed in favour of
`SubscribeRequest::new(Channel::*, symbol)`.

## Architecture

`fugle-marketdata` is a thin facade over the [`fugle-marketdata-core`](https://docs.rs/fugle-marketdata-core) kernel crate, the same library used by the Python, Node.js, and other language bindings of the official Fugle SDK. The core crate is for internal use: it carries no compatibility promise, and each `fugle-marketdata` release pins exactly one version of it. Depend on `fugle-marketdata`.

## License

Licensed under either of [Apache License, Version 2.0](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/rust/LICENSE-APACHE) or [MIT license](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/rust/LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
