# marketdata-uniffi

UniFFI bindings for Fugle marketdata-core library providing multi-language support.

## Overview

This crate provides FFI bindings for multiple programming languages using [UniFFI](https://mozilla.github.io/uniffi-rs/). Supported languages include:

- **Java** - Builder pattern with fluent API
- **Go** - Functional options pattern
- **C#** - Options classes pattern (via csbindgen)
- C++ - Direct FFI bindings
- Swift (macOS/iOS) - Native Swift API
- Kotlin (Android) - Kotlin-friendly bindings

## Architecture

All REST API methods return **JSON strings** for maximum language compatibility. This design choice:

- Avoids complex type mapping across different languages
- Allows parsing with native JSON libraries in each language
- Maintains flexibility for future API changes

WebSocket clients use native callback patterns in each language for optimal developer experience.

## Building

```bash
# Build the library
cargo build -p marketdata-uniffi --release

# The library will be located at:
# target/release/libmarketdata_uniffi.dylib (macOS)
# target/release/libmarketdata_uniffi.so (Linux)
# target/release/marketdata_uniffi.dll (Windows)
```

## Generating Bindings

Bindings are generated in library mode from the compiled crate. The
generators are third-party tools and must match the UniFFI version in the
workspace (`0.29.4`):

```bash
cargo install uniffi-bindgen-cs   --git https://github.com/NordSecurity/uniffi-bindgen-cs   --tag v0.10.0+v0.29.4
cargo install uniffi-bindgen-go   --git https://github.com/NordSecurity/uniffi-bindgen-go   --tag v0.5.0+v0.29.5
cargo install uniffi-bindgen-cpp  --git https://github.com/NordSecurity/uniffi-bindgen-cpp  --tag v0.9.0+v0.29.4
cargo install uniffi-bindgen-java --git https://github.com/IronCoreLabs/uniffi-bindgen-java --tag 0.2.1 --locked

# C# output is formatted with CSharpier 1.x when it is on PATH; CI pins 1.3.0
dotnet tool install -g csharpier --version 1.3.0

make gen-csharp gen-go   # committed; CI fails if these drift
make gen-cpp gen-java
```

Always generate Go through `make gen-go`: it runs `scripts/patch-go-bindings.py`
on the generator's output and renames its package to `marketdata`, and calling
`uniffi-bindgen-go` directly leaves out both (#340, #417). The script also sets
the text of `Error()` (#492).
Likewise generate C# through `make gen-csharp`, which runs
`scripts/patch-csharp-bindings.py` to make record properties PascalCase (#435), add
`ConfigureAwait(false)` to every `await` (#438) and set the exceptions'
`Message` (#492).
Generate C++ through `make gen-cpp`, which runs `scripts/patch-cpp-bindings.py`
to set `what()` and the missing field defaults (#442), refuse a null listener,
catch everything a listener throws and put `info` on the base class (#490) and
include `<unordered_map>` (#491), and Java through
`make gen-java`, which runs `scripts/patch-java-bindings.py` so async calls hold
no thread while they wait (#468) and `getMessage()` is the message alone (#492).

## Adding UniFFI Functions

Keep the number of by-value `String`, `Vec` and record arguments small on
exported functions and constructors; group related parameters into a
`uniffi::Record` instead. Each of those arguments crosses the FFI as a
`RustBuffer` struct passed by value, and JNA (Java) does not always marshal a
long list of them correctly. A constructor taking ten `RustBuffer` arguments
panicked with `RustBuffer length exceeds capacity` from Java on macOS arm64
while C# and Go worked (#91); packing the three credentials into one record
fixed it.

CI runs the Java tests with the native library loaded on Linux x86_64 and
macOS arm64 (`-PrequireNative`, so a library that fails to load fails the
tests instead of skipping them). Run them locally before adding a signature
like this:

```bash
cargo build -p marketdata-uniffi --release
cd bindings/java && ./gradlew test -PexcludeTags=integration -PrequireNative
```

## Language-Specific Usage

### Java (Builder Pattern)

The Java binding uses the builder pattern for flexible configuration:

```java
import tw.com.fugle.marketdata.*;

// Create client with API key
FugleRestClient client = FugleRestClient.builder()
    .apiKey("your-api-key")
    .build();

// Bearer token authentication
FugleRestClient withBearerToken = FugleRestClient.builder()
    .bearerToken("your-bearer-token")
    .build();

// SDK token authentication
FugleRestClient withSdkToken = FugleRestClient.builder()
    .sdkToken("your-sdk-token")
    .build();

// With custom base URL
FugleRestClient withBaseUrl = FugleRestClient.builder()
    .apiKey("your-key")
    .baseUrl("https://custom.api")
    .build();

// Get stock quote (returns JSON string)
String quoteJson = client.stock().intraday().getQuote("2330");

// WebSocket with configuration
ReconnectOptions reconnect = ReconnectOptions.builder()
    .maxAttempts(10)
    .initialDelayMs(2000L)
    .maxDelayMs(120000L)
    .build();

HealthCheckOptions healthCheck = HealthCheckOptions.builder()
    .probeEnabled(true)
    .idleProbeAfterMs(15000L)
    .build();

FugleWebSocketClient ws = FugleWebSocketClient.builder()
    .apiKey("your-key")
    .reconnect(reconnect)
    .healthCheck(healthCheck)
    .build();
```

**Configuration Options:**

`ReconnectOptions.builder()` (auto-reconnect is on without it):

- `enabled(Boolean)` - Whether auto-reconnect is enabled (default: true; `false` turns it off)
- `maxAttempts(Integer)` - Maximum reconnection attempts; 0 means unlimited (default: 0)
- `initialDelayMs(Long)` - Initial delay for exponential backoff (default: 1000ms, min: 100ms)
- `maxDelayMs(Long)` - Maximum delay cap (default: 60000ms)

`HealthCheckOptions.builder()`:

- `enabled(Boolean)` - Whether health check is enabled (default: true)
- `heartbeatTimeoutMs(Long)` - Maximum gap between inbound frames before the connection is declared dead (default: 35000ms, min: 5000ms); does not apply with `probeEnabled`
- `probeEnabled(Boolean)` - Confirm with a ping before declaring the connection dead (default: false)
- `idleProbeAfterMs(Long)` - Silence before the ping (default: 30000ms, min: 5000ms)
- `probeTimeoutMs(Long)` - Wait for any inbound frame after the ping (default: 5000ms, min: 1000ms)

### Go (Functional Options)

The Go binding uses functional options for idiomatic Go configuration:

```go
import marketdata "github.com/fugle-dev/fugle-marketdata-go/v3"

// Create client with API key
client, err := marketdata.NewFugleRestClient(
    marketdata.WithApiKey("your-api-key"),
)

// Bearer token authentication
client, err := marketdata.NewFugleRestClient(
    marketdata.WithBearerToken("your-bearer-token"),
)

// SDK token authentication
client, err := marketdata.NewFugleRestClient(
    marketdata.WithSdkToken("your-sdk-token"),
)

// With custom base URL
client, err := marketdata.NewFugleRestClient(
    marketdata.WithApiKey("your-key"),
    marketdata.WithBaseUrl("https://custom.api"),
)

// Get stock quote (returns JSON string)
quoteJson, err := client.Stock().Intraday().GetQuote("2330", nil)

// WebSocket with configuration
reconnect := marketdata.ReconnectConfig{
    MaxAttempts:      10,
    InitialDelayMs:   2000,
    MaxDelayMs:       120000,
}

healthCheck := marketdata.HealthCheckConfig{
    ProbeEnabled:     true,
    IdleProbeAfterMs: 15000,
}

ws, err := marketdata.NewFugleWebSocketClient(
    marketdata.WithApiKey("your-key"),
    marketdata.WithReconnect(reconnect),
    marketdata.WithHealthCheck(healthCheck),
)
```

**Configuration Options:**

`ReconnectConfig` struct (auto-reconnect is on without it; pass
`marketdata.WithoutReconnect()` instead of `WithReconnect` to turn it off):

- `MaxAttempts uint32` - Maximum reconnection attempts (zero = use default: unlimited)
- `InitialDelayMs uint64` - Initial delay for exponential backoff (zero = use default 1000ms)
- `MaxDelayMs uint64` - Maximum delay cap (zero = use default 60000ms)

`HealthCheckConfig` struct (detection is on without it; pass
`marketdata.WithoutHealthCheck()` instead of `WithHealthCheck` to turn it off):

- `HeartbeatTimeoutMs uint64` - Maximum gap between inbound frames (zero = use default 35000ms); does not apply with `ProbeEnabled`
- `ProbeEnabled bool` - Confirm with a ping before declaring the connection dead
- `IdleProbeAfterMs uint64` - Silence before the ping (zero = use default 30000ms)
- `ProbeTimeoutMs uint64` - Wait for any inbound frame after the ping (zero = use default 5000ms)

### C# (Options Pattern)

The C# binding uses .NET options pattern with nullable properties:

```csharp
using FugleMarketData;

// Create client with API key
var client = new RestClient(new RestClientOptions
{
    ApiKey = "your-api-key"
});

// Bearer token authentication
var client = new RestClient(new RestClientOptions
{
    BearerToken = "your-bearer-token"
});

// SDK token authentication
var client = new RestClient(new RestClientOptions
{
    SdkToken = "your-sdk-token"
});

// With custom base URL
var client = new RestClient(new RestClientOptions
{
    ApiKey = "your-key",
    BaseUrl = "https://custom.api"
});

// Get stock quote (returns JSON string)
string quoteJson = client.Stock.Intraday.GetQuote("2330");

// WebSocket with configuration
var reconnect = new ReconnectOptions
{
    MaxAttempts = 10,
    InitialDelayMs = 2000,
    MaxDelayMs = 120000
};

var healthCheck = new HealthCheckOptions
{
    ProbeEnabled = true,
    IdleProbeAfterMs = 15000
};

var ws = new WebSocketClient(new WebSocketClientOptions
{
    ApiKey = "your-key",
    ReconnectOptions = reconnect,
    HealthCheck = healthCheck
});
```

**Configuration Options:**

`ReconnectOptions` class (auto-reconnect is on without it):

- `Enabled bool?` - Whether auto-reconnect is enabled (null = use default true; `false` turns it off)
- `MaxAttempts uint?` - Maximum reconnection attempts; 0 means unlimited (null = use default: unlimited)
- `InitialDelayMs ulong?` - Initial delay for exponential backoff (null = use default 1000ms)
- `MaxDelayMs ulong?` - Maximum delay cap (null = use default 60000ms)

`HealthCheckOptions` class:

- `Enabled bool?` - Whether health check is enabled (null = use default true)
- `HeartbeatTimeoutMs ulong?` - Maximum gap between inbound frames (null = use default 35000ms); does not apply with `ProbeEnabled`
- `ProbeEnabled bool?` - Confirm with a ping before declaring the connection dead (null = false)
- `IdleProbeAfterMs ulong?` - Silence before the ping (null = use default 30000ms)
- `ProbeTimeoutMs ulong?` - Wait for any inbound frame after the ping (null = use default 5000ms)

The probe options and their trade-offs are described in
[docs/configuration.md](../docs/configuration.md#healthcheckconfig--healthcheckoptions).

## API Reference

### REST API Methods

All methods return JSON strings that can be parsed with your language's JSON
library. Each takes the endpoint's required parameters positionally and its
optional ones as one params record, which may be omitted (`null` / `nil`) or
passed as `std::nullopt` in C++; every record field is optional and unset is
not sent, so the server's defaults apply (#202). Sync variants (`*_sync`)
take the same arguments. Names below are the Rust ones; the generators
case them per language (`GetTrades` / `TradesSync`, `getTrades`, …).

**Stock:**

```text
intraday.get_tickers(type, StockTickersParams?)           # exchange, market, industry, isNormal, isAttention, isDisposition, isHalted
intraday.get_ticker(symbol, OddLotParams?)                # oddLot
intraday.get_quote(symbol, OddLotParams?)
intraday.get_volumes(symbol, OddLotParams?)
intraday.get_candles(symbol, StockCandlesParams?)         # timeframe, oddLot, sort
intraday.get_trades(symbol, StockTradesParams?)           # oddLot, offset, limit, sort, isTrial
historical.get_candles(symbol, StockHistoricalCandlesParams?)  # from, to, timeframe, fields, sort, adjusted
historical.get_stats(symbol)
snapshot.get_quotes(market, SnapshotParams?)              # type
snapshot.get_movers(market, direction, change, MoversParams?)  # type, gt, gte, lt, lte, eq
snapshot.get_actives(market, trade, SnapshotParams?)
technical.get_sma / get_rsi / get_bb(symbol, period, TechnicalParams?)          # from, to, timeframe
technical.get_kdj(symbol, r_period, k_period, d_period, TechnicalParams?)
technical.get_macd(symbol, fast, slow, signal, TechnicalParams?)
corporate_actions.get_capital_changes / get_dividends / get_listing_applicants(CorporateActionsParams?)  # start_date, end_date, exchange (not capital_changes), sort
ownership.get_etf_holdings / get_institutional_trades / get_director_holdings / get_tdcc_distribution(symbol, OwnershipParams?)  # from, to, sort
```

**Futures and Options (FutOpt):**

```text
intraday.get_products(type, FutOptProductsParams?)        # exchange, afterHours, contractType, status
intraday.get_tickers(type, FutOptTickersParams?)          # exchange, afterHours, product, contractType, isSpread
intraday.get_ticker(symbol, AfterHoursParams?)            # afterHours
intraday.get_quote(symbol, AfterHoursParams?)
intraday.get_volumes(symbol, AfterHoursParams?)
intraday.get_candles(symbol, FutOptCandlesParams?)        # afterHours, timeframe
intraday.get_trades(symbol, FutOptTradesParams?)          # afterHours, offset, limit, isTrial
historical.get_candles(symbol, FutOptHistoricalCandlesParams?)  # from, to, contractMonth, fields, timeframe, sort, strikePrice, callPut, afterHours
historical.get_daily(product, FutOptDailyParams?)         # date, afterHours, contractMonth
```

`type` is `"F"` / `"O"` (or `FUTURE` / `OPTION`, any case). The flag fields
send the table's literal when `true` — `oddLot` is `type=oddlot`; `afterHours`
is `session=afterhours` on the single-contract endpoints and
`session=AFTERHOURS` on `products` / `tickers` — and nothing when `false` or
unset. The keys come from `core::rest::params`; a field an endpoint does not
take (`exchange` on `capital_changes`) is code 1005 before any request.
Values are sent as given; the server checks them.

### WebSocket Methods

```text
connect()                                    # Connect to WebSocket server
disconnect()                                 # Disconnect from server
subscribe(channel, symbols, SubscribeOptions?)    # One symbol is sent as `symbol`, several as `symbols` in one frame
unsubscribe(channel, symbols, SubscribeOptions?)  # Same list and options as the subscribe call
unsubscribe_ids(ids)                         # Unsubscribe by server ids from `subscribed`
is_connected()                               # Check connection status
is_closed()                                  # Check if client is closed
url()                                        # Resolved endpoint; ConfigError (1004) on an invalid base_url / version
set_credentials(CredentialsRecord)           # Credential for the next connect / automatic reconnect
```

`set_credentials` (also on `RestClient`, for the next request) replaces an
expiring token without a new client, with any of the three kinds; exactly one
must be non-empty, otherwise it returns `ConfigError` (1004) and keeps the
current credential. A live connection is not authenticated again, so call it
before the token expires. Rejected credentials still end automatic
reconnection; set the new credential, then call `connect()` again. In C++,
where the generated classes are used directly:

```cpp
ws->set_credentials(CredentialsRecord{std::nullopt, std::nullopt, new_token});
rest->set_credentials(CredentialsRecord{std::nullopt, std::nullopt, new_token});
```

`SubscribeOptions` has `after_hours` (FutOpt only) and `intraday_odd_lot`
(Stock only); either on the other endpoint is code 1005, as is an empty
symbol list.

**WebSocket Channels:**

- `trades` - Real-time trade executions
- `candles` - Real-time candlestick updates
- `books` - Order book (5 levels bid/ask)
- `aggregates` - Aggregated market data
- `indices` - Index values (stock only)

### Error Handling

Errors are thrown as exceptions in target languages:

**Java:**

```java
try {
    String quote = client.stock().intraday().getQuote("2330");
} catch (AuthException e) {
    System.out.println("Rejected credentials: " + e.getMessage());
} catch (FugleException e) {
    System.out.println(e.getInfo().code() + " " + e.getMessage());
}
```

**Go:**

```go
quote, err := client.Stock().Intraday().GetQuote("2330", nil)
if err != nil {
    if errors.Is(err, marketdata.ErrMarketDataErrorAuthError) {
        log.Fatalf("Rejected credentials: %v", err)
    }
    if info, ok := marketdata.ErrorInfoOf(err); ok {
        log.Printf("%d %v", info.Code, err)
    }
}
```

**C#:**

```csharp
try
{
    var quote = client.Stock.Intraday.GetQuote("2330");
}
catch (MarketDataException.AuthException ex)
{
    Console.WriteLine($"Rejected credentials: {ex.Message}");
}
catch (MarketDataException ex)
{
    Console.WriteLine($"{ex.GetInfo().Code} {ex.Message}");
}
```

Every exception variant carries an `info` field (`ErrorInfo`: `code`,
`sourceKind`, `message`, `status`, `body`, `requestId`, `headers`), and
`WebSocketListener.on_error` receives the same record. See
[docs/errors.md](../docs/errors.md) for the field names per language and all
error codes.

### Error Types

These are the Rust names. C# and Java end them in `Exception` instead of
`Error`, as in `MarketDataException.AuthException`; Java's wrapper classes throw
`FugleException` and its subclasses (`AuthException`, `ApiException`,
`RateLimitException`).

| Error Type | Description |
|-----------|-------------|
| `InvalidSymbol` | Invalid symbol |
| `ParseError` | JSON parsing failed |
| `ConfigError` | Configuration error |
| `ConnectionError` | Network connection failed, or a WebSocket command sent while not connected |
| `AuthError` | Authentication failed |
| `RateLimitError` | API answered HTTP 429 |
| `ApiError` | API returned another error response, or a parameter the SDK refused (code 1005) |
| `TimeoutError` | Operation timed out |
| `WebSocketError` | WebSocket protocol error |
| `ClientClosed` | The client is closed |
| `Other` | Any other error, such as an internal one |

## Response Format

All REST methods return JSON strings. Example response:

```json
{
  "symbol": "2330",
  "date": "2026-01-30",
  "time": "13:30:00",
  "open": 650.0,
  "high": 655.0,
  "low": 648.0,
  "close": 652.0,
  "volume": 12345678
}
```

Parse with your language's JSON library (e.g., `Jackson` for Java, `encoding/json` for Go, `System.Text.Json` for C#).

## Dependencies

- UniFFI 0.29.4
- marketdata-core (internal)

## License

Licensed under either of [MIT](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/LICENSE-MIT) or [Apache-2.0](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/LICENSE-APACHE), at your option.
