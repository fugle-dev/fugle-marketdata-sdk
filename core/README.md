# marketdata-core

> **Internal use only.** `fugle-marketdata-core` is the kernel shared by the
> Fugle SDK's language bindings. It makes no compatibility promise: any release,
> a patch release included, may change or remove its API. Applications should
> depend on [`fugle-marketdata`](https://crates.io/crates/fugle-marketdata).

Rust library for Fugle market data streaming. Provides REST API and WebSocket clients for Taiwan stock and futures/options market data.

## Features

- **REST Client**: Synchronous HTTP client for market data queries
  - Stock intraday data (quote, ticker, candles, trades, volumes)
  - FutOpt (futures/options) intraday data
- **WebSocket Client**: Async real-time streaming
  - Stock channels: trades, candles, books, aggregates, indices
  - FutOpt channels: trades, candles, books, aggregates
  - Automatic reconnection with exponential backoff
  - Health check monitoring
- **Authentication**: API key, bearer token, or SDK token
- **FFI-ready**: Error codes and types designed for Python/JavaScript bindings

## Quick Start

### Installation

Add to your `Cargo.toml`:

```toml
[dependencies]
marketdata-core = { path = "../marketdata-core" }
tokio = { version = "1", features = ["rt-multi-thread", "macros"] }
```

### REST API

```rust,ignore
use marketdata_core::{RestClient, Auth};

fn main() -> Result<(), marketdata_core::MarketDataError> {
    // Create client with API key authentication
    let client = RestClient::new(Auth::ApiKey(
        std::env::var("FUGLE_API_KEY").expect("FUGLE_API_KEY not set")
    ));

    // Get stock quote
    let quote = client.stock().intraday().quote().symbol("2330").send()?;
    println!("TSMC Quote:");
    println!("  Price: {:?}", quote["closePrice"].as_f64());
    println!("  Change: {:?}", quote.change);
    println!("  Volume: {:?}", quote.total.trade_volume);

    // Get stock ticker info
    let ticker = client.stock().intraday().ticker().symbol("2330").send()?;
    println!("\nTicker: {} - {}", ticker.symbol, ticker.name);

    // Get intraday candles (5-minute)
    let candles = client.stock().intraday().candles()
        .symbol("2330")
        .timeframe("5")
        .send()?;
    println!("\nCandles: {} entries", candles["data"].as_array().map_or(0, |a| a.len()));

    // Get FutOpt quote
    let futopt_quote = client.futopt().intraday().quote()
        .symbol("TXF202502")
        .send()?;
    println!("\nFutures Quote: {:?}", futopt_quote["closePrice"].as_f64());

    Ok(())
}
```

### WebSocket Streaming

```rust,ignore
use marketdata_core::{
    aio::WebSocketClient,
    AuthRequest, Channel, StreamItem,
    websocket::ConnectionConfig,
};

#[tokio::main]
async fn main() -> Result<(), marketdata_core::MarketDataError> {
    // Create WebSocket client
    let config = ConnectionConfig::fugle_stock(
        AuthRequest::with_api_key(
            std::env::var("FUGLE_API_KEY").expect("FUGLE_API_KEY not set")
        )
    );
    let client = WebSocketClient::new(config);

    // Connect and authenticate
    client.connect().await?;
    println!("Connected to WebSocket");

    // Subscribe to channels — single symbol
    use marketdata_core::websocket::channels::StockSubscription;
    client.subscribe(StockSubscription::new(Channel::Trades, "2330")).await?;
    client.subscribe(StockSubscription::new(Channel::Books, "2330")).await?;

    // Batch subscribe — one frame, N symbols
    client.subscribe(StockSubscription::new(
        Channel::Aggregates,
        vec!["2330", "0050", "2603"],
    )).await?;
    println!("Subscribed to 2330 trades + books and 3-symbol aggregates batch");

    // Messages and connection events, in order
    let mut stream = client.stream();

    // Process messages in a separate task
    let msg_handle = tokio::spawn(async move {
        let mut data = 0;
        // recv() returns None once the client is gone and the stream drained.
        while let Some(item) = stream.recv().await {
            if let StreamItem::Message(msg) = item {
                if msg.is_data() {
                    println!("Data: {:?} - {:?}", msg.channel, msg.symbol);
                    data += 1;
                    if data == 10 {
                        break;
                    }
                }
            }
        }
    });

    // Wait for messages
    msg_handle.await.ok();

    // Graceful disconnect
    client.disconnect().await?;
    println!("Disconnected");

    Ok(())
}
```

## Authentication

Three authentication methods are supported:

```rust,ignore
use marketdata_core::Auth;

// 1. API Key (most common)
let auth = Auth::ApiKey("your-api-key".to_string());

// 2. Bearer Token
let auth = Auth::BearerToken("your-bearer-token".to_string());

// 3. SDK Token
let auth = Auth::SdkToken("your-sdk-token".to_string());
```

For WebSocket:

```rust,ignore
use marketdata_core::AuthRequest;

let auth = AuthRequest::with_api_key("your-api-key");
let auth = AuthRequest::with_token("your-bearer-token");
let auth = AuthRequest::with_sdk_token("your-sdk-token");
```

## Configuration

### ReconnectionConfig

Control WebSocket automatic reconnection behavior with exponential backoff.
`ReconnectionConfig::default()` (what `WebSocketClient::new` uses, and what
every binding uses when the caller configures nothing) has auto-reconnect on
with unlimited attempts; `ReconnectionConfig::disabled()` turns it off.

```rust,ignore
use marketdata_core::websocket::ReconnectionConfig;
use std::time::Duration;

let reconnect = ReconnectionConfig::new(
    10,                              // max_attempts (0 = unlimited)
    Duration::from_millis(2_000),    // initial_delay (min: 100ms)
    Duration::from_millis(120_000),  // max_delay
)?;
```

**Parameters:**

- `max_attempts` (u32): Maximum reconnection attempts; 0 means unlimited (default: 0).
  `ConnectionEvent::ReconnectFailed` is only emitted with a non-zero limit
- `initial_delay` (Duration): Initial delay for exponential backoff (default: 1000ms, min: 100ms)
- `max_delay` (Duration): Maximum delay cap (default: 60000ms)

**Validation:**

- `initial_delay` must be >= 100ms (prevents connection storms)
- `max_delay` must be >= `initial_delay` (logical constraint)

### HealthCheckConfig

Control connection liveness detection. By default the SDK declares the
connection dead and triggers reconnect when no inbound frame arrives within
`heartbeat_timeout`. With `probe_enabled` it first sends one JSON `ping` after
`idle_probe_after` of silence and declares the connection dead only if nothing
arrives within `probe_timeout`; `heartbeat_timeout` does not apply then.

Liveness is checked **at the WebSocket read site** — no background task, no
atomic timestamps, no control-frame pings. Both clients drive one shared state
machine (`websocket::liveness`) that bounds each read by the next deadline and
emits `ConnectionEvent::HeartbeatTimeout` when the connection is declared dead.

```rust,ignore
use marketdata_core::websocket::HealthCheckConfig;
use std::time::Duration;

// Recommended: with_timeout validates against the 5s sanity floor.
let health = HealthCheckConfig::with_timeout(Duration::from_secs(35))?;

// Default: enabled=true, heartbeat_timeout=35s (Fugle server's 30s heartbeat
// + 5s buffer).
let health = HealthCheckConfig::default();

// Opt out (discouraged — stalled connections won't surface until OS times
// out the underlying TCP, typically hours later).
let health = HealthCheckConfig::disabled();

// Probe mode: a ping after 5s of silence, dead 5s later without an answer.
let health = HealthCheckConfig::with_probe(Duration::from_secs(5), Duration::from_secs(5))?;
```

**Parameters:**

- `enabled` (bool): Whether liveness detection is active. Default `true` in 3.0
  (was `false` in 2.x).
- `heartbeat_timeout` (Duration): Maximum allowed gap between inbound frames.
  Default 35s. Floor 5s — but values below the live server's 30s heartbeat
  period will cause repeated false disconnects. Passive mode only.
- `probe_enabled` (bool): Confirm with a ping before declaring the connection
  dead. Default `false`.
- `idle_probe_after` (`Option<Duration>`): Silence before the ping. `None` =
  30s (the server's heartbeat period, so no ping while it is on time). Floor 5s.
- `probe_timeout` (`Option<Duration>`): Wait for any inbound frame after the
  ping. `None` = 5s. Floor 1s.

`HealthCheckConfig::from_parts` builds a config from all five settings with
validation; the language bindings convert into it. See
[docs/configuration.md](../docs/configuration.md#healthcheckconfig--healthcheckoptions)
for the trade-offs, what probing does not cover, and the server cost.

**Migration from 2.x:** `interval × max_missed_pongs` collapsed into a single
`heartbeat_timeout` field. If you used `HealthCheckConfig::new(enabled, interval,
max_missed_pongs)`, the equivalent is `HealthCheckConfig::with_timeout(interval *
max_missed_pongs)?`.

### Config Constants

All configuration constants are exported from `lib.rs` for use in binding layers:

```rust,ignore
// Reconnection defaults
pub const DEFAULT_MAX_ATTEMPTS: u32 = 0; // unlimited
pub const DEFAULT_INITIAL_DELAY_MS: u64 = 1000;
pub const DEFAULT_MAX_DELAY_MS: u64 = 60000;
pub const MIN_INITIAL_DELAY_MS: u64 = 100;

// Health check defaults (3.0)
pub const DEFAULT_HEALTH_CHECK_ENABLED: bool = true;
pub const DEFAULT_HEARTBEAT_TIMEOUT_MS: u64 = 35000;
pub const MIN_HEARTBEAT_TIMEOUT_MS: u64 = 5000;
pub const DEFAULT_IDLE_PROBE_AFTER_MS: u64 = 30000;
pub const MIN_IDLE_PROBE_AFTER_MS: u64 = 5000;
pub const DEFAULT_PROBE_TIMEOUT_MS: u64 = 5000;
pub const MIN_PROBE_TIMEOUT_MS: u64 = 1000;
pub const DEFAULT_LATENCY_TIMEOUT_MS: u64 = 5000; // measure_latency()
```

## Which constructor should I use?

The SDK exposes four distinct construction paths. They look similar; this section pins which to reach for in which situation.

**1. Default, then assign fields** — no validation. The config structs are `#[non_exhaustive]`, so struct literals do not compile outside this crate. Use for:

- `ReconnectionConfig::default()`, `HealthCheckConfig::default()`, `TlsConfig::default()`, `SubscribeRequest::default()`
- `RetryPolicy::new(max_attempts, initial_backoff, max_backoff)` (it has no `Default`)

```rust,ignore
use marketdata_core::{ReconnectionConfig, RetryPolicy};
use std::time::Duration;

let mut reconnect = ReconnectionConfig::default();
reconnect.max_attempts = 10;
reconnect.initial_delay = Duration::from_secs(2);

let retry = RetryPolicy::new(5, Duration::from_millis(250), Duration::from_secs(10));
```

**2. Validating positional constructors** — return `Result<Self, MarketDataError>` and reject bad inputs at construction. Use when validation matters:

- `ReconnectionConfig::new(max_attempts, initial_delay, max_delay)?`

```rust,ignore
use marketdata_core::ReconnectionConfig;
use std::time::Duration;

let reconnect = ReconnectionConfig::new(
    5,
    Duration::from_secs(1),
    Duration::from_secs(60),
)?; // returns ConfigError on invalid inputs
```

**3. Typestate factory** — derives stock + futopt endpoint configurations from one auth credential. Use for full-application setup:

```rust,ignore
use marketdata_core::websocket::WebSocketFactory;
use marketdata_core::AuthRequest;

let cfg = WebSocketFactory::new()
    .auth(AuthRequest::with_api_key("k"))
    .stock()
    .build();
```

**4. Convenience constructors** — one-liner for common cases. Use in examples, scripts, and one-shot integration tests:

- `ConnectionConfig::fugle_stock(auth)`
- `ConnectionConfig::fugle_futopt(auth)`
- `RetryPolicy::conservative()` / `RetryPolicy::aggressive()`
- `ReconnectionConfig::default()` / `ReconnectionConfig::disabled()`

```rust,ignore
use marketdata_core::websocket::ConnectionConfig;
use marketdata_core::AuthRequest;

let cfg = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("k"));
```

**Rule of thumb:** Start from the default and assign the fields you need. If your inputs come from external configuration (env vars, JSON, a CLI flag) and you want bounds-checking at the boundary, use the positional `new(...)` constructor. Use the typestate factory when one auth credential drives multiple endpoint configurations.

**Independent endpoints**: `RestClient::base_url(...)` and `WebSocketFactory::base_url(...)` are independent. The two clients can target different hosts (REST on the public API, WebSocket on a separate edge / staging / private host) — see `MIGRATION-0.7.md` for the dual-host pattern.

**Base URLs carry no version segment** (changed in 0.8.0). Pass the host and path prefix only — `"wss://staging.example.com/marketdata"`, not `".../marketdata/v1.0"` — and the SDK appends the version. A base URL ending in a version segment is rejected. Streaming versions come from `WebSocketFactory::{stock_version, futopt_version}`; **futopt defaults to `v1.1`, which delivers trial-matching (試撮) frames**. See `MIGRATION-0.8.md`.

## Feature flags

| Feature       | Default | Adds                                                                              |
|---------------|---------|-----------------------------------------------------------------------------------|
| `tokio-comp`  | off     | Async client (`aio::WebSocketClient`), tokio + tokio-tungstenite.                 |
| `tracing`     | off     | Hot-path `debug!`, lifecycle `info!`/`warn!`/`error!`, cold-path `instrument`.    |
| `test-utils`  | off     | `core::testing::MockWsServer` + `aio_pair` / `aio_pair_n` (pulls `tokio-comp`).   |
| `metrics`     | off     | Registers `fugle_marketdata_ws_messages_dropped_total` and `fugle_marketdata_ws_events_dropped_total` counters on the active `metrics` recorder. See `MIGRATION-0.7.md`. |

## Error Handling

All operations return `Result<T, MarketDataError>`:

```rust,ignore
use marketdata_core::MarketDataError;

match client.stock().intraday().quote().symbol("2330").send() {
    Ok(quote) => println!("Price: {:?}", quote["closePrice"].as_f64()),
    Err(MarketDataError::AuthError { msg, .. }) => {
        eprintln!("Authentication failed: {}", msg);
    }
    Err(e @ MarketDataError::ApiError { .. }) => {
        // `info()` has the fields every binding exposes: code, source_kind,
        // message, status, body, request_id, headers.
        let info = e.info();
        eprintln!("API error {:?}: {:?} (headers: {:?})", info.status, info.body, info.headers);
    }
    Err(MarketDataError::TimeoutError { operation, .. }) => {
        eprintln!("Timeout during: {}", operation);
    }
    Err(e) => eprintln!("Error: {}", e),
}
```

`MarketDataError::info()` returns an `ErrorInfo` with the fields every
binding exposes under the same names; codes are in `error_code`. See the
[error reference](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/errors.md) for the field table, `source_kind` values and all
error codes.

## API Reference

See the [API documentation](https://docs.rs/marketdata-core) for complete details.

### REST Endpoints

**Stock Intraday:**

- `client.stock().intraday().quote()` - Real-time quote
- `client.stock().intraday().ticker()` - Symbol information
- `client.stock().intraday().candles()` - OHLCV candles
- `client.stock().intraday().trades()` - Trade history
- `client.stock().intraday().volumes()` - Volume by price

**FutOpt Intraday:**

- `client.futopt().intraday().quote()` - Real-time quote
- `client.futopt().intraday().ticker()` - Contract information
- `client.futopt().intraday().tickers()` - Multiple contracts
- `client.futopt().intraday().candles()` - OHLCV candles
- `client.futopt().intraday().trades()` - Trade history
- `client.futopt().intraday().volumes()` - Volume by price
- `client.futopt().intraday().products()` - Product listing

### WebSocket Channels

| Channel | Description |
|---------|-------------|
| Trades | Real-time trade executions |
| Candles | Real-time candlestick updates |
| Books | Order book (5 levels bid/ask) |
| Aggregates | Aggregated market data |
| Indices | Index values (stock only) |

## Examples

See the [examples/](examples/) directory:

- `rest_basic.rs` - REST API usage
- `websocket_basic.rs` - WebSocket streaming

Run examples:

```bash
export FUGLE_API_KEY="your-api-key"
cargo run --example rest_basic
cargo run --example websocket_basic
```

## License

Licensed under either of [MIT](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/LICENSE-MIT) or [Apache-2.0](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/LICENSE-APACHE), at your option.
