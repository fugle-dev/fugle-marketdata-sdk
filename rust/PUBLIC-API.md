# Public API surface tracking — `fugle-marketdata`

What 3.x keeps compatible is the public API of `fugle-marketdata`: the items
`rust/src/lib.rs` exports by name, with their fields, variants, methods and
trait implementations. `fugle-marketdata-core`, where those types are defined,
is for internal use and makes no promise of its own.

`#[doc(hidden)]` items are not part of the promise. The `DEFAULT_*` and `MIN_*`
constants keep their names and types. A minor release may change a `DEFAULT_*`
value and may lower a `MIN_*` value, but not raise one.

## How it works

1. `rust/PUBLIC-API.txt` is the snapshot. `cargo public-api` on the facade
   lists its re-exports by name only, so `scripts/rust-public-api.py` takes
   those names and keeps, from the core crate's `cargo public-api` output,
   everything that belongs to them, with paths rewritten to
   `fugle_marketdata::`. A change to a core item that is not exported does not
   show.
2. The script fails when an exported item's signature names a core item that is
   not exported, since a caller could not name it.
3. CI (`.github/workflows/public-api.yml`) runs
   `scripts/rust-public-api.py --check` on PRs that touch `core/src`,
   `core/Cargo.toml`, `rust/`, `Cargo.toml`, `Cargo.lock` or the script. A difference fails
   the job, and a changed snapshot needs an entry below.
4. `rust/tests/public_surface.rs` names every exported path and spells out the
   main signatures, so most removals also fail `cargo test`.

## Regenerating the snapshot

After landing an intentional public-surface change:

```bash
# Versions pinned in .github/workflows/public-api.yml; other nightlies render
# some items differently and the snapshot would not match CI.
rustup toolchain install nightly-2026-08-05 --profile minimal  # one-time
cargo install cargo-public-api --version 0.52.0 --locked        # one-time
python3 scripts/rust-public-api.py --write
```

Add an entry to the **Acknowledged changes** section below referencing the
PR number and listing the new/changed/removed symbols.

## Acknowledged changes

### Unreleased — refused subscriptions (#624)

- `+` `error_code::SUBSCRIPTION_REFUSED` (3007) — reported as
  `ConnectionEvent::Error` (kind `Client`) when the server refuses a subscribe
  at the subscription limit and says which one. Additive.

### Unreleased — a connection that ends without a Close frame is `Network` (#580, breaking)

No symbol changes. The break is in behaviour: when the server ends a WebSocket
connection without a Close frame, or before it has answered the upgrade,
`WebSocketErrorKind` is `Io` instead of `Protocol`, so `source_kind()` is
`Network` and `is_retryable()` is `true`. The code does not change here; for the
sync client while authenticating, see #564.

### Unreleased — one timeout for a whole REST request (#444, breaking)

- `+` `RestClient::with_request_timeout(self, Duration) -> Result<Self, MarketDataError>`.

The break is in behaviour: a request may take 30 seconds in all, where each
phase had 30 seconds of its own.

### Unreleased — `RetryPolicy` removed (#472, breaking)

- `-` `RetryPolicy` (also `rest::RetryPolicy`), with `new`, `conservative`,
  `aggressive` and its fields.
- `-` `RestClient::with_retry`.

`MarketDataError::is_retryable()` stays, for callers that retry themselves.

### Unreleased — rejected server certificates have their own error (#456, breaking)

- `+` `MarketDataError::TlsCertificate { msg: String }` — a REST request
  failed because the server's certificate was rejected. Was `ConnectionError`.
  Additive: the enum is `#[non_exhaustive]`.
- `+` `WebSocketErrorKind::TlsCertificate` — the same on a WebSocket
  connection. Was `Io`. Additive: the enum is `#[non_exhaustive]`.
- `+` `error_code::TLS_CERTIFICATE` (2013; also `errors::error_code`).

The break is in behaviour: matches on the old variants, or on codes 2001 and
3002, no longer see these errors, and `is_retryable()` is `false` for them.

### Unreleased — dropping the async client closes its connection (#441)

- `+` `impl Drop for aio::WebSocketClient`. Its fields are private, so no
  caller could move one out of it.

### Unreleased — one spelling per option before 3.0 (#413, breaking)

- `-` `ConnectionConfig::read_timeout` and
  `ConnectionConfigBuilder::read_timeout()`: they had no effect.
- `~` `rest::futopt::intraday::{Candles, Products, Quote, Ticker, Tickers,
  Trades, Volumes}RequestBuilder::after_hours()` take a `bool`, like the
  historical builders and the stock `odd_lot(bool)`.
- `~` `rest::futopt::intraday::TradesRequestBuilder::{offset, limit}` take a
  `u32` instead of an `i32`, like the stock builder.

### Unreleased — the promise is `fugle-marketdata`'s explicit exports (#301, breaking)

The snapshot now covers `fugle-marketdata` instead of
`fugle-marketdata-core`. Entries below this one were written against the core
crate and are kept as history.

- `-` Everything `pub use marketdata_core::*` passed through that is not on the
  list: the REST response types, streaming models and parsers, `AsyncRuntime`,
  `ReconnectionManager`, `SubscriptionManager`, `ReconnectConflictHandle`,
  `tls::build_rustls_config`, the core module tree.
- `-` The `test-utils` feature.
- `-` Hidden from the documentation, for internal use:
  `StockSubscription` / `FutOptSubscription::{to_subscribe_data,
  to_subscribe_request}`, `SubscribeRequest::{expand, key}`,
  `HealthCheckConfig::from_parts`, `ErrorInfo::new`,
  `HttpErrorContext::new`.

### Unreleased — intraday response types match the API (#363)

- `+` `FutOptPriceLimitLevel`, and `FutOptTicker::{market, contract_date,
  settle_date, list_type, open_datetime, close_datetime, limit_up_price,
  limit_down_price, limit_up_level, limit_down_level, price_limit_levels}`.
- `+` `TotalStats::{bid_orders, ask_orders, bid_volume, ask_volume,
  total_bid_match, total_ask_match}` (index responses).
- `+` `ProductsResponse::exchange`.
- `~` `Ticker::{cap_price, floor_price}` renamed to `knock_in_price` /
  `knock_out_price`, the names the API sends.
- `~` `IntradayCandle::{open, high, low, close}` are `Option<f64>`, `volume`
  is `f64`; `body`, `range`, `upper_wick`, `lower_wick` return `Option<f64>`.
- `~` `Trade::{price, size}` are `Option`, `Trade::volume` is `Option<f64>`.
- `~` `Trade::serial` is `Option<String>` (was `Option<i64>`), decoded like
  `TradeInfo::serial`.
- `~` `TradingHalt::is_halted` is `Option<bool>`: the server can send only the
  halt time.
- `-` `Product::exchange`, `ProductsResponse::date`: the API does not return
  them.

### Unreleased — 3.0 stability surface (breaking)

- `+` `WebSocketRequest::new(event, data)`.
- `+` `rest::{CorporateActionsClient, HistoricalClient, OwnershipClient}` —
  already returned by public `StockClient` methods, now nameable.
- `-` `impl From<tungstenite::Error> for MarketDataError`.
- `-` `RetryPolicy::builder`, `ReconnectionConfig::builder`,
  `SubscribeRequest::builder` and their generated builder types; `bon` is no
  longer a dependency.
- `~` `#[non_exhaustive]` on `ConnectionConfig`, `HealthCheckConfig`,
  `ReconnectionConfig`, `TlsConfig`, `RetryPolicy`, `StockSubscription`,
  `FutOptSubscription`, `AuthRequest`, `SubscribeRequest`,
  `UnsubscribeRequest`, `WebSocketRequest`, `ConnectionState`,
  `DisconnectIntent`, `Channel`, `FutOptChannel`, `Auth`, `FutOptType`,
  `ContractType`, and on the named-field variants of `ConnectionEvent`,
  `ConnectionState` and `MarketDataError`.
- `-` `WebSocketClient::{reconnect_conflict_handle,
  use_reconnect_conflict_handle, is_closed_sync, state_async}` leave the
  snapshot, as does the `ReconnectConflictHandle` type: they are now
  `#[doc(hidden)]`, still callable by the bindings.
- The `MarketDataError` constructors the bindings use are `#[doc(hidden)]` and
  not listed.

### Unreleased — message queue latency bound: `DropOldest` and `message_max_age` (#336)

- `+` `MessageOverflow::DropOldest` — a full queue drops its oldest unread
  message instead of the new one. `MessageOverflow` is `#[non_exhaustive]`,
  so the variant is additive.
- `+` `ConnectionConfig::message_max_age: Option<Duration>` and
  `ConnectionConfigBuilder::message_max_age(Duration)` — unread messages
  older than this are dropped when the next one arrives. Default `None`. A
  new public field: code building `ConnectionConfig` with a struct literal
  must add it.

### Unreleased — futopt historical candles echo the option queried

- `+` `FutOptHistoricalCandlesResponse::{strike_price, call_put}` — an
  option query (`strikePrice` + `callPut`) is echoed at the top level of the
  response; both are absent for futures.

### Unreleased — futopt daily takes `product` and `contractMonth`

- `+` `FutOptDailyRequestBuilder::product` — the path param under the
  server's name; `symbol` stays as a `#[deprecated]` alias (the attribute is
  not part of the simplified snapshot).
- `+` `FutOptDailyRequestBuilder::contract_month` — one contract month
  instead of all of them.
- `+` `FutOptDailyResponse::contract_month` — the requested month as the
  server resolved it.
- `-` `FutOptDailyResponse::total_volume` — spread rows count
  spread-to-spread volume, a different unit from the outright rows.

### Unreleased — mock server records auth frames (#322)

- `+` `testing::MockWsServer::auth_received(&self) -> Vec<serde_json::Value>`
  (`test-utils` feature): the `data` of every `auth` request, so a binding's
  tests can check the credential each connection attempt sent. Additive.

### Unreleased — `set_credentials()` (#322)

- `+` `websocket::credentials::CredentialsHandle` (also at
  `marketdata_core::CredentialsHandle` and `websocket::CredentialsHandle`):
  `new(AuthRequest) -> Result<Self, MarketDataError>` (checked, so no handle
  holds a blank credential), `set(Auth) -> Result<(), MarketDataError>`,
  `Clone` sharing one credential, redacting `Debug`. Additive.
- `+` `WebSocketClient::{set_credentials, credentials_handle,
  use_credentials_handle}` on both the sync and the `aio` client: later
  connection attempts (connect, automatic reconnect, `reconnect()`) send the
  credential held by the handle; a live connection is not authenticated
  again. Additive.
- `+` `RestClient::set_credentials(&self, Auth) -> Result<(), MarketDataError>`.
  Additive.
- `~` `RestClient`'s `Clone` now shares the credential: a credential set on
  one clone is sent by all. Before, the credential could not change after
  construction, so no existing code sees a difference. The auto-trait
  listing changes from `!Freeze` to `Freeze` (the header moved behind an
  `Arc`).

### Unreleased — product clients' resolved base URL (#306)

- `+` `rest::StockClient::resolved_base_url(&self) -> String` — the
  client's resolved base URL plus `/stock`. Additive.
- `+` `rest::futopt::FutOptClient::resolved_base_url(&self) -> String` —
  the same with `/futopt` (also at `marketdata_core::FutOptClient`).
  Additive. Python's `rest.stock.base_url` / `rest.futopt.base_url` read
  these, as 2.x's product clients did.

### Unreleased — connection limit has its own error (#300)

- `+` `MarketDataError::ConnectionLimit { msg: String }` — the server refused
  a WebSocket connection during authentication because the account is at its
  connection limit (Close 1013, or auth-phase `error` 1003 / Close 1001 with
  the message `Maximum number of connections reached`). Was `ConnectionError`.
  Additive: the enum is `#[non_exhaustive]`.
- `+` `error_code::CONNECTION_LIMIT` (2012; also `errors::error_code`).

### Unreleased — auth events carry the server's frame (#304)

- `~` `ConnectionEvent::Authenticated` — `+` `frame: String`, the server's
  `authenticated` frame as it arrived (JSON text).
- `~` `ConnectionEvent::Unauthenticated` — `+` `frame: String`, the
  rejection frame as it arrived. Python hands these to its callbacks, as 2.x
  did.

### Unreleased — `DisconnectIntent` as a string (#293)

- `+` `websocket::DisconnectIntent::as_str(self) -> &'static str` (`const`;
  also at the crate root) — `"client"`, `"server"`, `"network"`: the
  spelling the bindings hand to users. Additive.
- `+` `impl Display for websocket::DisconnectIntent` — writes `as_str()`.
  Additive.

### Unreleased — `aio::connect_slot`: a binding's connection (#271, #568)

For code that opens each connection on a new `aio::WebSocketClient`, as the
Python and UniFFI bindings do. All additive over 0.9; not part of the facade.
It replaces what the 3.0.0 release candidates had in `aio::admission`:
`admit()`, `StoredConnection`, `ConnectGate` and `ConnectClaim` are gone from
the public API, and `Admission` is now generic.

- `+` `aio::connect_slot::ConnectSlot<O: SlotOwner>` (`new`, `begin`,
  `disconnect`, `with_stored`, `client`, `closed`, `if_closed`, `phase`,
  `downgrade`;
  `Clone`) and `WeakConnectSlot` (`upgrade`) — the stored connection and the
  connect in progress, under one lock.
- `+` `aio::connect_slot::{Attempt, Opening, Handshake, FailedConnect}` — the
  steps of one connect. Each is made by the one before it, and dropping any
  of them gives the connect up (an `Attempt` has nothing to give up yet). `Attempt::admit()` (async) opens a new
  connection, waits on the stored one's automatic reconnect, or fails with
  `AlreadyConnected` (2011); after a `disconnect()` it fails with
  `ConnectionAborted` (2010).
- `+` `aio::connect_slot::Settled` and `Phase`. Exhaustive on purpose — not
  `#[non_exhaustive]` — so a caller's `match` covers every outcome: adding a
  variant is a breaking change. The same goes for `GivenUp`.
- `+` `aio::connect_slot::{SlotOwner, GivenUp, Stored, Found, Aborted}` — what
  the binding keeps with a connection, and what it is handed back.
- `+` `aio::admission::Admission<C>` (`Open(C)`, `Joined`; `Debug`;
  `#[must_use]`), what `Attempt::admit()` returns. Exhaustive as well.
- `+` `aio::admission::Delivered` (`observe(&ConnectionEvent)`,
  `connect_succeeded()`, `is_authenticated()`; `Clone`, `Default`, `Debug`)
  — whether the caller's callbacks were last handed the connection as up.

### Unreleased — `stream_config` for the bindings (#252)

- `+` `websocket::stream_config(&AuthRequest, Option<&str>, StreamProduct,
  StockVersion, FutOptVersion) -> Result<ConnectionConfig, MarketDataError>`
  (also `websocket::factory::stream_config`) — the `ConnectionConfig` for
  one product's streaming endpoint, built through `WebSocketFactory`; what
  the Python, Node and UniFFI bindings each carried a copy of. Additive.
- `+` `websocket::StreamProduct` (also `websocket::factory::StreamProduct`;
  `Stock`, `FutOpt`; `#[non_exhaustive]`; `Clone`, `Copy`, `Debug`,
  `PartialEq`, `Eq`) — the product argument of `stream_config`. Additive.

### Unreleased — reconnect-conflict warning (#226, #242)

- `+` `error_code::RECONNECT_CONFLICT` (3006) — a warning reported as
  `ConnectionEvent::Error` (kind `Client`), at most once per client, by a
  `connect()` made less than 30 seconds after a `disconnect()` /
  `force_close()` that closed a connection automatic reconnect restored
  less than 30 seconds earlier, before that `connect()`'s `Connecting`
  (#242; #226 reported it at the close itself). Nothing fails. Additive.
- `+` `ReconnectConflictHandle` (also `websocket::ReconnectConflictHandle`;
  `Clone`, `Default`, `Debug`), `aio::WebSocketClient::reconnect_conflict_handle()`
  and `aio::WebSocketClient::use_reconnect_conflict_handle(&handle)` — the
  record behind that warning, shared by code that builds a new client for
  each connection (the Python, Node and UniFFI bindings) so the close on
  one client and the `connect()` on the next are seen together (#242).
  Additive.
- Behaviour, no signature change: `MarketDataError::AlreadyConnected`
  (2011) displays `Already connected; connect() is not needed while the
  connection is open or being opened` instead of `Already connected; call
  disconnect() first`.

### Unreleased — `WebSocketMessage.data` parsed on first use (#236)

- `-` `models::WebSocketMessage::data: Option<serde_json::Value>` — the
  field is private; struct literals no longer compile. Breaking.
- `+` `models::WebSocketMessage::parse(&str) -> Result<Self, MarketDataError>`
  — `raw` is the frame; `data` is located, not parsed.
- `+` `models::WebSocketMessage::data(&self) -> Option<&serde_json::Value>`
  — parsed on the first call and cached.
- `+` `models::WebSocketMessage::data_json(&self) -> Option<Cow<'_, str>>`
  — borrowed slice of `raw` for a parsed message; compact serialization
  for one built by `Deserialize`.
- `Debug`, `Serialize` and `Deserialize` are hand-written instead of
  derived; `Serialize` output and `Deserialize` input are unchanged.
- Auto trait: `WebSocketMessage` and `websocket::stream::StreamItem` are
  `!Freeze` (the `OnceLock` holding the parsed `data`). Still `Send`,
  `Sync`, `Unpin`, `UnwindSafe`; only matters for a `const` of the type.

### Unreleased — `connect()` during an automatic reconnect waits for it (#230)

- `+` `aio::WebSocketClient::wait_connected(&self) -> Result<(), MarketDataError>`
  — waits for the `connect()` or automatic reconnect in progress; `Ok`
  after a reconnect means its subscription replay is queued. Fails with
  `ConnectionAborted` on `disconnect()` / `force_close()`, `ReconnectFailed`
  or `AuthError` when the reconnect gives up, and `ConnectionError` when
  nothing is under way.
- `+` `MarketDataError::ReconnectFailed { attempts: u32 }` — code 3005
  (`RECONNECT_FAILED`), kind `Network`. Additive: the enum is
  `#[non_exhaustive]`.
- Behaviour, no signature change: the async client's `connect()` waits for
  an automatic reconnect in progress instead of returning
  `AlreadyConnected` (2011); still 2011 while connected or while another
  `connect()` runs. The sync client is unchanged.

### Unreleased — top-level `message` on error frames (#209)

- `+` `models::WebSocketMessage::message: Option<String>` — the server's
  code-less error shape `{"event":"error","message":"…"}` carries its
  message at the top level, not under `data`. `error_message()` reads
  `data.message` first and falls back to this field. Additive; struct
  literals of `WebSocketMessage` gain one field, as with `code` in #201.

### Unreleased — reconnect policy follows the server; the last `error` code (#201)

- `~` `websocket::ReconnectionManager::should_reconnect(&self, Option<u16>)`
  → `should_reconnect(&self, close_code: Option<u16>, last_error_code: Option<i32>)`.
  The server rejects credentials with `error{1000}` and then a Close without
  a code, so the close code alone cannot tell a rejection from a dropped
  connection. Not reconnecting is the enumerated set (disabled, close `1000`,
  last error `1000`); 4xxx now reconnects.
- `+` `models::WebSocketMessage::code: Option<i32>` — the server's error
  code, sent at the top level of the frame next to `event`.
- `+` `models::WebSocketMessage::error_code(&self) -> Option<i32>` — `code`
  when the frame is an `error` event.

### Unreleased — WebSocket auth timeout as configuration (#199)

The auth handshake limit was a hardcoded 10 s; it is a `ConnectionConfig`
field now, next to `connect_timeout`. The default is unchanged.

- `+` `websocket::config::ConnectionConfig::auth_timeout: Duration` (also
  visible through the `websocket::ConnectionConfig` and `ConnectionConfig`
  re-exports).
- `+` `websocket::config::ConnectionConfigBuilder::auth_timeout(Duration)`
  — panics on zero, like `message_buffer` / `event_buffer`.
- `+` `websocket::config::DEFAULT_AUTH_TIMEOUT` (re-exported from
  `websocket`) — 10 s.
- `+` `websocket::config::auth_timeout_from_millis(u64) -> Result<Duration,
  MarketDataError>` (re-exported from `websocket`) — the bindings' shared
  validation: zero is a `ConfigError`.
- `+` `testing::MockWsServer::set_answer_auth(bool)` (`test-utils`) — leave
  the auth frame unanswered so the timeout can be exercised.

### Unreleased — one shape for `sort`: `sort(&str)` everywhere (#179)

`sort` had three shapes in core (`sort(&str)`, `sort_asc()` / `sort_desc()`,
`sort(HoldingsSort)`) for one server contract (`asc|desc`). It is `sort(&str)`
on every builder now, in line with #164: keys are checked, values are sent as
given and rejected by the server. A sort value the server adds later needs no
SDK change.

- `-` `stock::intraday::TradesRequestBuilder::sort_asc`, `::sort_desc` —
  replaced by `+` `TradesRequestBuilder::sort(&str)`.
- `-` `stock::ownership::HoldingsSort` (the enum, its variants and derived
  impls).
- `~` `stock::ownership::{EtfHoldingsRequestBuilder,
  InstitutionalTradesRequestBuilder, DirectorHoldingsRequestBuilder,
  TdccDistributionRequestBuilder}::sort` — takes `&str` instead of
  `HoldingsSort`.

### Unreleased — REST query params checked against the server (#164, #166, #168)

Fugle's public API documentation (developer.fugle.tw) is the source of truth.
Builders only set keys; values are left for the server to reject.

- `+` `stock::intraday::CandlesRequestBuilder::sort`
- `+` `stock::intraday::TickersRequestBuilder::is_attention`, `is_disposition`,
  `is_halted`
- `+` `stock::snapshot::MoversRequestBuilder::type_filter` (sent as `type`),
  `gt`, `gte`, `lt`, `lte`, `eq`
- `+` `stock::snapshot::ActivesRequestBuilder::type_filter` (sent as `type`)
- `+` `stock::corporate_actions::CapitalChangesRequestBuilder::sort`
- `+` `stock::corporate_actions::ListingApplicantsRequestBuilder::exchange`,
  `sort`
- `+` `stock::corporate_actions::DividendsRequestBuilder::exchange`, `sort`
- `+` `futopt::intraday::TickersRequestBuilder::product`
- `+` `futopt::intraday::ProductsRequestBuilder::status`
- `+` `futopt::historical::FutOptHistoricalCandlesRequestBuilder::strike_price`
  (sent as `strikePrice`), `call_put` (sent as `callPut`)
- `-` `stock::technical::BbRequestBuilder::stddev` — `stddev` is not a
  documented parameter of the endpoint; setting it had no effect (#166).
- `-` `stock::technical::KdjRequestBuilder::period` — `period` is not a
  documented parameter of the endpoint, which takes
  `rPeriod`/`kPeriod`/`dPeriod`; a lone `period` failed with HTTP 400 (#166).
- `-` `stock::corporate_actions::CapitalChangesRequestBuilder::date`,
  `DividendsRequestBuilder::date`, `ListingApplicantsRequestBuilder::date` —
  `date` is not a documented parameter of these endpoints: it failed with
  HTTP 400 on capital-changes and listing-applicants, and had no effect on
  dividends (#168).

### Unreleased — health check probe and `measure_latency()` (#150)

- `~` `HealthCheckConfig` gains `probe_enabled: bool`,
  `idle_probe_after: Option<Duration>` and `probe_timeout: Option<Duration>`.
  A struct literal must now name them or end in `..HealthCheckConfig::default()`.
- `+` `HealthCheckConfig::from_parts` (all settings, validated — what the
  bindings convert into), `HealthCheckConfig::with_probe`,
  `idle_probe_after_or_default`, `probe_timeout_or_default`.
- `+` `DEFAULT_IDLE_PROBE_AFTER_MS`, `MIN_IDLE_PROBE_AFTER_MS`,
  `DEFAULT_PROBE_TIMEOUT_MS`, `MIN_PROBE_TIMEOUT_MS` (also at the crate root)
  and `DEFAULT_LATENCY_TIMEOUT_MS`.
- `+` `aio::WebSocketClient::measure_latency` and
  `WebSocketClient::measure_latency` (sync).
- `+` `testing::MockWsServer::set_answer_pings` and `pings_received`; the mock
  now answers `ping` with `pong` echoing `state`, like the server.

### Unreleased — reconnect defaults: on, unlimited attempts (#149)

- `~` `ReconnectionManager::attempts_remaining` returns `Option<u32>` instead
  of `u32`; `None` when attempts are unlimited (`max_attempts == 0`), which
  used to read as `0`, i.e. "exhausted".
- Not visible in the snapshot (values, not signatures): `DEFAULT_MAX_ATTEMPTS`
  is `0` (unlimited) instead of `5`, so `ReconnectionConfig::default()` and
  the builder default never give up; `ReconnectionConfig::new` accepts
  `max_attempts == 0` instead of returning `ConfigError`.

### Unreleased — `connect()` aborted by a concurrent `disconnect()` (#121)

- `+` `MarketDataError::ConnectionAborted` (code 2010, the same code as
  `ClientClosed`) — returned by `aio::WebSocketClient::connect()` when
  `disconnect()` / `force_close()` aborts the handshake. `MarketDataError` is
  already `#[non_exhaustive]` (#119), so this is an addition, not a break.

### Unreleased — credentials checked in core (#69)

- `+` `Auth::from_credentials` — the one-credential, non-blank rule every
  binding applies; the variant keeps which kind was given.
- `+` `Auth::validate` and `AuthRequest::validate` — the same rule for a
  credential built directly; used by `RestClient` and `connect()`.
- `+` `From<Auth> for AuthRequest` — sends the credential in the field of its
  kind, for the WebSocket bindings (#91).

### Unreleased — unified error spec (#81)

- `+` `errors::ErrorInfo` (`#[non_exhaustive]`; `code`, `source_kind`,
  `message`, `status`, `body`, `request_id`, `headers`; `new`) and
  `MarketDataError::info`.
- `+` `errors::HttpErrorContext` (`#[non_exhaustive]`; `status`, `body`,
  `headers`; `new`, `header`, `request_id`).
- `+` `errors::error_code` constants; `ErrorKind::as_str` and
  `Display for ErrorKind`. All re-exported at the crate root.
- `~` `MarketDataError::ApiError` and `MarketDataError::AuthError` gain
  `http: Option<Box<HttpErrorContext>>`.
- `~` `ConnectionEvent::Error { message, code }` becomes
  `ConnectionEvent::Error(ErrorInfo)`.

### Unreleased — `connect()` while connected (#119)

- `~` `MarketDataError` becomes `#[non_exhaustive]`.
- `+` `MarketDataError::AlreadyConnected` (code 2011).
- `+` `ConnectionStateHandle::is_active`.
- `~` `aio::WebSocketClient` is no longer `Freeze` (it holds an atomic
  directly); `Send` / `Sync` are unchanged.
- The regenerated snapshot also picks up earlier unrecorded additions:
  `error_code::CALLBACK_FAILED` / `RECONNECT_FAILED` (#83),
  `websocket::report_throttle` (#83) and `FromStr` for `Channel` /
  `FutOptChannel` (#113).

### Unreleased — connection state that outlives the client (#67)

- `+` `aio::WebSocketClient::state_handle`.
- `+` `websocket::connection_event::ConnectionStateHandle` (`Clone`, `Debug`,
  `state()`, `is_connected()`, `is_closed()`), re-exported at the crate root
  and from `websocket`.

### Unreleased — dropped-message count that outlives the client (#46)

- `+` `aio::WebSocketClient::messages_dropped_handle`,
  `WebSocketClient::messages_dropped_handle`.
- `+` `websocket::stream::MessagesDroppedHandle` (`Clone`, `Debug`, `total()`),
  re-exported at the crate root and from `websocket`.

### Unreleased — one ordered stream of messages and events (#68)

- `-` `aio::WebSocketClient::{messages, message_stream, events, state_events}`
  and `WebSocketClient::{messages, events, state_events}`.
- `+` `aio::WebSocketClient::{stream, stream_receiver}`,
  `WebSocketClient::stream_receiver`.
- `-` `websocket::message` (`MessageReceiver`, `MessageStream`).
- `+` `websocket::stream`: `StreamItem` (`#[non_exhaustive]`),
  `StreamReceiver`, `ConnectionStream` (`futures::Stream`); re-exported at the
  crate root and from `websocket`.

### Unreleased — inbound message queue and `MessagesDropped` (#46)

- `~` `aio::WebSocketClient::message_stream` — returns `MessageStream`
  instead of `tokio::sync::mpsc::Receiver<WebSocketMessage>`.
- `+` `MessageStream` (`recv`, `try_recv`, `poll_recv`, `futures::Stream`),
  re-exported at the crate root and from `websocket`.
- `-` `MessageReceiver::new` — receivers are only created by the clients.
  `+` `Freeze` for `MessageReceiver`.
- `+` `MessageOverflow { DropNewest, Unbounded }` (`#[non_exhaustive]`),
  `ConnectionConfig::message_overflow`,
  `ConnectionConfigBuilder::message_overflow`.
- `~` `ConnectionEvent` — `#[non_exhaustive]`; `+` `MessagesDropped { dropped, total }`.

### Unreleased — connection events carry data and reconnect intent (#55)

- `~` `ConnectionEvent::Authenticated` — unit variant becomes
  `Authenticated { data: serde_json::Value }`.
- `~` `ConnectionEvent::Unauthenticated` — `+` `data: serde_json::Value`.
- `~` `ConnectionEvent::Disconnected` — `+` `will_reconnect: bool`.
- `+` `testing::MockWsServer::set_auth_response` — lets tests serve a custom
  auth reply (with or without `data`, or a rejection).

### Unreleased — futopt historical follows the new endpoint shape (#21)

Both endpoints are keyed by product (`TXF`) and take `session` instead of
`afterHours`; see `CHANGELOG.md` for the release-order constraint.

- `+` `FutOptHistoricalCandlesRequestBuilder::{contract_month, fields, sort}`
  — query params the endpoint documents; `contractMonth` selects the contract.
- `+` `FutOptDailyRequestBuilder::date` / `-` `from`, `to` — the endpoint
  returns a single trading day; a range never reached the server.
- `~` `FutOptHistoricalCandlesResponse` — `-` `symbol`, `data_type`;
  `+` `product`, `contract_month`, `session`, `sort`.
- `~` `FutOptHistoricalCandle` — `open` / `high` / `low` / `close` become
  `Option<f64>` (the `fields` param selects them); `+` `contract_month`,
  `average`, `transaction`; `-` `open_interest`, `change_percent`. `body()` /
  `range()` return `Option<f64>`.
- `~` `FutOptDailyResponse` — `-` `symbol`, `data_type`, `highest_high()`,
  `lowest_low()`; `+` `date`, `product`, `session`.
- `~` `FutOptDailyData` — one row per contract month: `-` `date`, `open`,
  `high`, `low`, `close`; `+` `contract_month`, `open_price`, `high_price`,
  `low_price`, `close_price`, `change`, `change_percent`, `volume_spread`,
  `call_put`, `strike_price`, `exchange`; `volume` becomes `Option<u64>`.
  `range()` returns `Option<f64>`. Covers futures, spread and options rows.
- `FutOptHistoricalClient::daily` is no longer `#[deprecated]`.

### Unreleased — raw GET for verbatim query params (#16)

- No surface change. `RestClient::get_json` is `pub` so the Node binding can
  forward the legacy `{ symbol, ...query }` object verbatim, but it is
  `#[doc(hidden)]`: it bypasses every typed check and is not a supported Rust
  API, so it stays out of the docs and out of `PUBLIC-API.txt`. It may change
  or disappear without a changelog entry.

### 0.9.0-rc.1 — REST responses pass through verbatim (#10)

The typed response models leave the return path. They were on it as a
lossy intermediary: a field they did not declare was silently dropped
(`Quote` was missing `referencePrice` and `serial`), and a field they did
declare but the server omitted was materialised with a default. See
`MIGRATION-0.9.md`.

- `~` every `*RequestBuilder::send` in `rest::**` (32 of them) — now returns
  `Result<serde_json::Value, MarketDataError>` instead of its own response
  model. The server's body reaches the caller untouched.
- `~` `rest::stock::intraday::TickersRequestBuilder::send` and its futopt
  counterpart — previously `Vec<Ticker>` / `Vec<FutOptTicker>`, unwrapped
  from the response envelope. The envelope is now returned whole; the array
  is under `data`. This also restores parity with the official SDK, which
  never unwrapped it.
- `+` `models::Quote::reference_price` — the basis the exchange computes
  `change`, `change_percent` and the limit prices from. Not `previous_close`,
  which differs whenever the reference is adjusted.
- `+` `models::Quote::serial` — the quote's own sequence number, distinct
  from `last_trade.serial`.
- `+` `models::WebSocketMessage::raw` — the frame exactly as received.
  Bindings hand this to the caller instead of re-serializing the routing
  struct, which dropped unknown fields and emitted `null` for absent ones.

`models` stays public and is unchanged apart from the two added `Quote`
fields: Rust callers who want static types can `serde_json::from_value`.
`core/tests/model_fidelity.rs` now decodes a recorded response into a model
and asserts every field survives the round trip, so the gap that motivated
this change cannot reopen silently.

### 0.8.0-rc.1 (cont.) — ureq 3, HTTP client removed from the public API

- `-` `impl From<ureq::Error> for MarketDataError` — exposed the HTTP client's
  error type. Transport failures still surface as `ConnectionError` /
  `TimeoutError`, and error statuses as `AuthError` / `ApiError`.
- `-` `Auth::apply_to_request(&self, ureq::Request) -> ureq::Request` — took and
  returned the HTTP client's request type. Credentials are now applied inside
  the client; there is no replacement because callers never needed to build
  requests themselves.
- `~` `impl !Freeze for RestClient` — the ureq 3 agent holds interior
  mutability directly. `Freeze` only affects const evaluation; `Send` and
  `Sync` are unchanged.

With no HTTP client types left in the surface, replacing the client later is
not a breaking change.

### 0.8.0-rc.1 (cont.) — official 1.6.0 / 2.6.0 ownership endpoints

This is also the first real snapshot. Until now `core/PUBLIC-API.txt` held
only placeholder comments, so the regenerated file lists the whole surface,
including items already acknowledged below and the `websocket::aio`
`WebSocketClient` methods that were never captured.

- `+` `rest::client::OwnershipClient::{institutional_trades, director_holdings,
  tdcc_distribution}`.
- `+` `rest::stock::ownership::{InstitutionalTradesRequestBuilder,
  DirectorHoldingsRequestBuilder, TdccDistributionRequestBuilder}`.
- `+` `models::{InstitutionalInvestorTrade, InstitutionalTradesEntry,
  InstitutionalTradesResponse, DirectorHolding, DirectorHoldingsEntry,
  DirectorHoldingsResponse, TdccDistributionLevel, TdccDistributionEntry,
  TdccDistributionResponse}`. Numeric fields are `Option`: these models follow
  the official TypeScript interfaces and have not been checked against live
  payloads yet.
- `=` `rest::stock::ownership::HoldingsSort` moved to a private `range`
  module and is re-exported from the same public path. No caller-visible
  change.

### 0.8.0-rc.1 — official 1.5.0 / 2.5.0 parity

Breaking and additive changes; see `MIGRATION-0.8.md` for the caller-facing
story.

- `~` `WebSocketFactory::stock` / `::futopt` — now return
  `Result<ConnectionConfigBuilder, MarketDataError>`. A `base_url` carrying a
  version segment is rejected, and this is the earliest point that can report
  it.
- `~` `RestClient::base_url` — semantics reversed (host + prefix only, SDK
  appends the version). Signature unchanged; gained `#[must_use]`.
- `~` `urls::FUTOPT_WS` — value moved from `/v1.0/` to `/v1.1/` so it cannot
  drift from the new futopt default.
- `+` `urls::with_version` — shared base-URL + version join and rejection.
- `+` `websocket::version` module: `StockVersion`, `FutOptVersion`
  (`#[non_exhaustive]`, re-exported from `websocket`).
- `+` `WebSocketFactory::stock_version` / `::futopt_version`.
- `+` `RestClient::try_base_url`, `RestClient::resolved_base_url`.
- `+` `rest::client::OwnershipClient`, `StockClient::ownership`.
- `+` `rest::stock::ownership` module: `EtfHoldingsRequestBuilder`,
  `HoldingsSort`.
- `+` `models::{EtfHoldingComponent, EtfHoldingsEntry, EtfHoldingsResponse}`.
- `+` `models::futopt::{FutOptPriceLimits, FutOptTradingHalt}` and new fields
  on `FutOptQuote`, `FutOptTotalStats`, `FutOptLastTrade`, `FutOptTicker`.
- `+` `models::TradeInfo::serial` (`Option<String>`).
- `~` `FutOptLastTrade::serial` is `Option<String>`, not a numeric type — the
  server sends a zero-padded string on futopt and a number on stock, and both
  normalise to `String`. Verified against live payloads; the official
  TypeScript interface declares `number` for both and is wrong for futopt.
- `+` New fields on `models::streaming::{TradesData, BooksData, StreamTrade,
  AggregatesData}`.
- `+` `TickersRequestBuilder::is_spread`.

Note: `urls::API_VERSION` is retained and still means the REST version.
WebSocket versions are now per-product and live in `websocket::version`.

### 0.7.0 (baseline)

Initial baseline captured at the 0.7.0 release. Contents of
`core/PUBLIC-API.txt` reflect the full public surface as of this release;
no per-symbol acknowledgements are needed because the full set is the
baseline.

Surface highlights established in this release:

- `pub mod testing` adds `MockWsServer::start_with_capacity`,
  `inject_frame_for`, `next_subscribe_id_for`, `close_for`, `drop_transport`,
  `drop_transport_for`, and the convenience `aio_pair_n` (gated behind
  `feature = "test-utils"`).
- `ConnectionConfig::client_id(...)` / `maybe_client_id(...)` builder fields
  and `client_id() -> Option<&str>` accessor.
- No new symbols leak from `tracing_compat` (the `__tracing_noop` macro
  remains `#[doc(hidden)]`).

### Workflow for future releases

For each PR that intentionally changes the public surface:

```markdown
### <semver-bump> (PR #<n>)

- `+` `pub fn ...` — rationale.
- `~` `<symbol>` — signature change reason.
- `-` `<symbol>` — removal reason + migration note.
```
