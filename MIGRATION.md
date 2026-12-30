# Migration Guide

There are two distinct migrations covered in this document:

1. **[Migrating from the legacy `fugle-marketdata` SDKs](#migrating-from-the-legacy-fugle-marketdata-sdks)** —
   you used the original `fugle-marketdata` (PyPI) or `@fugle/marketdata` (npm)
   packages and want to switch to this Rust-core based SDK.
2. **[Migrating from v0.2.x to v0.3.0](#migrating-from-v02x-to-v030)** — you
   already use this SDK and want to upgrade to the v0.3.0 options-object
   constructor API.

If you are coming from the old SDK, read section 1. If you already use this
package, jump to section 2.

## Per-release migration guides (Rust crates)

The Rust crates go from 0.9 straight to 3.0 and from then on carry the same
version number as every other package. C#, Go and C++ are offered from 3.0
(no 1.x or 2.x); the Go module path is
`github.com/fugle-dev/fugle-marketdata-go/v3`.

| Release | Guide | Headline |
|---|---|---|
| 0.9.0 | [MIGRATION-0.9.md](MIGRATION-0.9.md) | responses are passed through verbatim; typed response models leave the return path (**all languages**) |
| 0.8.0 | [MIGRATION-0.8.md](MIGRATION-0.8.md) | `base_url` reverses 0.6.0 (version segment now rejected); futopt streaming defaults to v1.1 with trial frames |
| 0.7.0 | [MIGRATION-0.7.md](MIGRATION-0.7.md) | dual-host REST/WebSocket endpoints |
| 0.6.0 | [MIGRATION-0.6.md](MIGRATION-0.6.md) | `base_url` required the version segment — **superseded by 0.8.0** |
| 0.5.0 | [MIGRATION-0.5.md](MIGRATION-0.5.md) | `SymbolSpec` → `Symbols`, typestate factory |
| 0.4.0 | [MIGRATION-0.4.md](MIGRATION-0.4.md) | reconnect default flip, graceful shutdown |
| 0.3.0 | [MIGRATION-0.3.md](MIGRATION-0.3.md) | sync-default + `tokio-comp` feature |

### Rust 0.9 to 3.0: a client's stream ends when the client is closed

`stream()` and `stream_receiver()` used to stay open until the client was
dropped. Now the stream ends once the client is closed for good and
everything queued has been read, on the sync and the async client: after
`disconnect()`, `shutdown_with_timeout()` or `force_close()`, a close no
reconnect follows, or an automatic reconnect that gave up. It does not end
when `connect()` or `reconnect()` fails, or while a reconnect is in progress.

- **A loop that reads the stream finishes by itself.** Breaking out of it on
  the last `Disconnected` or `ReconnectFailed` still works, but is no longer
  needed:

  ```rust
  let mut stream = client.stream();
  let reader = tokio::spawn(async move {
      while let Some(item) = stream.recv().await { /* ... */ }
  });
  // ...
  client.disconnect().await?;
  let _ = reader.await; // 0.9: never returned while `client` was alive
  ```

- **`None` / `Err` from the stream means "closed", not "dropped".** If your
  code took it for an error, check for it after `disconnect()` too. To stream
  again, create a new client: `connect()` on a closed one returns
  `ClientClosed` (2010), as before.
- **Keep the async client while you need its connection.** Dropping
  `aio::WebSocketClient` now closes the connection at once and stops
  reconnecting. Code that kept only the stream, and let the client go out of
  scope, stops receiving. To close gracefully, call `disconnect()` before
  dropping it.
- **The sync `connect()` returns `ConnectionAborted` (2010)** when another
  thread calls `disconnect()` or `force_close()` meanwhile. It could return
  `Ok`. A `connect()` waiting for authentication returns once the server
  answers or `auth_timeout` elapses, and its socket stays open until then.

### Rust 0.9 to 3.0: `RetryPolicy` is removed

`RetryPolicy` and `RestClient::with_retry` are gone
([#472](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/472)); no
other language had them. Without them the client behaves as it did with no
policy installed. To keep retrying, wrap the request yourself and let
`MarketDataError::is_retryable()` decide, as `RetryPolicy` did:

```rust
fn retry<T>(
    attempts: u32,
    mut request: impl FnMut() -> Result<T, MarketDataError>,
) -> Result<T, MarketDataError> {
    let mut delay = Duration::from_millis(100);
    for _ in 1..attempts {
        match request() {
            Err(e) if e.is_retryable() => std::thread::sleep(delay),
            done => return done,
        }
        delay = (delay * 2).min(Duration::from_secs(2));
    }
    request()
}

// Before: RestClient::new(auth).with_retry(RetryPolicy::conservative())
let quote = retry(3, || client.stock().intraday().quote().symbol("2330").send())?;
```

`RetryPolicy::aggressive()` was 5 attempts, starting at 250 ms, at most 10 s
apart. It also added a random delay to each wait; add one if many clients
retry at the same time.

---

## Refused subscriptions: `requestId` and error 3007

Every `subscribe` the SDK sends now carries a `requestId`
([#624](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/624)), and the
Fugle server echoes it (checked on 2026-12-30). **3.0.0 therefore removes a
subscription that is refused at the account's limit and was never confirmed, and
reports error 3007**; so does an installed 3.0.0-rc.27, without an upgrade. One
that was confirmed before, or that may have taken effect, is kept. With a server
that does not echo it, the SDK keeps every refused subscription and asks for it
again on every reconnect.

- The `subscribed` and `error` messages that answer a subscribe carry
  `requestId` at the top level when the server echoes it. Code that compares
  whole messages, or parses them with a schema that rejects unknown fields, must
  accept it. Ids starting `fm:` are reserved for the SDK.
- A subscription refused at the account's limit (`error` 1001) that the server
  never confirmed is removed: it is no longer listed, and is not asked for
  again after a reconnect. Subscribe again once there is room. This includes
  subscriptions made before `connect()` or while disconnected.
- The `error` callback receives a new code, 3007, along with the server's 1001
  message. Its message names the subscriptions removed and kept; do not rely on
  its wording.

See [configuration](docs/configuration.md#subscriptions-after-a-reconnect).

---

## Rust sync `WebSocketClient`, from 3.0.0-rc.25 or earlier: a connection lost while authenticating

A connection that fails while the sync client waits to be authenticated now has
the same error as on the async client
([#564](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/564)). It
applies to `connect()` and to the `Error` event of a failed reconnect attempt.
The async client and the other languages do not change.

| | Before | Now |
|---|---|---|
| The connection is lost: reset, or ended without a Close frame, or the credentials cannot be sent | `ConnectionError` (2001), `Network`, retryable | `WebSocketError` (3002), `Network`, retryable |
| The server sends an invalid or oversized WebSocket frame | `ConnectionError` (2001), `Network`, retryable | `WebSocketError` (3002), `Protocol`, not retryable |
| The server sends a Close frame | 2001, or 2012 at the connection limit | the same |

- Code that compares the code with 2001, or matches `ConnectionError`, to catch
  a lost connection needs 3002 / `WebSocketError` as well.
- If your own retry around `connect()` relies on `is_retryable()`, it stops at
  the second row. Automatic reconnect does not use it and retries as before.

## WebSocket `source_kind`, from 3.0.0-rc.25 or earlier: a connection that ends without a Close frame

When the server ends a WebSocket connection without a Close frame, or before it
has answered the WebSocket upgrade, the error is now classified as a network
failure ([#580](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/580)).
A connection that is reset, or a `wss` one cut off without the TLS
`close_notify`, already was. It applies to all languages: to the `error` event,
and to `connect()` when it fails during the upgrade or while it waits to be
authenticated.

| | Before | Now |
|---|---|---|
| Code | 3002 | 3002 |
| `source_kind` (`sourceKind`, `SourceKind`) | `protocol` | `network` |
| Rust: `WebSocketErrorKind` | `Protocol` | `Io` |
| Rust: `is_retryable()` | `false` | `true` |

- Code that stops on `protocol`, or when `is_retryable()` is `false`, now retries
  here. Limit the attempts and wait between them, as for other network errors.
- Code that treated `protocol` as a lost connection needs `network`. Still
  `protocol`: an invalid or oversized frame, and an invalid answer to the
  WebSocket upgrade.
- Code that matches the message: where `connect()` or a reconnect attempt fails
  it now has `(Io)` and `transport error` where it had `(Protocol)` and
  `protocol violation`.
  `Connection reset without closing handshake`, or `Handshake not finished`
  during the upgrade, stays.
- Automatic reconnect does not use this value and does not change.
- On the sync Rust client, a connection lost while authenticating, in `connect()`
  or in a reconnect attempt, was already `Network` and retryable; only its
  [code](#rust-sync-websocketclient-from-300-rc25-or-earlier-a-connection-lost-while-authenticating)
  changes.

## WebSocket `ping()`, from 3.0.0-rc.25 or earlier: an error while reconnecting

In Python, C#, Go, Java, C++ and on the async Rust client, `ping()` and the
`subscriptions()` query fail with code 2001 while an automatic reconnect is in
progress, as does `send()` in Rust. They reported success, but nothing was sent
([#573](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/573)).

- Code that calls `ping()` on a timer has to handle 2001: skip that ping, the
  client is already reconnecting.
- `subscribe()` and `unsubscribe()` do not change: they succeed, and the next
  connection asks for the subscriptions as they stand then.

## TLS certificate errors: from 3.0.0-rc.20 or earlier

**A rejected server certificate has its own code**
([#456](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/456)):
2013 (`TLS_CERTIFICATE`), with `source_kind` `auth`.

| | Before | Now |
|---|---|---|
| REST | 2001, `network` | 2013, `auth` |
| WebSocket `connect()` and `error` events | 3002, `network` | 2013, `auth` |

- Code that compares `code` with 2001 or 3002 to catch it needs 2013 as well.
  `except` / `catch` clauses keep working: the exception classes and variants
  are the same.
- Rust `is_retryable()` is false for it. Automatic reconnect still retries.
- Rust: match `MarketDataError::TlsCertificate { .. }` for REST (was
  `ConnectionError`) and `WebSocketErrorKind::TlsCertificate` for WebSocket
  (was `Io`).

**A custom root CA must be PEM**
([#459](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/459)).
A file without a PEM certificate used to be ignored; it is now a configuration
error (1004), when a REST client is created and on a WebSocket client's
`connect()`. Convert a DER file:

```bash
openssl x509 -inform der -in a.cer -out a.pem
```

For a root CA the SDK cannot use, a malformed PEM included:

- Python: `RestClient(...)` raises `ConfigError`, which is not a `ValueError`;
  change an `except ValueError` around it.
- Node: `connect()` rejects with 1004 instead of 2010, after an `error` event.
- Rust: the sync `WebSocketClient` returns `ConfigError` from `connect()`;
  creating it used to panic.

## REST timeout: from 3.0.0-rc.20 or earlier

A REST request may now take 30 seconds in all
([#444](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/444)). It
used to be 30 seconds for each phase: connect, send, wait for the response,
read the body.

- A request that took longer in total and still succeeded, such as a large
  response over a slow connection, now fails with a `TimeoutError` (3001).
  Raise the limit, or ask for less at a time.
- A request can no longer go on past the limit while the host name is looked
  up, through several redirects, or in the automatic resend.

To allow two minutes:

| Language | |
|---|---|
| Python | `RestClient(api_key="...", request_timeout_ms=120000)` |
| Node | `new RestClient({ apiKey: '...', requestTimeoutMs: 120000 })` |
| C# | `new RestClientOptions { ApiKey = "...", RequestTimeoutMs = 120000 }` |
| Go | `marketdata.WithRequestTimeout(2 * time.Minute)` |
| Java | `.requestTimeout(Duration.ofMinutes(2))` on the builder |
| C++ | `new_rest_client_with_options({.api_key = "..."}, {.request_timeout_ms = 120000})` |
| Rust | `RestClient::new(auth).with_request_timeout(Duration::from_secs(120))?` |

With a custom root CA or certificate checks off, Go and Java set the timeout
with `NewRestClientWithOptions` / `MarketdataUniffi.newRestClientWithOptions`:
the `…AndTls` functions have no parameter for it and keep the 30 seconds
([Go](bindings/go/README.md#advanced-custom-tls--self-signed-servers),
[Java](bindings/java/README.md#advanced-custom-tls--self-signed-servers)).

See [REST Request Timeout](docs/configuration.md#rest-request-timeout).

---

## Migrating from the legacy `fugle-marketdata` SDKs

This SDK aims to be a near drop-in replacement for the original Fugle market
data SDKs:

- **`fugle-marketdata`** (PyPI, 2.x) — pure-Python implementation
- **`@fugle/marketdata`** (npm, 1.x) — pure-JS implementation

This guide compares 3.0 with 2.8.0 / 1.8.0, the latest 2.x / 1.x releases
when it was written. A later 2.8.x / 1.8.x release does not change the
comparison.

The biggest change is that this SDK is built on a shared **Rust core** with
PyO3 + napi-rs bindings, so you get a single behaviour across languages and
significantly better runtime performance. The public API has been kept as
close as practical to the legacy SDKs — most call sites compile/run without
modification.

### The five changes most upgrades run into

**Python: `TypeError: the JSON object must be str, bytes or bytearray, not dict`?**
Your `message` callback calls `json.loads` on what is now a `dict`. Change
`on("message", handler)` to `on("raw_message", handler)` and the handler runs
unchanged ([§3](#3-python-websocket-message-event-delivers-a-parsed-dict)).

| | Python 2.x → 3.0 | Node 1.x → 3.0 |
|---|---|---|
| 1. Auto-reconnect is on | Your own `disconnect()` + `connect()` recovery code loops with it; keep one ([§5](#5-auto-reconnect-is-on-by-default)) | Same; a `disconnect` handler that only calls `connect()` keeps working ([§5](#5-auto-reconnect-is-on-by-default), [§11](#11-node-websocket-connect-rejects-while-already-connected-and-waits-during-a-reconnect)) |
| 2. Errors look different | `str(e)` is just the message; a missing credential raises `ConfigError`, not `TypeError` ([§6](#6-python-exception-hierarchy-is-finer-grained), [§20](#20-python-smaller-differences-from-2x)) | REST rejects on HTTP 4xx/5xx instead of resolving the error body ([§8](#8-node-rest-rejects-on-http-errors-instead-of-resolving-the-error-body)) |
| 3. Messages | The `message` callback gets a `dict`; `raw_message` gets the `str` ([§3](#3-python-websocket-message-event-delivers-a-parsed-dict)) | Unchanged strings, but a slow listener now loses messages past about 8192 unread by default (`messageBuffer`, 4096, plus a second buffer of the same size; [defaults](#defaults-that-changed)) |
| 4. Slow callbacks drop data | Callbacks share one thread; one that blocks makes the queue overflow ([§15](#15-python-websocket-callbacks-run-one-at-a-time-on-one-thread)) | See row 3: `messageOverflow: 'unbounded'` drops nothing in the SDK (1.x did not drop either, but a listener that fell behind left the backlog on the server, which drops what does not fit, without telling the client) |
| 5. Health check | `HealthCheckConfig` keeps its name, not its fields; detection is on by default ([drop-in table](#drop-in-compatible-no-changes-needed)) | `healthCheck.pingInterval` / `maxMissedPongs` are ignored with a warning; detection is on by default |

If you set a custom `base_url` / `baseUrl` on Python 2.4 or Node 1.4, it
must lose its `/v1.0`: see [§22](#22-from-python-24--node-14-base_url-no-longer-includes-v10).

Every other difference is below: the drop-in table lists what keeps working,
the numbered sections what does not, and
[Defaults that changed](#defaults-that-changed) what behaves differently
without any code change.

### Not ready to upgrade: keep 2.x / 1.x

From the 3.0.0 release on, an install without a version limit takes 3.x on every
[supported platform](#supported-platforms) (npm: on any platform). If your code
stops working after one, go back to the latest 2.x / 1.x, and stay there until
you have made the changes in this guide:

```bash
pip install "fugle-marketdata<3"        # requirements.txt: fugle-marketdata<3
npm install "@fugle/marketdata@<3"      # writes ^1.8.0 to package.json
```

If you were on an older release, such as 2.4 / 1.4, install that exact version
instead (`fugle-marketdata==2.4.1`, `@fugle/marketdata@1.4.2`): the latest one
has [changes of its own](#22-from-python-24--node-14-base_url-no-longer-includes-v10).

Both stay installable, but get security and critical fixes only, for 6 months
after 3.0.0 ([support policy](docs/support-policy.md#legacy-sdks-python-2x-nodejs-1x)).

### Supported platforms

The legacy SDKs are pure Python / pure JS and install anywhere; this SDK ships
native code for Linux (glibc and musl) x86_64/aarch64, macOS x86_64/arm64 and
Windows x64 only, and requires Python 3.8+ / Node.js 18+. On other platforms
(armv7, Windows arm64, 32-bit Windows, Python 3.7) pip keeps installing 2.x,
while npm installs 3.x and fails at `require`. Pin `fugle-marketdata<3` or
`@fugle/marketdata@<3` there; see
[Unsupported platforms](docs/INSTALL.md#unsupported-platforms).

1.x also ran outside Node (it used `isomorphic-fetch` and `isomorphic-ws`).
3.x is a native Node module: it does not run in a browser, in a front-end
bundle (webpack, Vite) or in an Electron renderer process; Deno and Bun are
not tested, and it is not known whether it works there. Keep
`@fugle/marketdata@<3` in those environments.

2.x installed `requests`, `websocket-client`, `pyee` and `orjson` with it;
3.x depends on nothing. Code that imports one of them without declaring it
fails in a fresh environment: add it to your own requirements.

### Drop-in compatible (no changes needed)

The following old-SDK shapes were intentionally restored so you do **not** have
to rewrite call sites:

| Capability | Legacy shape (still works) |
|---|---|
| Top-level imports | `RestClient`, `WebSocketClient`, `HealthCheckConfig` |
| Constructor (Py) | `RestClient(api_key=...)`, `WebSocketClient(api_key=...)` |
| Constructor (Node) | `new RestClient({ apiKey })`, `new WebSocketClient({ apiKey })` |
| Auth methods | `apiKey` / `bearerToken` / `sdkToken` (exactly one required) |
| REST namespaces | `client.stock.{intraday,historical,snapshot,technical,ownership}` plus `corporate_actions` (Python) / `corporateActions` (Node), `client.futopt.{intraday,historical}` |
| `stock.intraday.tickers(type=...)` | ✅ restored — was missing in early Rust SDK |
| `futopt.intraday.tickers(type=...)` | ✅ restored |
| `futopt.intraday.products(type=...)` | ✅ restored on Python (Node already had it) |
| Node REST object params, e.g. `quote({ symbol: '2330', type: 'oddlot' })` | ✅ every REST method; keys other than `symbol` / `market` are checked against the endpoint's parameter list and sent under the API's names — an unknown key rejects (see [§4](#4-node-rest-methods-also-take-positional-args)) |
| Python REST kwargs in the API's spelling, e.g. `trades(symbol="2330", limit=5, isTrial=True)`, `ticker(symbol="2330", type="oddlot")`, `sma(..., from_="2024-01-01", to="2024-02-01")` | ✅ every REST method; an unknown keyword raises `TypeError` (see [§2](#2-python-rest-keywords-are-checked-and-the-legacy-spellings-work)) |
| `quote(..., oddLot=true)` (Node REST) | ✅ second positional arg `quote(symbol, oddLot?)` |
| WebSocket `subscribe({ channel, symbol })` | ✅ |
| WebSocket `subscribe({ channel, symbols: [...] })` | ✅ batch supported |
| WebSocket `unsubscribe({ id })` / `unsubscribe({ ids: [...] })` | ✅ |
| WebSocket `on('authenticated', cb)` / `on('unauthenticated', cb)` | ✅ restored, each with its legacy argument: the server's `data` object (Node, as 1.x); the whole frame as a dict, `{"event": "authenticated", "data": {...}}` / `{"event": "error", "code": 1000, "data": {...}}` (Python, as 2.x) |
| Node WebSocket listener arguments: `connect()`, `disconnect({ code, reason })` (3.0 adds `intent` and `willReconnect`) | ✅ plain arguments/objects, no JSON strings to parse — see [§12](#12-node-websocket-events-match-1x) |
| Node `connect()` resolves with the server's `data`; rejected credentials fire `unauthenticated(data)` and reject | ⚠️ `e.message` is the same text, but the rejection is an `Error` with `code` 2002, no longer the `data` object — see [§12](#12-node-websocket-events-match-1x) |
| WebSocket `ping({ state })` (Node) / `ping(state?)` | ✅ Node sends the object as the frame's `data`; a string still works. Python takes a `str` only: 2.x sent any JSON value, 3.0 raises `TypeError` for a dict or number |
| Node `client.stock.baseUrl` / `client.futopt.baseUrl` | ✅ the request prefix with the product segment, e.g. `https://api.fugle.tw/marketdata/v1.0/stock`, as in 1.x; `client.baseUrl` (new) is the prefix without it |
| Python `ws.stock` / `ws.futopt` read again for each call (`ws.stock.on(...)`, `ws.stock.connect()`, `ws.stock.subscribe(...)`) | ✅ each property returns the same client every time, as 2.x's factory did (see [§19](#19-the-legacy-clients-plumbing-is-gone-get_client-request-options)) |
| Python `rest.stock.base_url` / `rest.futopt.base_url` | ✅ includes the product segment, e.g. `https://api.fugle.tw/marketdata/v1.0/stock`, as in 2.x; `rest.base_url` is the value without it |
| WebSocket `ws.stock.url` / `ws.futopt.url` | ✅ the resolved endpoint, e.g. `wss://api.fugle.tw/marketdata/v1.1/futopt/streaming`; reflects `base_url` / `baseUrl` and `version`, readable before `connect()` |
| Node `on()` chaining: `ws.stock.on('message', cb).subscribe({ ... })` | ✅ `on()` returns the client it was called on |
| Node listeners as on the 1.x `EventEmitter`: several per event, `once`, `off` / `removeListener`, `removeAllListeners`, `listenerCount`, `addListener` | ✅ every listener of an event is called, in registration order, with `this` set to the client — see [§12](#12-node-websocket-events-match-1x) |
| Node `ws.stock.connect().then(...)` with no `.catch`, as in the 1.x README | ✅ with an `error` listener, a failed connection does not end the process — see [§12](#12-node-websocket-events-match-1x) |
| Python `HTTP_PROXY` / `HTTPS_PROXY` / `NO_PROXY` | ✅ used by REST and WebSocket, for `http://` proxies ([differences](#defaults-that-changed), [Proxy](docs/configuration.md#proxy)) |
| WebSocket `subscriptions()` (server query) | ✅ — sends `{event:"subscriptions"}`; reply arrives via `message` callback |
| Python `except FugleAPIError:` | ✅ aliased to `MarketDataError` so legacy try/except blocks keep working; `str(e)` is the message, in a different format from 2.x (see [§6](#6-python-exception-hierarchy-is-finer-grained)) |
| Python `ws.stock.off(event, listener)` | ✅ removes every registration `==` to `listener` (one not registered is ignored); `off(event)` removes every callback for the event. 2.x documented this call but it raised `AttributeError` |
| Python `ws.stock.on(event, f)` twice with the same `f` | ✅ registered once, as in 2.x: `f` runs once per event |
| Python WebSocket `error` callback `on_error(err)` | ✅ one argument as in 2.x, now a `WebSocketError` (2.x passed the websocket-client exception); `str(err)` is its message |
| `HealthCheckConfig` (Py) / `healthCheck` (JS) | ⚠️ the class/option is kept, the old fields are not: `ping_interval` / `pingInterval` and `max_missed_pongs` / `maxMissedPongs` do not exist (both ignore them and warn: Node with a process warning once per process, Python with a `FugleHealthCheckWarning` — a `UserWarning`, shown once per calling line under the default warning filters; both carry code `FUGLE_HEALTH_CHECK_LEGACY_OPTIONS`. Python also keeps 2.x's positional order, `HealthCheckConfig(enabled, ping_interval, max_missed_pongs)`). Detection is on by default (35 s); to have the SDK ping a silent connection, use `probe_enabled` + `idle_probe_after_ms` (Py) / `probeEnabled` + `idleProbeAfterMs` (JS) — see [configuration](docs/configuration.md#healthcheckconfig--healthcheckoptions) |

### Defaults that changed

Code that passes none of these options gets different behaviour:

| Setting | Legacy | 3.0 default | To get the legacy behaviour |
|---|---|---|---|
| Auto-reconnect | none | on, no attempt limit, 1 s doubling to 60 s ([§5](#5-auto-reconnect-is-on-by-default)) | `ReconnectConfig.disabled()` / `reconnect: { enabled: false }` |
| Health check | off (2.x / 1.x pinged only when enabled) | on: no inbound frame for 35 s closes the connection, then auto-reconnect | `HealthCheckConfig(enabled=False)` / `healthCheck: { enabled: false }` |
| Unread message queue | none in the client (2.x ran callbacks on the socket's reader thread; 1.x: plain `EventEmitter`). Nothing was dropped there, but a callback that fell behind left the backlog in TCP buffers and on the server, which drops new messages once its per-connection send queue is full, without telling the client | `drop_newest` / `'dropNewest'`: past 4096 unread messages new ones are dropped in the client, counted, and reported with `messages_dropped` / `messagesDropped`. `drop_oldest` / `'dropOldest'` and a max age (`message_max_age_ms` / `messageMaxAgeMs`) bound how far behind you fall instead. Python callbacks drop at 4096; Node `message` listeners and Python's `messages()` iterator hold up to `message_buffer` more on their side first, so they drop at about 8192 ([details](docs/configuration.md#receiving-messages-and-backpressure)) | `message_overflow="unbounded"` / `messageOverflow: 'unbounded'` keeps everything in the client |
| Auth timeout | Python 5 s (`Exception('authentication timeout')`); Node none (`connect()` could stay pending) | 10 s, then `TimeoutError` / an `Error` with code 3001 | Python `auth_timeout_ms=5000`; Node cannot turn it off, raise `authTimeoutMs` |
| REST request timeout | none | 30 s in all, from the call to the last byte ([§7](#7-rest-has-a-default-request-timeout)) | — |
| Proxy environment variables (`HTTP_PROXY`, `HTTPS_PROXY`, `NO_PROXY`) | Python: used by REST and WebSocket. Node: ignored | used by both, read once per process. Loopback addresses never go through the proxy; `ALL_PROXY` and the operating system's proxy settings are not read; `http://` and `ws://` targets are tunnelled with `CONNECT` too ([Proxy](docs/configuration.md#proxy)) | Node: `NO_PROXY=.fugle.tw` connects directly |

### Breaking changes you need to adapt

These are the differences this SDK does **not** paper over. They are limited
on purpose — either because the new behaviour is materially better, or because
hiding them would mask real bugs in legacy code.

#### 1. Python REST methods: sync by default, `_async` siblings available

The legacy `fugle-marketdata` Python SDK is fully synchronous (`requests.get`
under the hood). This SDK matches that default — bare `quote()` calls
return a dict directly, just like the legacy SDK — and additionally exposes
an `_async` sibling for every REST method so asyncio-based applications can
avoid blocking the event loop.

```python
# Legacy fugle-marketdata (still works verbatim)
quote = client.stock.intraday.quote(symbol="2330")

# This SDK — sync default (drop-in replacement)
quote = client.stock.intraday.quote("2330")

# This SDK — async sibling for asyncio apps
quote = await client.stock.intraday.quote_async("2330")
```

Every REST method `name` has a `name_async` sibling taking the same
arguments (`quote_async`, `etf_holdings_async`, `daily_async`, ...).

**From an earlier 3.0 release candidate only**: these methods and the WebSocket
`*_async` ones (`connect_async`, `disconnect_async`, `subscribe_async`,
`unsubscribe_async`, `measure_latency_async`) return a coroutine instead of an
`asyncio.Future`. 2.x had none of them. `asyncio.create_task()`, `TaskGroup.create_task()` and
`asyncio.run()` now take them; `await`, `asyncio.gather()` and
`asyncio.wait_for()` need no change. The differences:

- **A call without `await` does nothing.** It used to send the request; now
  Python only issues `RuntimeWarning: coroutine '...' was never awaited`.
  Check `subscribe_async()`, which then subscribes to nothing, and
  `disconnect_async()`, which then leaves the connection open:

```python
# Before: closed the connection. Now: does nothing
ws.stock.disconnect_async()

# Now
await ws.stock.disconnect_async()
# or, to go on meanwhile (keep a reference to the task)
closing = asyncio.create_task(ws.stock.disconnect_async())
```

- **A task starts at the next turn of the event loop**, not where it is
  created. To have requests under way while your code does something else,
  create tasks and then `await` something. The exception is a loop with
  `asyncio.eager_task_factory` (Python 3.12 and later), where
  `asyncio.create_task()` sends the request at once.
- **Cancelled before it has started, a call does nothing.**
  `asyncio.wait_for(ws.stock.disconnect_async(), 0)` leaves the connection
  open. Cancelling a call that has started is as before: a REST request has
  been sent, and `disconnect_async()` still closes the connection.
- **Cancelled just as it completes, a call can lose its result**, as any
  asyncio task can: `task.cancel()` returns True and awaiting the task raises
  `CancelledError`, where a future that was done kept its result. A
  `connect_async()` cancelled at that moment leaves the connection open: call
  `disconnect_async()` after cancelling one.
- **A coroutine is not a future.** `add_done_callback()`, `done()`, `result()`
  and `cancel()` are methods of the task `asyncio.create_task()` returns. It
  can be awaited only once, and `asyncio.wait()` takes only tasks from Python
  3.11 on.
- **No event loop is needed to make the call**, only to await it. In a
  callback, a bare `ws.stock.disconnect_async()` therefore no longer raises
  `RuntimeError: no running event loop`; it does nothing. Call `disconnect()`
  there, or `asyncio.run(ws.stock.disconnect_async())`. Wrong
  arguments still raise from the call itself, and an unknown channel in
  `subscribe_async()` still when it is awaited.
- In type annotations, replace `asyncio.Future[T]` with
  `Coroutine[Any, Any, T]`.

`messages().__anext__()` still returns an awaitable that is not a coroutine
([§17](#17-from-an-earlier-30-release-candidate-only-a-python-messages__anext__-awaitable-can-already-be-done)).

#### 2. Python REST: keywords are checked, and the legacy spellings work

Legacy Python passes everything as kwargs and forwards extra `**params` to
the query string verbatim. This SDK names every query parameter of every
endpoint (the list follows developer.fugle.tw) and accepts
each one under three spellings: the API's own name as the legacy SDK and
developer.fugle.tw use it (`isTrial`, `contractType`, `from` / `to`,
`type="oddlot"`, `session="afterhours"`), the legacy `from_` alias for the
reserved word, and this SDK's snake_case keyword (`is_trial`, `from_date`,
`odd_lot=True`). The path symbol may be positional or `symbol=`.

```python
# Legacy — still works
client.stock.historical.candles(symbol="2330", from_="2024-01-01", to="2024-02-01")
client.stock.intraday.trades(symbol="2330", limit=5, isTrial=True)
client.stock.intraday.ticker(symbol="2330", type="oddlot")

# This SDK's spelling
client.stock.historical.candles("2330", from_date="2024-01-01", to_date="2024-02-01")
client.stock.intraday.trades("2330", limit=5, is_trial=True)
client.stock.intraday.ticker("2330", odd_lot=True)
```

Two differences from the legacy pass-through, both on purpose:

- A keyword the endpoint does not take raises `TypeError` naming the
  accepted ones, instead of being sent (and, on most endpoints, ignored by
  the server). A typo in a legacy call site that used to return unfiltered
  data now fails at the call.
- One parameter given under two spellings (`from_` and `from_date`) raises
  `TypeError` rather than one being picked.

Type checkers (mypy, pyright) only know the snake_case keywords; the other
spellings are a runtime compatibility layer.

Values are checked by type too, where 2.x sent whatever it got through
`urlencode`: `timeframe` must be a `str` (`timeframe=5` raises `TypeError`;
write `"5"`) and `limit` / `offset` an `int` (`limit="5"` raises). The ones
2.x code is most likely to trip on: `symbol` must be a `str` (`symbol=2330`
raises), and so must `contractMonth`; a date is a `'YYYY-MM-DD'` `str` or a
`datetime.date`, but a `datetime.datetime` raises (pass its `.date()`); numbers
such as `period`, `fast` or `gt` must not be strings; `isTrial=1` is not a `bool`.

#### 2a. Python WebSocket `subscribe` / `unsubscribe` accept dict OR positional

Both call shapes work — pass a dict (legacy SDK style) or use positional /
kwarg arguments (this SDK's original style).

```python
# Legacy SDK style — dict (works verbatim)
ws.stock.subscribe({"channel": "trades", "symbol": "2330"})
ws.stock.subscribe({"channel": "trades", "symbols": ["2330", "2317"]})
ws.stock.subscribe({"channel": "candles", "symbol": "2330", "oddLot": True})

# Positional / kwargs style — also supported
ws.stock.subscribe("trades", "2330")
ws.stock.subscribe("trades", symbols=["2330", "2317"])
ws.stock.subscribe("candles", "2330", odd_lot=True)

# Same dual shape for unsubscribe
ws.stock.unsubscribe({"id": "abc123"})
ws.stock.unsubscribe({"ids": ["abc123", "def456"]})
ws.stock.unsubscribe("abc123")
```

The dict is the whole call, as in the legacy `subscribe(params)`: passing
`symbol` / `symbols` / `odd_lot` (futopt `after_hours`) next to it, or `ids=`
next to an unsubscribe dict, raises `TypeError` instead of being ignored.
The dict takes `channel`, `symbol` / `symbols` and the session flag, spelled
`oddLot`, `odd_lot` or `intradayOddLot` (the server's and Node's name) for
stock and `afterHours` / `after_hours` for futopt; give one spelling. Any
other key — the other product's flag included, such as `afterHours` on the
stock client — or a flag that is not a boolean raises `TypeError` naming the
accepted keys; legacy code that passed such a key got data it did not ask
for. A key set to `None` counts as not given. An unsubscribe dict without
`channel` takes only `id` / `ids`.

#### 3. Python WebSocket `message` event delivers a parsed dict

In the legacy Python SDK, the `message` event hands you the raw JSON `str`
and you call `json.loads` yourself. This SDK delivers the **already-parsed
dict** directly.

```python
# Legacy
def on_message(msg):
    payload = json.loads(msg)
    print(payload["event"], payload.get("data"))

# This SDK
def on_message(msg):  # msg is already a dict
    print(msg["event"], msg.get("data"))
```

To keep the legacy pattern, or to skip the dict altogether, register
`raw_message` instead: it delivers each message as the `str` the server
sent, and `json.loads` of it equals the dict `message` gets.

```python
def on_message(msg):  # legacy handler, unchanged
    payload = json.loads(msg)
    print(payload["event"], payload.get("data"))

ws.stock.on("raw_message", on_message)
```

With only `raw_message` callbacks the SDK builds no dict. For iteration,
`ws.stock.messages(raw=True)` yields the same strings (`for` and
`async for`). `message` itself is unchanged and keeps delivering dicts.

This is intentionally asymmetric with the JS binding (which still emits raw
strings) — the JS side preserves the legacy `JSON.parse(msg)` pattern, while
the Python side leans into native dict ergonomics. If you have a shared
test/lint that asserts both behave identically, you will need to special-case
the language.

#### 4. Node REST methods also take positional args

The legacy `@fugle/marketdata` Node SDK takes a single object param for every
REST method, and that shape still works: the path param (`symbol`, or
`market` for `stock.snapshot.*`) goes into the path and every other key is
sent as a query param under the API's name, so any param in the API docs is
reachable. This SDK additionally accepts positional arguments.

```javascript
// Legacy — still works
const quote = await rest.stock.intraday.quote({ symbol: '2330', type: 'oddlot' });
const trades = await rest.stock.intraday.trades({ symbol: '2330', limit: 5 });

// Positional
const quote = await rest.stock.intraday.quote('2330', true);  // odd lot
const candles = await rest.stock.intraday.candles('2330', '5');
```

The positional form only covers the most common params (for example,
`trades` has no positional `limit`); use the object form for the rest.

Differences from the legacy object form:

- **A key the endpoint does not take rejects** (`code: 1005`) with the
  accepted keys in the message, instead of being forwarded. The legacy SDK
  forwarded everything; on most endpoints the server ignored an unknown key,
  so a typo returned unfiltered data. (On `capitalChanges` /
  `listingApplicants` the server already answered 400.) The `Rest*Params`
  TypeScript types list exactly the accepted keys, so a typo is also a
  compile error.
- The snake_case spellings (`is_trial`, `odd_lot`) are accepted as aliases of
  the API names; one parameter under two spellings rejects.
- A key set to `null` is dropped, like `undefined`. The legacy SDK sent it as
  a bare key with no value (`?offset`).
- Query params are not sent in any particular order (the legacy SDK sorted
  them alphabetically). The server does not depend on the order.

#### 5. Auto-reconnect is on by default

The legacy SDKs do not have any auto-reconnect — when the WebSocket drops you
get a `disconnect` event and that is it. This SDK **reconnects by default**:
after an unexpected drop it retries with exponential backoff (1 s doubling up
to 60 s, each wait minus 0–50% random jitter) **without an attempt limit**, and subscribes again once it is back.
Each attempt emits a `reconnect` event with its number. Only a normal closure
by the server (code 1000) and rejected credentials end the connection for
good; every other close reconnects (#201). See
[Giving up](docs/configuration.md#reconnectconfig--reconnectoptions) in the
configuration reference for the full list.

If your code reconnects on its own from a `disconnect` handler — calling
`connect()` and then subscribing again — it keeps working (#230). A
`connect()` made while an automatic reconnect is in progress opens no
connection of its own: it waits for that reconnect and resolves once the
connection is back and the stored subscriptions have been re-sent. It fails
if the reconnect does not come back: code 2010 when `disconnect()` is
called, code 3005 when the attempts run out, and, when the credentials are
rejected, code 2002 (`AuthError` in Python). The
`subscribe()` calls that follow repeat subscriptions the SDK has already
re-sent, which is harmless: the SDK and the server both keep one entry per
channel and symbol, so nothing is delivered twice and no extra subscription
quota is used. The one visible effect is when the quota is exactly full: the
server may answer the repeated subscribe with an `error` message of code 1001,
depending on its version, and the subscription stays active. (1.x code that subscribes in an
`authenticated` handler already repeats them the same way on every
reconnect.)

**Pick one: your own reconnect code, or auto-reconnect — not both.** The
common 2.x recovery code *closes* the connection before opening a new one —
a `disconnect` handler that sets a flag, and a background thread that then
calls `disconnect()` and `connect()`. With auto-reconnect on, that turns
into an endless reconnect loop (#226):

1. The connection drops; the SDK emits `disconnect`, your flag is set, and
   the SDK reconnects within a second or two.
2. Your thread wakes up later and calls `disconnect()` on the connection
   the SDK has just restored. Closing it emits `disconnect` again (a close
   you ask for emits `disconnect`, as it did in 2.x), which sets your flag
   again, and `connect()` opens a new connection.
3. Repeat forever: each round is a full login — 18 in 40 seconds in the
   report on #226. Messages keep flowing, so nothing looks wrong on your
   side.

2.x never looped because by the time your thread ran, the connection was
already dead. Choose one of these:

- **Remove your reconnect code** and let the SDK reconnect. It subscribes
  again by itself; listen for `reconnect` / `authenticated` if you need to
  know.
- **Or turn auto-reconnect off** and keep your own:
  `ReconnectConfig.disabled()` (Python), `reconnect: { enabled: false }`
  (Node), `enabled = false` in the reconnect config (C#, Go, Java, C++).
  Check how it retries: an attempt that cannot connect emits `error` but no
  `disconnect`, so code that only calls `connect()` from the `disconnect`
  handler stops after one failed attempt. Retry from the exception or
  rejection of `connect()` instead
  ([§20](#20-python-smaller-differences-from-2x),
  [§21](#21-node-smaller-differences-from-1x)).

**Telling a drop the SDK recovers from apart from the end** (#293). Don't
work it out from the close code — core reconnects after most codes,
4xxx included (#201). Ask the SDK: Node's `disconnect` event carries
`willReconnect` (and `intent`: `'client'`, `'server'` or `'network'`);
in Python read `ws.stock.last_disconnect` in your handler; in C#, Java and
C++ it is the `will_reconnect` argument of `on_disconnected`, and
`last_disconnect()` has the rest; with Go's `StreamingClient`, `Messages()`
is closed when the connection is over and `LastDisconnect()` says why (read
it before `Close()`). When `willReconnect` is false the
connection is over; when it is true a `reconnect` follows. A reconnect that
gives up ends with `error` 3005, not another `disconnect`.

```javascript
ws.stock.on('disconnect', ({ code, reason, intent, willReconnect }) => {
  if (!willReconnect) console.log('connection over:', intent, code, reason);
});
```

```python
def on_disconnect(code, reason):
    info = ws.stock.last_disconnect  # the disconnect being handled
    if not info.will_reconnect:
        print("connection over:", info.intent, code, reason)

ws.stock.on("disconnect", on_disconnect)
```

The SDK warns once per client when it sees this pattern: `disconnect()`
closing a connection that auto-reconnect restored less than 30 seconds
earlier, then `connect()` on the same client less than 30 seconds after
that. The warning comes from that `connect()`, so the loop is caught in its
first round. A `disconnect()` with nothing after it — the end of a script or
a test — is not warned about, however soon after a reconnect it comes, and
neither is a `connect()` that joins a reconnect under way. It covers the
usual timing only — code that closes the connection while the reconnect is
still under way, or waits longer before connecting again, loops without
it — so no warning does not mean no loop. Python issues a `RuntimeWarning`,
Node a process warning (`FugleReconnectWarning`, code
`FUGLE_RECONNECT_CONFLICT`), and C#, Go, Java and C++ report code 3006
through their error callback. The warning changes nothing else: the
`connect()` goes ahead and so does the loop, so fix the code.

```python
# Turn auto-reconnect off (legacy behaviour)
ws = WebSocketClient(api_key="...", reconnect=ReconnectConfig.disabled())

# Or keep it and give up after 10 attempts (error code 3005 once the last fails)
ws = WebSocketClient(api_key="...", reconnect=ReconnectConfig(max_attempts=10))
```

```javascript
// Turn auto-reconnect off (legacy behaviour)
const ws = new WebSocketClient({ apiKey: '...', reconnect: { enabled: false } });

// Or keep it and give up after 10 attempts (error code 3005 once the last fails)
const ws = new WebSocketClient({ apiKey: '...', reconnect: { maxAttempts: 10 } });
```

#### 6. Python exception hierarchy is finer-grained

The legacy SDK only raises `FugleAPIError`. This SDK has a base class
`MarketDataError` plus specific subclasses (`ApiError`, `RateLimitError`,
`AuthError`, `ConnectionError`, `TimeoutError`, `WebSocketError`).

`FugleAPIError` is aliased to `MarketDataError` so your existing
`except FugleAPIError:` blocks keep catching everything. New code can opt
into the more specific subclasses for cleaner handling. Every exception has
`code`, `source_kind`, `message`, `status`, `body`, `request_id` and
`headers` ([error reference](docs/errors.md)); the legacy `status_code` and
`response_text` are kept as aliases of `status` and `body` and are now filled
in for HTTP errors:

```python
from fugle_marketdata import ApiError, MarketDataError, RateLimitError

try:
    quote = client.stock.intraday.quote("INVALID")
except RateLimitError as e:
    backoff(e.headers.get("retry-after"))
except ApiError as e:
    log.error("%s %s %s", e.code, e.status, e.body)
except MarketDataError as e:
    raise
```

`str(e)` is `e.message`, the same text as `args[0]`. It is not 2.x's format:
2.x's `FugleAPIError` printed several lines — `[Fugle API Error] <message>`,
then `URL: ...`, `Status: ...`, `Params: ...` and the first 200 characters
of the response — and `args` was that one string. 3.0 prints only the
message, e.g. `Authentication error: {"message":"Unauthorized","statusCode":401}`,
and `args` is `(message, code)`. The request URL and params are not in the
message nor anywhere else (`e.url` and `e.params` are always `None`); the
status and body are in `e.status` and `e.body`. Log monitors that match the
`[Fugle API Error]` prefix or the `URL:` line need updating.

Other fields that changed meaning:

- **`e.message`** was the `message` of the server's JSON (`Resource Not
  Found`). It is now the SDK's description, the same text as `str(e)`
  (`API error (status 404): {"statusCode":404,"message":"Resource Not
  Found"}`). The server's own text is `json.loads(e.body)["message"]`.
- **A response that is not valid JSON** raised `FugleAPIError("Failed to
  parse JSON response")` with `status_code` and `response_text`. It is now a
  `MarketDataError` with code 9999 whose message is the parser's, and
  `status` / `body` are `None`.
- **`FugleAPIError(...)` cannot be constructed with 2.x's keywords** (`url=`,
  `status_code=`, `response_text=`, `params=`): `MarketDataError() takes no
  keyword arguments`. Tests and mocks that build one need another exception
  or a stub.
- **A missing or extra credential** raised `TypeError` in 2.x
  (`One of the "apiKey", ... options must be specified`). It is now
  `ConfigError` (code 1004), which is not a `TypeError`; `except TypeError:`
  around the constructor needs `except ConfigError:`. A credential that is
  only whitespace counts as missing.

#### 7. REST has a default request timeout

The legacy SDKs set **no** timeout (Python's `requests.get`, Node's `fetch`),
so a stalled connection hangs forever. This SDK, in every language, allows a
request 30 seconds in all, from the call to the last byte of the response
([what it covers](docs/configuration.md#rest-request-timeout)). If you
actually relied on the no-timeout behaviour you will see new `TimeoutError`
exceptions: raise the limit with `request_timeout_ms` (Python) or
`requestTimeoutMs` (Node), or retry at the application layer.

#### 8. Node REST rejects on HTTP errors instead of resolving the error body

The legacy Node SDK resolves whatever JSON the server returns, including a
4xx/5xx error body such as
`{ "statusCode": 404, "message": "Resource Not Found" }`. This SDK
**rejects** instead, with an `Error` that carries the error code, the HTTP
status and the server's body as properties:

- `err.code === 2003`, `err.status === 404`,
  `err.message === 'API error (status 404): {"message":"Resource Not Found",...}'`
- `err.code === 2002`, `err.message === 'Authentication error: {...}'` for 401 / 403

`err.body` is the body as sent and `err.headers` the response headers; see
[the error reference](docs/errors.md) for every field.

Code that checks `statusCode` inside `.then()` must move that handling into
`.catch()` / `try`, otherwise the rejection goes unhandled.

```javascript
// Legacy
const res = await rest.stock.intraday.quote({ symbol: 'NOPE' });
if (res.statusCode) { /* handle error */ }

// This SDK
try {
  const quote = await rest.stock.intraday.quote({ symbol: 'NOPE' });
} catch (err) {
  // err.code: 2003, err.status: 404, err.body: '{"statusCode":404,...}'
}
```

#### 9. Python `connect()` raises `AuthError` on auth failure

Both this SDK and the legacy SDK block in `connect()` until the server has
either accepted or rejected authentication, fire `unauthenticated` for a
rejection, and then raise. What is raised differs:

- **Legacy (2.x)**: a plain `Exception('Invalid authentication credentials')`
  (or `Exception('authentication timeout')`), so `str(e)` was that text.
- **This SDK**: `AuthError` (code 2002) for rejected credentials, a
  `MarketDataError` subclass for the other failures. `except Exception:`
  still catches it; `str(e)` is `Authentication error: Invalid authentication
  credentials`, so code that compares the text needs updating.

```python
# Recommended in this SDK
try:
    ws.stock.connect()
except AuthError as e:
    log.error("auth failed: %s", e)
    return
ws.stock.subscribe(channel="trades", symbol="2330")
```

#### 10. FutOpt historical: `session` replaces `afterhours`, and the path is a product

`futopt/historical/daily` and `futopt/historical/candles` changed, and this
SDK follows the endpoints as documented on developer.fugle.tw:

- The path takes a three-letter **product** code (`TXF`, `TXO`), not a
  contract. A contract code (`TXFJ6`, `TXO47700J6`, `TXFH6/I6`) in the path
  is an error. Pick the contract with `contractMonth`: `YYYYMM`, or
  `1!` / `2!` / `3!` for the front / next / third month (`candles` defaults
  to `1!`).
- The after-hours session is `session: 'afterhours'`. The legacy
  `afterhours: true` has no effect: it silently returns the regular
  session.
- `daily` returns one trading day (`date`, default today) with a row per
  listed contract: every futures month and spread, or an option's whole
  chain. `contractMonth` narrows it to one month (`YYYYMM`, `YYYYMMW2`, a
  spread `YYYYMM/YYYYMM`, or for futures only `1!` / `2!` / `3!`), and the
  response then carries the resolved month as `contractMonth`.
- `daily` names its path param `product` in every binding; `symbol` is still
  accepted (Node object form, Python `symbol=`). The exception is C#'s
  FubonNeo-style `FutOpt.Historical.Daily(symbol, …)`, which keeps its
  parameter name.

```javascript
// Legacy
await rest.futopt.historical.daily({ symbol: 'TXF', date: '2026-09-15', afterhours: true });

// This SDK — object form (`product` or `symbol`)
await rest.futopt.historical.daily({ product: 'TXF', date: '2026-09-15', session: 'afterhours' });
await rest.futopt.historical.daily({ product: 'TXF', date: '2026-09-15', contractMonth: '1!' });
// Positional
await rest.futopt.historical.daily('TXF', '2026-09-15', true);
await rest.futopt.historical.daily('TXO', '2026-09-15', false, '202609W3');
await rest.futopt.historical.candles('TXF', '2026-09-01', '2026-09-15', 'D', false, '202609');
```

```python
client.futopt.historical.daily("TXF", date="2026-09-15", after_hours=True)
client.futopt.historical.daily("TXF", date="2026-09-15", contract_month="1!")
client.futopt.historical.candles("TXF", contract_month="1!", timeframe="D")
# 2.x's keyword, as before
client.futopt.historical.candles(product="TXF", contract_month="1!", timeframe="D")
```

2.8.0 / 1.8.0 already followed this contract. Their futopt historical
parameters work in 3.0 under the same names:

| 2.8.0 / 1.8.0 | Python 3.0 | Node 3.0 |
|---|---|---|
| `daily(product=...)` / `daily({ product })` | ✅ also the first positional argument | ✅ also the first positional argument |
| `symbol` on `daily`, deprecated in 2.8.0 / 1.8.0 | ✅ `symbol=`, no warning (2.8.0 gave none either) | ✅ `{ symbol }`, no warning; unlike 1.8.0's types, 3.0's do not mark it `@deprecated` |
| `product` and `symbol` both given on `daily` | ❌ `TypeError` (`daily() got multiple values for product (also passed as 'symbol')`); 2.8.0 used `product` | ❌ rejects with error code 1005 (`both name the path param`); 1.8.0 used `product` (its types already refused the pair) |
| `contractMonth` on `daily` / `candles` | ✅ `contractMonth=` or `contract_month=` | ✅ |
| `session: 'afterhours'` on `daily` / `candles` | ✅ `session="afterhours"` or `after_hours=True` | ✅ |
| `strikePrice` / `callPut` on `candles` (options only, give both) | ✅ `strikePrice=` / `callPut=` or `strike_price=` / `call_put=` | ✅ in the params object; the positional form has no slot for them |

The UniFFI bindings take the same parameters: Go's `FutOptHistoricalCandlesParams`
has `StrikePrice` / `CallPut` and both params records have `ContractMonth`;
C#'s `HistoricalCandlesRequest` has `StrikePrice` / `CallPut` and
`DailyRequest` has `ContractMonth`.

#### 11. Node WebSocket `connect()` rejects while already connected, and waits during a reconnect

The legacy Node SDK let you call `connect()` on a connected client: it opened
another socket, left the old one open, and registered its listeners again.
This SDK rejects that call with an error whose `code` is `2011`
(`Already connected; connect() is not needed while the connection is open or
being opened`) and keeps the existing connection; so does a `connect()` made
while the first `connect()` is still in progress. The connection is already
there, so there is nothing to do; do not call `disconnect()` to make room for
it — with auto-reconnect on, that is the loop §5 describes. Calling
`connect()` after `disconnect()` for another reason is fine.

During an automatic reconnect (on by default, see §5), `connect()` does not
reject with 2011: it waits for the reconnect and resolves with its
`authenticated` data once the subscriptions have been re-sent (#230). So a
1.x `disconnect` handler that calls `connect()` keeps working with the
default settings. It rejects if the reconnect does not come back — code
2010 when `disconnect()` is called or the connection ends without
reconnecting, 3005 when the attempts run out, 2002 when the credentials
are rejected — so add a `.catch`: without one, an
unhandled rejection ends the process unless the client has an `error`
listener and the rejection is not rejected credentials (§12). With auto-reconnect off
(`reconnect: { enabled: false }`), the handler opens a new connection, as in
1.x, but an attempt that fails does not emit `disconnect` again: retry from
the `.catch` ([§5](#5-auto-reconnect-is-on-by-default)).

```javascript
// default settings: waits for the automatic reconnect
ws.stock.on('disconnect', () => {
  ws.stock.connect()
    .then(() => ws.stock.subscribe({ channel: 'trades', symbol: '2330' }))
    .catch(console.error);
});
```

#### 12. Node WebSocket events match 1.x

Listener arguments follow `@fugle/marketdata` 1.x, so 1.x listeners work
unchanged, and `connect()` settles as in 1.x except for what it rejects with:

| Event / call | Arguments |
|---|---|
| `connect` | none — fires when the socket opens, before authentication |
| `authenticated` | the server's `data` object |
| `unauthenticated` | the server's `data` object (fires after `connect`) |
| `connect()` | resolves with the `authenticated` `data` (when it waits on an automatic reconnect, that reconnect's `data`, §11); rejects with an `Error`; for rejected credentials its `code` is 2002 and its `data` is the `unauthenticated` `data` (see below) |
| `disconnect` | `{ code, reason, intent, willReconnect }` (`code` is `null` when the connection ended without one; `intent` and `willReconnect` are new in 3.0, see §5 — 1.x listeners that destructure `{ code, reason }` are unaffected) |
| `ping(params)` | `params` sent as the frame's `data` |

When the credentials are rejected, 1.x rejected with the server's `data`
object itself. This SDK rejects with an `Error` that has the fields of a REST
error ([§8](#8-node-rest-rejects-on-http-errors-instead-of-resolving-the-error-body))
and that object as `data` (#445):

| In `connect().catch((e) => ...)` | 1.x | 3.0 |
|---|---|---|
| `e.message` | `'Invalid authentication credentials'` | the same text; `'Unknown error'` if the server sent none |
| `e.code` | `undefined` | `2002` |
| `e.sourceKind` | `undefined` | `'auth'` |
| `e.data` | `undefined` | `{ message: 'Invalid authentication credentials' }`, the server's object |
| any other field `x` the server sent | `e.x` | `e.data.x` |
| `e instanceof Error` | `false` | `true` |
| `JSON.stringify(e)` | `{"message":"..."}` | the error fields and `data`; `message` only inside `data` |
| `Object.keys(e)` | `['message']` | `code`, `sourceKind`, `status`, `body`, `requestId`, `headers`, `data` |

Code that reads `e.message` keeps working; code that serializes the rejection
or passes it on as the server's object should use `e.data`. The
`unauthenticated` listener still receives the object itself.

The server's `authenticated` frame reaches `message` after the
`authenticated` event, where 1.x delivered it to `message` first; as in 1.x,
both have reached their listeners when the `connect()` that opened the
connection resolves (#381), and so has a `connect()` waiting for an automatic
reconnect (§11) when it resolves. The exception is a `connect()` called after
the reconnect has authenticated but before its `authenticated` event has been
delivered (from a `disconnect` listener, say): it resolves at once, in no set
order with those two.

Listeners are kept as the 1.x `EventEmitter` kept them (#307): each `on()`
(or `addListener()`) adds one, every listener of an event is called in
registration order with `this` set to the client, and `once`, `off` /
`removeListener`, `removeAllListeners(event?)` and `listenerCount(event)`
work as on an EventEmitter. Unlike 1.x, each access to `ws.stock` /
`ws.futopt` returns a new wrapper of the same client: listeners, connection
and methods are shared, so a listener registered through one access is called
however the client is reached later, and `this.subscribe(...)` works, but
`this` is not `===` to the `ws.stock` of another access (keep one in a
variable if you compare them). The client is not an `EventEmitter`, though:
`instanceof EventEmitter` is `false`; `emit`, `prependListener`,
`listeners`, `eventNames` and `setMaxListeners` do not exist; and
`on()` / `once()` throw for an event name that is not one of the events
above.

Registering a listener does not by itself keep the client from being
garbage-collected, but a listener holds what it captures: with
`const s = ws.stock; s.on('message', () => s.subscribe(...))` the listener
keeps `s`, and with it the client, alive until it is removed. Call
`removeAllListeners()` before dropping a client whose listeners capture it.

> **From an earlier 3.0 release candidate:** `on()` replaced the event's
> previous listener. It now adds one; to replace, call
> `removeAllListeners(event)` first.

A failed `connect()` rejects, but the 1.x README's
`ws.stock.connect().then(...)` with no `.catch` does not end the process
when the client has an `error` listener, registered before `connect()` or
before it fails (#307): in 1.x that Promise never settled and the failure
only reached `error`. This covers `connect()` alone and `.then(f)` chains
without a rejection handler; `await`, `.catch` and `.then(f, r)` still
receive the rejection. It does not cover rejected credentials (1.x rejected
those too), code 2011 (`connect()` on a connection already open or being
opened, §11 — a mistake in the calling code), a client without an `error`
listener, an error thrown by `f`, `.finally()`, `Promise.all()` and
`Promise.race()` around `connect()`, an async function that returns
`connect()`'s promise, or anything chained after those or after a `.catch`:
those still reject unhandled, so give them a `.catch`.

To do this, `connect()` returns a subclass of `Promise`: `console.log` shows
it as `ConnectPromise`, and `await ws.stock.connect()` takes two more
microtask ticks than awaiting a plain `Promise`. It is still a `Promise`
(`instanceof Promise` is `true`).

Three differences remain from 1.x's `error` event:

- **The `error` argument is an `Error` with a numeric `code`.** Its `message`
  is the plain description, without a `[code]` prefix — read the code from
  `err.code` (3005 for "Reconnection failed after N attempts"). 1.x passed
  the socket's native error. A `connect()` that fails rejects with an `Error`
  carrying the same fields (`err.code`, no `[code]` prefix).
- **No `error` listener means errors are ignored.** 1.x's EventEmitter threw
  an unhandled `'error'` event and could crash the process; this SDK never
  does.
- **A listener that throws does not crash the process.** 1.x's EventEmitter
  let the exception propagate as an uncaught exception. This SDK reports it
  through `error` with code 3004 (`err.event`, `err.count`, `err.cause`), or
  prints it with `console.error` when there is no `error` listener, and keeps
  delivering later events. To stop on a listener failure, do so from the
  `error` listener, e.g. `if (err.code === 3004) process.exit(1)`.

This SDK also has a `reconnect` event (1.x had no auto-reconnect), receiving
`{ attempt }`, and a `messagesDropped` event, receiving `{ dropped, total }`,
for messages dropped once the queue is full, about 8192 unread by default (see
[Defaults that changed](#defaults-that-changed)).

The `disconnect` argument is a plain object, not the socket's `CloseEvent`:
`wasClean`, `type` and `target` are gone (`intent` tells who closed it), and
`code` is `null` where 1.x's socket reported 1006, a connection that ended
without a Close frame. 1.x passed a second argument,
`{ reason: 'health-check-timeout' }`, when its health check closed the
connection; 3.0 passes none, and a heartbeat timeout is `intent:
'network'` with the reason `Heartbeat timeout after …`.

```javascript
ws.stock.on('authenticated', (data) => console.log(data.message));
ws.stock.on('disconnect', ({ code, reason }) => console.log(code, reason));
ws.stock.on('error', (err) => console.error(err.code, err.message));

try {
  const data = await ws.stock.connect();
} catch (e) {
  // rejected credentials: e.code is 2002, e.data the server's { message: '...' }
}
```

#### 13. Python WebSocket callbacks: errors and async callbacks

Three differences in how Python callbacks are handled:

- **"Reconnection failed after N attempts" has code 3005.** The `error`
  callback's `WebSocketError` for it had code -1, the code of a panicked
  worker thread. It now has `e.code == 3005` (`RECONNECT_FAILED`,
  `e.source_kind == "network"`); code that checked for -1 should check 3005.
- **`on()` refuses `async def` callbacks.** Callbacks run on the SDK's thread,
  where nothing would await a coroutine, so registering an `async def`
  function raises `TypeError`. In asyncio code, consume messages with
  `async for msg in ws.stock.messages()` instead.
- **A callback that returns a coroutine is reported, not left pending.** For
  example `ws.stock.on("message", lambda msg: handle(msg))` with an
  `async def handle`: the coroutine is closed (no "coroutine was never
  awaited" warning) and reported through `error` with code 3004
  (`CALLBACK_FAILED`), `e.event`, `e.count` and a `TypeError` as
  `e.__cause__` — the same report as a callback that raises. Without an
  `error` callback it goes to `sys.unraisablehook`.

```python
# Legacy style that no longer registers
async def on_message(msg): ...
ws.stock.on("message", on_message)        # TypeError

# This SDK
def on_error(err):
    if err.code == 3005:
        log.error("gave up reconnecting: %s", err.message)
    elif err.code == 3004:
        log.error("%s callback failed %dx: %r", err.event, err.count, err.__cause__)

ws.stock.on("error", on_error)
```

#### 14. WebSocket `subscribe()` throws for an unknown channel

Node's `subscribe()` checks the channel name when called, whether or not the
client is connected. A name that is not a channel of that product (`trades`,
`candles`, `books`, `aggregates`, plus `indices` for stock), such as `'trade'`,
throws an `Error` with `code` `1005` (`INVALID_PARAMETER`) and nothing is
sent. Earlier releases of this SDK sent nothing and reported nothing. Names
are matched ignoring case.

```javascript
try {
  ws.stock.subscribe({ channel: 'trade', symbol: '2330' });
} catch (err) {
  // err.code === 1005
  // err.message === "Invalid parameter 'channel': unknown channel 'trade'. Valid channels: trades, candles, books, aggregates, indices"
}
```

Python raises `MarketDataError` with `code` `1005` and the same message,
whether or not the client is connected; `subscribe_async()` raises it when
awaited.

```python
try:
    ws.stock.subscribe({"channel": "trade", "symbol": "2330"})
except MarketDataError as e:
    # e.code == 1005
    ...
```

`subscribe()` and `unsubscribe()` also fail when the symbols are an empty list
or all blank (`""`, `[" "]`): Python raises `ValueError`, Node throws code
`1005`. Check symbols that come from a setting or a file first.

#### 15. Python WebSocket callbacks run one at a time on one thread

Each client (`ws.stock`, `ws.futopt`) delivers all of its callbacks —
`message`, `connect`, `authenticated`, `disconnect`, `reconnect`, `error`,
`messages_dropped` — on one SDK thread, in order. A callback that blocks
holds up every later event and message of that client until it returns.

While it blocks, messages from the server wait in a queue of
`message_buffer` messages (default 4096). With the default
`message_overflow="drop_newest"`, once that queue is full new messages are
**dropped**. 2.x was single-threaded too, and ran callbacks on the
socket's reader thread: a blocked callback stopped reading, so data piled up
in TCP buffers and on the server, and once the server's per-connection send
queue was full the server dropped new messages without telling the client.
3.0 keeps reading and drops in the client instead, where each drop is
counted and reported. The common 2.x pattern of sleeping and
retrying inside a `disconnect` callback is exactly this case: with
auto-reconnect on (§5) the SDK is back and receiving within seconds, and
everything past the queue's size is dropped while your callback sleeps.

To see drops, listen for `messages_dropped` (`fn(dropped, total)`, at most
once per second) or read `messages_dropped_total()`:

```python
ws.stock.on("messages_dropped", lambda dropped, total: log.warning("dropped %d (%d total)", dropped, total))
```

Keep callbacks short: hand slow work to your own thread or queue, consume
messages with `ws.stock.messages()` instead of a `message` callback, and
leave reconnecting to the SDK (§5). `message_overflow="unbounded"` never
drops, at the cost of memory that grows for as long as you lag;
`message_overflow="drop_oldest"` or `message_max_age_ms` keep you close to
the latest data instead ([details](docs/configuration.md#receiving-messages-and-backpressure)).

#### 16. Python `subscribed` data can be a list

- **A `subscribed` message's `data` can be a list.** After an automatic
  reconnect (§5) the SDK subscribes again, batching into one frame per
  channel the symbols the server had acknowledged, so for a channel with more
  than one of them the server answers with a `subscribed` whose `data` is a
  list of subscriptions, even if you subscribed one symbol at a time. (Subscribing with `symbols=[...]` yourself gets the same shape.)
  Code such as `msg["data"]["id"]` then fails; handle both shapes:

```python
def on_message(msg):
    if msg["event"] == "subscribed":
        data = msg["data"]
        for sub in data if isinstance(data, list) else [data]:
            ids[sub["channel"], sub["symbol"]] = sub["id"]
```

#### 17. From an earlier 3.0 release candidate only: a Python `messages().__anext__()` awaitable can already be done

This does not concern code coming from 2.x, which had no async iterator. It
affects code written against an earlier 3.0 release candidate that handles
the awaitable of `messages().__anext__()` itself (`asyncio.wait`,
`asyncio.gather`, `cancel()`), or passes `asyncio.wait_for` a timeout
shorter than about 1 ms. `async for msg in ws.stock.messages()` and a plain
`await messages.__anext__()` need no change and lose no message.

While messages are queued, `messages.__anext__()` returns an awaitable that
is **already done** and holds the next message, instead of one that is
always pending: reading a backlog no longer takes a thread hop per message.
One step in every 32 in a row is still pending and is delivered by the event
loop, so other tasks on it get to run; how long they wait is about 32 times
what your loop body takes per message. Code that holds the awaitable itself
must not discard a done one:

- **`cancel()` can fail.** `asyncio.ensure_future(messages.__anext__()).cancel()`
  returns False for a done awaitable; the message is its `result()`.
- **`asyncio.wait`, then cancelling the rest, drops a message** when the
  step was done as well:

```python
step = asyncio.ensure_future(messages.__anext__())
done, pending = await asyncio.wait({step, stop}, return_when=asyncio.FIRST_COMPLETED)

# Before: drops the message `step` holds when both are done
if stop in done:
    step.cancel()
    return

# After: look at the step first
if step.done():
    handle(step.result())
else:
    step.cancel()          # pending: takes no message
```

- **A cancelled `asyncio.gather(messages.__anext__(), other)` drops a
  message**: the step is done, `gather` is cancelled while it waits for
  `other`, and the result is discarded. Read the step on its own, or keep a
  reference to it and read `result()` when the `gather` is cancelled.
- **`asyncio.wait_for(messages.__anext__(), timeout)`** loses no message
  when `timeout` is longer than one turn of the event loop, in practice
  about 1 ms or more. `timeout=0` returns the message when one is queued; it
  always raised `TimeoutError` before.
- **`asyncio.wait_for` with a shorter timeout can lose a message.** A step
  left to the loop (one in 32 of a backlog) is resolved one turn before the
  waiting task resumes; a timeout that expires within that turn cancels the
  task with the message already in the awaitable. Seen on Python 3.12 with
  `timeout=1e-6`, which lost the 32nd, 64th and 96th of 100 queued
  messages; before, such a call only timed out. Use a timeout of 1 ms or
  more.
- **Up to Python 3.11, `task.cancel()` can be swallowed while messages are
  queued.** There `wait_for` spends a turn of the loop even on a done
  awaitable, and a task cancelled in that turn gets the message back instead
  of `CancelledError` (3.8.6 and later; run on 3.8.10 only). A
  `while True: await asyncio.wait_for(messages.__anext__(), t)` loop stopped
  with `task.cancel()` may therefore only stop at a step with nothing
  queued; check a flag of your own in the loop. Python 3.8.0 to 3.8.5 raise
  `CancelledError` there and drop that message.
- **Several awaitables of one iterator at once** may not get the messages
  in the order the awaitables were created. A single `async for` does.

Before cancelling a step, check `done()`, or read `result()`. A pending step
is as before: cancelling it takes no message.

#### 18. Node refuses options and arguments it would not use

The 1.x SDK passed unknown keys along and the server mostly ignored them;
an earlier 3.0 release candidate dropped them. Now each of these throws (or,
for a REST method, rejects with) a `TypeError` that names the key and what it
takes, so a typo fails at the call instead of returning default data:

- **`new WebSocketClient()` / `new RestClient()`**: an unknown key at any
  level (`reconnect: { maxRetries: 3 }`), a value of the wrong type, a
  nested option that is not a plain object, or a bare `version` string
  (`version: 'v1.0'` — write `version: { futopt: 'v1.0' }`, as 1.7.0 already
  required). An object made with `Object.create(defaults)` is not plain;
  spread it instead (`{ ...defaults, apiKey }`). `undefined` and `null` count as not given, except
  `version: null`. `RestClient` still accepts the WebSocket-only keys, so one
  options object builds both clients, and `healthCheck.pingInterval` /
  `maxMissedPongs` are still only warned about.
- **`subscribe()` / `unsubscribe()`**: a key other than `channel`,
  `symbol`, `symbols` and the product's flag (`intradayOddLot` for stock,
  `afterHours` for futopt), a flag that is not a boolean, a non-string
  symbol, or a second argument. `unsubscribe()` also takes `id` / `ids`, and
  without `channel` only those two. 1.x sent such keys to the server as they
  were; `{ channel, symbol, afterHours: true }` on the stock client quietly
  subscribed board-lot data.
- **REST methods**: an argument of the wrong type, an integer that is
  negative, fractional or not finite, or an argument the method does not
  take — after the params object, or past its positional parameters —
  rejects the promise; nothing is sent. 1.x methods took one params object,
  so 1.x call sites are not affected unless they passed something extra. The
  params object may still be any object (`Object.create(...)`, a class
  instance); only the client options have to be plain objects.

A getter or Proxy trap that throws while an argument is read throws its own
error, synchronously, as before.

#### 19. The legacy clients' plumbing is gone: `get_client()`, `request()`, `options`

The 2.x / 1.x factories and product clients exposed the pieces they were
built from. 3.0 builds them in the Rust core, so these members do not exist
and using one raises `AttributeError` (Python) or `TypeError: … is not a
function` / `undefined` (Node). In Node 1.8.0 they were not public API —
`getClient` is `private` and `options` / `request` are `protected` in its
TypeScript types — so only plain JavaScript could reach them at run time:

| Legacy member | Python 2.8.0 | Node 1.8.0 | In 3.0 |
|---|---|---|---|
| `get_client('stock' \| 'futopt')` / `getClient(...)` on `RestClient` and `WebSocketClient` | public | TS-private; JS run time only | the `.stock` / `.futopt` properties (see below) |
| Generic `request(path, **params)` / `request(endpoint, params)` | public, on each endpoint group: `stock.{intraday,historical,snapshot,technical,ownership,corporate_actions}`, `futopt.{intraday,historical}` | TS-protected, on the product clients `stock` / `futopt`; JS run time only | call the named method (`client.stock.intraday.quote(symbol="2330")`); see below for endpoints without one |
| `options` on `RestClient` / `WebSocketClient` | public | TS-protected; JS run time only | not exposed — keep the options you passed to the constructor |
| `config` (Py) / `options` (Node) on the product clients `stock` / `futopt` | public; also `config` on each endpoint group | TS-protected; JS run time only | not exposed |

`get_client()` returned one cached client per product. In 3.0 the
`.stock` / `.futopt` properties take its place: in Python the first read
builds the client and every later read returns the same object
(`ws.stock is ws.stock`, since
[#306](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/306)); in
Node each read returns a new wrapper over the same callbacks and connection.
Either way, the legacy idiom of reading the property for each call works:

```python
ws.stock.on("message", handle)
ws.stock.connect()
ws.stock.subscribe({"channel": "trades", "symbol": "2330"})
```

Code written against a 3.0 release candidate that read `ws.stock` twice to
get two connections (`a = ws.stock; b = ws.stock`) now gets one client
twice. For two connections, create two `WebSocketClient`s.

Every endpoint the 2.8.0 / 1.8.0 clients had a method for has one in 3.0,
with the same name. `request()` was only needed for a path the SDK had no
method for. 3.0 has no generic escape hatch for that; call the REST API
directly with the same credentials header:

```python
# Legacy
client.stock.intraday.request("intraday/quote/2330", type="oddlot")

# This SDK
client.stock.intraday.quote(symbol="2330", type="oddlot")

# A path 3.0 has no method for: plain HTTP
import requests
requests.get(
    "https://api.fugle.tw/marketdata/v1.0/stock/<path>",
    headers={"X-API-KEY": api_key},  # or Authorization: Bearer / X-SDK-TOKEN
    params={...},
).json()
```

```js
// Legacy
await client.stock.request('intraday/quote/2330', { type: 'oddlot' });

// This SDK
await client.stock.intraday.quote({ symbol: '2330', type: 'oddlot' });
```

The legacy `request()` returned the parsed body; 2.x raised `FugleAPIError`
on HTTP ≥ 400, while 1.x resolved with the error body. The named methods
behave as described in [§6](#6-python-exception-hierarchy-is-finer-grained)
and [§8](#8-node-rest-rejects-on-http-errors-instead-of-resolving-the-error-body).

#### 20. Python: smaller differences from 2.x

Each of these breaks only code that relied on it:

- **`RestClient(**options)` refuses the WebSocket options.** 2.x ignored
  `health_check`, `version` and any other keyword, so one options dict could
  build both clients; 3.0 raises `TypeError: unexpected keyword argument`.
  Pass `RestClient` only `api_key` / `bearer_token` / `sdk_token`,
  `base_url` and the TLS options. `WebSocketClient` also refuses a keyword
  it does not take, where 2.x passed everything on.
- **None of 2.x's submodule paths exist.** `fugle_marketdata.rest`,
  `.websocket`, `.exceptions`, `.constants`, `.client_factory` and
  `.base_url` raise `ModuleNotFoundError`; import every name from
  `fugle_marketdata` (`from fugle_marketdata import FugleAPIError`). The 2.x
  internals on the WebSocket client — `ee`, `auth_status`, `config`,
  `health_check`, `ping_timer`, `check_auth_status()` — are gone too.
- **`from fugle_marketdata import *` brings in `ConnectionError` and
  `TimeoutError`**, the SDK's, which hide Python's built-ins of the same
  name in that module: an `except TimeoutError:` there no longer catches
  `socket.timeout` or `asyncio.TimeoutError`. Import the names you use.
- **`on()` refuses an unknown event name** with `ValueError` listing the
  events; 2.x's `pyee` accepted any name and never called it.
- **A command while not connected raises `RuntimeError`** (`Not connected.
  Call connect() first.`) — `subscribe()`, `unsubscribe()`, `ping()`,
  `subscriptions()` before `connect()` or after `disconnect()`. 2.x raised
  websocket-client's `WebSocketConnectionClosedException`.
- **`ping()` and `subscriptions()` raise `ConnectionError` 2001 while an
  automatic reconnect is in progress**: the SDK's `ConnectionError`, not
  Python's built-in one and not the `RuntimeError` above. Code that calls
  `ping()` on a timer has to catch it and skip that ping. `subscribe()` and
  `unsubscribe()` succeed meanwhile: the next connection asks for the
  subscriptions as they stand then.
- **Once the connection is over without your `disconnect()`, `subscribe()`,
  `unsubscribe()`, `ping()` and `subscriptions()` raise `WebSocketError`
  2010**: the last reconnect attempt failed, a reconnect was refused for its
  credentials, the server closed with code 1000, or the connection was lost
  with auto-reconnect off. Stop the timer, or call `connect()` and subscribe
  again: the new connection starts with no subscriptions.
- **`connect()` on a connected client raises `WebSocketError` 2011**, as
  in Node (§11). 2.x returned at once without an error, keeping the one
  connection.
- **`disconnect` callbacks get two arguments, `(code, reason)`.** 2.x passed
  a third, `{"reason": "health-check-timeout"}`, when its health check
  closed the connection; read `ws.stock.last_disconnect.intent` instead
  (`"network"`, with the reason `Heartbeat timeout after …`).
- **`authenticated` fires before the auth frame reaches `message`**; 2.x
  delivered the frame to `message` first. As in 2.x, both have happened when
  `connect()` returns.
- **After your own `disconnect()`, the `disconnect` callback gets
  `(1000, "Normal closure")`**; 2.x passed `(None, None)`. To tell a close of
  your own, read `ws.stock.last_disconnect.intent`, not `code is None`.
- **A close by the server fires `disconnect` only.** 2.x fired `error` first,
  so code that watched `error` alone to notice a lost connection must listen
  to `disconnect`. (A connection that breaks without a close still fires
  both.)
- **A connection that never got up fires no `disconnect`.** When the server
  cannot be reached there is only `error`; when it rejects the credentials
  only `unauthenticated`, and the error frame does not reach `message`. Retry
  from the exception `connect()` raises, not from `disconnect`.
- **Subscribing from the `connect` callback fails** with `Not connected`
  (reported through `error`): the connection is not authenticated yet.
  Subscribe from `authenticated`, or after `connect()` returns.
- **The clients are native objects.** A subclass, an attribute of your own
  on an instance, `pickle`, `copy` and `weakref` worked in 2.x and raise
  `TypeError` or `AttributeError` now. Wrap a client instead of subclassing
  it, and create one in each `spawn` worker process instead of passing it
  there. Patch the class, not an instance, in tests.
- **CA bundles from the environment:** `REQUESTS_CA_BUNDLE`,
  `CURL_CA_BUNDLE` and `WEBSOCKET_CLIENT_CA_BUNDLE` are not read. Set
  `SSL_CERT_FILE`, or pass `tls_ca_file`.

#### 21. Node: smaller differences from 1.x

- **Constructor errors are `Error`, not `TypeError`.** No credential, more
  than one, or a `baseUrl` with a version segment threw `TypeError` in 1.x
  (from the `stock` / `futopt` getter, for `baseUrl`). 3.0 throws an `Error`
  with `code` 1004 from the constructor, and its message starts with
  `Configuration error:`; `instanceof TypeError` checks miss it. A
  credential that is only whitespace counts as missing. (A misspelled or
  unknown option is a `TypeError`, §18.)
- **TypeScript type names changed, and `lib/**` is gone.** 1.x's root types
  `HealthCheckConfig`, `WebSocketProduct`, `WebSocketVersion`,
  `WebSocketVersionMap`, `WebSocketVersionOption` and the
  `WebSocketFutOpt*` message types do not exist; use `HealthCheckOptions`,
  `'stock' | 'futopt'`, `StreamingVersionOptions` and `WebSocketMessage`.
  Imports from `@fugle/marketdata/lib/...` fail: the package ships no `lib/`.
  The `Rest*Params` types are exported from the package root under their
  1.x names, except ownership's (`EtfHoldingsParams`,
  `InstitutionalTradesParams`, `DirectorHoldingsParams`,
  `TdccDistributionParams`). The response types are renamed after the
  method: `RestStockIntradayQuoteResponse` is `QuoteResponse`,
  `RestStockHistoricalCandlesResponse` is `HistoricalCandlesResponse`,
  `RestFutOptIntradayQuoteResponse` is `FutOptQuoteResponse`, and so on.
- **`client.stock` is a new object on each access**, on `RestClient` as on
  `WebSocketClient` (§12): `client.stock === client.stock` is `false`.
  Keep one in a variable to compare it, use it as a `WeakMap` key, or
  attach properties to it.
- **`ping()`, `subscribe()`, `unsubscribe()` and `subscriptions()` throw
  while not connected**, with `code` 2001. They throw before `connect()` and
  once the connection is over (after `disconnect()`, rejected credentials, or
  a drop that is not reconnected), not while a connection is being made or
  re-made. 1.x differed: it threw a `TypeError` (`Cannot read properties of
  undefined`) before `connect()` and `WebSocket is not open` while
  connecting, and silently ignored the call only on a closing or closed
  connection. A `ping()` on a timer that outlives the connection therefore ends
  the process with an uncaught exception: clear the timer on `disconnect` and
  catch the error ([example](js/README.md#error-handling)).
- **TypeScript: the `disconnect` event's `code` is `number | null`**: it is
  `null` when the connection ended without a close code.
- **TypeScript: some response fields are now optional**, so code that
  compiled with 1.8.0 may not: candle prices, `change` and `volume`
  (`fields` can leave them out), `haltDate` of a capital change,
  `contractApprovalDate` of a listing applicant (TPEx only), `closePrice` of
  a snapshot row, `lastPrice` of a quote and `contractMonth` of a FutOpt
  candle. Give a default with `??`, or assert with `!` where your request
  guarantees the field:

  ```ts
  const close: number = candles.data[0].close!; // `fields` asked for it
  const last: number = quote.lastPrice ?? 0;    // no trade yet
  ```

- **REST methods need their object.** `const { quote } = client.stock.intraday`
  and `symbols.map(client.stock.intraday.quote)` worked in 1.x and throw
  `TypeError: Illegal invocation` in 3.0. Call the method on its object:
  `symbols.map((s) => client.stock.intraday.quote({ symbol: s }))`.
- **`tickers()` and `products()` require an argument.** 1.x sent the request
  without one; 3.0 fails with a `TypeError`. Pass the object with `type`.
- **`disconnect` after your own `disconnect()`** reports `code` 1000 and
  `reason` `'Normal closure'`; 1.x reported 1005 and an empty string. Tell a
  close of your own by `intent` instead of the code.
- **A connection that cannot be made fires `error` only**, not `disconnect`
  as well. Retry from the rejected `connect()`, not from `disconnect`.
- **Node's TLS environment variables have no effect.**
  `NODE_EXTRA_CA_CERTS` and `NODE_TLS_REJECT_UNAUTHORIZED=0` applied to 1.x
  REST. Use `tlsRootCertPem` / `tlsAcceptInvalidCerts`, or `SSL_CERT_FILE`.
- **An integer above 2^53 in a REST response is a `BigInt`**; 1.x rounded it
  to a `number`. `JSON.stringify` throws on a `BigInt`.

#### 22. From Python 2.4 / Node 1.4: `base_url` no longer includes `/v1.0`

Only code that sets `base_url` (Python) / `baseUrl` (Node) is affected. The
legacy SDKs changed the rule twice, going by the releases on PyPI and npm:

| Version | Custom `base_url` / `baseUrl` | Version segment (`/v1.0`) in it |
|---|---|---|
| Python 2.0–2.3, Node 1.0–1.3 | not supported | — |
| Python 2.4, Node 1.4 | supported | **required**, e.g. `https://api.fugle.tw/marketdata/v1.0` |
| Python 2.5–2.8, Node 1.5–1.8 | supported | refused |
| 3.x | supported | refused |

Coming from 2.5+ / 1.5+ nothing changes. Coming from 2.4 / 1.4, a
`base_url` that ends in `/v1.0` makes the constructor fail: Python raises
`TypeError`, Node throws an `Error` with `code` 1004, both with the message
`base_url must not include a version segment (found '/v1.0')` (`baseUrl` in
Node) and the prefix to pass instead. Drop the segment; the SDK appends it:

- **REST** always uses `v1.0`; there is no option to choose it.
- **WebSocket** takes the version from the `version` option, per product.
  2.4 / 1.4 streamed futopt from `v1.0`. 3.x (like 2.5+ / 1.5+) defaults
  futopt to `v1.1`, which adds trial-matching (試撮) frames on `trades` /
  `books`; pass `version={"futopt": "v1.0"}` /
  `version: { futopt: 'v1.0' }` to keep the 2.4 / 1.4 frames. Stock has
  only `v1.0`.

```python
# Python 2.4
rest = RestClient(api_key="...", base_url="https://api.fugle.tw/marketdata/v1.0")
ws = WebSocketClient(api_key="...", base_url="wss://api.fugle.tw/marketdata/v1.0")

# 3.x
rest = RestClient(api_key="...", base_url="https://api.fugle.tw/marketdata")
ws = WebSocketClient(
    api_key="...",
    base_url="wss://api.fugle.tw/marketdata",
    version={"futopt": "v1.0"},  # only to keep 2.4's futopt frames
)
```

```javascript
// Node 1.4
const rest = new RestClient({ apiKey: '...', baseUrl: 'https://api.fugle.tw/marketdata/v1.0' });
const ws = new WebSocketClient({ apiKey: '...', baseUrl: 'wss://api.fugle.tw/marketdata/v1.0' });

// 3.x
const rest = new RestClient({ apiKey: '...', baseUrl: 'https://api.fugle.tw/marketdata' });
const ws = new WebSocketClient({
  apiKey: '...',
  baseUrl: 'wss://api.fugle.tw/marketdata',
  version: { futopt: 'v1.0' }, // only to keep 1.4's futopt frames
});
```

The default endpoints are the ones above, so a `base_url` that only
repeated them can be removed instead. `rest.base_url` / `rest.baseUrl`
and `ws.futopt.url` show what the client resolved to.

### New things the legacy SDKs did not have

These are additive and do not break anything; you can ignore them if you
just want a drop-in replacement.

- **`indices` channel** on stock WebSocket — receive index ticks alongside
  trades / books / candles / aggregates.
- **Connection state and latency** — `is_connected()` / `is_closed()` /
  `measure_latency()` (Python), `isConnected` / `isClosed` /
  `measureLatency()` (Node), and the dropped-message count
  `messages_dropped_total()` / `messagesDroppedTotal`.
- **`reconnect` and `messages_dropped` / `messagesDropped` events**, and
  Python's `raw_message` event and `messages()` iterator.
- **`with_full_config`** core constructor — fully tunable reconnect +
  health-check config from a single options object.
- **Per-binding async runtime integration** — Python uses
  `pyo3-async-runtimes`, JS uses napi-rs Promises and the tokio runtime.
- **Changing credentials on a live client** — `set_credentials(...)`
  (Python) / `setCredentials({...})` (Node) on `RestClient`, `WebSocketClient`
  and its `stock` / `futopt` clients — and `SetCredentials` (C#, also on the
  FubonNeo-style factory), `SetCredentialsWith` (Go), `setCredentials` (Java),
  `set_credentials` (C++) — replaces an expiring token without a new client:
  WebSocket from the next connection attempt (automatic reconnects included),
  REST from the next request. See
  [Changing credentials](docs/configuration.md#changing-credentials).

### Per-language quickstart

#### Python

```python
from fugle_marketdata import RestClient

client = RestClient(api_key="your-api-key")
quote = client.stock.intraday.quote("2330")
print(quote["lastPrice"])
# in asyncio code: quote = await client.stock.intraday.quote_async("2330")
```

```python
import time
from fugle_marketdata import WebSocketClient

ws = WebSocketClient(api_key="your-api-key")

ws.stock.on("authenticated", lambda frame: print("auth ok"))
ws.stock.on("message", lambda msg: print(msg["event"], msg.get("data")))

ws.stock.connect()
ws.stock.subscribe(channel="trades", symbols=["2330", "2317"])
time.sleep(10)
ws.stock.disconnect()
```

#### Node.js

```javascript
const { RestClient, WebSocketClient } = require('@fugle/marketdata');

async function main() {
  const rest = new RestClient({ apiKey: 'your-api-key' });
  const quote = await rest.stock.intraday.quote('2330');
  console.log(quote.lastPrice);

  const ws = new WebSocketClient({ apiKey: 'your-api-key' });
  ws.stock.on('authenticated', () => console.log('auth ok'));
  ws.stock.on('message', (raw) => {
    const msg = JSON.parse(raw);
    console.log(msg.event, msg.data);
  });
  ws.stock.on('error', (err) => console.error(err.code, err.message));
  await ws.stock.connect();
  ws.stock.subscribe({ channel: 'trades', symbols: ['2330', '2317'] });
  setTimeout(() => ws.stock.disconnect(), 10000);
}

main().catch(console.error);
```

---

## Migrating from v0.2.x to v0.3.0

This guide helps you upgrade from v0.2.x to v0.3.0. The major change is that constructors now use options objects instead of positional string arguments, and WebSocket configuration options are now exposed.

For a complete list of changes, see [CHANGELOG.md](CHANGELOG.md).

**Backward Compatibility Note:**

- **Python and Node.js**: String constructors still work but emit deprecation warnings. They will be removed in v0.4.0.
- **Java, Go, C#**: Constructors changed immediately (no deprecated path).

## Breaking Changes Summary

| Change | Languages | Impact |
|--------|-----------|--------|
| Constructor API | All | Options object/kwargs instead of string |
| Health check default | All | `false` (was `true`) |
| Auth validation | All | Exactly one auth method required |

## Language-Specific Migration Guides

### Python

**Before (v0.2.x):**

```python
from fugle_marketdata import RestClient, WebSocketClient

client = RestClient("your-api-key")
client2 = RestClient.with_bearer_token("your-token")
ws = WebSocketClient("your-api-key")
```

**After (v0.3.0):**

```python
from fugle_marketdata import RestClient, WebSocketClient, ReconnectConfig, HealthCheckConfig

client = RestClient(api_key="your-api-key")
client2 = RestClient(bearer_token="your-token")
ws = WebSocketClient(
    api_key="your-api-key",
    reconnect=ReconnectConfig(max_attempts=10),
    health_check=HealthCheckConfig(enabled=True),
)
```

**Migration Steps:**

1. Replace `RestClient("key")` with `RestClient(api_key="key")`
2. Replace `RestClient.with_bearer_token("token")` with `RestClient(bearer_token="token")`
3. Replace `RestClient.with_sdk_token("token")` with `RestClient(sdk_token="token")`
4. Replace `WebSocketClient("key")` with `WebSocketClient(api_key="key")`
5. (Optional) Add `reconnect` and `health_check` config if needed

**Automated Migration:**

```bash
# Transform positional arguments to keyword arguments
python migration/migrate-python.py --path src/

# Preview changes without modifying files
python migration/migrate-python.py --path src/ --dry-run
```

---

### Node.js / TypeScript

**Before (v0.2.x):**

```javascript
const { RestClient, WebSocketClient } = require('@fugle/marketdata');

const client = new RestClient('your-api-key');
const ws = new WebSocketClient('your-api-key');
```

**After (v0.3.0):**

```typescript
import { RestClient, WebSocketClient } from '@fugle/marketdata';

const client = new RestClient({ apiKey: 'your-api-key' });
const ws = new WebSocketClient({
  apiKey: 'your-api-key',
  reconnect: { maxAttempts: 10, initialDelayMs: 2000 },
  healthCheck: { probeEnabled: true, idleProbeAfterMs: 15000 },
});
```

**Migration Steps:**

1. Replace `new RestClient('key')` with `new RestClient({ apiKey: 'key' })`
2. Replace `new WebSocketClient('key')` with `new WebSocketClient({ apiKey: 'key' })`
3. (Optional) Add `reconnect` and `healthCheck` config objects

**Automated Migration:**

```bash
# Transform string constructors to object constructors
npx jscodeshift -t migration/migrate-javascript.js src/

# Preview changes without modifying files
npx jscodeshift -t migration/migrate-javascript.js src/ --dry
```

---

### Java

**Before (v0.2.x):**

```java
import tw.com.fugle.marketdata.*;

// The v0.2.x constructor; later versions do not have it
RestClient client = new RestClient("your-api-key");
```

**After (v0.3.0):**

```java
import tw.com.fugle.marketdata.*;

FugleRestClient client = FugleRestClient.builder()
    .apiKey("your-api-key")
    .build();

// Reconnect options are for the WebSocket client
FugleWebSocketClient ws = FugleWebSocketClient.builder()
    .apiKey("your-api-key")
    .reconnect(ReconnectOptions.builder()
        .maxAttempts(10)
        .initialDelayMs(2000L)
        .build())
    .build();
```

**Migration Steps:**

1. Replace `new RestClient(...)` with `FugleRestClient.builder()...build()`
2. Use `.apiKey()`, `.bearerToken()`, or `.sdkToken()` methods
3. (Optional) Add `.reconnect()` and `.healthCheck()` to `FugleWebSocketClient.builder()`

---

### Go

**Before (v0.2.x):**

```go
import marketdata "github.com/fugle-dev/fugle-marketdata-go"

client, err := marketdata.NewRestClientWithApiKey("your-api-key")
```

**After (v0.3.0):**

```go
import marketdata "github.com/fugle-dev/fugle-marketdata-go/v3"

client, err := marketdata.NewFugleRestClient(
    marketdata.WithApiKey("your-api-key"),
)

// Reconnect and health check options apply to the WebSocket client
ws, err := marketdata.NewFugleWebSocketClient(
    marketdata.WithApiKey("your-api-key"),
    marketdata.WithReconnect(marketdata.ReconnectConfig{
        MaxAttempts:    10,
        InitialDelayMs: 2000,
    }),
)
```

**Migration Steps:**

1. Replace `NewRestClientWithApiKey(key)` with `NewFugleRestClient(WithApiKey(key))`
2. Replace `NewRestClientWithBearerToken(token)` with `NewFugleRestClient(WithBearerToken(token))`
3. (Optional) Add `WithReconnect(ReconnectConfig{...})` and `WithHealthCheck(HealthCheckConfig{...})` to the WebSocket client
4. `NewStreamingClient` and `NewStreamingClientWithEndpoint` are removed
   before Go 3.0.0. Create the WebSocket client with
   `NewFugleWebSocketClient(WithApiKey(key))`, adding
   `WithEndpoint(WebSocketEndpointFutOpt)` for futures and options and
   `WithChannelBuffer(n)` for the old `bufferSize` argument

---

### C\#

**Before (v0.2.x):**

```csharp
using MarketdataUniffi;

var client = new RestClient("your-api-key");
```

**After (v0.3.0):**

```csharp
using FugleMarketData;

var client = new RestClient(new RestClientOptions {
    ApiKey = "your-api-key"
});

// String constructor still supported for now (deprecated)
var client2 = new RestClient("your-api-key");
```

**Migration Steps:**

1. Replace `new RestClient("key")` with `new RestClient(new RestClientOptions { ApiKey = "key" })`
2. (Optional) Add `ReconnectOptions` and `HealthCheckOptions` properties

### C# from 3.0.0-rc.20 or earlier

`uniffi.marketdata_uniffi` is no longer public; the types you need from it are
in `FugleMarketData`
([#443](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/443)).

```csharp
// Before
using FugleMarketData;
using uniffi.marketdata_uniffi;
using ErrorInfo = uniffi.marketdata_uniffi.ErrorInfo;

using var ws = new FugleMarketData.WebSocketClient("your-api-key", listener);

// After
using FugleMarketData;

using var ws = new WebSocketClient("your-api-key", listener);
```

1. Remove `using uniffi.marketdata_uniffi;` and the aliases into it, and drop
   that prefix from full names. A full name or alias left behind does not
   compile (CS0234 or CS0122).
2. Replace the low-level clients, factories and records with the wrapper's
   ([name list](bindings/csharp/README.md#names-that-changed-since-300-rc20)).
   `TlsConfigRecord` becomes two options:

   ```csharp
   // Before
   var client = MarketdataUniffiMethods.NewRestClientWithApiKeyAndTls(
       "your-api-key", baseUrl: null, tls: new TlsConfigRecord(caPem, false));

   // After
   using var client = new RestClient(new RestClientOptions
   {
       ApiKey = "your-api-key",
       TlsRootCertPem = caPem,        // or TlsAcceptInvalidCerts = true
   });
   ```

3. Rewrite `catch (UniffiException)`: `MarketDataException` derives from
   `System.Exception` directly, and `UniffiException` is not public. Catch
   `MarketDataException` for the errors the SDK reports. A bug in the native
   code (`PanicException`) is only caught by `catch (Exception)`.

### C#, Go and Java from 3.0.0-rc.20 or earlier: the text of an error

The text of an error is now its message alone; it used to list every field
([#492](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/492)). For a
symbol that does not exist:

| | Before | Now |
|---|---|---|
| C# `ex.Message` | `@msg=HTTP 404: …, @info=ErrorInfo { Code = 2003, … }` | `API error (status 404): …` |
| Go `err.Error()`, `%v`, `%s` | `MarketDataError: ApiError: Msg=HTTP 404: …, Info={2003 …}` | `API error (status 404): …` |
| Java `e.getMessage()` | `msg=HTTP 404: …, info=tw.com.fugle.…ErrorInfo@1b2c3d` | `API error (status 404): …` |

Code that only logs the text needs no change. Code that searches it should
read the fields, which are the same as before:

```csharp
// Before
catch (MarketDataException ex) when (ex.Message.Contains("HTTP 404")) { }

// After
catch (MarketDataException ex) when (ex.GetInfo().Status == 404) { }
```

```go
// Before
if strings.Contains(err.Error(), "HTTP 404") { /* ... */ }

// After
if info, ok := marketdata.ErrorInfoOf(err); ok && info.Status != nil && *info.Status == 404 { /* ... */ }
```

```java
// Before
if (e.getMessage().contains("HTTP 404")) { /* ... */ }

// After: e is a FugleException
if (Integer.valueOf(404).equals(e.getStatus())) { /* ... */ }
```

- Go: `NewFugleRestClient` and the methods of `StreamingClient` put what failed
  before the message, as they did: `subscribe failed: …`. `ErrorInfoOf`,
  `errors.Is` and `errors.As` see through it.
- Java: the message of a `RateLimitException` was `HTTP 429: …` and is now
  `API error (status 429): …`.

### C# and Java from 3.0.0-rc.20 or earlier: Dispose() and close() disconnect

`Dispose()` (C#) and `close()` (Java) on a WebSocket client now close its
connection; they used to leave it open
([#451](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/451)).

```csharp
// Before: the listener went on receiving after this method returned
async Task Start()
{
    using var ws = new WebSocketClient("your-api-key", listener);
    await ws.ConnectAsync();
    await ws.SubscribeAsync("trades", "2330");
}

// After: keep the client for as long as you want to receive, then dispose it
_ws = new WebSocketClient("your-api-key", listener);
await _ws.ConnectAsync();
await _ws.SubscribeAsync("trades", "2330");
```

1. Remove a `using` or try-with-resources around a client that should go on
   receiving after it.
2. `OnDisconnected` / `onDisconnected` now also comes after `Dispose()` /
   `close()`. If it uses the client, such as `client.LastDisconnect`, that throws
   then; use the argument, or read it after `await DisconnectAsync()` /
   `disconnect().join()` and before disposing.

---

### Java from 3.0.0-rc.21 or earlier: historical(), snapshot(), technical() and corporateActions()

These groups of `FugleRestClient` now work like `intraday()` and `ownership()`
([#506](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/506)). Only
Java changes. Java is not published yet, so this concerns you only if you build
it from source.

| | Before | Now |
|---|---|---|
| Blocking | `candlesSync(symbol, params)` | `getCandles(symbol, params)` |
| Async | `getCandles(symbol, params)` | `getCandlesAsync(symbol, params)` |
| Without params | `candlesSync(symbol, null)` | `getCandles(symbol)`, or `null` as before |
| Exception | `MarketDataException` (checked) | `FugleException` (unchecked) and its subclasses |

| Group | Before: blocking / async | Now: blocking / async |
|---|---|---|
| `stock().historical()` | `candlesSync` / `getCandles` | `getCandles` / `getCandlesAsync` |
| | `statsSync` / `getStats` | `getStats` / `getStatsAsync` |
| `stock().snapshot()` | `quotesSync` / `getQuotes` | `getQuotes` / `getQuotesAsync` |
| | `moversSync` / `getMovers` | `getMovers` / `getMoversAsync` |
| | `activesSync` / `getActives` | `getActives` / `getActivesAsync` |
| `stock().technical()` | `smaSync` / `getSma` | `getSma` / `getSmaAsync` |
| | `rsiSync` / `getRsi` | `getRsi` / `getRsiAsync` |
| | `kdjSync` / `getKdj` | `getKdj` / `getKdjAsync` |
| | `macdSync` / `getMacd` | `getMacd` / `getMacdAsync` |
| | `bbSync` / `getBb` | `getBb` / `getBbAsync` |
| `stock().corporateActions()` | `capitalChangesSync` / `getCapitalChanges` | `getCapitalChanges` / `getCapitalChangesAsync` |
| | `dividendsSync` / `getDividends` | `getDividends` / `getDividendsAsync` |
| | `listingApplicantsSync` / `getListingApplicants` | `getListingApplicants` / `getListingApplicantsAsync` |
| `futopt().historical()` | `candlesSync` / `getCandles` | `getCandles` / `getCandlesAsync` |
| | `dailySync` / `getDaily` | `getDaily` / `getDailyAsync` |

```java
// Before
try {
    String candles = client.stock().historical().candlesSync("2330", null);
} catch (MarketDataException e) {
    System.err.println(e.getMessage());
}
client.stock().snapshot().getQuotes("TSE", null)
    .thenAccept(System.out::println);
```

```java
// After
try {
    String candles = client.stock().historical().getCandles("2330");
} catch (FugleException e) {
    System.err.println(e.getCode() + " " + e.getMessage());
}
client.stock().snapshot().getQuotesAsync("TSE")
    .thenAccept(System.out::println);
```

Rename the async calls first, `getXxx` to `getXxxAsync`, and then the blocking
ones, `xxxSync` to `getXxx`; in the other order the two get mixed up.

**The compiler does not catch these.** Search for them:

- **A `getXxx()` whose result is not used as a `CompletableFuture`**: ignored,
  kept in a `var` or `Object`, or only printed. It still compiles, but now
  blocks the calling thread until the response arrives, which matters in a
  WebSocket callback or on a UI thread. A failure you never saw, because
  nothing read the future, is now thrown there.
- **Your own method that declares `throws MarketDataException`** and calls one of
  these. It still compiles, and so does a `catch (MarketDataException e)` around
  it, but that no longer catches anything: a `FugleException` goes past it.
  Remove the `throws`, and the compiler points out the `catch` clauses to change.
- **A `try` that also contains another call throwing `MarketDataException`**, such
  as one on a generated `RestClient`. Its `catch (MarketDataException e)` still
  compiles, but only catches the error of that other call. Add a
  `catch (FugleException e)`.
- **`catch (RuntimeException e)` before `catch (Exception e)`**. The error used to
  reach the second, as `MarketDataException` is checked; `FugleException` is a
  `RuntimeException`, so it now ends up in the first.
- **`instanceof MarketDataException`** in a `catch (Exception e)`. It is now always
  false; test for `FugleException`, or `AuthException`, `RateLimitException` and
  `ApiException`.
- **`handle()`, `exceptionally()` or `whenComplete()` directly on the future**. They
  used to receive the `MarketDataException` itself. From `getXxxAsync()` they
  receive a `CompletionException` whose cause is the `FugleException`, so
  `e instanceof FugleException` is always false there, and `e.getMessage()` starts
  with the class name of the cause. Use `FugleException.unwrap(e)`, or
  `e.getCause()`:

  ```java
  // Before
  client.stock().historical().getCandles("2330", null)
      .exceptionally(e -> {
          if (e instanceof MarketDataException) {
              System.err.println(e.getMessage()); // API error (status 404): …
          }
          return null;
      });
  ```

  ```java
  // After
  client.stock().historical().getCandlesAsync("2330")
      .exceptionally(e -> {
          FugleException error = FugleException.unwrap(e);
          System.err.println(error.getCode() + " " + error.getMessage()); // 2003 API error (status 404): …
          return null;
      });
  ```

  `join()` and `get()` wrap the error once, as before: only the class of the cause
  changes, from `MarketDataException` to `FugleException`.
- **A `null` period** passed to a `technical()` method. It used to be sent as 0;
  now it is error 1005, and no request is sent.

Classes compiled against the old version fail with `NoSuchMethodError` until
you compile them again. The variable types change too, such as
`StockHistoricalClient` to `FugleRestClient.StockHistoricalClientWrapper`.

A `RestClient` from a `MarketdataUniffi.newRestClientWith…` factory, which
[custom TLS](bindings/java/README.md#advanced-custom-tls--self-signed-servers)
needs, does **not** change: there `getXxx()` stays async, `xxxSync()` blocking
and the exception `MarketDataException`, in every group.

---

## Common Issues

### "ConfigError: Configuration error: Provide exactly one non-empty credential: API key, bearer token, or SDK token"

**Cause:** You provided zero or multiple authentication methods, or one that
is only whitespace. Python raises `ConfigError` (code 1004; 2.x raised
`TypeError`), Node an `Error` with `code` 1004 (1.x threw `TypeError`).

**Solution:** Pass exactly one of `api_key`, `bearer_token`, or `sdk_token`:

```python
# ✓ Correct
client = RestClient(api_key="key")

# ✗ Wrong - no auth provided
client = RestClient()

# ✗ Wrong - multiple auth provided
client = RestClient(api_key="key", bearer_token="token")
```

---

### "ConfigError: initial_delay must be >= 100ms"

**Cause:** Invalid configuration value provided.

**Solution:** Check configuration constraints in [docs/configuration.md](docs/configuration.md). For `ReconnectConfig`:

- `max_attempts`: any value; 0 means unlimited (the default)
- `initial_delay_ms`: Must be >= 100ms
- `max_delay_ms`: Must be >= `initial_delay_ms`

---

### Health Check Not Running

**Cause:** v0.3.0 changed the default to `enabled: false`. 3.0 turned it
on again (passive, 35 s; see
[Defaults that changed](#defaults-that-changed)), so this only applies to
the 0.x releases.

**Solution:** Explicitly enable health checks if needed:

```python
ws = WebSocketClient(
    api_key="key",
    health_check=HealthCheckConfig(enabled=True)
)
```

---

## Automated Migration Tools

### Python Migration Script

```bash
# Transform all Python files in directory
python migration/migrate-python.py --path src/

# Dry run (show changes without writing)
python migration/migrate-python.py --path src/ --dry-run

# Process single file
python migration/migrate-python.py --path src/client.py
```

### JavaScript Migration Script

```bash
# Transform all JavaScript/TypeScript files
npx jscodeshift -t migration/migrate-javascript.js src/

# Dry run (show changes without writing)
npx jscodeshift -t migration/migrate-javascript.js src/ --dry

# Process specific extensions only
npx jscodeshift -t migration/migrate-javascript.js src/ --extensions=ts,tsx
```

### Post-Migration Validation

```bash
# Validate migration completed successfully
./migration/validate-migration.sh
```

Both tools support `--dry-run` for previewing changes before applying them.

---

## Getting Help

If you encounter migration issues:

1. Check [docs/configuration.md](docs/configuration.md) for configuration reference
2. Review the example programs for [Go](bindings/go/examples),
   [Java](bindings/java/examples), [C++](bindings/cpp/examples) and
   [Rust core](core/examples), or the README of your language
3. File an issue on GitHub with your migration error
