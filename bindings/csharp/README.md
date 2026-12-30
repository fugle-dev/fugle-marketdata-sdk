# FugleMarketData.NET

C# bindings for Fugle Market Data API. Built with UniFFI for native integration.

## Installation

### From NuGet

```bash
# Prerelease builds require --prerelease
dotnet add package Fugle.MarketData --prerelease
```

`Fugle.MarketData` shares its version number with every other package of the
SDK and is offered from 3.0: there is no 1.x or 2.x (earlier pre-releases were
numbered `0.x`).

The package ships native libraries for `linux-x64`, `linux-arm64`, `osx-arm64`,
`osx-x64` and `win-x64`. Releases after 3.0.0-rc.24 also support Alpine
(`linux-musl-x64`, `linux-musl-arm64`), with nothing to configure.

Start your code with `using FugleMarketData;`: that namespace holds the
clients, their options, `IWebSocketListener` and the types you get back, such
as `StreamMessage`, `ErrorInfo` and `MarketDataException`. The REST request
classes are under `FugleMarketData.QueryModels`, the
[event-style client](#event-style-client-fubonneo-shape) under
`FugleMarketData.WebsocketClient` and `FugleMarketData.WebsocketModels`.

Release candidates up to 3.0.0-rc.20 also had a public
`uniffi.marketdata_uniffi` namespace; see
[Names that changed](#names-that-changed-since-300-rc20).

### From Source

```bash
# 1. Build the native library
cd uniffi
cargo build --release

# 2. Copy native library to bindings directory
cp ../target/release/libmarketdata_uniffi.dylib bindings/csharp/  # macOS
# OR
cp ../target/release/libmarketdata_uniffi.so bindings/csharp/    # Linux
# OR
cp ../target/release/marketdata_uniffi.dll bindings/csharp/      # Windows

# 3. Build C# binding
cd bindings/csharp
dotnet build
```

### Requirements

- .NET 8 or later (recommended); the package also runs on any runtime
  compatible with .NET Standard 2.0
- Rust toolchain (only when building the native library from source)

## Quick Start

### REST API

```csharp
using System.Text.Json;
using FugleMarketData;
using FugleMarketData.QueryModels;
using FugleMarketData.QueryModels.FuOpt;
using FugleMarketData.QueryModels.Stock.Intraday;

// Create client with API key
using var client = new RestClient("your-api-key");

// Methods return the server's JSON body as a string. Parse it with
// System.Text.Json, or deserialize into your own model types.
var quote = JsonDocument.Parse(
    await client.Stock.Intraday.GetQuoteAsync("2330")).RootElement;
Console.WriteLine($"TSMC Price: {quote.GetProperty("closePrice").GetDouble()}");
Console.WriteLine($"Change: {quote.GetProperty("change").GetDouble()}");
Console.WriteLine($"Volume: {quote.GetProperty("total").GetProperty("tradeVolume").GetInt64()}");

// Fields the server omits are absent, not null — check before reading.
if (quote.TryGetProperty("referencePrice", out var reference))
{
    Console.WriteLine($"Reference: {reference.GetDouble()}");
}

// Get stock ticker info
var ticker = JsonDocument.Parse(
    await client.Stock.Intraday.GetTickerAsync("2330")).RootElement;
Console.WriteLine($"Name: {ticker.GetProperty("name").GetString()}");

// Get intraday candles (5-minute); unset timeframe takes the server default
var candles = JsonDocument.Parse(
    await client.Stock.Intraday.GetCandlesAsync(
        "2330", new IntradayCandlesRequest(timeFrame: IntradayTimeFrame.FiveMin))).RootElement;
foreach (var candle in candles.GetProperty("data").EnumerateArray().Take(3))
{
    Console.WriteLine($"  {candle.GetProperty("date").GetString()}: "
        + $"O={candle.GetProperty("open").GetDouble()} "
        + $"C={candle.GetProperty("close").GetDouble()}");
}

// Get recent trades, limited to 5 (TradeRequest: odd lot, offset, limit, sort, isTrial)
var trades = JsonDocument.Parse(
    await client.Stock.Intraday.GetTradesAsync(
        "2330", new TradeRequest(limit: 5))).RootElement;
foreach (var trade in trades.GetProperty("data").EnumerateArray())
{
    Console.WriteLine($"  Price: {trade.GetProperty("price").GetDouble()}, "
        + $"Size: {trade.GetProperty("size").GetInt64()}");
}

// FutOpt (futures/options) data: contract symbols expire, so look up the
// TAIEX futures (TXF) contracts listed today and take the nearest month
var txf = JsonDocument.Parse(
    await client.FutOpt.Intraday.GetTickersAsync(FutOptType.Future,
        new FugleMarketData.QueryModels.FuOpt.Intraday.TickersRequest { Product = "TXF", IsSpread = false })).RootElement;
// The list can be empty, for example early in the morning
var front = txf.GetProperty("data").EnumerateArray()
    .OrderBy(t => t.GetProperty("settlementDate").GetString(), StringComparer.Ordinal)
    .Select(t => t.GetProperty("symbol").GetString())
    .FirstOrDefault();
if (front is null)
{
    Console.WriteLine("No TXF contracts listed now");
}
else
{
    var futoptQuote = JsonDocument.Parse(
        await client.FutOpt.Intraday.GetQuoteAsync(front)).RootElement;
    Console.WriteLine($"{front} Price: {futoptQuote.GetProperty("closePrice").GetDouble()}");
}
```

### WebSocket Streaming

```csharp
using FugleMarketData;

// Create WebSocket client
var listener = new MyListener();
using var ws = new WebSocketClient("your-api-key", listener);

// Connect and subscribe
await ws.ConnectAsync();
await ws.SubscribeAsync("trades", "2330");
await ws.SubscribeAsync("books", "2330");

// Multiple symbols in one subscription; endpoint-specific options
// (Stock: IntradayOddLot, FutOpt: AfterHours)
await ws.SubscribeAsync("trades", new[] { "2330", "2317" });
await ws.SubscribeAsync("trades", new[] { "2330" }, new SubscribeOptions { IntradayOddLot = true });

// Keep running for 10 seconds
await Task.Delay(TimeSpan.FromSeconds(10));

// Disconnect
await ws.DisconnectAsync();

// Your listener. In a Program.cs like this one, classes come last.
class MyListener : IWebSocketListener
{
    public void OnConnected()
    {
        Console.WriteLine("Connected!");
    }

    public void OnAuthenticated(string? dataJson)
    {
        Console.WriteLine("Authenticated");
    }

    public void OnUnauthenticated(string? dataJson)
    {
        Console.WriteLine($"Rejected: {dataJson}");
    }

    public void OnDisconnected(bool willReconnect)
    {
        Console.WriteLine($"Disconnected (will reconnect: {willReconnect})");
    }

    public void OnMessage(StreamMessage message)
    {
        if (message.Event == "data")
        {
            Console.WriteLine($"[{message.Channel}] {message.Symbol}");
            // Parse message.DataJson as needed
        }
    }

    public void OnError(ErrorInfo error)
    {
        Console.WriteLine($"Error [{error.Code}]: {error.Message}");
    }

    public void OnReconnecting(uint attempt) { }

    public void OnReconnectFailed(uint attempts) { }

    public void OnMessagesDropped(ulong count) { }
}
```

### WebSocket Streaming, event style (FubonNeo shape)

The same stream through `Action<string>` events instead of a listener class —
the shape of FubonNeo's `FugleMarketData` client, so code written against it
moves over with its `using` lines and event handlers intact:

```csharp
using FugleMarketData.WebsocketClient;
using FugleMarketData.WebsocketModels;

using var factory = FugleWebsocketClientFactory.Create("your-sdk-token");  // or CreateWithApiKey(apiKey)
var stock = factory.Stock;                                          // factory.FutureOption for FutOpt

stock.OnConnected = msg => Console.WriteLine(msg);                  // "Connected"
stock.OnMessage += raw => Console.WriteLine(raw);                   // every frame, verbatim
stock.OnError += raw => Console.WriteLine($"server error: {raw}");  // error frames
stock.OnException += ex => Console.WriteLine($"sdk error: {ex.Message}");
stock.OnDisconnected += msg => Console.WriteLine($"disconnected: {msg}");

await stock.Connect();
await stock.Subscribe(StockChannel.Trades, "2330");
await stock.Subscribe(StockChannel.Trades, "2330", "2317");         // one frame, symbols: [...]
await stock.Subscribe(StockChannel.Trades, new StockSubscribeParams { Symbol = "2330", IntradayOddLot = true });
await stock.Unsubscribe("id-from-subscribed-message");

await stock.Disconnect("bye");                                      // OnDisconnected("bye")
```

Every event is a settable property with a no-op default, so `=` and `+=`
both work (set them before `Connect()`; `+=` is not atomic). Handlers run on
the SDK's callback thread; one that throws does not stop the stream — the
failure comes back through `OnException` (code 3004).
See [Event-style client](#event-style-client-fubonneo-shape) for the full
surface and the differences from FubonNeo.

### Futures and options after hours

FutOpt requests and subscriptions are for the regular session unless you ask
for after hours: `SessionType.AfterHours` on `TickersRequest` (and
`ProductsRequest`), `TradeSession.AfterHours` on the per-contract requests, and
`afterHours: true` on the WebSocket. Leaving it out is not an error: you just
get regular-session data. Contract symbols expire, so look them up with
`GetTickersAsync`.

```csharp
using System.Text.Json;
using FugleMarketData;
using FugleMarketData.QueryModels;
using FugleMarketData.QueryModels.FuOpt;
using FugleMarketData.QueryModels.FuOpt.Intraday;

using var client = new RestClient("your-api-key");
var txf = JsonDocument.Parse(
    await client.FutOpt.Intraday.GetTickersAsync(FutOptType.Future,
        new TickersRequest { Product = "TXF", IsSpread = false, Session = SessionType.AfterHours })).RootElement;
var front = txf.GetProperty("data").EnumerateArray()
    .OrderBy(t => t.GetProperty("settlementDate").GetString(), StringComparer.Ordinal)
    .Select(t => t.GetProperty("symbol").GetString())
    .FirstOrDefault();
if (front is null)
{
    Console.WriteLine("No TXF contracts listed now");
}
else
{
    Console.WriteLine(await client.FutOpt.Intraday.GetQuoteAsync(
        front, new TickerVolumeRequest(TradeSession.AfterHours)));
}

// listener: your IWebSocketListener, such as MyListener above
static async Task StreamAfterHours(string contract, IWebSocketListener listener)
{
    using var ws = new WebSocketClient("your-api-key", listener, WebSocketEndpoint.FutOpt);
    await ws.ConnectAsync();
    await ws.SubscribeAsync("trades", contract, afterHours: true);
    await Task.Delay(TimeSpan.FromSeconds(10));
    await ws.DisconnectAsync();
}
```

### Custom WebSocket endpoint

`BaseUrl` is the host and path prefix, including `/marketdata`, without a
version segment: the default is `wss://api.fugle.tw/marketdata`.

```csharp
using FugleMarketData;

static WebSocketClient Create(IWebSocketListener listener) =>
    new WebSocketClient(new WebSocketClientOptions
    {
        ApiKey = "your-api-key",
        BaseUrl = "wss://api.example.com/marketdata",
        Endpoint = WebSocketEndpoint.Stock,  // or WebSocketEndpoint.FutOpt
    }, listener);
```

### Blocking calls on a UI thread

Prefer `await` on a UI thread (WPF, WinForms). Blocking with `.Result` or
`.Wait()` returns too, but freezes the window meanwhile, and it still hangs if
one of your callbacks waits for the UI thread: `DisconnectAsync().Wait()` waits
for `OnDisconnected` to finish, and an `OnDisconnected` that calls
`Dispatcher.Invoke` (WinForms: `Control.Invoke`) waits for the blocked UI
thread. Use `Dispatcher.BeginInvoke` (`Control.BeginInvoke`) in callbacks: it
does not wait. `Dispose()` waits for neither, so it is safe there.

### Disposing a WebSocket client

`Dispose()`, and so `using`, disconnects. It returns at once: the connection
closes in the background, within about 5 seconds if the server does not answer.
To know it is closed, `await DisconnectAsync()` first.

- `OnDisconnected` still comes, once, possibly after `Dispose()` has returned.
  Use only what the callback is given there: every member of a disposed client
  throws `ObjectDisposedException`, which `OnError` would get as code 3004.
- A `ConnectAsync()` in progress fails with code 2010, and an automatic
  reconnect stops.
- It may be called in a callback, on a UI thread, more than once, and after
  `DisconnectAsync()`.
- A client you drop without disposing keeps its connection, and your listener
  goes on receiving.

### Unloadable AssemblyLoadContext

If you load the SDK in an unloadable (collectible) `AssemblyLoadContext`, for
example in a plugin host:

- Before `Unload()`, `await DisconnectAsync()` (`Disconnect()` on the event-style
  clients) on every WebSocket client, then `Dispose()` it, and let REST calls in
  progress finish. Otherwise the next callback or REST response crashes the
  whole process, and `catch` cannot stop it. `Dispose()` alone is not enough, as
  it does not wait for the connection to close. Disconnect outside your
  callbacks: inside one, it does not wait for that callback to end.
- While you have a WebSocket client, do not load and use a second copy of the
  SDK in another context, not even only for REST. The copies share one native
  library, which sends all callbacks to the copy that started using it last. If
  that copy has no WebSocket client, for example if it only created a
  `RestClient`, the next message crashes the whole process. If it has one, it can
  receive the first copy's messages in its own listener. Load the SDK once, in a
  context that all plugins share.

## Authentication

Three authentication methods are supported:

```csharp
using FugleMarketData;

// 1. API Key (most common)
using var withApiKey = new RestClient("your-api-key");

// 2. Bearer Token
using var withBearerToken = RestClient.WithBearerToken("your-bearer-token");

// 3. SDK Token
using var withSdkToken = RestClient.WithSdkToken("your-sdk-token");
```

The WebSocket client takes the same three credentials through
`WebSocketClientOptions` (`ApiKey`, `BearerToken` or `SdkToken`).

### Changing credentials

A token that expires (an SDK token is valid for two days) can be replaced
without a new client. `SetCredentials` takes the same three credentials as
named arguments, exactly one of them, and any kind may replace another; zero,
several or a blank value throws `MarketDataException` code 1004 and keeps the
current credential.

```csharp
using FugleMarketData;
using FugleMarketData.WebsocketClient;

static void Renew(string newToken, WebSocketClient ws, FugleWebsocketClientFactory factory, RestClient client)
{
    // WebSocket: from the next connection attempt on — the next ConnectAsync() or
    // automatic reconnect. The live connection is not authenticated again, so call
    // it before the token expires.
    ws.SetCredentials(sdkToken: newToken);

    // Event style: both clients, built or not, replacing what was set on either
    // alone; factory.Stock.SetCredentials(...) changes the Stock client's alone.
    factory.SetCredentials(sdkToken: newToken);

    // REST: from the next request on, clients taken before (client.Stock, ...) included.
    client.SetCredentials(sdkToken: newToken);
}
```

Rejected credentials still end automatic reconnection; set the new
credential, then call `ConnectAsync()` (`Connect()` in event style) again, and
[subscribe again](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#subscriptions-after-a-new-connect).

## Migrating from FubonNeo

FubonNeo 2.3.0 ships a `FugleMarketData` REST client. Its client tree,
method names, request classes and enums are reproduced here under the same
namespaces (`FugleMarketData.QueryModels.Stock.Intraday`, `…FuOpt.Historical`,
…), so `using` lines and call sites carry over. What changes:

FubonNeo:

```text
var http = FugleHttpClientFactory.Create(sdkToken).Stock;
HttpResponseMessage res = await http.Intraday.Trades("2330", new TradeRequest(TickerType.OddLot, limit: 5));
if (res.IsSuccessStatusCode) { var json = await res.Content.ReadAsStringAsync(); }
```

This SDK:

```csharp
using FugleMarketData;
using FugleMarketData.QueryModels;
using FugleMarketData.QueryModels.Stock.Intraday;

using var client = RestClient.WithSdkToken("your-sdk-token");   // same X-SDK-TOKEN header
try
{
    string json = await client.Stock.Intraday.Trades("2330", new TradeRequest(TickerType.OddLot, limit: 5));
}
catch (MarketDataException ex)
{
    var info = ex.GetInfo();                                     // info.Status, info.Body, info.Code
}
```

- **Return type**: `Task<string>` (the response body) instead of
  `Task<HttpResponseMessage>`. A non-2xx status is a `MarketDataException`;
  `GetInfo().Status` and `.Body` carry what the response had.
- **Token**: `RestClient.WithSdkToken(token)` (or `new RestClient(apiKey)`)
  instead of `FugleHttpClientFactory.Create(token)`. There is no
  `HttpMessageHandler` argument; for a private CA see
  [Custom TLS](#custom-tls--self-signed-servers).
- **Client tree**: `FugleStockHttpClient` → `client.Stock`,
  `FugleFutOptHttpClient` → `client.FutOpt` (alias `client.FutureOption`);
  `Stock.History` is an alias of `Stock.Historical`. Every method also has a
  `GetXxxAsync` name and a blocking `GetXxx`.
- **Snapshot `Quotes` / `Actives`** take an optional `SnapshotRequest`
  (`Type` filter) FubonNeo did not expose; the other three `Ownership`
  endpoints take the same `OwnershipRequest` shape as `EtfHoldings`.

Where the query sent differs from FubonNeo's:

| FubonNeo | Here | Why |
|---|---|---|
| `TickersRequest.IsNormal = true` overwrote the caller's `IsAttention` / `IsDisposition` to `false` | Sends `isAttention=false&isDisposition=false` the same way, but the request object is left alone | Same wire, no side effect |
| `DailyRequest.AfterHours` sent `afterhours=true` / `afterhours=false` | `true` sends `session=afterhours`; `false` sends nothing | `afterhours` is not a key the server reads, so the FubonNeo flag never took effect |
| `SessionType.Regular` sent `session=REGULAR` on `Products` / `Tickers` | Not sent | Regular is the server default; the result is the same |
| WebSocket `Subscribe(channel, "2330")` with one symbol sent `symbols:["2330"]` | One symbol is sent as `symbol:"2330"`, several as `symbols:[…]` | Same subscription either way; the frame is the core's |
| `MoverRequest.Price` was formatted in the current culture (`2380,5` under `de-DE`) | Always `2380.5` | Bug fix |
| A default `SmaRequest` etc. sends `period=0` | Same — the server answers 400 | Unchanged: the SDK validates keys, not values |
| Negative `Offset` / `Limit` / period were sent and answered 400 | `ArgumentOutOfRangeException` before the request | The SDK's count type is unsigned |

### Installing both packages

A project can reference FubonNeo and Fugle.MarketData at once, but the two
declare types with the same full names (`FugleMarketData.QueryModels…` and
others), and using one of them fails with error CS0433. Give this package an
alias on the `PackageReference` you have:

```text
<PackageReference Include="Fugle.MarketData" Version="…" Aliases="fugle" />
```

Then reach its types through the alias; the unaliased names stay FubonNeo's:

```text
extern alias fugle;
using F = fugle::FugleMarketData;

using var client = new F.RestClient(new F.RestClientOptions { ApiKey = "your-api-key" });
```

## Custom TLS / self-signed servers

For a server with a private CA (enterprise deployments) or a self-signed
certificate (dev / staging), `RestClientOptions` and `WebSocketClientOptions`
have the same two options:

```csharp
using FugleMarketData;

// Trust a private CA as well as the operating system's CAs. The server's
// certificate must be issued by it and name the host you connect to.
using var client = new RestClient(new RestClientOptions
{
    ApiKey = "your-api-key",
    BaseUrl = "https://marketdata.example.com",
    TlsRootCertPem = File.ReadAllBytes("/path/to/ca.crt"),
});

// Disable ALL TLS verification — dev / testing only. Exposes MITM risk.
using var devClient = new RestClient(new RestClientOptions
{
    ApiKey = "your-api-key",
    BaseUrl = "https://192.0.2.1",
    TlsAcceptInvalidCerts = true,
});
```

A malformed certificate in `TlsRootCertPem` is a `MarketDataException` with code
1004: `RestClient` throws it from its constructor, `WebSocketClient` from
`ConnectAsync()`. So are bytes without a PEM certificate, such as a DER file
(often `.cer`); convert it first:
`openssl x509 -inform der -in a.cer -out a.pem`. The event-style client takes both options through
`FugleWebsocketClientFactory.Create(WebSocketClientOptions)`.

## Request timeout

A request may take 30 seconds in all, then it fails with a timeout error (code
3001). `RequestTimeoutMs` changes that ([details](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#rest-request-timeout)):

```csharp
using FugleMarketData;

using var client = new RestClient(new RestClientOptions
{
    ApiKey = "your-api-key",
    RequestTimeoutMs = 60000,  // null = default (30000); 0 is an error (code 1004)
});
```

## Proxy

REST and WebSocket go through the HTTP proxy in `HTTPS_PROXY` / `HTTP_PROXY`,
except for hosts in `NO_PROXY` and loopback addresses. The variables are read
once per process. See [Proxy](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#proxy) for the rules and limits.

## API Reference

### Names that changed since 3.0.0-rc.20

Everything you need is in `FugleMarketData` now. Remove
`using uniffi.marketdata_uniffi;` and any `using X = uniffi.marketdata_uniffi.X;`,
and drop the prefix where you wrote a full name.

| Before (`uniffi.marketdata_uniffi`) | Now (`FugleMarketData`) |
|---|---|
| `MarketDataException` and its nested classes, `ErrorInfo`, `ErrorSourceKind`, `StreamMessage`, `DisconnectInfo`, `DisconnectIntent` | Same names |
| `RestClient`, `StockClient`, … and `MarketdataUniffiMethods.NewRestClientWith…` | `RestClient` |
| `WebSocketClient`, `WebSocketListener`, `WebSocketEndpoint`, `SubscribeOptions` | `WebSocketClient`, `IWebSocketListener`, `WebSocketEndpoint`, `SubscribeOptions` |
| `TlsConfigRecord` | `TlsRootCertPem` and `TlsAcceptInvalidCerts` on `RestClientOptions` / `WebSocketClientOptions` |
| The other `…Record` types | The properties of `WebSocketClientOptions` |
| The `…Params` types | The request classes in `FugleMarketData.QueryModels` |
| `UniffiException` and its other subclasses, such as `PanicException` | Not public: see [Error Handling](#error-handling) |

`MarketDataException` derives from `System.Exception` directly.

The properties of the result types are PascalCase; they were camelCase:

| Type | Before → now |
|---|---|
| `StreamMessage` | `raw` → `Raw`, `event` → `Event`, `channel` → `Channel`, `symbol` → `Symbol`, `id` → `Id`, `dataJson` → `DataJson`, `errorCode` → `ErrorCode`, `errorMessage` → `ErrorMessage` |
| `ErrorInfo` | `code` → `Code`, `sourceKind` → `SourceKind`, `message` → `Message`, `status` → `Status`, `body` → `Body`, `requestId` → `RequestId`, `headers` → `Headers` |
| `DisconnectInfo` | `code` → `Code`, `reason` → `Reason`, `intent` → `Intent`, `willReconnect` → `WillReconnect` |

Named arguments to their constructors change too. The `msg` and `info` fields
of the `MarketDataException` variants keep their names; read the error with
`ex.GetInfo()` instead.

### RestClient

The client tree and the method names are those of FubonNeo 2.3.0's built-in
`FugleMarketData` client (see [Migrating from FubonNeo](#migrating-from-fubonneo)):
`client.Stock.Intraday` / `.Historical` (alias `.History`) / `.Snapshot` /
`.Technical` / `.CorporateActions` / `.Ownership` and `client.FutOpt`
(alias `.FutureOption`) `.Intraday` / `.Historical`.

Every endpoint has three methods with one parameter shape: the FubonNeo name
(`Trades`) and `GetTradesAsync` both return the server's JSON body as a
`Task<string>`; `GetTrades` is the blocking form and returns `string`. A
failed request throws `MarketDataException` (see [Error Handling](#error-handling)).

Optional filters go through one request model per endpoint under
`FugleMarketData.QueryModels.*` — FubonNeo's classes, enums and constructor
signatures, plus a few properties FubonNeo did not have (marked below). An
unset property is not sent, so `null` (the default) sends nothing extra.
Required parameters (`type`, `market`, `direction`, `change`, `trade`) are
positional enums with FubonNeo's defaults; the technical periods live on
their request.

| Client | Methods (`Xxx` / `GetXxxAsync` → `Task<string>`, `GetXxx` → `string`) | Request (namespace under `FugleMarketData.QueryModels`) |
|---|---|---|
| `Stock.Intraday` | `Tickers(TickersType type = Equity, request?)` | `Stock.Intraday.TickersRequest` — Market, Exchange, Industry, IsNormal, IsAttention, IsDisposition, IsHalted |
| | `Ticker(symbol, request?)`, `Quote(symbol, request?)`, `Volume(symbol, request?)` (`GetVolumesAsync` / `GetVolumes`) | `TickerRequest` / `QuoteRequest` / `VolumeRequest` — `TickerType.OddLot` |
| | `Candles(symbol, request?)` | `IntradayCandlesRequest` — odd lot, TimeFrame (unset: server default), **Sort** |
| | `Trades(symbol, request?)` | `TradeRequest` — odd lot, Offset, Limit, **Sort**, **IsTrial** |
| `Stock.Historical` (`History`) | `Candles(symbol, request?)` | `Stock.History.HistoryCandlesRequest` — From, To, TimeFrame, Fields, Adjusted, Sort |
| | `Stats(symbol)` | — |
| `Stock.Snapshot` | `Quotes(MarketType market = TSE, request?)`, `Actives(market, TradeType trade = Volume, request?)` | **`Stock.Snapshot.SnapshotRequest`** — Type (`ALLBUT0999`, `COMMONSTOCK`) |
| | `Movers(market, DirectionType direction = Up, ChangeType change = Percent, request?)` | `MoverRequest` — Operation + Price, **Type** |
| `Stock.Technical` | `Sma` / `Rsi` / `Bb(symbol, request?)`, `Kdj(symbol, request?)`, `Macd(symbol, request?)` | `Stock.Technical.SmaRequest` … — Period(s), From, To, TimeFrame |
| `Stock.CorporateActions` | `CapitalChanges(request?)`, `Dividends(request?)`, `ListingApplicants(request?)` | `Stock.CorporateActions.CorporateActionsRequest` — StartDate, EndDate, Sort, **Exchange** (not on `CapitalChanges`: code 1005) |
| `Stock.Ownership` | `EtfHoldings` / `InstitutionalTrades` / `DirectorHoldings` / `TdccDistribution(symbol, request?)` | **`Stock.Ownership.OwnershipRequest`** (`EtfHoldingsRequest` derives from it) — From, To, Sort |
| `FutOpt.Intraday` | `Products(FutOptType type = Future, request?)` | `FuOpt.Intraday.ProductsRequest` — Exchange, Session, ContractType, ProductStatus |
| | `Tickers(type, request?)` | `FuOpt.Intraday.TickersRequest` — Exchange, Session, Product, ContractType, IsSpread |
| | `Ticker` / `Quote` / `Volumes(symbol, request?)` | `TickerVolumeRequest` — Session |
| | `Candles(symbol, request?)` | `CandlesRequest` — Session, TimeFrame |
| | `Trades(symbol, request?)` | `TradesRequest` — Session, Offset, Limit, IsTrial |
| `FutOpt.Historical` | `Daily(symbol, request?)` | `FuOpt.Historical.DailyRequest` — Date, AfterHours, ContractMonth |
| | `Candles(product, request?)` | `HistoricalCandlesRequest` — From, To, TimeFrame, Fields, ContractMonth, Sort, Session, **StrikePrice**, **CallPut** |

Bold properties and types are additions over FubonNeo. A negative `Offset`,
`Limit` or period throws `ArgumentOutOfRangeException` before any request.

```csharp
using FugleMarketData;
using FugleMarketData.QueryModels;
using FugleMarketData.QueryModels.Stock.History;
using FugleMarketData.QueryModels.Stock.Intraday;
using FugleMarketData.QueryModels.Stock.Snapshot;

using var client = new RestClient("your-api-key");

// Odd-lot trades, newest 5
var trades = await client.Stock.Intraday.Trades("2330", new TradeRequest(TickerType.OddLot, limit: 5));

// Daily candles over a range, two fields only
var candles = await client.Stock.History.Candles("2330", new HistoryCandlesRequest(
    new DateTime(2024, 1, 1), new DateTime(2024, 1, 31),
    HistoryTimeFrame.Day, FieldsType.Open | FieldsType.Close));

// OTC losers by value, price >= 50
var movers = await client.Stock.Snapshot.Movers(MarketType.OTC, DirectionType.Down, ChangeType.Value,
    new MoverRequest(OperationType.GreaterThanOrEqual, 50m));

// Same call, blocking
string json = client.Stock.Intraday.GetQuote("2330");
```

### WebSocketClient

#### Creation

One client streams one product; `endpoint` picks it (default: `Stock`).

```text
new WebSocketClient(string apiKey, IWebSocketListener listener)                              // stock
new WebSocketClient(string apiKey, IWebSocketListener listener, WebSocketEndpoint endpoint)  // Stock or FutOpt
new WebSocketClient(WebSocketClientOptions options, IWebSocketListener listener)             // every option
```

#### Methods

```text
Task ConnectAsync()                           // Connect to server
Task DisconnectAsync()                        // Disconnect from server
void Dispose()                                // Disconnect and release, without waiting for either (see Disposing a WebSocket client)
bool IsConnected                              // Check connection status
bool IsClosed                                 // Check if client is closed
string Url                                    // Resolved endpoint; throws code 1004 on an invalid BaseUrl / version
ulong MessagesDroppedTotal                    // Messages dropped this connection (see below)
DisconnectInfo? LastDisconnect                // Last disconnect: Code, Reason, Intent (Client / Server / Network), WillReconnect; null before the first; throws ObjectDisposedException after Dispose (read it after DisconnectAsync)
                                              // (DisconnectAsync from a listener then ConnectAsync at once: the old connection's
                                              // last one can land after the new one's; for the state use IsConnected)

// afterHours: FutOpt after-hours session (FutOpt endpoint only; 1005 on Stock)
Task SubscribeAsync(string channel, string symbol, bool? afterHours = null)    // Subscribe to channel
Task UnsubscribeAsync(string channel, string symbol, bool? afterHours = null)  // Unsubscribe (same afterHours as subscribe)

// SubscribeOptions { AfterHours (FutOpt only), IntradayOddLot (Stock only) };
// one symbol with options is new[] { "2330" }
Task SubscribeAsync(string channel, IEnumerable<string> symbols, SubscribeOptions? options = null)  // multiple symbols in one frame
Task UnsubscribeAsync(string channel, IEnumerable<string> symbols, SubscribeOptions? options = null)

Task UnsubscribeAsync(IEnumerable<string> ids)                                // Unsubscribe by server ids (empty: 1005)
Task QuerySubscriptionsAsync()                      // Ask the server for active subscriptions; the reply arrives via OnMessage

Task PingAsync(string? state = null)                // Fire-and-forget ping; pong (if any) arrives via OnMessage
Task<double> MeasureLatencyAsync(ulong? timeoutMs = null)  // Ping and await the pong; returns round-trip time in ms (see Health Check below)
```

#### IWebSocketListener Interface

```text
public interface IWebSocketListener
{
    void OnConnected();                           // transport up, before auth
    void OnAuthenticated(string? dataJson);       // server accepted the credentials
    void OnUnauthenticated(string? dataJson);     // server rejected the credentials (error 1000); terminal during a reconnect
    void OnDisconnected(bool willReconnect);      // at most once per connection; also after Dispose, when the client can no longer be used
    void OnMessage(StreamMessage message);
    void OnError(ErrorInfo error);                // code, sourceKind, message, ...
    void OnReconnecting(uint attempt);
    void OnReconnectFailed(uint attempts);        // terminal: attempts exhausted, or credentials rejected
    void OnMessagesDropped(ulong count);          // messages dropped since the last call (overflow or max age)
}
```

An exception thrown by a listener method does not crash the process or stop
later events. It is reported to `OnError` with code 3004 (`CALLBACK_FAILED`,
`SourceKind` `Client`) and a message naming the method, the exception type and
message, and the number of failures, e.g.
`Listener OnMessage threw System.InvalidOperationException: boom (1 in the last 1s)`.
The first failure is reported at once, later ones at most once per second,
counting the failures since the previous report; failures after the last
report are not reported on their own. An exception thrown by `OnError` itself
is written to `Console.Error` and not re-reported.

#### Event-style client (FubonNeo shape)

`FugleMarketData.WebsocketClient` / `FugleMarketData.WebsocketModels` hold a
second surface over the same `WebSocketClient`: FubonNeo's class names, enums
and `Action<string>` events. The listener interface and `WebSocketClient`
are unchanged; each event client owns one `WebSocketClient` (`Inner`) and an
internal listener that maps its callbacks onto the events.

```text
// FugleMarketData.WebsocketClient
FugleWebsocketClientFactory.Create(string sdkToken, WebsocketVersionOptions? versions = null, string? baseUrl = null)
FugleWebsocketClientFactory.CreateWithApiKey(string apiKey, WebsocketVersionOptions? versions = null, string? baseUrl = null)
FugleWebsocketClientFactory.Create(WebSocketClientOptions options) // every option; Endpoint is ignored
factory.Stock          // FugleWebsocketStockClient, built on first access
factory.FutureOption   // FugleWebsocketFutOptClient, built on first access
factory.Dispose()      // disconnects and disposes the clients it built

// Own options (reconnect, health check, message queue, …): Endpoint must match the class
new FugleWebsocketStockClient(WebSocketClientOptions options)     // Endpoint = Stock (the default)
new FugleWebsocketFutOptClient(WebSocketClientOptions options)    // Endpoint = FutOpt

// abstract FugleWebsocketClient : IDisposable
Action<string>    OnMessage, OnError, OnConnected, OnDisconnected, OnClose
Action<Exception> OnException                       // MarketDataStreamException { ErrorInfo Info }
Action<uint>      OnReconnecting, OnReconnectFailed // not in FubonNeo
Action<ulong>     OnMessagesDropped                 // not in FubonNeo
Task Connect()
Task Disconnect(string msg = "Disconnect")
Task Ping(string pingMsg = "ping")
Task Unsubscribe(string channelId)
Task Unsubscribe(params string[] channelIds)
Task Unsubscribe(UnsubscribeParams param)           // ChannelId + ChannelIds in one frame
bool IsConnected
WebSocketClient Inner                               // the underlying client

// FugleWebsocketStockClient — StockChannel { Trades, Candles, Books, Aggregates, Indices }
Task Subscribe(StockChannel channel, string symbol)
Task Subscribe(StockChannel channel, params string[] symbols)
Task Subscribe(StockChannel channel, StockSubscribeParams param)    // { Symbol, Symbols, IntradayOddLot }

// FugleWebsocketFutOptClient — FutureOptionChannel { Trades, Books, Candles, Aggregates }
Task Subscribe(FutureOptionChannel channel, string symbol)
Task Subscribe(FutureOptionChannel channel, params string[] symbols)
Task Subscribe(FutureOptionChannel channel, FutureOptionParams param) // { Symbol, Symbols, AfterHours }
```

The channel string is the enum name lower-cased. A params object's `Symbol`
(when non-empty) and `Symbols` go into one frame; none at all is error 1005.
`FutureOptionParams` cannot be passed to the stock client (and vice versa):
that is a compile error, not a runtime one.

Events, from the listener callbacks:

| Listener callback | Event |
|---|---|
| `OnConnected()` | `OnConnected("Connected")` — again after every reconnect |
| `OnAuthenticated(json)` | nothing |
| `OnUnauthenticated(json)` | `OnError(json ?? "{}")`, then `OnException(MarketDataStreamException "Authenticate Failed!")` (code 2002) |
| `OnMessage(msg)` | `OnMessage(msg.Raw)`; an `error` frame raises `OnError(msg.Raw)` first |
| `OnError(info)` | `OnException(new MarketDataStreamException(info))` |
| `OnDisconnected(_)` after `Disconnect(msg)` | `OnDisconnected(msg)` |
| `OnDisconnected(_)` after `Dispose()` | `OnDisconnected("Disconnect")` |
| `OnDisconnected(_)` otherwise | `OnClose("Received close message")`, then `OnDisconnected("Server Disconnected")` — with reconnect on, `OnReconnecting` follows |
| `OnReconnecting` / `OnReconnectFailed` / `OnMessagesDropped` | same name |

Moving from FubonNeo's `FugleMarketData` client:

| FubonNeo | Here |
|---|---|
| `FugleWebsocketClientFactory.Create(token, Mode.Speed, versions, baseUrl)` | `Create(sdkToken, versions, baseUrl)` — no `Mode`: Speed/Normal is a Fubon endpoint concept |
| `Connect(timeoutMs, enablePingPong)` | `Connect()` — liveness is the SDK's [health check](#health-check) (on by default); auth timeout is `WebSocketClientOptions.AuthTimeoutMs` |
| `ValueTask` returns | `Task` — `await` as before |
| events default to `Console.WriteLine` | default to no-op |
| `WebSocketState` | `IsConnected`, or `Inner.IsClosed` |
| `Subscribe(channel, new[] { "2330" })` (one-element array) sends `symbols: ["2330"]` | sends `symbol: "2330"` — the server treats both alike |
| `Unsubscribe(new UnsubscribeParams { ChannelId = "a" })` sent no id at all (the condition was inverted) | sends `id: "a"` |
| `Disconnect(msg)` always raised `OnDisconnected(msg)`, even with nothing to close | raised by core's disconnect only: no event when never connected or already disconnected |
| reconnect: none | on by default (`OnClose` → `OnDisconnected` → `OnReconnecting` → `OnConnected`); off via `new FugleWebsocketStockClient(new WebSocketClientOptions { …, Reconnect = new ReconnectOptions { Enabled = false } })` |
| an exception in a handler propagates | is caught and reported through `OnException` (code 3004), the stream continues |
| `OnMessage` ran on a pump of its own, fed by an unbounded channel: a slow handler never held up the socket | handlers run on the SDK's callback thread: keep them short and hand slow work (a database write, say) to a queue or task of your own |
| a slow handler lost nothing; memory grew instead | past 4096 unread messages new ones are dropped and reported through `OnMessagesDropped` (a no-op by default: attach a handler) and `Inner.MessagesDroppedTotal`. To keep everything as before, create the factory with `Create(new WebSocketClientOptions { SdkToken = token, MessageOverflow = MessageOverflow.Unbounded })` — memory then grows without bound. See [Receiving messages and backpressure](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#receiving-messages-and-backpressure) |
| `OnMessage` also received the `authenticated` frame | the same: it is the first message of a connection, after `OnConnected` |
| `Create(token, mode, versions, baseUrl)` was the only factory | `Create(sdkToken, …)` and `CreateWithApiKey(apiKey, …)` as above, and also `Create(WebSocketClientOptions)`, for reconnect, health check, message queue and auth timeout settings; its `Endpoint` is ignored, `factory.Stock` / `factory.FutureOption` pick the endpoint |

#### Reconnection

After an unexpected drop the client reconnects on its own with exponential
backoff (1 s doubling up to 60 s), without an attempt limit, and subscribes
again once it is back. Only a normal close (code 1000) and rejected
credentials (the server's `error` code 1000, on a live connection or on a
reconnect attempt) are final; every other close reconnects, whatever its code
(#201). There is no need to subscribe again from `OnAuthenticated`; see
[Subscriptions after a reconnect](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#subscriptions-after-a-reconnect).
Configure it with `WebSocketClientOptions.Reconnect`:

```csharp
using FugleMarketData;

var options = new WebSocketClientOptions { ApiKey = "your-api-key" };

// Stop after 10 attempts; OnReconnectFailed fires once the last one fails
options.Reconnect = new ReconnectOptions { MaxAttempts = 10 };

// Turn auto-reconnect off
options.Reconnect = new ReconnectOptions { Enabled = false };
```

`MaxAttempts` 0 means unlimited (the default); `InitialDelayMs` (default 1000,
min 100) and `MaxDelayMs` (default 60000) tune the backoff.

#### Health Check

Liveness detection is on by default: when the connection stays silent too
long it is declared dead and auto-reconnect takes over. Configure it with
`WebSocketClientOptions.HealthCheck`:

```csharp
using FugleMarketData;

var options = new WebSocketClientOptions { ApiKey = "your-api-key" };

// Default: HeartbeatTimeoutMs 35000
options.HealthCheck = new HealthCheckOptions { HeartbeatTimeoutMs = 60000 };

// Probe mode: confirm a silent connection with a ping before declaring it
// dead, instead of guessing off a timeout
options.HealthCheck = new HealthCheckOptions { ProbeEnabled = true, IdleProbeAfterMs = 10000 };

// Turn it off
options.HealthCheck = new HealthCheckOptions { Enabled = false };
```

`HeartbeatTimeoutMs` (default 35000, min 5000) does not apply when
`ProbeEnabled` is true. With `ProbeEnabled`, `IdleProbeAfterMs` (default
30000, min 5000) and `ProbeTimeoutMs` (default 5000, min 1000) control when a
ping is sent and how long to wait for a reply. With the defaults, detection
stays at 35 s and no ping is sent while the server's heartbeat is on time;
lowering `IdleProbeAfterMs` detects faster at the cost of pinging the server
more often. Probing does not detect a half-open connection (the server still
sends, but our writes no longer reach it). See
[HealthCheckConfig / HealthCheckOptions](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#healthcheckconfig--healthcheckoptions)
for the full trade-offs and estimated server cost.

`PingAsync` is fire-and-forget, as in the old SDK, with the pong delivered to
`OnMessage`. `MeasureLatencyAsync` sends one ping, awaits its pong and returns
the round-trip time in milliseconds; it works regardless of `ProbeEnabled` and
sends nothing in the background otherwise.

#### Message queue overflow

By default the client buffers up to 4096 unread messages and drops the
newest ones once `OnMessage` falls behind, reporting the drop count via
`OnMessagesDropped`. Configure this through `WebSocketClientOptions`:

```csharp
using FugleMarketData;

var options = new WebSocketClientOptions
{
    ApiKey = "your-api-key",
    MessageOverflow = MessageOverflow.DropNewest,  // or DropOldest, Unbounded
    MessageBuffer = 8192,                          // null = default (4096); must be > 0
    MessageMaxAgeMs = null,                        // null = no limit; must be > 0 when set
};
```

`WebSocketClient.MessagesDroppedTotal` is the running total of dropped messages
for the current connection.

`MessageOverflow.Unbounded` never drops messages; the queue keeps growing
while `OnMessage` lags, so only use it when the listener is guaranteed to
keep up.

To stay close to the latest data instead, `MessageOverflow.DropOldest` drops
the oldest unread message to make room for each new one, and
`MessageMaxAgeMs` drops messages that have waited longer than that, with any
overflow policy. `OnMessagesDropped` for dropped queued messages comes in
their place, as the next callback. See
[Receiving messages and backpressure](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#receiving-messages-and-backpressure).

#### Streaming protocol version

By default the server picks the latest streaming version for both endpoints.
Pin a specific version with `WebSocketClientOptions.Versions`:

```csharp
using FugleMarketData;
using FugleMarketData.WebsocketClient;

var options = new WebSocketClientOptions
{
    ApiKey = "your-api-key",
    Versions = new WebsocketVersionOptions
    {
        Stock = "v1.0",   // only "v1.0" is served
        FutOpt = "v1.0",  // "v1.0" or "v1.1" (default: latest, v1.1)
    },
};
```

FutOpt v1.1 adds trial-matching (試撮) frames on `trades` / `books` — check
the frame's `isTrial` before acting on a price.

#### Auth timeout

Once the WebSocket is open the client sends its auth frame and waits for the
server's verdict for `AuthTimeoutMs` (default 10000). It applies to the
first connect and to every reconnect; elapsing it fails the attempt with a
timeout error (code 3001). Raise it on a slow route to the server; the
server itself allows 60 seconds.

```csharp
using FugleMarketData;

var options = new WebSocketClientOptions
{
    ApiKey = "your-api-key",
    AuthTimeoutMs = 15000,  // null = default (10000); must be > 0
};
```

#### StreamMessage Properties

| Property | Type | Description |
|----------|------|-------------|
| `Raw` | `string` | The frame exactly as the server sent it |
| `Event` | `string` | Event type: "authenticated", "subscribed", "snapshot", "data", "heartbeat", "pong", "unsubscribed", "subscriptions", "error" |
| `Channel` | `string?` | Channel name |
| `Symbol` | `string?` | Symbol code |
| `Id` | `string?` | Subscription id, on "snapshot" and "data" events |
| `DataJson` | `string?` | JSON data payload |
| `ErrorCode` | `int?` | Server error code, on "error" events |
| `ErrorMessage` | `string?` | Error message, on "error" events |

An "error" event is the server's answer to a request it refused, such as a
`SubscribeAsync` past the subscription limit. It arrives through
`IWebSocketListener.OnMessage`, not `OnError`, which reports the SDK's own
errors. The event-style `FugleWebsocketClient` raises its `OnError` for it too.

#### Channels

| Channel | Description |
|---------|-------------|
| `trades` | Real-time trade executions |
| `candles` | Candlestick updates |
| `books` | Order book (5 levels) |
| `aggregates` | Aggregated market data |
| `indices` | Index values (stock only) |

## Error Handling

API errors throw `MarketDataException` (one subclass per error type), and so
does a constructor given options it does not accept (code 1004).
`GetInfo()` returns the fields every language exposes:

```csharp
using FugleMarketData;

try
{
    using var client = new RestClient("invalid-key");
    var quote = await client.Stock.Intraday.GetQuoteAsync("2330");
}
catch (MarketDataException ex)
{
    var info = ex.GetInfo();
    Console.WriteLine($"Error [{info.Code}] {info.SourceKind}: {info.Message}");
    if (info.Status is not null)
        Console.WriteLine($"HTTP {info.Status}: {info.Body}");
}
```

| `ErrorInfo` property | Type | |
|---|---|---|
| `Code` | `int` | Error code (table below) |
| `SourceKind` | `ErrorSourceKind` | `Network`, `Protocol`, `Auth`, `RateLimit` or `Client` |
| `Message` | `string` | Human-readable message |
| `Status` | `ushort?` | HTTP status |
| `Body` | `string?` | Raw HTTP response body (REST) |
| `RequestId` | `string?` | `x-request-id` response header |
| `Headers` | `Dictionary<string, string>` | HTTP response headers, lowercase names (REST) |

Apart from .NET's own argument exceptions and `ObjectDisposedException`, two
kinds of failure are not a `MarketDataException`:

- A bug in the SDK. The exception's type is not public, so only
  `catch (Exception)` catches it; its name is `PanicException` for a panic in
  the native code, with the panic's message, or another one such as
  `InternalException`. Please report it.
- A native library that is missing or from another version. The first call into
  the SDK throws `TypeInitializationException`, with the reason in
  `InnerException` (`DllNotFoundException` when it is missing).

`IWebSocketListener.OnError` receives the same `ErrorInfo`. See the
[error reference](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/errors.md) for all languages.

### Error Codes

The exceptions are nested classes of `MarketDataException`, for example
`MarketDataException.ConnectionException`.

| Code | Exception | Description |
|------|-----------|-------------|
| 1001 | `InvalidSymbol` | Invalid or unsupported symbol |
| 1002 | `ParseException` | A WebSocket frame cannot be parsed |
| 1003 | `Other` | Internal runtime error |
| 1004 | `ConfigException` | Configuration error |
| 1005 | `ApiException` | Invalid or missing parameter (including an unknown WebSocket channel) |
| 2001 | `ConnectionException` | Network connection failed, or a WebSocket command sent while not connected |
| 2002 | `AuthException` | Authentication failed |
| 2003 | `ApiException`, or `RateLimitException` for HTTP 429 | API returned error response |
| 2010 | `ClientClosed` | Client has been closed |
| 2011 | `WebSocketException` | `ConnectAsync` called while connected, or while another one is in progress |
| 2012 | `ConnectionException` | The server refused the WebSocket connection because the account is at its connection limit; automatic reconnect keeps retrying. Same class as 2001, told apart by `Code` |
| 2013 | `ConnectionException` / `WebSocketException` | The server's certificate was rejected (expired, for another host name, or from an issuer that is not trusted), by REST or WebSocket; `SourceKind` is `Auth`. Same class as 2001 (REST) and 3002 (WebSocket), told apart by `Code`; automatic reconnect keeps retrying |
| 3001 | `TimeoutException` | Operation timed out |
| 3002 | `WebSocketException` | WebSocket connect, read or write failed |
| 3003 | — | No inbound WebSocket frame within the heartbeat window. Not reported as an error: `OnDisconnected` reports it, and `LastDisconnect` has intent Network, no code and the reason `Heartbeat timeout after …` |
| 3004 | — | A listener method threw (`OnError` only) |
| 3005 | `WebSocketException` | Automatic reconnect gave up after its last attempt, or because the credentials were rejected. Thrown by a `ConnectAsync` that was waiting for that reconnect (2002 after a rejection); the listener gets `OnReconnectFailed` |
| 3006 | — | A warning, not a failure: `ConnectAsync` was called within 30 seconds of closing a connection that automatic reconnect had just restored, as code that also reconnects on its own does. The connect goes ahead (`OnError` only) |
| 3007 | — | The server refused a subscribe at the subscription limit; the message names the subscriptions removed and kept (`OnError` only). See [configuration](../../docs/configuration.md#subscriptions-after-a-reconnect) |
| 9999 | `Other` | Unexpected error, or a REST response body that cannot be parsed |

## Examples

### Full REST Example

```csharp
using System;
using System.Text.Json;
using System.Threading.Tasks;
using FugleMarketData;
using FugleMarketData.QueryModels.FuOpt;
using FugleMarketData.QueryModels.Stock.Intraday;

class Program
{
    static async Task Main(string[] args)
    {
        var apiKey = Environment.GetEnvironmentVariable("FUGLE_API_KEY");
        if (string.IsNullOrEmpty(apiKey))
        {
            Console.WriteLine("Set FUGLE_API_KEY environment variable");
            return;
        }

        using var client = new RestClient(apiKey);

        try
        {
            // Stock data
            Console.WriteLine("=== Stock Market Data ===");
            var quote = await client.Stock.Intraday.GetQuoteAsync("2330");
            Console.WriteLine($"TSMC Quote: {quote}");  // raw JSON

            var ticker = await client.Stock.Intraday.GetTickerAsync("2330");
            Console.WriteLine($"Ticker: {ticker}");

            var candles = JsonDocument.Parse(
                await client.Stock.Intraday.GetCandlesAsync(
                    "2330", new IntradayCandlesRequest(timeFrame: IntradayTimeFrame.FiveMin))).RootElement;
            Console.WriteLine($"Candles: {candles.GetProperty("data").GetArrayLength()} entries");

            // FutOpt data
            Console.WriteLine("\n=== FutOpt Market Data ===");
            var products = await client.FutOpt.Intraday.GetProductsAsync(FutOptType.Future);
            Console.WriteLine($"Futures products: "
                + JsonDocument.Parse(products).RootElement.GetProperty("data").GetArrayLength());
        }
        catch (MarketDataException ex)
        {
            Console.WriteLine($"Error [{ex.GetInfo().Code}]: {ex.Message}");
        }
    }
}
```

### Full WebSocket Example

```csharp
using System;
using System.Threading.Tasks;
using FugleMarketData;

class MyListener : IWebSocketListener
{
    public int MessageCount { get; private set; }

    public void OnConnected()
    {
        Console.WriteLine("Connected!");
    }

    public void OnAuthenticated(string? dataJson)
    {
        Console.WriteLine("Authenticated");
    }

    public void OnUnauthenticated(string? dataJson)
    {
        Console.WriteLine($"Rejected: {dataJson}");
    }

    public void OnDisconnected(bool willReconnect)
    {
        Console.WriteLine($"Disconnected (will reconnect: {willReconnect})");
    }

    public void OnMessage(StreamMessage message)
    {
        MessageCount++;
        if (message.Event == "data")
        {
            Console.WriteLine($"[{MessageCount}] {message.Channel}: {message.Symbol}");
        }
    }

    public void OnError(ErrorInfo error)
    {
        Console.WriteLine($"Error [{error.Code}]: {error.Message}");
    }

    public void OnReconnecting(uint attempt) { }

    public void OnReconnectFailed(uint attempts) { }

    public void OnMessagesDropped(ulong count) { }
}

class Program
{
    static async Task Main(string[] args)
    {
        var apiKey = Environment.GetEnvironmentVariable("FUGLE_API_KEY");
        if (string.IsNullOrEmpty(apiKey))
        {
            Console.WriteLine("Set FUGLE_API_KEY environment variable");
            return;
        }

        var listener = new MyListener();
        using var ws = new WebSocketClient(apiKey, listener);

        try
        {
            await ws.ConnectAsync();
            await ws.SubscribeAsync("trades", "2330");
            await ws.SubscribeAsync("books", "2330");

            Console.WriteLine("Listening for 10 seconds...");
            await Task.Delay(TimeSpan.FromSeconds(10));

            Console.WriteLine($"\nReceived {listener.MessageCount} messages");
        }
        catch (MarketDataException ex)
        {
            Console.WriteLine($"Error [{ex.GetInfo().Code}]: {ex.Message}");
        }
        finally
        {
            if (ws.IsConnected)
            {
                await ws.DisconnectAsync();
            }
            Console.WriteLine("Done");
        }
    }
}
```

## License

Licensed under either of [MIT](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/LICENSE-MIT) or [Apache-2.0](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/LICENSE-APACHE), at your option.
