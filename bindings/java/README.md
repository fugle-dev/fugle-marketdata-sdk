# FugleMarketData Java

Java bindings for Fugle Market Data API. Built with UniFFI for native integration.

## Installation

### From Source

```bash
# 1. Build the native library, from the root of this repository
cargo build --release -p marketdata-uniffi

# 2. Build Java bindings with Gradle
cd bindings/java
./gradlew build

# 3. Tell JNA where the native library is when running
java -Djna.library.path=../../target/release YourApp
```

### Requirements

- Java 21 or later
- Gradle (for building)
- JNA (Java Native Access) library
- Rust toolchain (for building native library)

## Quick Start

### REST API

```java
import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import tw.com.fugle.marketdata.FugleRestClient;
import tw.com.fugle.marketdata.generated.*;

// Create client with API key
FugleRestClient client = FugleRestClient.builder()
    .apiKey("your-api-key")
    .build();

// Methods return the server's JSON body as a String. Decode it with
// whichever JSON library you already use — Jackson shown here (its readTree()
// throws a checked exception).
ObjectMapper mapper = new ObjectMapper();

// Get stock quote
JsonNode quote = mapper.readTree(client.stock().intraday().getQuote("2330"));
System.out.printf("TSMC Price: %.2f%n", quote.get("closePrice").asDouble());
System.out.printf("Change: %.2f%n", quote.get("change").asDouble());
System.out.printf("Volume: %d%n", quote.get("total").get("tradeVolume").asLong());

// Fields the server omits are absent, not null — check before reading.
if (quote.has("referencePrice")) {
    System.out.printf("Reference: %.2f%n", quote.get("referencePrice").asDouble());
}

// Get stock ticker info
JsonNode ticker = mapper.readTree(client.stock().intraday().getTicker("2330"));
System.out.printf("Name: %s%n", ticker.get("name").asText());

// Get intraday candles. With no params (or null) the server default
// timeframe (1 minute) applies; pass a StockCandlesParams for another
// timeframe (minutes: "1", "3", "5", "10", "15", "30", "60").
JsonNode oneMinute = mapper.readTree(client.stock().intraday().getCandles("2330"));
JsonNode candles = mapper.readTree(client.stock().intraday().getCandles("2330",
    new StockCandlesParams("5", null, null)));
for (JsonNode candle : candles.get("data")) {
    System.out.printf("  %s: O=%.2f C=%.2f%n",
        candle.get("date").asText(), candle.get("open").asDouble(),
        candle.get("close").asDouble());
}

// Get recent trades, filtered to odd-lot with a limit
JsonNode trades = mapper.readTree(client.stock().intraday().getTrades("2330",
    new StockTradesParams(true, null, 20, null, null)));
for (JsonNode trade : trades.get("data")) {
    System.out.printf("  Price: %.2f, Size: %d%n",
        trade.get("price").asDouble(), trade.get("size").asLong());
}

// Market movers - direction and change are required positional arguments
JsonNode movers = mapper.readTree(
    client.stock().snapshot().getMovers("TSE", "up", "percent"));

// Historical candles, with the filters in a params record
JsonNode daily = mapper.readTree(client.stock().historical().getCandles("2330",
    new StockHistoricalCandlesParams("2026-01-01", "2026-01-31", "D", null, "asc", null)));

// Every method also has an Async version, which returns a CompletableFuture
client.stock().technical().getSmaAsync("2330", 20)
    .thenAccept(json -> System.out.println("SMA: " + json))
    .join();

// FutOpt (futures/options) data: contract symbols expire, so look up the
// TAIEX futures (TXF) contracts listed today and take the nearest month.
JsonNode txf = mapper.readTree(client.futopt().intraday().getTickers("F",
    new FutOptTickersParams(null, null, "TXF", null, false)));
String front = null;
String nearest = null;
for (JsonNode contract : txf.get("data")) {
    String settles = contract.get("settlementDate").asText();
    if (nearest == null || settles.compareTo(nearest) < 0) {
        nearest = settles;
        front = contract.get("symbol").asText();
    }
}
// The list can be empty, for example early in the morning
if (front == null) {
    System.out.println("No TXF contracts listed now");
} else {
    JsonNode futoptQuote = mapper.readTree(client.futopt().intraday().getQuote(front));
    System.out.printf("%s Price: %.2f%n", front, futoptQuote.get("closePrice").asDouble());

    // After-hours session for a FutOpt contract
    JsonNode futoptAfterHours = mapper.readTree(client.futopt().intraday().getQuote(front,
        new AfterHoursParams(true)));
}
```

Every REST method's optional filters live in one generated `*Params` record per
endpoint (`StockTradesParams`, `MoversParams`, `CorporateActionsParams`, ...);
pass `null` for none of them. See the generated Javadoc for each record's
fields — they mirror the server's query parameters 1:1.

### WebSocket Streaming

```java
import tw.com.fugle.marketdata.FugleWebSocketClient;
import tw.com.fugle.marketdata.generated.StreamMessage;
import tw.com.fugle.marketdata.generated.SubscribeOptions;
import java.util.List;
import java.util.concurrent.TimeUnit;

// Create WebSocket client (pull mode with message queue)
FugleWebSocketClient ws = FugleWebSocketClient.builder()
    .apiKey("your-api-key")
    .stock()              // Stock market (default)
    .queueCapacity(100)   // Message queue capacity
    .build();

// Connect
ws.connect().join();
System.out.println("Connected!");

// Subscribe to channels
ws.subscribe("trades", "2330").join();
ws.subscribe("books", "2330").join();

// Subscribe multiple symbols in a single frame
ws.subscribe("trades", List.of("2330", "2317")).join();

// Stock endpoint only: intraday odd-lot subscription
ws.subscribe("trades", List.of("2330"), new SubscribeOptions(null, true)).join();

// Poll messages for 30 seconds (each poll blocks for up to 1 second)
long end = System.currentTimeMillis() + 30_000;
while (System.currentTimeMillis() < end) {
    StreamMessage msg = ws.poll(1, TimeUnit.SECONDS);
    if (msg != null) {
        if (msg.event().equals("data")) {
            System.out.printf("[%s] %s%n", msg.channel(), msg.symbol());
            // Parse msg.dataJson() as needed
        }
    }

    // Check for errors
    if (ws.hasErrors()) {
        String error = ws.pollError();
        if (error != null) {
            System.err.println("Error: " + error);
        }
    }
}

// Disconnect (with timeout to avoid blocking)
ws.disconnect()
    .orTimeout(3, TimeUnit.SECONDS)
    .join();
```

### Futures and options after hours

FutOpt requests and subscriptions are for the regular session unless you pass
`afterHours` as `true`. Leaving it out is not an error: you just get
regular-session data. Contract symbols expire, so look them up with
`getTickers`.

```java
import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import tw.com.fugle.marketdata.FugleRestClient;
import tw.com.fugle.marketdata.FugleWebSocketClient;
import tw.com.fugle.marketdata.generated.*;
import java.util.concurrent.TimeUnit;

// Inside a method that declares `throws Exception`
FugleRestClient client = FugleRestClient.builder().apiKey("your-api-key").build();
JsonNode txf = new ObjectMapper().readTree(client.futopt().intraday().getTickers("F",
    new FutOptTickersParams(null, true, "TXF", null, false)));
String front = null;
String nearest = null;
for (JsonNode contract : txf.get("data")) {
    String settles = contract.get("settlementDate").asText();
    if (nearest == null || settles.compareTo(nearest) < 0) {
        nearest = settles;
        front = contract.get("symbol").asText();
    }
}
if (front == null) {
    System.out.println("No TXF contracts listed now");
    return;
}
System.out.println(client.futopt().intraday().getQuote(front, new AfterHoursParams(true)));

FugleWebSocketClient ws = FugleWebSocketClient.builder()
    .apiKey("your-api-key")
    .futopt()
    .build();
ws.connect().join();
ws.subscribe("trades", front, true).join();  // true: after hours
long end = System.currentTimeMillis() + 10_000;
while (System.currentTimeMillis() < end) {
    StreamMessage msg = ws.poll(1, TimeUnit.SECONDS);
    if (msg != null) {
        System.out.println(msg.event() + " " + msg.dataJson());
    }
}
ws.disconnect().join();
```

## Authentication

Three authentication methods are supported:

```java
import tw.com.fugle.marketdata.FugleRestClient;

// 1. API Key (most common)
FugleRestClient withApiKey = FugleRestClient.builder()
    .apiKey("your-api-key")
    .build();

// 2. Bearer Token
FugleRestClient withBearerToken = FugleRestClient.builder()
    .bearerToken("your-bearer-token")
    .build();

// 3. SDK Token
FugleRestClient withSdkToken = FugleRestClient.builder()
    .sdkToken("your-sdk-token")
    .build();
```

`FugleWebSocketClient.builder()` takes the same three credentials
(`apiKey`, `bearerToken` or `sdkToken`). Do not log them, nor the generated
`tw.com.fugle.marketdata.generated.CredentialsRecord` they reach the native client in: its fields are
the secrets themselves.

### Changing credentials

A token that expires (an SDK token is valid for two days) can be replaced
without a new client. `setCredentials` takes a `Credentials` built with
`Credentials.apiKey(...)`, `Credentials.bearerToken(...)` or
`Credentials.sdkToken(...)`, and any kind may replace another; a blank value
throws `FugleException` code 1004 and keeps the current credential.

```java
import tw.com.fugle.marketdata.Credentials;

// WebSocket: from the next connection attempt on — the next connect() or
// automatic reconnect. The live connection is not authenticated again, so
// call it before the token expires.
ws.setCredentials(Credentials.sdkToken(newToken));

// REST: from the next request on, clients taken before (stock(), ...) included.
client.setCredentials(Credentials.sdkToken(newToken));
```

Rejected credentials still end automatic reconnection; set the new
credential, then call `connect()` again, and
[subscribe again](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#subscriptions-after-a-new-connect).

## Advanced: Custom TLS / self-signed servers

For connecting to servers with a private CA (enterprise deployments) or
self-signed certs (dev / staging), the underlying UniFFI bindings expose
TLS-aware factory functions. `FugleRestClient.builder()` will gain
builder-style support in a future release; for now use the raw
`tw.com.fugle.marketdata.generated` factories. The `RestClient` they return is
not a `FugleRestClient`, and its methods differ: `getQuote(...)` returns a
`CompletableFuture`, `quoteSync(...)` is the blocking one, both always take the
params argument, and they fail with `MarketDataException`. For REST,
`newRestClientWithOptions` takes the TLS settings together with the base URL
and the [request timeout](#request-timeout):

```java
import tw.com.fugle.marketdata.generated.*;

import java.nio.file.Files;
import java.nio.file.Paths;

// Pin a custom CA (production-safe when your server cert is properly
// issued by this CA and has matching SANs).
byte[] caPem = Files.readAllBytes(Paths.get("/path/to/ca.crt"));
TlsConfigRecord tls = new TlsConfigRecord(caPem, false);
// The API key, bearer token and SDK token: set exactly one.
CredentialsRecord credentials = new CredentialsRecord("your-api-key", null, null);
RestClient client = MarketdataUniffi.newRestClientWithOptions(
    credentials,
    new RestClientOptionsRecord(null /* baseUrl */, tls, 60000L /* requestTimeoutMs; null: 30 seconds */));

// Disable ALL TLS verification — dev / testing only. Exposes MITM risk.
TlsConfigRecord insecure = new TlsConfigRecord(null, true);
RestClient devClient = MarketdataUniffi.newRestClientWithOptions(
    credentials,
    new RestClientOptionsRecord("https://192.0.2.1/marketdata", insecure, null));
```

The `newRestClientWith…AndTls` factories still work, but have no timeout
parameter: their clients keep the 30 seconds. A negative `requestTimeoutMs`
here is not an error, unlike on the builder: it becomes a very long timeout.

For WebSocket use `WebSocketClient.newWithFullConfig(...)` — same pattern,
accepts a `TlsConfigRecord` (or `null`) plus reconnect/health check configs.

`rootCertPem` must be PEM. Convert a DER file (often `.cer`) first:
`openssl x509 -inform der -in a.cer -out a.pem`. Content the SDK cannot use is an error with code
1004: a REST factory throws it, a WebSocket client's
`connect()` fails with it.

## Request timeout

A request may take 30 seconds in all, then it fails with a timeout error (code
3001). `requestTimeout` changes that ([details](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#rest-request-timeout)):

```java
import java.time.Duration;
import tw.com.fugle.marketdata.FugleRestClient;

FugleRestClient client = FugleRestClient.builder()
    .apiKey("your-api-key")
    .requestTimeout(Duration.ofSeconds(60)) // at least 1 ms, or an error (code 1004)
    .build();
```

## Base URL

`baseUrl` replaces the host and path prefix (default
`https://api.fugle.tw/marketdata`); the SDK appends the version segment. A
`baseUrl` that includes one (`.../v1.0`) makes `build()` throw code 1004.

```java
import tw.com.fugle.marketdata.FugleRestClient;

FugleRestClient client = FugleRestClient.builder()
    .apiKey("your-api-key")
    .baseUrl("https://api.example.com/marketdata")
    .build();
```

## Proxy

REST and WebSocket go through the HTTP proxy in `HTTPS_PROXY` / `HTTP_PROXY`,
except for hosts in `NO_PROXY` and loopback addresses. The variables are read
once per process. See [Proxy](../../docs/configuration.md#proxy) for the rules and limits.

## API Reference

### FugleRestClient

#### Stock Intraday Methods

All the REST methods below come in two forms: `getXxx()` blocks and returns the
JSON, `getXxxAsync()` returns a `CompletableFuture`. Both fail with a
`FugleException`; from the future, `join()` wraps it in a `CompletionException`
and `get()` in an `ExecutionException`. `handle()`, `exceptionally()` and
`whenComplete()` receive a `CompletionException` too: pass it to
`FugleException.unwrap(e)` to get the `FugleException`. A method that takes `params` also has an
overload without it, equivalent to passing `null`.

```java
// Real-time quote (params: OddLotParams, or null)
String getQuote(String symbol, OddLotParams params)
CompletableFuture<String> getQuoteAsync(String symbol, OddLotParams params)

// Symbol information (params: OddLotParams, or null)
String getTicker(String symbol, OddLotParams params)
CompletableFuture<String> getTickerAsync(String symbol, OddLotParams params)

// OHLCV candles (params: StockCandlesParams - timeframe "1"/"5"/"10"/"15"/"30"/"60"
// minutes, oddLot, sort; null/no timeframe takes the server default, 1 minute)
String getCandles(String symbol, StockCandlesParams params)
CompletableFuture<String> getCandlesAsync(String symbol, StockCandlesParams params)

// Trade history (params: StockTradesParams - oddLot, offset, limit, sort, isTrial)
String getTrades(String symbol, StockTradesParams params)
CompletableFuture<String> getTradesAsync(String symbol, StockTradesParams params)

// Volume by price (params: OddLotParams, or null)
String getVolumes(String symbol, OddLotParams params)
CompletableFuture<String> getVolumesAsync(String symbol, OddLotParams params)

// Stock or index listing (type: "EQUITY", "INDEX", ...; params: StockTickersParams -
// exchange, market, industry, isNormal, isAttention, isDisposition, isHalted)
String getTickers(String type, StockTickersParams params)
CompletableFuture<String> getTickersAsync(String type, StockTickersParams params)
```

#### Other Stock Methods

Each has an `Async` version too, as above.

```java
// client.stock().historical()
String getCandles(String symbol, StockHistoricalCandlesParams params)
String getStats(String symbol)

// client.stock().snapshot() (market: "TSE", "OTC", "ESB" or "TIB")
String getQuotes(String market, SnapshotParams params)
String getMovers(String market, String direction, String change, MoversParams params)  // "up"/"down", "percent"/"value"
String getActives(String market, String trade, SnapshotParams params)                 // "volume"/"value"

// client.stock().technical()
String getSma(String symbol, Integer period, TechnicalParams params)
String getRsi(String symbol, Integer period, TechnicalParams params)
String getKdj(String symbol, Integer rPeriod, Integer kPeriod, Integer dPeriod, TechnicalParams params)
String getMacd(String symbol, Integer fast, Integer slow, Integer signal, TechnicalParams params)
String getBb(String symbol, Integer period, TechnicalParams params)

// client.stock().corporateActions()
String getCapitalChanges(CorporateActionsParams params)     // no exchange here: error 1005
String getDividends(CorporateActionsParams params)
String getListingApplicants(CorporateActionsParams params)

// client.stock().ownership()
String getEtfHoldings(String symbol, OwnershipParams params)
String getInstitutionalTrades(String symbol, OwnershipParams params)
String getDirectorHoldings(String symbol, OwnershipParams params)
String getTdccDistribution(String symbol, OwnershipParams params)
```

The periods of the technical indicators are required. A `null` one is a
`FugleException` with code 1005 that names the parameter, and no request is
sent; the `Async` methods report it through the future.

#### FutOpt Intraday Methods

```java
// Real-time quote (params: AfterHoursParams, or null for regular hours)
String getQuote(String symbol, AfterHoursParams params)
CompletableFuture<String> getQuoteAsync(String symbol, AfterHoursParams params)

// Contract information (params: AfterHoursParams, or null for regular hours)
String getTicker(String symbol, AfterHoursParams params)
CompletableFuture<String> getTickerAsync(String symbol, AfterHoursParams params)

// Product listing (type: "F" for futures, "O" for options;
// params: FutOptProductsParams, or null)
String getProducts(String type, FutOptProductsParams params)
CompletableFuture<String> getProductsAsync(String type, FutOptProductsParams params)

// Contract listing (type: "F" for futures, "O" for options;
// params: FutOptTickersParams - exchange, afterHours, product, contractType, isSpread)
String getTickers(String type, FutOptTickersParams params)
CompletableFuture<String> getTickersAsync(String type, FutOptTickersParams params)

// OHLCV candles (params: FutOptCandlesParams - afterHours, timeframe
// "1"/"5"/"10"/"15"/"30"/"60" minutes)
String getCandles(String symbol, FutOptCandlesParams params)
CompletableFuture<String> getCandlesAsync(String symbol, FutOptCandlesParams params)

// Trade history (params: FutOptTradesParams - afterHours, offset, limit, isTrial)
String getTrades(String symbol, FutOptTradesParams params)
CompletableFuture<String> getTradesAsync(String symbol, FutOptTradesParams params)

// Volume by price (params: AfterHoursParams, or null for regular hours)
String getVolumes(String symbol, AfterHoursParams params)
CompletableFuture<String> getVolumesAsync(String symbol, AfterHoursParams params)
```

#### FutOpt Historical Methods

Each has an `Async` version too. They take a product code such as `"TXF"`, not
a contract symbol.

```java
// client.futopt().historical()
String getCandles(String symbol, FutOptHistoricalCandlesParams params)
String getDaily(String product, FutOptDailyParams params)
```

### FugleWebSocketClient

#### Builder Configuration

```java
FugleWebSocketClient.builder()
    .apiKey(String apiKey)           // Authentication
    .bearerToken(String token)       // Alternative auth
    .sdkToken(String token)          // Alternative auth
    .stock()                         // Use stock market
    .futopt()                        // Use futures/options market
    .queueCapacity(int capacity)     // Pull-mode BlockingQueue size (default: 10000)
    .messageOverflow(MessageOverflow overflow)  // DROP_NEWEST (default), DROP_OLDEST or UNBOUNDED
    .messageBuffer(int buffer)       // Unread messages before overflow applies (default: 4096)
    .messageMaxAge(Duration maxAge)  // Drop messages unread for longer (default: no limit; >= 1 ms)
    .reconnect(ReconnectOptions options)  // Auto-reconnect tuning (default: on, unlimited attempts)
    .healthCheck(HealthCheckOptions options)  // Liveness detection tuning (default: on, 35s timeout)
    .build()
```

After an unexpected drop the client reconnects on its own with exponential
backoff (1 s doubling up to 60 s), without an attempt limit, and subscribes
again once it is back. Only a normal close (code 1000) and rejected
credentials (the server's `error` code 1000, on a live connection or on a
reconnect attempt) are final; every other close reconnects, whatever its code
(#201). There is no need to subscribe again from `onAuthenticated`; see
[Subscriptions after a reconnect](../../docs/configuration.md#subscriptions-after-a-reconnect).
Configure it with `reconnect(...)`:

```java
// Stop after 10 attempts; onReconnectFailed fires once the last one fails
.reconnect(ReconnectOptions.builder().maxAttempts(10).build())

// Turn auto-reconnect off
.reconnect(ReconnectOptions.builder().enabled(false).build())
```

`maxAttempts` 0 means unlimited (the default); `initialDelayMs` (default 1000,
min 100) and `maxDelayMs` (default 60000) tune the backoff.

Liveness detection is on by default: when the connection stays silent too
long it is declared dead and auto-reconnect takes over. Configure it with
`healthCheck(...)`:

```java
// Default: heartbeatTimeoutMs 35000
.healthCheck(HealthCheckOptions.builder().heartbeatTimeoutMs(60000L).build())

// Probe mode: confirm a silent connection with a ping before declaring it
// dead, instead of guessing off a timeout
.healthCheck(HealthCheckOptions.builder().probeEnabled(true).idleProbeAfterMs(10000L).build())

// Turn it off
.healthCheck(HealthCheckOptions.builder().enabled(false).build())
```

`heartbeatTimeoutMs` (default 35000, min 5000) does not apply when
`probeEnabled` is true. With `probeEnabled`, `idleProbeAfterMs` (default
30000, min 5000) and `probeTimeoutMs` (default 5000, min 1000) control when a
ping is sent and how long to wait for a reply. With the defaults, detection
stays at 35 s and no ping is sent while the server's heartbeat is on time;
lowering `idleProbeAfterMs` detects faster at the cost of pinging the server
more often. Probing does not detect a half-open connection (the server still
sends, but our writes no longer reach it). See
[HealthCheckConfig / HealthCheckOptions](../../docs/configuration.md#healthcheckconfig--healthcheckoptions)
for the full trade-offs and estimated server cost.

`ping(state)` is fire-and-forget, as in the old SDK, with the pong delivered
to `onMessage`/the pull queue. `measureLatency()` sends one ping, awaits its
pong and returns the round-trip time in milliseconds; it works regardless of
`probeEnabled` and sends nothing in the background otherwise.

`messageOverflow`/`messageBuffer` configure the client's internal message
queue (shared by both callback and pull mode): with the default
`DROP_NEWEST`, new messages are dropped once `messageBuffer` messages are
unread, and `WebSocketListener.onMessagesDropped(count)` reports how many.
`UNBOUNDED` never drops, at the cost of unbounded memory growth if the
listener falls behind. To stay close to the latest data instead,
`DROP_OLDEST` drops the oldest unread message to make room for each new one,
and `messageMaxAge` drops messages that have waited longer than that, with
any overflow policy. Neither reaches the pull queue: in pull mode a message
also waits there, up to `queueCapacity` deep, so keep it small when you rely
on either. See
[Receiving messages and backpressure](../../docs/configuration.md#receiving-messages-and-backpressure).

In callback mode, an exception thrown by a listener method does not stop
later events. It is reported to `onError` with code 3004 (`CALLBACK_FAILED`,
source kind `CLIENT`) and a message naming the method, the exception type and
message, and the number of failures, e.g.
`Listener onMessage threw java.lang.RuntimeException: boom (1 in the last 1s)`.
The first failure is reported at once, later ones at most once per second,
counting the failures since the previous report; failures after the last
report are not reported on their own. An exception thrown by `onError` itself
is logged through `java.util.logging` (WARNING, logger
`tw.com.fugle.marketdata.FugleWebSocketClient`) and not re-reported.

In pull mode a full `queueCapacity` queue makes the client wait for `poll()`
rather than discard messages, so what you do not keep up with is dropped
there instead: counted in `messagesDroppedTotal()` and reported through
`pollError()` as `Dropped <count> message(s): listener fell behind`.

#### Methods

```java
// Connection management
CompletableFuture<Void> connect()             // Connect to server
CompletableFuture<Void> disconnect()          // Disconnect from server
void close()                                  // Disconnect and release, without waiting for either (see below)
boolean isConnected()                         // Check connection status
boolean isClosed()                            // Check if client is closed
String url()                                  // Resolved endpoint; throws code 1004 on an invalid baseUrl
long messagesDroppedTotal()                   // Messages dropped this connection (not under UNBOUNDED without messageMaxAge)
DisconnectInfo lastDisconnect()               // Last disconnect: code(), reason(), intent() (CLIENT / SERVER / NETWORK), willReconnect(); null before the first; throws FugleException after close() (read it after disconnect())
                                              // (disconnect() from a listener then connect() at once: the old connection's
                                              // last one can land after the new one's; for the state use isConnected())

// Subscription management
CompletableFuture<Void> subscribe(String channel, String symbol)                                  // Subscribe one symbol
CompletableFuture<Void> subscribe(String channel, String symbol, boolean afterHours)              // FutOpt after-hours (FutOpt endpoint only; 1005 on Stock)
CompletableFuture<Void> subscribe(String channel, List<String> symbols)                           // Subscribe multiple symbols in one frame
CompletableFuture<Void> subscribe(String channel, List<String> symbols, SubscribeOptions opts)    // + afterHours (FutOpt only) / intradayOddLot (Stock only); empty symbols: 1005
CompletableFuture<Void> unsubscribe(String channel, String symbol)                                // Unsubscribe one symbol
CompletableFuture<Void> unsubscribe(String channel, String symbol, boolean afterHours)            // Same afterHours as subscribe
CompletableFuture<Void> unsubscribe(String channel, List<String> symbols)                         // Unsubscribe multiple symbols
CompletableFuture<Void> unsubscribe(String channel, List<String> symbols, SubscribeOptions opts)  // Same opts as subscribe
CompletableFuture<Void> unsubscribe(List<String> ids)                                             // Unsubscribe by server ids (empty: 1005)
CompletableFuture<Void> querySubscriptions()                                                      // Ask the server for the subscriptions; the answer is a message

// Message polling (pull mode)
StreamMessage poll(long timeout, TimeUnit unit)  // Blocking poll with timeout
StreamMessage poll()                             // Non-blocking poll (may return null)
StreamMessage take()                             // Blocks until a message arrives; does not end when the client is closed

// Error handling
boolean hasErrors()                           // Check if errors exist
String pollError()                            // Get next error message

// Ping is fire-and-forget; the pong (if any) arrives via onMessage/the pull queue
CompletableFuture<Void> ping(String state)
// measureLatency sends a ping and awaits the matching pong; returns the round-trip time in ms (see Health Check above)
CompletableFuture<Double> measureLatency(Long timeoutMs)
CompletableFuture<Double> measureLatency()    // Same, with the default 5000ms timeout
```

#### StreamMessage Properties

```java
public class StreamMessage {
    String event()         // Event type: "authenticated", "subscribed", "snapshot", "data", "heartbeat", ...
    String channel()       // Channel name (may be null)
    String symbol()        // Symbol code (may be null)
    String dataJson()      // JSON data payload (may be null)
}
```

`take()` keeps waiting after `disconnect()` or `close()`, since no message comes
any more. In a loop that has to end, use `poll(timeout, unit)` and check
`isClosed()`, which is `true` after `disconnect()`, or interrupt the thread.
After `close()`, `isClosed()` throws `FugleException`.

#### Channels

| Channel | Description |
|---------|-------------|
| `trades` | Real-time trade executions |
| `candles` | Candlestick updates |
| `books` | Order book (5 levels) |
| `aggregates` | Aggregated market data |
| `indices` | Index values (stock only) |

#### Closing a client

`close()`, and so try-with-resources, disconnects. It returns at once: the
connection closes in the background, within about 5 seconds if the server does
not answer. To know it is closed, call `disconnect().join()` first.

- `onDisconnected` still comes, once, possibly after `close()` has returned. Use
  only what the callback is given there: the methods of a closed client throw,
  which `onError` would get as code 3004.
- A `connect()` in progress fails with code 2010, and an automatic reconnect
  stops.
- It may be called in a callback, on a UI thread, more than once, and after
  `disconnect()`.
- A client you drop without closing keeps its connection, and your listener goes
  on receiving.
- The generated `WebSocketClient.close()` only releases the object: use
  `FugleWebSocketClient`.

### Threads

A `CompletableFuture` from the SDK holds no thread while it waits, and the SDK
does not use `ForkJoinPool.commonPool()`. It completes on a daemon thread named
`fugle-marketdata-async-*`, so what you chain with `thenApply()` and the like
runs there (or on the calling thread, if the call has already completed).

- A slow or blocked continuation holds up no other call. Each one running takes
  a thread, though, with no limit on how many: pass your own executor to
  `thenApplyAsync()` for long work.
- These threads do not keep the JVM running.
- Two of them, started by the first call that returns a `CompletableFuture`,
  poll for all calls and never end. In an application server that redeploys
  your application, they keep its old class loader from being unloaded.
- On a virtual thread, use the `Async` methods and `join()`. The blocking ones
  wait inside a native call, which holds the carrier thread: with as many
  requests waiting as there are carrier threads, no other virtual thread runs.
- `cancel()` only cancels the future you hold: the request or call itself goes
  on. Only `disconnect()` is given up with it.

## Error Handling

All API errors throw `FugleException`:

```java
import tw.com.fugle.marketdata.FugleRestClient;
import tw.com.fugle.marketdata.FugleException;

try {
    FugleRestClient client = FugleRestClient.builder()
        .apiKey("invalid-key")
        .build();
    String quote = client.stock().intraday().getQuote("2330");
} catch (FugleException e) {
    System.err.println("Error [" + e.getCode() + "] " + e.getSourceKind() + ": " + e.getMessage());
    if (e.getStatus() != null) {
        System.err.println("HTTP " + e.getStatus() + ": " + e.getBody());
    }
}
```

| Getter | Type | |
|---|---|---|
| `getCode()` | `Integer` | Error code (table below) |
| `getSourceKind()` | `ErrorSourceKind` | `NETWORK`, `PROTOCOL`, `AUTH`, `RATE_LIMIT` or `CLIENT` |
| `getMessage()` | `String` | Human-readable message |
| `getStatus()` | `Integer` | HTTP status, or null |
| `getBody()` | `String` | Raw HTTP response body (REST), or null |
| `getRequestId()` | `String` | `x-request-id` response header, or null |
| `getHeaders()` | `Map<String, String>` | HTTP response headers, lowercase names (REST; else empty) |
| `getInfo()` | `ErrorInfo` | All of the above as one record |

The getters return null (`getHeaders()` an empty map) for a `FugleException`
not raised from an SDK error. `WebSocketListener.onError` receives the same
`ErrorInfo`. See the [error reference](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/errors.md) for all languages.

### Error Codes

| Code | Error Type | Description |
|------|------------|-------------|
| 1001 | InvalidSymbol | Invalid or unsupported symbol |
| 1002 | DeserializationError | A WebSocket frame cannot be parsed |
| 1003 | RuntimeError | Internal runtime error |
| 1004 | ConfigError | Configuration error |
| 1005 | InvalidParameter | Invalid or missing parameter (including an unknown WebSocket channel) |
| 2001 | ConnectionError | Network connection failed, or a WebSocket command sent while not connected |
| 2002 | AuthError | Authentication failed |
| 2003 | ApiError | API returned error response |
| 2010 | ClientClosed | Client has been closed |
| 2011 | AlreadyConnected | `connect()` called while connected, or while another one is in progress |
| 2012 | ConnectionError | The server refused the WebSocket connection because the account is at its connection limit; automatic reconnect keeps retrying. Same variant as 2001, told apart by `code` |
| 2013 | ConnectionError / WebSocketError | The server's certificate was rejected (expired, for another host name, or from an issuer that is not trusted), by REST or WebSocket; `sourceKind` is `AUTH`. Same variant as 2001 (REST) and 3002 (WebSocket), told apart by `code`; automatic reconnect keeps retrying |
| 3001 | TimeoutError | Operation timed out |
| 3002 | WebSocketError | WebSocket connect, read or write failed |
| 3003 | HeartbeatTimeout | No inbound WebSocket frame within the heartbeat window. Not reported as an error: `onDisconnected` reports it, and `lastDisconnect()` has intent `NETWORK`, no code and the reason `Heartbeat timeout after …` |
| 3004 | CallbackFailed | A listener method threw (`onError` only) |
| 3005 | ReconnectFailed | Automatic reconnect gave up after its last attempt, or because the credentials were rejected. Thrown by a `connect()` that was waiting for that reconnect (2002 after a rejection); the listener gets `onReconnectFailed` |
| 3006 | ReconnectConflict | A warning, not a failure: `connect()` was called within 30 seconds of closing a connection that automatic reconnect had just restored, as code that also reconnects on its own does. The connect goes ahead (`onError`, or `pollError()` in pull mode, only) |
| 3007 | SubscriptionRefused | The server refused a subscribe at the subscription limit; the message names the subscriptions removed and kept (`onError`; in pull mode `pollError()` returns the message, without the code). See [configuration](../../docs/configuration.md#subscriptions-after-a-reconnect) |
| 9999 | Other | Unexpected error, or a REST response body that cannot be parsed |

## Examples

### Full REST Example

```java
package tw.com.fugle.marketdata.examples;

import com.fasterxml.jackson.core.JsonProcessingException;
import com.fasterxml.jackson.databind.ObjectMapper;
import tw.com.fugle.marketdata.FugleRestClient;
import tw.com.fugle.marketdata.FugleException;
import tw.com.fugle.marketdata.generated.*;

public class RestExample {
    private static final ObjectMapper MAPPER = new ObjectMapper();

    public static void main(String[] args) {
        String apiKey = System.getenv("FUGLE_API_KEY");
        if (apiKey == null || apiKey.isEmpty()) {
            System.out.println("Set FUGLE_API_KEY environment variable");
            System.exit(1);
        }

        try {
            // Create client
            FugleRestClient client = FugleRestClient.builder()
                .apiKey(apiKey)
                .build();

            // Stock data
            System.out.println("=== Stock Market Data ===");
            String quote = client.stock().intraday().getQuote("2330");
            System.out.printf("TSMC Quote: %s%n", quote);  // raw JSON

            String ticker = client.stock().intraday().getTicker("2330");
            System.out.printf("Ticker: %s%n", ticker);

            String candles = client.stock().intraday().getCandles("2330",
                new StockCandlesParams("5", null, null));
            System.out.printf("Candles: %d entries%n",
                MAPPER.readTree(candles).get("data").size());

            String stats = client.stock().historical().getStats("2330");
            System.out.printf("52-week high: %s%n",
                MAPPER.readTree(stats).get("week52High"));

            // FutOpt data
            System.out.println("\n=== FutOpt Market Data ===");
            String products = client.futopt().intraday().getProducts("F");
            System.out.printf("Futures products: %d%n",
                MAPPER.readTree(products).get("data").size());

            // Async example
            System.out.println("\n=== Async Example ===");
            client.stock().intraday().getQuoteAsync("2317")
                .thenAccept(q -> System.out.printf("Async quote: %s%n", q))  // raw JSON
                .exceptionally(e -> {
                    System.err.println("Async error: " + FugleException.unwrap(e).getMessage());
                    return null;
                })
                .join();

        } catch (FugleException e) {
            System.err.println("Error: " + e.getMessage());
            e.printStackTrace();
        } catch (JsonProcessingException e) {
            System.err.println("Unexpected response: " + e.getMessage());
        }
    }
}
```

### Full WebSocket Example

```java
package tw.com.fugle.marketdata.examples;

import tw.com.fugle.marketdata.FugleWebSocketClient;
import tw.com.fugle.marketdata.FugleException;
import tw.com.fugle.marketdata.generated.StreamMessage;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicBoolean;

public class WebSocketExample {
    private static final AtomicBoolean running = new AtomicBoolean(true);

    public static void main(String[] args) {
        String apiKey = System.getenv("FUGLE_API_KEY");
        if (apiKey == null || apiKey.isEmpty()) {
            System.out.println("Set FUGLE_API_KEY environment variable");
            System.exit(1);
        }

        // Setup shutdown hook
        Runtime.getRuntime().addShutdownHook(new Thread(() -> {
            System.out.println("\nShutdown requested...");
            running.set(false);
        }));

        FugleWebSocketClient client = null;
        int messageCount = 0;

        try {
            // Create client
            client = FugleWebSocketClient.builder()
                .apiKey(apiKey)
                .stock()
                .queueCapacity(100)
                .build();

            // Connect
            System.out.println("Connecting...");
            client.connect().join();
            System.out.println("Connected!");

            // Subscribe
            System.out.println("Subscribing to 2330 trades...");
            client.subscribe("trades", "2330").join();

            // Receive messages
            System.out.println("Waiting for messages (Ctrl+C to stop)...\n");
            long startTime = System.currentTimeMillis();
            long timeoutMs = 30_000;

            while (running.get()) {
                if (System.currentTimeMillis() - startTime > timeoutMs) {
                    System.out.println("\n30 seconds elapsed, stopping...");
                    break;
                }

                StreamMessage msg = client.poll(1, TimeUnit.SECONDS);
                if (msg != null) {
                    messageCount++;
                    System.out.printf("[%d] %s: %s - %s%n",
                        messageCount, msg.event(), msg.channel(), msg.symbol());
                }

                if (client.hasErrors()) {
                    String error = client.pollError();
                    if (error != null) {
                        System.err.println("Error: " + error);
                    }
                }
            }

        } catch (FugleException e) {
            System.err.println("Fugle API error: " + e.getMessage());
            e.printStackTrace();
        } catch (Exception e) {
            System.err.println("Error: " + e.getMessage());
            e.printStackTrace();
        } finally {
            System.out.printf("\nReceived %d messages%n", messageCount);
            System.out.println("Disconnecting...");

            if (client != null) {
                try {
                    client.disconnect()
                        .orTimeout(3, TimeUnit.SECONDS)
                        .handle((v, e) -> {
                            if (e != null) {
                                System.out.println("Disconnect timeout, forcing exit");
                            }
                            return null;
                        })
                        .join();
                } catch (Exception e) {
                    // ignore
                }
            }
            System.out.println("Done!");
        }
    }
}
```

## License

Licensed under either of [MIT](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/LICENSE-MIT) or [Apache-2.0](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/LICENSE-APACHE), at your option.
