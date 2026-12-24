# Fugle Market Data for C++

> **Experimental.** The C++ binding is sync-only and its API may change in
> any release.

REST queries and WebSocket streaming for Taiwan stocks, futures and options,
in C++20. There is no package registry: download the tarball for your platform
from [GitHub Releases](https://github.com/fugle-dev/fugle-marketdata-sdk/releases)
and follow the [installation guide](../../docs/INSTALL.md#c-1), which also
covers Windows.

## Build and run the examples

The examples and the code on this page need a release after 3.0.0-rc.20: they
do not compile with the headers of rc.20.

[`examples/`](examples) has two complete programs, one for
[REST](examples/rest_example.cpp) and one for
[WebSocket](examples/websocket_example.cpp). With `SDK_DIR` set as in the
installation guide, on macOS or Linux:

```bash
c++ -std=c++20 -O2 -I"${SDK_DIR}/include" \
    rest_example.cpp "${SDK_DIR}/include/marketdata_uniffi.cpp" \
    -L"${SDK_DIR}/lib" -lmarketdata_uniffi -Wl,-rpath,"${SDK_DIR}/lib" \
    -o rest_example

export FUGLE_API_KEY='your-api-key'
./rest_example
```

Everything is in the namespace `marketdata_uniffi`; the code below assumes

```cpp
#include "marketdata_uniffi.hpp"
using namespace marketdata_uniffi;
```

## REST queries

Every method returns the server's JSON as a `std::string`; parse it with the
JSON library of your choice. Required parameters come first, the optional ones
are in a record: pass `std::nullopt`, or set only the fields you need.

```cpp
auto client = new_rest_client_with_api_key("your-api-key");
auto intraday = client->stock()->intraday();

std::string quote = intraday->quote_sync("2330", std::nullopt);
std::string trades = intraday->trades_sync("2330", StockTradesParams{.limit = 5});
```

### Futures and options contracts

A contract's symbol is only valid until it expires, so look it up instead of
writing it into your program. This lists the TAIEX futures (`TXF`) contracts
traded now; use the `symbol` of an entry in `data`:

```cpp
auto futopt = client->futopt()->intraday();
std::string contracts = futopt->tickers_sync(
    "FUTURE", FutOptTickersParams{.product = "TXF", .is_spread = false});

std::string symbol = "..."; // a `symbol` from `contracts`
std::string quote = futopt->quote_sync(symbol, std::nullopt);
```

`products_sync("FUTURE", std::nullopt)` lists the product codes, and `"OPTION"`
in either call gives the options.

These are for the regular session. For after hours, set `after_hours` in the
params of each call, and in the options of a WebSocket subscription; leaving it
out is not an error, you just get regular-session data:

```cpp
futopt->tickers_sync("FUTURE", FutOptTickersParams{.after_hours = true, .product = "TXF"});
futopt->quote_sync(symbol, AfterHoursParams{.after_hours = true});
ws->subscribe_sync("trades", {symbol}, SubscribeOptions{.after_hours = true});
```

## Streaming

Derive from `WebSocketListener` and override all of its methods;
[websocket_example.cpp](examples/websocket_example.cpp) has a complete one.

```cpp
auto client = WebSocketClient::new_with_endpoint(
    "your-api-key", std::make_shared<MyListener>(), WebSocketEndpoint::kStock);
client->connect_sync(); // returns once authenticated
client->subscribe_sync("trades", {"2330", "2317"}, std::nullopt);
// ... on_message() receives the messages ...
client->disconnect_sync();
```

- Use `WebSocketEndpoint::kFutOpt` for futures and options.
- The SDK calls the listener on its own thread, so protect what you share with
  others. A method that takes long holds up the ones after it, and messages
  are dropped once the queue is full (`on_messages_dropped`).
- A dropped connection is reopened and its subscriptions are sent again; after
  a `connect_sync()` of your own, subscribe again.
  [docs/configuration.md](../../docs/configuration.md) lists the reconnect,
  health check and queue settings.
- A null listener is refused with a `ConfigError` (code 1004) by every function
  that takes one.

### Disconnect before the client is destroyed

Call `disconnect_sync()` before the last `shared_ptr` to the client goes away
and before the program ends. It returns once the listener has handled the
remaining events. Destroying the client does not wait: the listener may still
be called afterwards, for the messages already received, when what it uses may
be gone. To disconnect on every path, exceptions included, let an object do it:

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

## Errors

A call that fails throws a subclass of `MarketDataError`, which is a
`std::runtime_error`. The subclasses are in the namespace `market_data_error`.
Catch the ones you treat differently first, and the base class for the rest:

```cpp
try {
    std::string quote = client->stock()->intraday()->quote_sync("2330", std::nullopt);
} catch (const market_data_error::TimeoutError &e) {
    std::cerr << "timed out: " << e.what() << '\n';
} catch (const MarketDataError &e) {
    std::cerr << e.info.code << ' ' << e.what() << '\n';
    if (e.info.status) { // the server answered with an HTTP error
        std::cerr << *e.info.status << ' ' << e.info.body.value_or("") << '\n';
    }
}
```

`info` is an `ErrorInfo`, on the base class and on every subclass, and `what()`
is `info.message`. [docs/errors.md](../../docs/errors.md) lists the codes.

An exception that leaves a listener method, of any type, does not end the
process or the connection. It is reported to `on_error` with code 3004
(`CALLBACK_FAILED`), at most once a second; one that leaves `on_error` itself is
only printed to stderr. For a type not derived from `std::exception` the report
cannot say what was thrown. Do not end the thread inside a listener method, for
example with `pthread_exit()`: it is the SDK's thread, and on Linux the process
aborts.

## Timeouts

A REST request may take 30 seconds in all. Set another limit, in milliseconds,
when creating the client; a request that takes longer throws a `TimeoutError`
(code 3001):

```cpp
auto client = new_rest_client_with_options(
    CredentialsRecord{.api_key = "your-api-key"},
    RestClientOptionsRecord{.request_timeout_ms = 10000});
```

For WebSocket, `connect_sync()` waits 10 seconds for the server to answer the
authentication. `new_with_options` takes another limit as its last argument:

```cpp
auto client = WebSocketClient::new_with_options(
    "your-api-key", std::make_shared<MyListener>(), WebSocketEndpoint::kStock,
    std::nullopt, std::nullopt, std::nullopt, std::nullopt, std::nullopt, std::nullopt,
    ConnectionConfigRecord{.auth_timeout_ms = 5000});
```

## Developing

The `.hpp` and `.cpp` files next to this one are generated; do not edit them.
`make gen-cpp` generates them again and applies `scripts/patch-cpp-bindings.py`.
