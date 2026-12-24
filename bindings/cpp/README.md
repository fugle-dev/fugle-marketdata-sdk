# Fugle Market Data for C++

> **Experimental.** The C++ binding is sync-only and its API may change in
> any release.

REST queries and WebSocket streaming for Taiwan stocks, futures and options,
in C++20. There is no package registry: download the tarball for your platform
from [GitHub Releases](https://github.com/fugle-dev/fugle-marketdata-sdk/releases).

Use `fugle_marketdata.hpp`, a hand-written header over the generated bindings.
It is in the tarballs **from 3.1.0**; with an earlier one, use
[the generated API](#using-the-generated-api-directly).

## Install and compile

The [installation guide](../../docs/INSTALL.md#c-1) has the download commands,
Windows (MSVC) and a CMake setup. The header is header-only, but the generated
`marketdata_uniffi.cpp` next to it is still compiled into your program. With
`SDK_DIR` set to the unpacked tarball, on macOS or Linux:

```bash
c++ -std=c++20 -O2 -I"${SDK_DIR}/include" \
    my_app.cpp "${SDK_DIR}/include/marketdata_uniffi.cpp" \
    -L"${SDK_DIR}/lib" -lmarketdata_uniffi -Wl,-rpath,"${SDK_DIR}/lib" \
    -o my_app
```

The generated `marketdata_uniffi.cpp` is not clean under `-Wall -Wextra`. If
your build turns warnings into errors, compile that file on its own with
warnings off (`-w`, MSVC `/w`) and link the object, and give the include
directory with `-isystem`:

```bash
c++ -std=c++20 -O2 -w -c "${SDK_DIR}/include/marketdata_uniffi.cpp" -o marketdata_uniffi.o
c++ -std=c++20 -O2 -Wall -Wextra -Werror -isystem "${SDK_DIR}/include" \
    my_app.cpp marketdata_uniffi.o \
    -L"${SDK_DIR}/lib" -lmarketdata_uniffi -Wl,-rpath,"${SDK_DIR}/lib" -o my_app
```

**Compile `marketdata_uniffi.cpp` into one module of a program only** (the
executable or one DLL). With a copy in each, messages are delivered to clients
of the other copy, or the program aborts. This matters when you embed the SDK
in your own library: do not compile it into several DLLs, and give the others
an interface of your own rather than `fugle::marketdata` objects. On Windows
they could not link to it anyway, since its functions are not exported.

[`examples/`](examples) has two complete programs, one for
[REST](examples/rest_example.cpp) and one for
[WebSocket](examples/websocket_example.cpp). They read the API key from
`FUGLE_API_KEY` and build the same way.

The names are in the namespace `fugle::marketdata`; the code below assumes

```cpp
#include "fugle_marketdata.hpp"
namespace md = fugle::marketdata;
```

## REST queries

```cpp
md::RestClient rest({.api_key = "your-api-key"});

std::string quote = rest.stock.intraday.quote("2330");
std::string trades = rest.stock.intraday.trades("2330", {.limit = 5});
std::string sma = rest.stock.technical.sma("2330", 20, {.from = "2026-01-02", .to = "2026-03-31"});
```

Every method returns the server's JSON as a `std::string`; parse it with the
JSON library of your choice. Required parameters are positional, the optional
ones go in the `{}` at the end, which you leave out when you need none.

C++ requires the fields of `{.a = ..., .b = ...}` in the order they are
declared. To set them in any order, fill the struct one field at a time:

```cpp
md::StockHistoricalCandlesParams params;
params.timeframe = "D";
params.from = "2026-01-02";
std::string candles = rest.stock.historical.candles("2330", params);
```

The methods are grouped as in the API: `stock` has `intraday`, `historical`,
`snapshot`, `technical`, `corporate_actions` and `ownership`; `futopt` has
`intraday` and `historical`.

The optional parameters of each method, in the order `{}` must list them:

| Struct | Methods | Fields |
|---|---|---|
| `StockTickersParams` | `stock.intraday.tickers` | `exchange`, `market`, `industry`, `is_normal`, `is_attention`, `is_disposition`, `is_halted` |
| `OddLotParams` | `stock.intraday.ticker`, `quote`, `volumes` | `odd_lot` |
| `StockCandlesParams` | `stock.intraday.candles` | `timeframe`, `odd_lot`, `sort` |
| `StockTradesParams` | `stock.intraday.trades` | `odd_lot`, `offset`, `limit`, `sort`, `is_trial` |
| `StockHistoricalCandlesParams` | `stock.historical.candles` | `from`, `to`, `timeframe`, `fields`, `sort`, `adjusted` |
| `SnapshotParams` | `stock.snapshot.quotes`, `actives` | `type_filter` |
| `MoversParams` | `stock.snapshot.movers` | `type_filter`, `gt`, `gte`, `lt`, `lte`, `eq` |
| `TechnicalParams` | `stock.technical.sma`, `rsi`, `kdj`, `macd`, `bb` | `from`, `to`, `timeframe` |
| `CorporateActionsParams` | `stock.corporate_actions.*` | `start_date`, `end_date`, `exchange`, `sort` |
| `OwnershipParams` | `stock.ownership.*` | `from`, `to`, `sort` |
| `FutOptProductsParams` | `futopt.intraday.products` | `exchange`, `after_hours`, `contract_type`, `status` |
| `FutOptTickersParams` | `futopt.intraday.tickers` | `exchange`, `after_hours`, `product`, `contract_type`, `is_spread` |
| `AfterHoursParams` | `futopt.intraday.ticker`, `quote`, `volumes` | `after_hours` |
| `FutOptCandlesParams` | `futopt.intraday.candles` | `after_hours`, `timeframe` |
| `FutOptTradesParams` | `futopt.intraday.trades` | `after_hours`, `offset`, `limit`, `is_trial` |
| `FutOptHistoricalCandlesParams` | `futopt.historical.candles` | `from`, `to`, `contract_month`, `fields`, `timeframe`, `sort`, `strike_price`, `call_put`, `after_hours` |
| `FutOptDailyParams` | `futopt.historical.daily` | `date`, `after_hours`, `contract_month` |
| `SubscribeOptions` | `subscribe`, `unsubscribe` | `after_hours` (futopt), `intraday_odd_lot` (stock) |

### Futures, options and after hours

A contract's symbol is only valid until it expires, so look it up instead of
writing it into your program. This lists the TAIEX futures (`TXF`) contracts
traded now; use the `symbol` of an entry in `data` (sort them by `endDate` to
pick the near month):

```cpp
std::string contracts = rest.futopt.intraday.tickers("FUTURE", {.product = "TXF", .is_spread = false});

std::string symbol = "..."; // a `symbol` from `contracts`
std::string quote = rest.futopt.intraday.quote(symbol);
```

`rest.futopt.intraday.products("FUTURE")` lists the product codes, and
`"OPTION"` in either call gives the options.

These are for the regular session. For after hours, set `after_hours` in the
params of each call, and in the options of a WebSocket subscription; leaving it
out is not an error, you just get regular-session data:

```cpp
rest.futopt.intraday.tickers("FUTURE", {.after_hours = true, .product = "TXF"});
rest.futopt.intraday.quote(symbol, {.after_hours = true});
```

## Streaming

Set the handlers you need, connect, then subscribe:

```cpp
md::WebSocketClient ws({.api_key = "your-api-key"});

ws.on_message([](const md::StreamMessage &m) {
    if (m.event == "data" || m.event == "snapshot") {
        std::cout << m.symbol.value_or("") << ' ' << m.data_json.value_or("") << '\n';
    } else if (m.event == "error") { // the server refused a request
        std::cerr << m.error_message.value_or(m.raw) << '\n';
    }
});
ws.on_error([](const md::ErrorInfo &e) { std::cerr << e.code << ' ' << e.message << '\n'; });

ws.connect(); // returns once authenticated
ws.subscribe("trades", {"2330", "2317"});
std::this_thread::sleep_for(std::chrono::seconds(30));
// `ws` disconnects when it goes out of scope.
```

`subscribe()` always takes a list of symbols, also for one: `{"2330"}`.

An error the server answers a request with, such as for unsubscribing what was
never subscribed, arrives at `on_message` with `event == "error"`, as in the
other languages, not at `on_error`. `on_error` is for errors of the connection
and of your handlers. A wrong key calls `on_unauthenticated` **and** makes
`connect()` throw an `AuthError`.

The fields of `md::StreamMessage` (all but the first two are `std::optional`):

| Field | Content |
|---|---|
| `event` | `subscribed`, `snapshot`, `data`, `heartbeat`, `pong`, `unsubscribed`, `subscriptions`, `error` or `authenticated` |
| `raw` | The frame as received |
| `channel` | `trades`, `books` and so on: tell your subscriptions apart by it |
| `symbol`, `id` | Of a `snapshot` or `data` event |
| `data_json` | The `data` member, still JSON |
| `error_code`, `error_message` | Of an `error` event |

`md::DisconnectInfo` has `code` (the close code, if there was one), `reason`,
`intent` (`kClient`, `kServer` or `kNetwork`) and `will_reconnect`.

For futures and options, choose the endpoint; after hours is set on each
subscription:

```cpp
md::WebSocketClient ws({.api_key = "your-api-key"}, {.endpoint = md::Endpoint::kFutOpt});
ws.connect();
ws.subscribe("trades", {symbol}, {.after_hours = true});
```

- Handlers: `on_connected`, `on_authenticated`, `on_unauthenticated`,
  `on_disconnected`, `on_message`, `on_error`, `on_reconnecting`,
  `on_reconnect_failed`, `on_messages_dropped`.
- Operations: `connect`, `disconnect`, `subscribe`, `unsubscribe`,
  `unsubscribe_ids`, `query_subscriptions`, `ping`, `measure_latency_ms`,
  `set_credentials`.
- State: `is_connected`, `is_closed`, `url`, `messages_dropped_total`,
  `last_disconnect`.
- `md::WebSocketOptions`: `endpoint`, `base_url`, `reconnect`, `health_check`,
  `message_queue`, `connection`, `version`, `tls`, in this order.
  [docs/configuration.md](../../docs/configuration.md) lists the reconnect,
  health check and queue settings.

## Behaviour

| Case | What happens |
|---|---|
| The client is destroyed | It disconnects and waits for the handlers running on other threads to return; no handler is called afterwards. `on_disconnected` is not told about this disconnect: call `disconnect()` first if you want it to be. The wait has no time limit, so do not hold a lock that a handler needs while destroying the client |
| A handler calls `subscribe()`, `unsubscribe()` or `disconnect()`, or destroys the client | Allowed, no deadlock |
| A handler throws | Neither the program nor the connection ends. `on_error` gets code 3004 (`CALLBACK_FAILED`), at most once a second; what `on_error` itself throws is only printed to stderr |
| Which thread calls the handlers | The SDK's. Protect what you share with other threads; a handler that takes long holds up the ones after it, and messages are dropped once the queue is full |
| Setting or replacing a handler | Any time; it applies from the next event |
| No handler set | An error, a failed reconnection and dropped messages each print a line to stderr; other events do nothing. Set an empty lambda to silence them |
| Automatic reconnection | Subscriptions are sent again. After a `connect()` of your own, subscribe again |
| Copying and moving | Neither: a `WebSocketClient` stays where it is, so lambdas may refer to it. Use `std::unique_ptr` to hand it around |

Things to watch for:

- **Deadlocks.** Two clients must not destroy each other from their handlers,
  and a handler must not wait for a thread that is destroying its client: both
  sides would wait for ever.
- **No global or `static` client.** Destroy it, or call `disconnect()`, before
  `main` returns. A connected client destroyed during static destruction prints
  a panic of the Rust library (the exit code stays 0).
- **Holding it in a `std::unique_ptr`**, give lambdas a reference to the client
  itself (`md::WebSocketClient &client = *owner;`), not one that goes through
  the `unique_ptr`: `reset()` empties it before the client is destroyed. A
  lambda that holds a `shared_ptr` to its own client keeps it alive for ever.
- **Replacing a handler** does not wait for a running call of the old one, so
  what it uses must still be there.

Declare the client after everything its handlers use, so that it is destroyed
first. Do not end the thread inside a handler, for example with
`pthread_exit()`: it is the SDK's thread, and on Linux the process aborts.

## Errors

A call that fails throws a subclass of `md::Error`, which is a
`std::runtime_error`. The subclasses are in the namespace `md::errors`. Catch
the ones you treat differently first, and the base class for the rest:

```cpp
try {
    rest.stock.intraday.quote("2330");
} catch (const md::errors::RateLimitError &e) {
    // over the rate limit: try again later
} catch (const md::Error &e) {
    std::cerr << e.info.code << ' ' << e.what() << '\n';
    if (e.info.status) { // the server answered with an HTTP error
        std::cerr << *e.info.status << ' ' << e.info.body.value_or("") << '\n';
    }
}
```

`info` is an `md::ErrorInfo`, on the base class and on every subclass, and
`what()` is `info.message`. [docs/errors.md](../../docs/errors.md) lists the
codes.

## Timeouts

A REST request may take 30 seconds in all. Set another limit, in milliseconds,
when creating the client; a request that takes longer throws a `TimeoutError`
(code 3001):

```cpp
md::RestClient rest({.api_key = "your-api-key"}, {.request_timeout_ms = 10000});
```

For WebSocket, `connect()` waits 10 seconds for the server to answer the
authentication:

```cpp
md::WebSocketClient ws({.api_key = "your-api-key"},
                       {.connection = md::ConnectionOptions{.auth_timeout_ms = 5000}});
```

## Replacing a token

`set_credentials()` takes a new token without building a new client. REST uses
it from the next request, WebSocket from the next connection or reconnection; a
connection already authenticated stays as it is.

```cpp
rest.set_credentials({.sdk_token = new_token});
ws.set_credentials({.sdk_token = new_token});
```

## Wrapping it in your own SDK

An SDK that signs users in and hands out market data tokens and URLs can hold
one REST client and two WebSocket clients:

```cpp
struct MarketData {
    md::RestClient rest;
    md::WebSocketClient stock;
    md::WebSocketClient futopt;

    MarketData(const std::string &token, const std::string &rest_url, const std::string &ws_url)
        : rest({.sdk_token = token}, {.base_url = rest_url}),
          stock({.sdk_token = token}, {.endpoint = md::Endpoint::kStock, .base_url = ws_url}),
          futopt({.sdk_token = token}, {.endpoint = md::Endpoint::kFutOpt, .base_url = ws_url}) {}

    void set_token(const std::string &token) {
        rest.set_credentials({.sdk_token = token});
        stock.set_credentials({.sdk_token = token});
        futopt.set_credentials({.sdk_token = token});
    }
};
```

The URLs are without a version segment. Return it as a
`std::unique_ptr<MarketData>`, since the WebSocket clients cannot be moved.

## Compatibility

The C++ binding is experimental. Once it is stable, the compatibility promise
will cover `fugle::marketdata` only, not the generated `marketdata_uniffi`.
From 3.1.0 the fields of the parameter structs keep their order, and new ones
are added at the end.

## Using the generated API directly

`marketdata_uniffi.hpp` is what `fugle_marketdata.hpp` is built on, and is the
only API in releases before 3.1.0. The code in this section needs a release
after 3.0.0-rc.20: it does not compile with the headers of rc.20. Everything is
in the namespace `marketdata_uniffi`:

```cpp
#include "marketdata_uniffi.hpp"
using namespace marketdata_uniffi;
```

Methods end in `_sync`, and each params record is passed explicitly: pass
`std::nullopt`, or set only the fields you need.

```cpp
auto client = new_rest_client_with_api_key("your-api-key");
auto intraday = client->stock()->intraday();

std::string quote = intraday->quote_sync("2330", std::nullopt);
std::string trades = intraday->trades_sync("2330", StockTradesParams{.limit = 5});

auto slow = new_rest_client_with_options(
    CredentialsRecord{.api_key = "your-api-key"},
    RestClientOptionsRecord{.request_timeout_ms = 60000});
```

To stream, derive from `WebSocketListener` and override all of its methods.

```cpp
auto client = WebSocketClient::new_with_endpoint(
    "your-api-key", std::make_shared<MyListener>(), WebSocketEndpoint::kStock);
client->connect_sync();
client->subscribe_sync("trades", {"2330", "2317"}, std::nullopt);
// ... on_message() receives the messages ...
client->disconnect_sync();
```

- A null listener is refused with a `ConfigError` (code 1004) by every function
  that takes one.
- An exception that leaves a listener method, of any type, is reported to
  `on_error` with code 3004, at most once a second.
- `WebSocketClient::new_with_options` takes a
  `ConnectionConfigRecord{.auth_timeout_ms = ...}` as its last argument.

### Disconnect before the client is destroyed

Unlike `fugle::marketdata::WebSocketClient`, the generated client does not wait
when it is destroyed. Call `disconnect_sync()` before the last `shared_ptr` to
it goes away and before the program ends; it returns once the listener has
handled the remaining events. Otherwise the listener may still be called
afterwards, for the messages already received, when what it uses may be gone.
To disconnect on every path, exceptions included, let an object do it:

```cpp
class Connection {
public:
    explicit Connection(std::shared_ptr<WebSocketClient> c) : client(std::move(c)) {}
    ~Connection() { client->disconnect_sync(); }
    Connection(const Connection &) = delete;
    Connection &operator=(const Connection &) = delete;

    const std::shared_ptr<WebSocketClient> client;
};

Connection connection(WebSocketClient::new_with_endpoint(
    "your-api-key", std::make_shared<MyListener>(), WebSocketEndpoint::kStock));
connection.client->connect_sync();
```

Declare it after everything the listener uses, so that it is destroyed first.

## Developing

`fugle_marketdata.hpp` is in [`wrapper/`](wrapper) and written by hand. The
`.hpp` and `.cpp` files next to this one are generated; do not edit them.
`make gen-cpp` generates them again and applies `scripts/patch-cpp-bindings.py`.
Its tests are `tests/cpp/wrapper_api.cpp` and `tests/cpp/wrapper_lifecycle.cpp`.
