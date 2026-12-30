# Error Reference

Every error the SDK reports — a failed REST call, a WebSocket `error` event, a
rejected `connect()` — carries the same fields in every language. They are
defined once in the Rust core (`ErrorInfo`, `fugle_marketdata::ErrorInfo` in Rust, built with
`MarketDataError::info()`) and each binding only renames them to its own
casing.

- [Fields](#fields)
- [Field names per language](#field-names-per-language)
- [`source_kind` values](#source_kind-values)
- [Error codes](#error-codes)
- [Callback failures](#callback-failures)
- [Examples](#examples)

---

## Fields

| Field | Type | Present | Meaning |
|---|---|---|---|
| `code` | integer | always | Numeric error code, see [Error codes](#error-codes). Values never change once released. |
| `source_kind` | string / enum | always | Category of the failure, see [`source_kind` values](#source_kind-values). |
| `message` | string | always | Human-readable message. Meant for logs, not for branching — branch on `code` / `source_kind`. |
| `status` | integer or null | HTTP errors | HTTP status of a REST response, or of a rejected WebSocket upgrade. |
| `body` | string or null | REST HTTP errors | Response body exactly as the server sent it; null if it could not be read as text. For a redirect (3xx) the SDK did not follow, it may be an empty string although the server sent one. |
| `request_id` | string or null | REST HTTP errors | Value of the `x-request-id` response header. The Fugle API does not send one today, so this is null until it does; use `headers` for tracing. |
| `headers` | string map | REST HTTP errors (empty otherwise) | Response headers, names lowercased, except `set-cookie`; a repeated header is joined with `", "`. Useful ones include `retry-after` and `x-ratelimit-*`. |

`request_id` is for REST only. The `requestId` on a WebSocket `subscribed` or
`error` message is unrelated: it is part of the message.

`set-cookie` is never kept, but other headers and `body` come from the
server as-is: filter them before writing an error to logs.

The SDK does not tell you whether to retry. Decide from `source_kind`,
`status` and `headers` (for example `retry-after`).

One case is handled before you see it: when the server closes the
connection of a REST GET before a full response header arrives — typically
a reused keep-alive connection that hit the server's idle timeout — the SDK
sends the GET once more. If that fails too, you get its error: a
`ConnectionError`, or a `TimeoutError` (3001) once the
[time for the whole request](configuration.md#rest-request-timeout) is up.
This resend is not configurable; no other error is resent.

The SDK recognises that close by the I/O error it produces: unexpected EOF,
connection reset, connection aborted (how Windows reports it), broken pipe,
and invalid input (how macOS can report a call on a socket the peer has
already reset). The request may or may not have been sent by then; resending
is safe either way because GET is idempotent and is resent only once.

A connection that times out or is lost while the body of a successful
response is being read is a `TimeoutError` or `ConnectionError` too. The SDK
does not resend that request. A gzip body that ends early counts as a lost connection. Only a body
that arrived but is corrupt gzip or not valid JSON is `Other` (9999). For an
HTTP error status you still get the HTTP error, with `body` null.

For a REST HTTP error the message is `API error (status <status>): <body>`,
or `Authentication error: <body>` for 401 / 403.

## Field names per language

| Core (`ErrorInfo`) | Node.js | Python | C# | Go | Java |
|---|---|---|---|---|---|
| `code` | `err.code` | `e.code` | `ex.GetInfo().Code` | `info.Code` | `e.getCode()` |
| `source_kind` | `err.sourceKind` | `e.source_kind` | `ex.GetInfo().SourceKind` | `info.SourceKind` | `e.getSourceKind()` |
| `message` | `err.message` | `e.message` | `ex.Message` or `ex.GetInfo().Message` | `err.Error()` or `info.Message` | `e.getMessage()` |
| `status` | `err.status` | `e.status` | `ex.GetInfo().Status` | `info.Status` | `e.getStatus()` |
| `body` | `err.body` | `e.body` | `ex.GetInfo().Body` | `info.Body` | `e.getBody()` |
| `request_id` | `err.requestId` | `e.request_id` | `ex.GetInfo().RequestId` | `info.RequestId` | `e.getRequestId()` |
| `headers` | `err.headers` | `e.headers` | `ex.GetInfo().Headers` | `info.Headers` | `e.getHeaders()` |

Where the fields live:

- **Node.js** — properties of the `Error` thrown by constructors, rejected by
  REST methods and `connect()`, and passed to the WebSocket `error` event
  (TypeScript: `MarketDataError`). Absent values are `null`. When the server
  rejects the WebSocket credentials (2002), the `connect()` error also has
  `data`, the argument of the `unauthenticated` event. The `error`
  event reporting a failed listener (code 3004) also has `event`, `count`
  and `cause`, see [Callback failures](#callback-failures).
- **Python** — attributes of every `MarketDataError` subclass. `args` stays
  `(message, code)`. Aliases kept from the 2.4.1 `FugleAPIError`:
  `status_code` (= `status`) and `response_text` (= `body`). The WebSocket
  `error` callback receives a `WebSocketError` whose `args` stay
  `(message, code)`; one reporting a failed callback (code 3004) also has
  `event`, `count` and `__cause__`.
- **C#** — `GetInfo()` (namespace `FugleMarketData`) on any
  `MarketDataException` returns the `ErrorInfo` record; each exception variant
  also has it as `info`. `ex.Message` is the message alone, without the other
  fields. `IWebSocketListener.OnError` receives an `ErrorInfo`.
- **Go** — `ErrorInfoOf(err)` returns `(ErrorInfo, bool)` for an error
  returned by the SDK or a `*StreamError` read from `StreamingClient.Errors()`.
  Optional fields are pointers (`Status *uint16`, `Body *string`,
  `RequestId *string`); the generated variants also have it as `Info`.
  `err.Error()`, and so `%v` and `%s`, is the message alone; `NewFugleRestClient`
  and the methods of `StreamingClient` put what failed before it
  (`subscribe failed: …`).
- **Java** — getters on `FugleException`; `getInfo()` returns the whole
  `ErrorInfo` record, `getStatus()` an `Integer`. The listener's `onError`
  receives an `ErrorInfo`; pull mode's error queue still holds the message
  string. There are fewer exception classes than codes, so branch on
  `getCode()`: 2002 is an `AuthException`, HTTP 429 a `RateLimitException`
  (a subclass of `ApiException`); 1001, 1002, 1004, 1005, 2001, 2003, 2012,
  3001 and a 2013 from REST are an `ApiException`; every other code is a plain
  `FugleException`, the parent of them all.
- **C++** — `MarketDataError` and so every exception variant has an `info`
  member (`marketdata_uniffi::ErrorInfo`), and `what()` is `info.message`;
  `on_error` receives a `const ErrorInfo&`.

## `source_kind` values

| Value | Meaning | Typical errors |
|---|---|---|
| `network` | Transport failure or server outage | connection refused/reset, a WebSocket connection that ends without a Close frame or during the upgrade, timeouts, heartbeat timeout, HTTP 5xx, WebSocket I/O errors |
| `protocol` | Protocol violation or SDK bug | malformed WebSocket frames, invalid answers to the WebSocket upgrade, unclassified WebSocket failures, a binding thread panic |
| `auth` | Credentials rejected | HTTP 401 / 403, WebSocket authentication failure, TLS certificate errors |
| `rate_limit` | Too many requests | HTTP 429 |
| `client` | The request or the caller is wrong | invalid symbol / parameter / configuration, other HTTP 4xx, client already closed, unparsable response |

Rust (`ErrorKind`) and C# / Go / Java (`ErrorSourceKind`) use enums with the
same five members.

## Error codes

Ranges: `1xxx` caller input and parsing, `2xxx` connection, authentication
and API, `3xxx` timeouts and WebSocket, `9xxx` unexpected. New codes are
added to this table within their range; existing values never change.
Rust constants live in `fugle_marketdata::error_code`.

| Code | Constant | Core variant | `source_kind` | Raised when |
|---|---|---|---|---|
| 1001 | `INVALID_SYMBOL` | `InvalidSymbol` | `client` | A symbol fails validation. |
| 1002 | `DESERIALIZATION` | `DeserializationError` | `client` | A WebSocket frame cannot be parsed (`error` event, connection stays up). A REST response body that cannot be parsed is 9999. |
| 1003 | `RUNTIME` | `RuntimeError` | `client` | An internal runtime operation fails. |
| 1004 | `CONFIG` | `ConfigError` | `client` | Invalid client configuration (for example a `baseUrl` that includes the version, not exactly one non-empty credential, a reconnect / health check value below its floor, a REST request timeout below 1 ms, or in C++ a null `WebSocketListener`), or a [custom root CA](configuration.md#custom-root-ca) that holds no usable PEM certificate (a REST client fails when it is created, a WebSocket client on `connect()`). Python raises its `ConfigError` class, not `ValueError`, and `TypeError` for a `base_url` that includes the version. |
| 1005 | `INVALID_PARAMETER` | `InvalidParameter` | `client` | A request parameter is missing or invalid: an unknown WebSocket channel name in `subscribe()`, (Rust, C#, Go, Java, C++) a WebSocket subscription that names no symbol (an empty list or only blank strings), (Node) `subscribe()` / `unsubscribe()` options that leave out a required field (`channel`, `symbol` / `symbols`, `id` / `ids`), give both of a pair, give an empty list or, for `symbol` / `symbols`, only blank strings, (Node) an unknown event name in `on()` / `once()` / `addListener()`, (Node) a positional REST argument the SDK refuses before sending (an unknown `type` / `contractType` in `futopt.intraday.products()` / `tickers()`, or the old `date` form of `corporateActions`), (Node) a key the REST endpoint does not take in the object form (Python raises `TypeError` for it), or (Java) a `null` period in `getSma()`, `getRsi()`, `getKdj()`, `getMacd()` or `getBb()`. |
| 2001 | `CONNECTION` | `ConnectionError` | `network` | A REST request cannot reach the server or loses the connection before the whole response has arrived, a WebSocket command is sent while not connected (Python raises `RuntimeError` instead before `connect()` or after `disconnect()`), or the WebSocket auth handshake fails for a reason other than rejected credentials (2002) or the connection limit (2012): the server answers the auth frame with an `error` whose code is not 1000 (1011 auth service unavailable, 1004 no auth request received, 1003 failed validation; the message names the code) unless it is the connection limit, or closes the connection with a Close frame (a connection lost without one is 3002). C#, Go and C++ raise their `ConnectionError` variant (C# `ConnectionException`) for all three, Java `ApiException`. Python also raises it in a child process that a signal handler forked during a blocking REST request or WebSocket `connect()`. |
| 2002 | `AUTH` | `AuthError` | `auth` | HTTP 401 / 403, or the WebSocket server rejected the credentials (`error` code 1000; the `unauthenticated` event / `OnUnauthenticated` is reported instead of an error event). |
| 2003 | `API` | `ApiError` | by status: 429 `rate_limit`, 5xx `network`, else `client` | The API answered with any other error status. |
| 2010 | `CLIENT_CLOSED` | `ClientClosed`, `ConnectionAborted` | `client` | `ClientClosed`: the client was already closed, or a close began before a `subscribe()` or `unsubscribe()` had its turn to be sent. `ConnectionAborted` (message `Connection aborted: …`): `connect()` given up because `disconnect()` was called before the connection was established, or a `connect()` waiting on an automatic reconnect (see 2011) when `disconnect()` is called — in the Rust async client (also `wait_connected()`, and `force_close()`), Node, Python, and the C#, Go, Java and C++ bindings, which report it as the `ClientClosed` variant (Java `FugleException`). Rust async client: a waiting `connect()` / `wait_connected()` also gets `ClientClosed` when the client closed without the reconnect giving up. Node: a waiting `connect()` also gets 2010 when the connection ends without reconnecting. |
| 2011 | `ALREADY_CONNECTED` | `AlreadyConnected` | `client` | WebSocket `connect()` called while connected or while another `connect()` is in progress. In the Rust async client also `connect()` or `reconnect()` while a `reconnect()` is in progress, and `reconnect()` while a `connect()` is. During an automatic reconnect `connect()` waits for the reconnect instead (#230), in the Rust async client and in every language (Node, Python, C#, Go, Java, C++): it resolves once the reconnect succeeds and the subscriptions have been re-sent (Node: with the reconnect's `authenticated` data), or fails with 2010, 3005 or 2002. Node counts the connection as connected once its `authenticated` event has been delivered to the listeners; Python and the C#, Go, Java and C++ bindings once `connect()` has returned or that event has been delivered. So a `connect()` from a `disconnect` handler waits even if core has already reconnected. Only the Rust sync client still returns 2011 during a reconnect. The message (`Already connected; connect() is not needed while the connection is open or being opened`) does not suggest `disconnect()` first, because after an automatic reconnect, calling `disconnect()` closes the connection it restored (see 3006). |
| 2012 | `CONNECTION_LIMIT` | `ConnectionLimit` | `network` | The server refused a WebSocket connection during authentication because the account is at its connection limit: a Close 1013, or an auth-phase `error` 1003 or Close 1001 whose message / reason is exactly `Maximum number of connections reached` (#300; a 1003 or 1001 with another message is 2001). The message names the close or error code and the reason. Automatic reconnect keeps retrying, and each failed attempt is reported with this code (see [configuration](configuration.md#reconnectconfig--reconnectoptions)). Python `connect()` raises `ConnectionError` and the `error` callback receives `WebSocketError`; C#, Go and C++ raise their `ConnectionError` variant (C# `ConnectionException`) and Java `ApiException`, told apart from 2001 by `code`. |
| 2013 | `TLS_CERTIFICATE` | `TlsCertificate` (REST), `WebSocketError` of kind `TlsCertificate` | `auth` | The server's certificate was rejected: expired, for another host name, from an issuer that is not trusted, and so on (#456). REST and WebSocket alike, directly or through a proxy; the message has the reason (`invalid peer certificate: …`). Any other TLS failure (the server does not speak TLS, the handshake is cut off) is still 2001 for REST and 3002 for WebSocket, with `network`. Rust `is_retryable()` is false for it; automatic reconnect still retries, and reports each failed attempt with this code (see [configuration](configuration.md#reconnectconfig--reconnectoptions)). The exception class or variant is the one of 2001 for REST and of 3002 for WebSocket: Python `ConnectionError` / `WebSocketError`; C#, Go and C++ the `ConnectionError` / `WebSocketError` variant (C# `ConnectionException` / `WebSocketException`); Java `ApiException` / `FugleException`. |
| 3001 | `TIMEOUT` | `TimeoutError` | `network` | A REST request ([30 s in all by default](configuration.md#rest-request-timeout)), the WebSocket connect (`connect_timeout`, on both Rust clients) or its auth handshake (`auth_timeout_ms`, default 10 s) timed out. |
| 3002 | `WEBSOCKET` | `WebSocketError` | by kind: I/O `network`, TLS setup `auth`, upgrade HTTP status as for 2003 (401/403 `auth`), else `protocol` | A WebSocket connect (DNS, TCP, TLS or the HTTP upgrade), read or write fails, during the auth handshake too; the same on the Rust sync and async clients. A lost connection is `network`, whether it is reset, ends without a Close frame, or ends before the server has answered the upgrade; an invalid frame or an invalid answer to the upgrade is `protocol`. A rejected server certificate is 2013. |
| 3003 | `HEARTBEAT_TIMEOUT` | `HeartbeatTimeout` | `network` | No inbound WebSocket frame within the heartbeat window. Not emitted as an `error` event: the timeout is reported by `disconnect` (Node `intent: 'network'`; Python / UniFFI `last_disconnect` with intent `network`), with no code and the reason `Heartbeat timeout after …`. |
| 3004 | `CALLBACK_FAILED` | — | `client` | A WebSocket callback / listener raised an exception, or (Node) the Promise it returned rejected. See [Callback failures](#callback-failures). |
| 3005 | `RECONNECT_FAILED` | `ReconnectFailed` | `network` | Automatic reconnection gave up: after its last attempt, or because an attempt's credentials were rejected (an `unauthenticated` event precedes it) (Node / Python `error`; C#, Go, Java and C++ have a dedicated reconnect-failed callback). A `connect()` waiting on the reconnect (see 2011) fails with it after the last attempt — Rust async client `ReconnectFailed { attempts }` (also `wait_connected()`), Node an `Error` with `code` 3005, Python `WebSocketError`, the C#, Go and C++ bindings their `WebSocketError` variant (C# `WebSocketException`), Java `FugleException`; after a rejection it fails with `AuthError` (2002; Node an `Error` with that `code`) instead. |
| 3006 | `RECONNECT_CONFLICT` | — | `client` | A warning, not a failure: `connect()` was called less than 30 seconds after `disconnect()` or `force_close()` closed a connection that automatic reconnect had restored less than 30 seconds before — what code that also reconnects on its own does, which loops (#226, #242, [migration guide §5](../MIGRATION.md#5-auto-reconnect-is-on-by-default)). A close with no `connect()` after it, and a `connect()` that joins a reconnect under way, are not warned about. Reported once per client, by that `connect()` before its connecting event; the `connect()` goes ahead. In Rust a closed client cannot connect again, and a new client does not remember the old one, so only the language bindings, which carry that memory across the clients they build, report it in practice. C#, Go, Java and C++ report it through their error callback (the C# legacy-compatible `FugleWebsocketClient` raises it as `OnException`), Rust as `ConnectionEvent::Error`. Python issues it as a `RuntimeWarning` and Node as a process warning (`FugleReconnectWarning`, code `FUGLE_RECONNECT_CONFLICT`) instead of an `error` event. |
| 3007 | `SUBSCRIPTION_REFUSED` | — | `client` | The server refused a `subscribe` for the account's subscription limit (its own `error` 1001, which is still delivered as a message, after this). The message names the subscription keys (`trades:2330`): those removed because the server never confirmed them, to be subscribed again once there is room, and those kept, which may or may not be streaming. At most 20 of each are named. Reported only when the server echoes the `requestId` of the subscribe, which depends on the server version (see [configuration](configuration.md#subscriptions-after-a-reconnect)). The connection stays up. Delivered through the `error` callback (Rust `ConnectionEvent::Error`). |
| 9999 | `OTHER` | `Other` | `client` | Unexpected error, or a REST response body that is corrupt gzip or not valid JSON. |
| -1 | `THREAD_PANIC` | — | `protocol` | Node / Python: a WebSocket worker thread panicked. |

## Proxy errors

With a [proxy](configuration.md#proxy) in the environment:

| Failure | REST | WebSocket |
|---|---|---|
| The proxy cannot be resolved or reached, or drops the connection | 2001 | 3002 (I/O) |
| The API server's certificate is rejected | 2013 | 2013 |
| Timeout | 3001 | 3001 |
| The proxy refuses `CONNECT` (407, 403, 502, ...) | 2001, the message names the status | 3002, `status` is the proxy's status |
| Invalid proxy URL or unsupported scheme | 1004 | 1004 |

Messages name the proxy as `http://host:port`, without credentials.
Automatic reconnect treats a refusal like any other failed attempt.

## Arguments of the wrong shape

An argument a method cannot use is a `TypeError` with only a message — no
`code` or the other fields above — in Node and Python alike (#294).
`undefined` and `null` (Python `None`) count as not given, except Node's
`version: null`.

- **Constructor options** (Node): an unknown key, a value of the wrong type
  (`reconnect: 'x'`, `messageBuffer: -1`, `version: 'v1.0'`), or an options
  argument or nested option that is not a plain object (prototype
  `Object.prototype` or `null`). A value of the right type out of range
  keeps its own error: a millisecond option only has to be a number, and a
  negative, NaN or infinite one is 1004 like a value below its floor.
  `RestClient` accepts the WebSocket-only keys and does not read them, so
  one options object can build both clients; `healthCheck`'s 1.x
  `pingInterval` / `maxMissedPongs` are still only warned about.
- **`version`** (Node and Python): anything but a per-product map, an
  unknown product, or a version the product does not serve.
- **WebSocket `subscribe()` / `unsubscribe()`**: a key the call does not
  take — the other product's session flag included (`afterHours` on stock,
  `intradayOddLot` / `oddLot` on futopt) — or a flag that is not a boolean.
  An `unsubscribe()` object without `channel` takes only `id` / `ids`.
  Python: also `symbol` / `symbols` / the flag keyword next to a dict, `ids=`
  next to an unsubscribe dict, or the flag under two spellings.
  Naming no symbol at all, as `symbols: []`, `""` or `[" "]` do, is not a
  `TypeError`: it is code 1005 in Node and a `ValueError` in Python. Blank
  strings next to a real symbol are dropped.
- **REST methods** (Node): a missing required first argument (`quote()`),
  an argument of the wrong type, an integer argument that is negative, fractional or not finite, or a further argument
  the method does not take — past its positional parameters, or after the
  params object — rejects the returned promise with a `TypeError` before any
  request is sent. Only the first argument past the declared ones is
  checked (napi does not report how many were given), so one after an
  `undefined` / `null` there is not. An unknown key inside the params object
  stays code 1005 (see above).

In Node, a getter or Proxy trap that throws while an argument is read throws
its own error, synchronously. Only the client options and their nested
options have to be plain objects; a REST params object or a `subscribe()`
argument may be any object.

## Callback failures

An exception raised by your WebSocket callback or listener never crashes the
process and never closes the connection: later events and messages are still
delivered. It is not silent either:

- It is reported as an error with code **3004** (`CALLBACK_FAILED`,
  `source_kind` `client`) to your error callback — `error` in Node and
  Python, `OnError` / `onError` / `on_error` elsewhere.
- Reports are throttled, like `messagesDropped`: the first failure is
  reported at once; later ones at most once per second, each report counting
  the failures since the previous one. Failures after the last report are
  not reported on their own when they stop.
- If there is no error callback, or the error callback raises too, the
  failure is printed instead and nothing is re-reported (no recursion).

| Language | Report | Original exception | Printed with |
|---|---|---|---|
| Node.js | `error` event: `err.event` (event name, e.g. `'message'`), `err.count` | `err.cause` | `console.error` |
| Python | `error` callback: `WebSocketError` with `e.event` (e.g. `"message"`), `e.count` | `e.__cause__` | `sys.unraisablehook` |
| C# | `OnError(ErrorInfo)` | type, message, method and count in `message` | `Console.Error` |
| Go (`WithListener`) | `OnError(ErrorInfo)` | the panic's value, method and count in `Message` | the `log` package |
| Java | `onError(ErrorInfo)` | type, message, method and count in `message()` | `java.util.logging` |
| C++ | `on_error(ErrorInfo)` | `what()`, method and count in `message`; for a type not derived from `std::exception`, a fixed text instead of `what()` | stderr |

In Go a failure is a panic in a method of the listener. Without `WithListener`,
events arrive on the `Messages()` and `Errors()` channels, so there is no
callback to fail.

Node: a listener that returns a Promise is not awaited; a rejection is
reported like a throw. Python: `async def` callbacks are rejected by `on()`
with `TypeError` — use `async for` over `messages()` instead — and a callback
returning a coroutine is reported as a failure. A `BaseException` that is not
an `Exception` (`KeyboardInterrupt`, `SystemExit`) raised in a callback runs
on the SDK's thread and cannot reach your code: it is only printed through
`sys.unraisablehook`.

## Examples

**Node.js**

```js
try {
  await client.stock.intraday.quote('2330');
} catch (err) {
  if (err.sourceKind === 'rate_limit') {
    console.warn('throttled; retry after', err.headers['retry-after']);
  } else if (err.status !== null) {
    console.error(err.code, err.status, err.body);
  } else {
    console.error(err.code, err.message);
  }
}
```

**Python**

```python
from fugle_marketdata import MarketDataError

try:
    client.stock.intraday.quote("2330")
except MarketDataError as e:
    print(e.code, e.source_kind, e.status, e.body, e.headers.get("retry-after"))
```

**C#**

```csharp
try
{
    var quote = await client.Stock.Intraday.GetQuoteAsync("2330");
}
catch (MarketDataException ex)
{
    var info = ex.GetInfo();
    Console.WriteLine($"{info.Code} {info.SourceKind} {info.Status} {info.Body}");
}
```

**Go**

```go
quote, err := client.Stock().Intraday().GetQuote("2330", nil)
if info, ok := marketdata.ErrorInfoOf(err); ok { // import marketdata "github.com/fugle-dev/fugle-marketdata-go/v3"
    log.Println(info.Code, info.SourceKind, info.Status, info.Body)
}
```

**Java**

```java
try {
    client.stock().intraday().getQuote("2330");
} catch (FugleException e) {
    System.out.println(e.getCode() + " " + e.getSourceKind() + " " + e.getStatus() + " " + e.getBody());
}
```

**C++**

```cpp
namespace md = fugle::marketdata; // fugle_marketdata.hpp

try {
    rest.stock.intraday.quote("2330");
} catch (const md::Error &e) {
    std::cerr << e.info.code << ' ' << e.what() << ' ' << e.info.body.value_or("") << '\n';
}
```

**Rust**

```rust
if let Err(err) = client.stock().intraday().quote().symbol("2330").send() {
    let info = err.info();
    eprintln!("{} {} {:?} {:?}", info.code, info.source_kind, info.status, info.body);
}
```
