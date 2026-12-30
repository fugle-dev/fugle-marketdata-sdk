# Configuration Reference

This document is the reference for the WebSocket configuration options, and for the REST request timeout, proxy and certificate settings, available in the Fugle Market Data SDK across all supported languages.

**Key Principles:**

- Configuration is validated at construction time (fail-fast): an invalid one
  throws an error immediately, not at connection time. The exceptions:
  - A generated UniFFI constructor that cannot fail (`new_with_config`,
    `new_with_options`, ...) keeps the error and `connect()` returns it. The
    C#, Go and Java wrappers and C++'s `fugle::marketdata::WebSocketClient` use
    the fallible `new_with_credentials`, so they fail at construction; the
    generated C++ API has both kinds.
  - A WebSocket `base_url` that includes the version (`.../v1.0`): in C#, Go,
    Java and C++ the client is created, and `connect()` and the client's URL
    (`Url` / `URL()` / `url()`) fail with code 1004. Node.js (code 1004) and
    Python (`TypeError`) refuse it in the constructor. A REST client refuses
    it when it is created, except in Rust, where `base_url()` reports it on the
    first request and `try_base_url()` at once.
  - An unknown streaming version is reported at that same point in C# and C++.
  - A [custom root CA](#custom-root-ca) is read by a WebSocket client on
    `connect()`.
- All config options have sensible defaults

---

## ReconnectConfig / ReconnectOptions

Controls automatic reconnection behavior after WebSocket connection drops.

**Auto-reconnect is on by default in every language** (3.0.0, #149): a client
created without a reconnect config reconnects after an unexpected drop,
retrying without an attempt limit, and subscribes again once it is back. Pass
a reconnect config only to tune it or to turn it off.

### Options Reference

| Option | Type | Default | Min | Max | Description |
|--------|------|---------|-----|-----|-------------|
| `enabled` | bool | true | - | - | Whether auto-reconnect is active (Go: use `WithoutReconnect()`) |
| `max_attempts` | u32/int/number | 0 (unlimited) | 0 | - | Maximum reconnection attempts before giving up; 0 means never give up |
| `initial_delay_ms` | u64/int/number | 1000 | 100 | - | Initial backoff delay in milliseconds; the first wait is in (initial/2, initial] after jitter |
| `max_delay_ms` | u64/int/number | 60000 | >= initial_delay_ms | - | Maximum backoff delay cap in milliseconds |

**Constraints:**

- `initial_delay_ms` must be >= 100ms (prevent connection storms)
- `max_delay_ms` must be >= `initial_delay_ms` (logical constraint)
- Both are validated by core in every language, whether or not `enabled` is
  false: a configuration error (code 1004) in every language (Python:
  `ConfigError`, a `MarketDataError`, since #171). Node.js, Python and
  the C#, Go and Java wrappers raise it from the constructor, as does the
  generated `new_with_credentials`; the generated constructors that cannot
  fail (`new_with_config`, `new_with_options`, ...) return it from
  `connect()`.
- Zero in C#, Go, Java and C++ means the default, like leaving the value out.
  Python and Node.js check a zero delay like any other value, so it is code
  1004; `max_attempts` 0 is unlimited in every language.

**Backoff Strategy:** Exponential backoff with random jitter. The base delay
doubles on each attempt until hitting the `max_delay_ms` cap, and each wait
takes 0–50% off the base at random, so it never exceeds `max_delay_ms`
(#227, #297). With the defaults the waits are about 1s → 2s → 4s → 8s → 16s
→ 32s → 60s (each minus 0–50%), then that last wait, fixed between 30 and
60s, repeated until the connection is back. The jitter is drawn per client
when a reconnect starts and kept until it succeeds (or `reconnect()` is
called), so clients dropped together (a server restart, say) do not all
reconnect at the same moment, at the cap included, and one client's waits
never get shorter.

**Giving up:** with a non-zero `max_attempts`, after that many failed
attempts; and, whatever `max_attempts`, when an attempt's credentials are
rejected (the server answers the auth frame with `error` code 1000), since
the same credentials would be rejected again (#201). Either way the client
emits `ReconnectFailed` (Node/Python: `error` code 3005; C#/Go/Java/C++:
`OnReconnectFailed`) and stays closed; a rejection is reported as
`Unauthenticated` (`unauthenticated` / `OnUnauthenticated`) right before it.
A `connect()` waiting on the reconnect (#230) — `connect()` made during an
automatic reconnect waits for it instead of opening another connection —
fails at the same time: with code 3005 after the last attempt, and after a
rejection with `AuthError` (2002; Node rejects with an `Error` with that
`code`). `disconnect()` during the reconnect ends that wait with
code 2010. A token that expires is replaced with `set_credentials` /
`setCredentials` before it does, so the next reconnect sends the new one; see
[Changing credentials](#changing-credentials).

**What is not retried** is a short list; every other close reconnects:
`disconnect()` or reconnect disabled; the server closing with code 1000
(normal closure); and the server rejecting the credentials on a live
connection — the last `error` frame before the connection ended had code 1000,
however it then ended: with a Close, with or without a code, or with none, the
connection just dropped or silent until the heartbeat timeout. Otherwise,
closes with 1001 (server restart, no auth request within 60 s), 1008,
1006, no code, or any code the SDK does not know all reconnect, as does the
connection limit, which the server may end either with
`Close(1001, "Maximum number of connections reached")` or with an
`error{1003}` then `Close(1013)`. An auth-phase `error` with any other code (1011 auth service
unavailable, 1004 no auth request received, 1003 failed validation; 1003
with the connection-limit message is below) is not a rejection: it is
reported as an `error` (code 2001) and the reconnect goes on.

**At the connection limit** the attempt fails with code 2012
(`CONNECTION_LIMIT`) instead of 2001 (#300): `connect()` raises
`ConnectionError` (Python; C# / Go / Java / C++ the `ConnectionError`
variant; Node rejects with an `Error`), and the `error` callback receives a
`WebSocketError` (Python; Node an `Error`; C# / Go / Java / C++ `on_error`'s
`ErrorInfo`) with code 2012. The SDK recognises it from a Close 1013, or an
auth-phase `error` 1003 or Close 1001 whose message / reason is exactly
`Maximum number of connections reached`; a 1003 with another message is a
failed validation and a 1001 with another reason a restart, both still 2001.
It is retried like any other failed attempt, and each failed attempt reports
2012 as an `error`. Retrying is on
purpose: after a dropped connection the server can go on counting the old one
until it notices it is gone, so the reconnect is refused for a while and then
succeeds without anything changing on your side. If the limit is reached
because too many clients share the key, that does not clear by itself; set
`max_attempts` to give up (`ReconnectFailed`, 3005) instead of retrying at
`max_delay_ms` until a slot frees, or react to 2012 in your `error` handler.

**When the server's certificate is rejected** (expired, for another host
name, from an issuer that is not trusted) the reconnect goes on too, although
the error's `source_kind` is `auth`: the certificate may be replaced while the
client waits. Each failed attempt reports code 2013 (`TLS_CERTIFICATE`) as an
`error`. If the certificate or your trust settings have to be fixed first,
react to 2013 in your `error` handler, or set `max_attempts` to give up.

### Subscriptions after a reconnect

After an automatic reconnect the SDK restores your subscriptions by itself.
There is no need to subscribe again from an `authenticated`
callback. One that subscribes the same symbol every time sends it once more on
every reconnect, on top of the one the SDK restores; nothing is delivered
twice ([migration guide §5](../MIGRATION.md#5-auto-reconnect-is-on-by-default)).
A `subscribe` or `unsubscribe` of your own may be called at any point of a
reconnect.

The subscriptions may come back in several `subscribed` messages, not in the
order you made them. One the server refused does not affect the others. One
refused for any reason but the limit is kept, and asked for again on every
reconnect. What becomes of one refused because your account's subscription limit
was reached (`error` 1001) depends on the server:

- **The server echoes `requestId`** with its `error`, as the Fugle server does
  (checked on 2026-12-30): a subscription it never confirmed with `subscribed`
  is removed. It is no longer listed, and is not asked for again; subscribe again once there is room. The `error` callback
  receives code 3007, whose message names what was removed and what was kept,
  ahead of the server's own `error` message. A subscription that was confirmed
  before is kept and asked for again on every reconnect. One that may have
  taken effect, though never confirmed, is kept too, until it is refused again
  after a reconnect.
- **The server does not**: the SDK keeps it and asks for it again on every
  reconnect, with the same `error` each time. `unsubscribe` it if you no longer
  want it.

The SDK puts a `requestId` on every subscribe it sends, so the `subscribed` and
`error` messages that answer one carry it at the top level when the server echoes
it. Ids starting `fm:` are made by the SDK and reserved for it.

A futures alias such as `TXF1!` and the contract it stands for are one
subscription, and so are an index and its alias (`IX0002` and `TW50`):
unsubscribing either ends both. Before `subscribed` has arrived for both, after
a reconnect too, unsubscribe both; otherwise the other one may stay listed and
come back on the next reconnect. For the same reason, do not unsubscribe one
and subscribe the other before the `subscribed` of the first has arrived: that
unsubscribe may end the new subscription too
([#630](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/630)).

Subscriptions made before `connect()` are sent one frame per call. To send many
symbols in one, pass them as an array.

**The SDK does not fetch what you missed while disconnected**, and its
dropped-message count does not include it. A `snapshot` may arrive when the SDK
subscribes again, but that is not guaranteed. This matters most for `trades`,
which are not sent again. If you need every trade, read them from the REST
`intraday/trades` endpoint (stock or futopt):

- **Start from the last trade you received**, not from the `disconnect` event:
  a connection that dies silently is noticed only after 35 s by default. Wait
  until the `subscribed` for that symbol has arrived again before you read, so
  that no trade falls in between.
- **Page back.** One call returns the newest 50 trades unless you pass `limit`
  (at most 500); raise `offset` until you reach that last trade. New trades
  shift the pages while the market is open, and the result overlaps what the
  WebSocket delivers, so expect duplicates.
- **Ask for what you subscribed to**: odd lots and the after-hours session have
  to be requested, otherwise you get board lots and the regular session.

Subscribe once, after `connect()` returns:

```python
stock.connect()
stock.subscribe("trades", "2330")
```

If it has to be done from the `authenticated` callback, do it only the first
time:

```python
subscribed = False

def on_authenticated(frame):
    global subscribed
    if not subscribed:
        subscribed = True
        stock.subscribe("trades", "2330")

stock.on("authenticated", on_authenticated)
stock.connect()
```

### Subscriptions after a new `connect()`

Only a reconnect restores subscriptions: an automatic one, or Rust's
`reconnect()`. A `connect()` you make after the connection is over starts with
none, and nothing reports it: no error, just no data. That is so after:

- your own `disconnect()`;
- the SDK gave up: rejected credentials, or the last reconnect attempt failed;
- the server closed with code 1000;
- a drop with auto-reconnect turned off.

Subscribe again once `connect()` has completed. A "first time only" flag like
the one above has to be reset first. Which client to do it on:

- **Python, Node.js, C#, Java, C++, and Go with `WithListener`**: the same
  client, unless you have closed or disposed of it.
- **Go with `Messages()`**: after `Disconnect()`, or once `Messages()` is
  closed, `Connect()` returns 2010 (`CLIENT_CLOSED`). Create a new client.
- **Rust**: a closed client returns `ClientClosed` (2010) from `connect()` and
  `reconnect()`. Create a new `WebSocketClient`. After a `connect()` or
  `reconnect()` that merely failed, the client is not closed: call `connect()`
  again, and the subscriptions it holds are sent.

### Language-Specific Examples

#### Python

```python
from fugle_marketdata import WebSocketClient, ReconnectConfig

# Default: auto-reconnect on, unlimited attempts
ws = WebSocketClient(api_key="your-api-key")

# Custom reconnect configuration
reconnect = ReconnectConfig(
    max_attempts=10,
    initial_delay_ms=2000,
    max_delay_ms=120000
)
ws = WebSocketClient(api_key="your-api-key", reconnect=reconnect)

# Turn auto-reconnect off
ws = WebSocketClient(api_key="your-api-key", reconnect=ReconnectConfig.disabled())
```

#### JavaScript/TypeScript

```typescript
import { WebSocketClient } from '@fugle/marketdata';

// Default: auto-reconnect on, unlimited attempts
const ws = new WebSocketClient({ apiKey: 'your-api-key' });

// Custom reconnect configuration
const ws = new WebSocketClient({
  apiKey: 'your-api-key',
  reconnect: {
    maxAttempts: 10,
    initialDelayMs: 2000,
    maxDelayMs: 120000,
  },
});

// Turn auto-reconnect off
const ws = new WebSocketClient({ apiKey: 'your-api-key', reconnect: { enabled: false } });
```

#### Java

```java
import tw.com.fugle.marketdata.*;

// Default: auto-reconnect on, unlimited attempts
FugleWebSocketClient client = FugleWebSocketClient.builder()
    .apiKey("your-api-key")
    .stock()
    .build();

// Custom reconnect configuration
FugleWebSocketClient withReconnect = FugleWebSocketClient.builder()
    .apiKey("your-api-key")
    .stock()
    .reconnect(ReconnectOptions.builder()
        .maxAttempts(10)
        .initialDelayMs(2000L)
        .maxDelayMs(120000L)
        .build())
    .build();

// Turn auto-reconnect off
FugleWebSocketClient withoutReconnect = FugleWebSocketClient.builder()
    .apiKey("your-api-key")
    .stock()
    .reconnect(ReconnectOptions.builder().enabled(false).build())
    .build();
```

#### Go

```go
import marketdata "github.com/fugle-dev/fugle-marketdata-go/v3"

// Default: auto-reconnect on, unlimited attempts
client, err := marketdata.NewFugleWebSocketClient(
    marketdata.WithApiKey("your-api-key"),
)

// Custom reconnect configuration
client, err := marketdata.NewFugleWebSocketClient(
    marketdata.WithApiKey("your-api-key"),
    marketdata.WithReconnect(marketdata.ReconnectConfig{
        MaxAttempts:    10,
        InitialDelayMs: 2000,
        MaxDelayMs:     120000,
    }),
)

// Turn auto-reconnect off
client, err := marketdata.NewFugleWebSocketClient(
    marketdata.WithApiKey("your-api-key"),
    marketdata.WithoutReconnect(),
)
```

`ReconnectConfig` has no on/off field: its zero values mean "use default", so
`WithReconnect(ReconnectConfig{MaxAttempts: 10})` keeps auto-reconnect on.
Between `WithReconnect` and `WithoutReconnect`, the last option given wins.

#### C\#

```csharp
using FugleMarketData;

// Default: auto-reconnect on, unlimited attempts
using var withDefaults = new WebSocketClient(
    new WebSocketClientOptions { ApiKey = "your-api-key" }, listener);

// Custom reconnect configuration
using var tuned = new WebSocketClient(new WebSocketClientOptions
{
    ApiKey = "your-api-key",
    Reconnect = new ReconnectOptions
    {
        MaxAttempts = 10,
        InitialDelayMs = 2000,
        MaxDelayMs = 120000,
    },
}, listener);

// Turn auto-reconnect off
using var withoutReconnect = new WebSocketClient(new WebSocketClientOptions
{
    ApiKey = "your-api-key",
    Reconnect = new ReconnectOptions { Enabled = false },
}, listener);
```

#### C++

`md::ReconnectOptions` is the generated `ReconnectConfigRecord` (`md` is
`fugle::marketdata`, from `fugle_marketdata.hpp`).
Leave `reconnect` out for the defaults, or set `.enabled = false` to turn
auto-reconnect off. `enabled` is a `std::optional<bool>` that is unset by
default, meaning "use default" (on), and zero numeric fields mean "use default"
too.

```cpp
md::WebSocketClient tuned({.api_key = "your-api-key"},
    {.reconnect = md::ReconnectOptions{.max_attempts = 10, .initial_delay_ms = 2000, .max_delay_ms = 120000}});

md::WebSocketClient without_reconnect({.api_key = "your-api-key"},
    {.reconnect = md::ReconnectOptions{.enabled = false}});
```

---

## HealthCheckConfig / HealthCheckOptions

Controls WebSocket liveness detection. **Enabled by default in every language**
(3.0): when the connection stays silent too long it is declared dead
(`HeartbeatTimeout`, then `Disconnected` with intent `Network`) and
auto-reconnect takes over (see [ReconnectConfig](#reconnectconfig--reconnectoptions)).
The server sends a heartbeat every 30 seconds. *Any* inbound frame — data,
heartbeat or pong — counts as a sign of life.

### Options Reference

| Option | Type | Default | Min | Applies | Description |
|--------|------|---------|-----|---------|-------------|
| `enabled` | bool | true | - | both modes | Whether liveness detection is active (Go: use `WithoutHealthCheck()`) |
| `heartbeat_timeout_ms` | u64/int/number | 35000 | 5000 | **`probe_enabled: false` only** | Maximum gap between inbound frames before the connection is declared dead |
| `probe_enabled` | bool | false | - | - | Confirm a silent connection with a ping instead of declaring it dead on a timeout |
| `idle_probe_after_ms` | u64/int/number | 30000 | 5000 | `probe_enabled: true` only | Silence before the probe is sent |
| `probe_timeout_ms` | u64/int/number | 5000 | 1000 | `probe_enabled: true` only | Wait for any inbound frame after the probe |

JavaScript spells them `heartbeatTimeoutMs`, `probeEnabled`, `idleProbeAfterMs`
and `probeTimeoutMs`; Java, Go and C# use the same names in their own casing.

The legacy SDKs' `ping_interval` / `max_missed_pongs` (Python 2.x) and
`pingInterval` / `maxMissedPongs` (Node 1.x) are accepted and ignored, with a
warning (`FugleHealthCheckWarning`, code `FUGLE_HEALTH_CHECK_LEGACY_OPTIONS`);
they are not converted to the options above. Python also takes 2.x's
positional order, `HealthCheckConfig(enabled, ping_interval, max_missed_pongs)`.
See the [migration guide](../MIGRATION.md#drop-in-compatible-no-changes-needed).

**Constraints:**

- A value below its minimum is a configuration error (code 1004), whether or
  not its mode is in use. Zero is below it in Python and Node.js; in C#, Go,
  Java and C++ zero means the default.
- In passive mode, `heartbeat_timeout_ms` values below the server's 30 s
  heartbeat period cause repeated false disconnects.

### Passive and probe mode

| `probe_enabled` | What happens | Detection time | Verdict |
|---|---|---|---|
| `false` (default) | Silent for `heartbeat_timeout_ms` → dead | `heartbeat_timeout_ms` (35 s) | a guess |
| `true` | Silent for `idle_probe_after_ms` → one `{"event":"ping"}` is sent; nothing arrives within `probe_timeout_ms` → dead | `idle_probe_after_ms + probe_timeout_ms` (35 s) | confirmed |

**With `probe_enabled: true`, `heartbeat_timeout_ms` does not apply.**

In passive mode a server heartbeat that is more than 5 s late is
indistinguishable from a dead connection, so the SDK disconnects a healthy
connection. Probe mode asks first. Its defaults are chosen so that **turning on
`probe_enabled` and nothing else costs nothing**:

- `idle_probe_after_ms` defaults to 30000, the server's heartbeat period. While
  heartbeats arrive on time the silence never reaches it, and **no ping is
  sent at all**.
- Only when a heartbeat is late — exactly the case that causes false
  disconnects in passive mode — is one ping sent. A live server answers and the
  connection stays up; a dead one does not, and the connection is declared
  dead.
- Detection stays at 30 s + 5 s = 35 s, the same as passive mode.

For faster detection, lower `idle_probe_after_ms` (and, if you like,
`probe_timeout_ms`). While market data flows the silence never builds up and no
ping is sent, so an active subscription gets fast detection for free. Detecting
faster than the server's own heartbeat is impossible without traffic, though:
below 30000, **a ping is sent in every gap between heartbeats** whenever no data
flows (after hours, quiet symbols).

A probe that cannot even be written within `probe_timeout_ms` (the write path
is stuck) counts as unanswered: the connection is declared dead on time.

**Not covered: a half-open connection** where the server still sends but our
writes no longer reach it. The server's heartbeat is a broadcast and keeps
arriving, resetting the silence, so the probe never fires.

### Server cost

Every probe is a request the server handles and records. Estimated load from
**10 000 concurrent connections** during a quiet period:

| `idle_probe_after_ms` | Pings per 30 s gap, per connection | 10 000 connections |
|---|---|---|
| 30000 (default) | about 0 (only when a heartbeat is late) | close to 0 |
| 15000 | about 1 | about 330 / s |
| 10000 | about 2 | about 670 / s |
| 5000 | about 5 | about 1700 / s |

5000 is **not recommended** for deployments with tens of thousands of
connections.

### Measuring latency

Every client also has `measure_latency` (`measureLatency` in JavaScript,
`MeasureLatencyAsync` in C#, `MeasureLatency` in Go, `measureLatency` in Java):
it sends one ping, waits for its pong and returns the round trip —
`Duration` in Rust, milliseconds elsewhere. It works whether or not
`probe_enabled` is set and sends nothing in the background; call it when you
want to know (before placing an order, when your own watchdog fires). The
timeout defaults to 5000 ms. It fails with `ClientClosed` (2010) when not
connected, `ConnectionError` (2001) when the connection closes before the pong,
and `TimeoutError` (3001) when no pong arrives in time.

The existing `ping()` is unchanged: fire and forget, as in the old SDK, with the
pong delivered to your message handler. The pongs of the SDK's own pings (the
probe and `measure_latency`) are not delivered.

### Language-Specific Examples

#### Python

```python
from fugle_marketdata import WebSocketClient, HealthCheckConfig

# Default: enabled, 35s timeout
ws = WebSocketClient(api_key="your-api-key")

# Longer timeout
ws = WebSocketClient(api_key="your-api-key",
                     health_check=HealthCheckConfig(heartbeat_timeout_ms=60000))

# Confirm before disconnecting: still 35s, no pings while heartbeats are on time
ws = WebSocketClient(api_key="your-api-key",
                     health_check=HealthCheckConfig(probe_enabled=True))

# Know within 10s
ws = WebSocketClient(api_key="your-api-key",
                     health_check=HealthCheckConfig(probe_enabled=True,
                                                    idle_probe_after_ms=5000,
                                                    probe_timeout_ms=5000))

# Turn it off
ws = WebSocketClient(api_key="your-api-key", health_check=HealthCheckConfig(enabled=False))
```

#### JavaScript/TypeScript

```typescript
import { WebSocketClient } from '@fugle/marketdata';

// Default: enabled, 35s timeout
const ws = new WebSocketClient({ apiKey: 'your-api-key' });

// Longer timeout
const ws = new WebSocketClient({ apiKey: 'your-api-key', healthCheck: { heartbeatTimeoutMs: 60000 } });

// Confirm before disconnecting: still 35s, no pings while heartbeats are on time
const ws = new WebSocketClient({ apiKey: 'your-api-key', healthCheck: { probeEnabled: true } });

// Know within 10s
const ws = new WebSocketClient({
  apiKey: 'your-api-key',
  healthCheck: { probeEnabled: true, idleProbeAfterMs: 5000, probeTimeoutMs: 5000 },
});

// Turn it off
const ws = new WebSocketClient({ apiKey: 'your-api-key', healthCheck: { enabled: false } });
```

#### Java

```java
import tw.com.fugle.marketdata.*;

// Longer timeout (default: enabled, 35s)
FugleWebSocketClient client = FugleWebSocketClient.builder()
    .apiKey("your-api-key")
    .stock()
    .healthCheck(HealthCheckOptions.builder().heartbeatTimeoutMs(60000L).build())
    .build();

// Turn it off: HealthCheckOptions.builder().enabled(false).build()
// Probe mode: HealthCheckOptions.builder().probeEnabled(true).idleProbeAfterMs(10000L).build()
```

#### Go

```go
// Longer timeout (default: enabled, 35s)
client, err := marketdata.NewFugleWebSocketClient(
    marketdata.WithApiKey("your-api-key"),
    marketdata.WithHealthCheck(marketdata.HealthCheckConfig{HeartbeatTimeoutMs: 60000}),
)

// Turn it off: marketdata.WithoutHealthCheck()
// Probe mode: marketdata.HealthCheckConfig{ProbeEnabled: true, IdleProbeAfterMs: 10000}
```

#### C\#

```csharp
// Longer timeout (default: enabled, 35s)
using var client = new WebSocketClient(new WebSocketClientOptions
{
    ApiKey = "your-api-key",
    HealthCheck = new HealthCheckOptions { HeartbeatTimeoutMs = 60000 },
}, listener);

// Turn it off: HealthCheck = new HealthCheckOptions { Enabled = false }
// Probe mode: HealthCheck = new HealthCheckOptions { ProbeEnabled = true, IdleProbeAfterMs = 10000 }
```

---

## Auth Timeout

How long the auth handshake may take once the WebSocket is open: from the
auth frame being sent until the server's verdict arrives (#199). It applies to
the first connect and to every reconnect; elapsing it fails the attempt with
a timeout error (code 3001, `TimeoutError` with operation `"WebSocket
authentication"`). It is independent of the transport timeout (Rust
`connect_timeout`, 30 s), which covers only the TCP + TLS + HTTP upgrade
before it, and no ordering between the two is enforced.

Before 3.0.0 / core 0.9.0 the limit was hardcoded at 10 s in every client;
the default is unchanged. Raise it where the round trip to the server is
slow (outside a broker's network, across regions). The server itself gives a
client 60 s to authenticate, so a client-side limit above that cannot
help.

### Options Reference

| Option | Type | Default | Min | Description |
|--------|------|---------|-----|-------------|
| `auth_timeout_ms` | u64/int/number | 10000 | 1 | Auth handshake limit in milliseconds |

**Constraints:**

- Must be greater than 0. Node.js and Python raise a configuration error
  (code 1004; Python: `ConfigError`) from the constructor; the C# wrapper
  throws `ArgumentOutOfRangeException`; the Go option returns an error.
- In the generated Go, Java and C++ record (`ConnectionConfigRecord`)
  the zero value means "use default", like every other record, so a
  zero-valued or omitted record keeps the 10 s default.

### Language-Specific Examples

#### Python

```python
from fugle_marketdata import WebSocketClient

ws = WebSocketClient(api_key="your-api-key", auth_timeout_ms=15000)
```

#### Node.js

```javascript
const ws = new WebSocketClient({ apiKey: 'your-api-key', authTimeoutMs: 15000 });
```

#### Rust

```rust
use fugle_marketdata::{AuthRequest, websocket::ConnectionConfig};
use std::time::Duration;

let config = ConnectionConfig::builder(url, AuthRequest::with_api_key("your-api-key"))
    .auth_timeout(Duration::from_secs(15))
    .build();
```

#### Go

```go
client, err := marketdata.NewFugleWebSocketClient(
    marketdata.WithApiKey("your-api-key"),
    marketdata.WithAuthTimeout(15*time.Second),
)
```

#### C\#

```csharp
using var client = new WebSocketClient(new WebSocketClientOptions
{
    ApiKey = "your-api-key",
    AuthTimeoutMs = 15000,
}, listener);
```

#### C++

```cpp
md::WebSocketClient ws({.api_key = "your-api-key"},
    {.connection = md::ConnectionOptions{.auth_timeout_ms = 15000}});
```

#### Generated constructors

With the generated C++ API, `WebSocketClient::new_with_credentials(...,
message_queue, connection)` and `new_with_options(..., message_queue,
connection)` take an optional `ConnectionConfigRecord { auth_timeout_ms }` as
their last argument; pass `std::nullopt` to keep the default. The generated Go
and Java constructors do the same with `nil` / `null`.

---

## REST Request Timeout

How long a REST request may take in all: from the call until the last byte of
the response has arrived (#444). The default is 30 seconds. A request that
takes longer fails with a timeout error (code 3001, `TimeoutError`). If the
server has answered with an HTTP error and only its body is late, you get that
error, with `body` null. When a host has several addresses, each gets a share
of the time to connect, so connecting can time out before the limit.

The one limit covers looking up the host name, connecting, a proxy, the TLS
handshake, waiting for the response, reading the body, every redirect, and
the [automatic resend](errors.md) of a request whose connection the server
closed. A signal does not extend it.

Set it for the whole client:

| Python | Node.js | C# | Go | Java | C++ | Rust |
|---|---|---|---|---|---|---|
| `request_timeout_ms` | `requestTimeoutMs` | `RequestTimeoutMs` | `WithRequestTimeout(d)` | `requestTimeout(Duration)` | `request_timeout_ms` | `with_request_timeout(Duration)` |

The options named `ms` are in milliseconds.

```python
client = RestClient(api_key="your-api-key", request_timeout_ms=60000)
```

```javascript
const client = new RestClient({ apiKey: 'your-api-key', requestTimeoutMs: 60000 });
```

```csharp
using var client = new RestClient(new RestClientOptions
{
    ApiKey = "your-api-key",
    RequestTimeoutMs = 60000,
});
```

```go
client, err := marketdata.NewFugleRestClient(
    marketdata.WithApiKey("your-api-key"),
    marketdata.WithRequestTimeout(60*time.Second),
)
```

```java
import java.time.Duration;
import tw.com.fugle.marketdata.FugleRestClient;

FugleRestClient client = FugleRestClient.builder()
    .apiKey("your-api-key")
    .requestTimeout(Duration.ofSeconds(60))
    .build();
```

```cpp
md::RestClient client({.api_key = "your-api-key"}, {.request_timeout_ms = 60000});
```

```rust
use fugle_marketdata::{Auth, RestClient};
use std::time::Duration;

let client = RestClient::new(Auth::ApiKey("your-api-key".into()))
    .with_request_timeout(Duration::from_secs(60))?;
```

- Less than 1 ms, zero and negative values included, is a configuration error
  (code 1004) when the client is created. There is no value for "no limit";
  use a long one. In C++, and in Java's generated `RestClientOptionsRecord`, a
  negative number becomes a very long timeout instead of an error.
- It is a REST option. In Go, `NewFugleWebSocketClient` returns a
  configuration error for it; in Node.js, `WebSocketClient` accepts and
  ignores it, so that one options object can create both clients.
- In Rust, set it while building the client. Clones made earlier keep their
  own.
- The operating system's host name lookup cannot be cancelled. When a request
  times out on it, a thread waits for the lookup to end, which can take about
  a minute with a DNS server that does not answer. A program that goes on
  sending requests meanwhile has one such thread for each request that timed
  out within that time.

---

## Receiving messages and backpressure

Every client reads the socket on a thread of its own and queues what arrives
for your code. When your code falls behind, the queue fills; what happens then
is set by these options:

| Option | Python | Node.js | C# | Go | Java | C++ (`MessageQueueOptions`) | Rust | Default |
|---|---|---|---|---|---|---|---|---|
| Unread messages held | `message_buffer` | `messageBuffer` | `MessageBuffer` | `WithMessageBuffer(n)` | `messageBuffer(n)` | `buffer` | `message_buffer` | 4096 |
| When it is full | `message_overflow` | `messageOverflow` | `MessageOverflow` | `WithMessageOverflow(...)` | `messageOverflow(...)` | `overflow` | `message_overflow` | drop newest |
| Longest a message may wait | `message_max_age_ms` | `messageMaxAgeMs` | `MessageMaxAgeMs` | `WithMessageMaxAge(d)` | `messageMaxAge(Duration)` | `max_age_ms` | `message_max_age` | no limit |

The values of the second option:

| | Python | Node.js | C# | Go | Java | C++ (`MessageOverflow`) | Rust |
|---|---|---|---|---|---|---|---|
| drop newest | `"drop_newest"` | `'dropNewest'` | `DropNewest` | `MessageOverflowDropNewest` | `DROP_NEWEST` | `kDropNewest` | `DropNewest` |
| drop oldest | `"drop_oldest"` | `'dropOldest'` | `DropOldest` | `MessageOverflowDropOldest` | `DROP_OLDEST` | `kDropOldest` | `DropOldest` |
| unbounded | `"unbounded"` | `'unbounded'` | `Unbounded` | `MessageOverflowUnbounded` | `UNBOUNDED` | `kUnbounded` | `Unbounded` |

- With **drop newest** the queue keeps the messages it holds and discards new
  ones until your code catches up.
- With **drop oldest** the queue discards the oldest message it holds to make
  room for each new one, so what your code reads next is as recent as the
  queue allows. Lifecycle events are never discarded this way, and keep their
  place among the messages.
- With **unbounded** nothing is dropped for lack of room and the queue grows
  as long as your code is behind: memory grows with it.
- A **max age** drops, whatever the policy, the messages that have waited
  longer than that when the next message arrives. With unbounded it bounds
  the queue by time alone. The age is checked only when a message arrives:
  once the server stops sending (after the close, say), the messages still
  queued are delivered however long they have waited. Setting it to zero or
  less is a configuration error: code 1004 in Python (`ConfigError`),
  Node.js and Go, `ArgumentOutOfRangeException` in C#,
  `IllegalArgumentException` in Java (which also refuses less than 1 ms, as
  Go does), and a panic of the Rust builder. In C++ zero means no limit.
- The number of **unread messages held** must be at least 1. Zero is a
  `ValueError` in Python, code 1004 in Node.js and Go,
  `ArgumentOutOfRangeException` in C#, `IllegalArgumentException` in Java and
  a panic of the Rust builder. In C++ zero means the default.

Each drop is counted, and reported: `messages_dropped` / `messagesDropped` /
`OnMessagesDropped` (the first drop at once, then at most once a second), and
`messages_dropped_total()` / `messagesDroppedTotal` / `MessagesDroppedTotal`
for the count on the current connection. Under drop newest the report comes
after the messages queued before the drop. When queued messages are dropped
(drop oldest, max age) the report takes the place of the first of them, so
your code receives it next, and later drops on the same connection are
added to it while it is unread. After a reconnect the queue may still hold
messages of the previous connection: a report of dropping them can come
before that connection's `disconnect` / `Disconnected`, while its total
counts the current connection. With drop newest and a max age both at work,
a report of messages dropped for their age can come before a report made
earlier at the tail, so the totals of successive reports need not grow.

### How far behind your code can fall

| Policy | Delay between the server sending and your code seeing a message, while your code stays slow |
|---|---|
| drop newest | up to buffer × the time your code takes per message. The queue keeps old messages, so the delay does not shrink while your code stays slow |
| drop oldest | up to buffer ÷ the rate messages arrive |
| unbounded | no limit |
| any, with a max age | up to the max age |

Which to choose depends on the channel:

- **books**, **aggregates**, **indices**: each message is a full snapshot, so
  only the latest matters. Drop oldest, or a max age, keeps you current.
- **candles**: drop oldest keeps you current, but a high or low reached in
  the middle of a candle may only appear in a message that was dropped.
- **trades**: each message is a trade of its own. To keep every one, use
  unbounded. Do not take a jump in `serial` for a lost trade: the numbers of
  one symbol's trades are not consecutive, for stocks or futures. The
  dropped-message count says how many messages, of any channel, the SDK dropped
  on the current connection. It does not include what you missed while
  disconnected, or what the server dropped.

### Where messages are dropped

Only the SDK's core queue drops messages, and every drop it makes is counted.
Some languages hold a second buffer between that queue and your code; when it
is full it never drops, it makes the core queue wait, so the backlog ends up
in the core queue and is dropped and counted there. The second buffer only
moves the point where dropping starts:

| How you receive | Second buffer | Drops start at about (defaults) |
|---|---|---|
| Rust `stream()` / `stream_receiver()` | none | 4096 |
| Python `message` / `raw_message` callbacks | none | 4096 |
| C#, C++ handlers; Go `WithListener`; Java with a listener | none: callbacks run on the SDK's thread | 4096 |
| Go `Messages()` | the channel, `WithChannelBuffer(n)` (100) | 4196 |
| Node.js `message` listeners | frames in flight to the JS thread, `messageBuffer` | 8192 |
| Python `messages()` iterator | the iterator's queue, `message_buffer` | 8192 |
| Java `poll()` / `take()` | `queueCapacity(n)` (10000) | 14096 |

The third column adds the two capacities; it is not a measured figure. Under
unbounded without a max age every row drops nothing.

The second buffer delays messages too, and neither drop oldest nor a max age
reaches into it: a message waits there on top of its time in the core queue.
With drop oldest or a max age set, Node.js and Python shrink theirs to at
most 256 messages on their own, so the delay stays close to the bound you
chose. Java's `queueCapacity` and Go's `WithChannelBuffer` are yours to set:
keep them small when you rely on drop oldest or a max age.

A slow handler is the usual cause: a database write in the callback, say.
Keep handlers short and hand slow work to a queue or thread of your own, or
raise the buffer for bursts you expect, such as the market open. Choose unbounded only if
your code catches up eventually and memory is not a concern.

### Callbacks or an iterator, not both

A client delivers each message once, to one consumer:

- **Python**: while a `message` or `raw_message` callback is registered,
  every message goes to the callbacks and a `messages()` iterator receives
  none. Use one or the other.
- **Go**: `WithListener` (callback mode) or `Messages()` / `Errors()`
  (channel mode), chosen when the client is built. In callback mode the
  channels are closed from the start.
- **Java**: a client built with a listener delivers to it; one built without
  delivers through `poll()` / `take()`, which throw in callback mode.
- **Node.js**: `message` listeners only. A message that arrives while no
  `message` listener is registered is not delivered later.
- **C#**: listeners only. **C++**: handlers (or the generated listener)
  only.

---

## Authentication Options

All clients require exactly one authentication method. An empty or whitespace-only value counts as not provided. Providing zero or multiple authentication methods results in a configuration error (code 1004, see [errors.md](errors.md)) at construction time.

### Options Reference

| Option | Type | Description |
|--------|------|-------------|
| `api_key` / `apiKey` / `ApiKey` | string | Fugle API key |
| `bearer_token` / `bearerToken` / `BearerToken` | string | Bearer token for OAuth authentication |
| `sdk_token` / `sdkToken` / `SdkToken` | string | SDK token for partner integrations |
| `base_url` / `baseUrl` / `BaseUrl` | string (optional) | Custom API base URL (for testing or private deployments) |
| `request_timeout_ms` / `requestTimeoutMs` / `RequestTimeoutMs` | number (optional) | How long a request may take in all, 30000 ms by default; see [REST Request Timeout](#rest-request-timeout) |

**Constraint:** Exactly one non-empty `api_key`, `bearer_token`, or `sdk_token` must be provided.

### Language-Specific Examples

#### Python

```python
from fugle_marketdata import RestClient

# API key authentication
client = RestClient(api_key="your-api-key")

# Bearer token authentication
client = RestClient(bearer_token="your-bearer-token")

# SDK token authentication
client = RestClient(sdk_token="your-sdk-token")

# Custom base URL (optional)
client = RestClient(api_key="your-api-key", base_url="https://custom.api.url")
```

#### JavaScript/TypeScript

```typescript
import { RestClient } from '@fugle/marketdata';

// API key authentication
const client = new RestClient({ apiKey: 'your-api-key' });

// Bearer token authentication
const client = new RestClient({ bearerToken: 'your-bearer-token' });

// SDK token authentication
const client = new RestClient({ sdkToken: 'your-sdk-token' });

// Custom base URL (optional)
const client = new RestClient({
  apiKey: 'your-api-key',
  baseUrl: 'https://custom.api.url',
});
```

#### Java

```java
import tw.com.fugle.marketdata.*;

// API key authentication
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
```

#### Go

```go
import marketdata "github.com/fugle-dev/fugle-marketdata-go/v3"

// API key authentication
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
```

#### C\#

```csharp
using FugleMarketData;

// API key authentication
var withApiKey = new RestClient(new RestClientOptions {
    ApiKey = "your-api-key"
});

// Bearer token authentication
var withBearerToken = new RestClient(new RestClientOptions {
    BearerToken = "your-bearer-token"
});

// SDK token authentication
var withSdkToken = new RestClient(new RestClientOptions {
    SdkToken = "your-sdk-token"
});
```

#### C++

```cpp
md::RestClient with_api_key({.api_key = "your-api-key"});
md::RestClient with_bearer_token({.bearer_token = "your-bearer-token"});
md::RestClient with_sdk_token({.sdk_token = "your-sdk-token"});

// Custom base URL (optional)
md::RestClient custom({.api_key = "your-api-key"}, {.base_url = "https://custom.api.url"});
```

### Changing credentials

A token that expires — such as an SDK token, valid for two days — can be
replaced without building a new client: `set_credentials` / `setCredentials`
takes the same three options, exactly one of them, and any kind may replace
any other (an API key by an SDK token, say). The same rule applies as at
construction: zero, several or a blank value is a configuration error (code
1004), and the current credential is kept.

- **WebSocket**: the new credential is sent from the next connection attempt
  on — the next `connect()`, an automatic reconnect, or (Rust) `reconnect()`. A
  connection that is already authenticated is not authenticated again (the
  server takes one auth frame per connection), so replace the token before
  it expires and the next reconnect uses it. Rejected credentials still end
  automatic reconnection (see "Giving up" under
  [ReconnectConfig](#reconnectconfig--reconnectoptions)); after that, set the
  new credential and call `connect()`. On the parent client it changes both
  product clients, built or not; on `ws.stock` / `ws.futopt` only that one.
- **REST**: the next request sends it, including from product clients taken
  before (`client.stock.intraday`, ...). A request already sent keeps the
  credential it was sent with.

```python
ws.set_credentials(sdk_token=new_token)       # ws.stock and ws.futopt
ws.stock.set_credentials(sdk_token=new_token) # ws.stock only
client.set_credentials(sdk_token=new_token)   # RestClient
```

```javascript
ws.setCredentials({ sdkToken: newToken });       // ws.stock and ws.futopt
ws.stock.setCredentials({ sdkToken: newToken }); // ws.stock only
client.setCredentials({ sdkToken: newToken });   // RestClient
```

```rust,ignore
ws.set_credentials(Auth::SdkToken(new_token))?;     // sync or aio WebSocketClient
client.set_credentials(Auth::SdkToken(new_token))?; // RestClient and its clones
```

```csharp
ws.SetCredentials(sdkToken: newToken);      // WebSocketClient
factory.SetCredentials(sdkToken: newToken); // event style: Stock and FutureOption
client.SetCredentials(sdkToken: newToken);  // RestClient
```

```go
err := stream.SetCredentialsWith(marketdata.WithSdkToken(newToken)) // StreamingClient
err = client.SetCredentialsWith(marketdata.WithSdkToken(newToken))  // RestClient
// or SetCredentials(CredentialsRecord{...}) on either
```

```java
ws.setCredentials(Credentials.sdkToken(newToken));     // FugleWebSocketClient
client.setCredentials(Credentials.sdkToken(newToken)); // FugleRestClient
```

```cpp
ws.set_credentials({.sdk_token = new_token});   // md::WebSocketClient
rest.set_credentials({.sdk_token = new_token}); // md::RestClient
```

In Rust a client whose reconnect was rejected is closed: build a new one,
hand it the old one's `credentials_handle()` with `use_credentials_handle()`,
and connect. In Go a rejected automatic reconnect also closes `Messages()`:
create a new `StreamingClient` with the new credential (a rejected first
`Connect()` does not; set the credential and connect again).

---

## Proxy

REST and WebSocket use an HTTP proxy named in the environment, the same way
in every language. There is no client option for it.

| Target | Variables, the first one set wins |
|---|---|
| `https://`, `wss://` | `https_proxy`, `HTTPS_PROXY` |
| `http://`, `ws://` | `http_proxy`, `HTTP_PROXY` |
| hosts to reach directly | `no_proxy`, `NO_PROXY` |

```sh
export HTTPS_PROXY=http://user:password@proxy.example.com:8080
export NO_PROXY=.example.com,10.0.0.0/8
```

- The value is `http://[user:password@]host[:port]`. Without a scheme it is
  `http://`, without a port 80. Percent-encode `@`, `:`, `/`, `\`, `?`, `#`
  and `%` in a user name or password (`p%40ss` for `p@ss`, `DOMAIN%5Cuser` for
  `DOMAIN\user`).
- A lowercase variable wins over the uppercase one even when it is empty; an
  empty value means no proxy. When `REQUEST_METHOD` is set (CGI),
  `HTTP_PROXY` is ignored (on Windows `http_proxy` too).
- `ALL_PROXY` is not read, and neither are the Windows or macOS system proxy
  settings or a PAC file.
- The variables are read once per process, at the first request or
  connection. Changing them afterwards has no effect, so set them before the
  program starts: a Java program cannot set them from inside, and in C# the
  value may not reach the native library.

### Hosts reached directly

`localhost`, `*.localhost`, `127.0.0.0/8` and `::1` never use the proxy. Add
others with `NO_PROXY`, a comma-separated list, not case-sensitive:

| Entry | Matches |
|---|---|
| `*` | every host |
| `example.com`, `.example.com`, `*.example.com` | the name and all its subdomains |
| `example.com:8443`, `[2001:db8::1]:8443` | the same, on that port only |
| `192.0.2.7`, `2001:db8::1` | that address |
| `10.0.0.0/8`, `2001:db8::/32` | addresses in the network |

No DNS lookup is made for this: an address or network entry matches only a
URL that names an address. To turn the proxy off for this SDK alone, use
`NO_PROXY=.fugle.tw`.

### Limits

- Only `http://` proxies with no authentication or Basic authentication. A
  `https://` or SOCKS value is a `ConfigError` (code 1004) on the first
  request or connection, not a direct connection. For NTLM or Kerberos, run
  a local relay and point the variable at it.
- Every connection is a `CONNECT` tunnel, `http://` and `ws://` ones too. A
  proxy that allows `CONNECT` to port 443 only refuses those; the Fugle
  endpoints use 443.
- TLS certificates are checked against the API host, not the proxy.
- REST cannot send a user name or password that is not UTF-8 once
  percent-decoded: it is a `ConfigError`. WebSocket has no such limit.
- REST accepts only a `200` answer to `CONNECT`, WebSocket any `2xx`.
- The proxy sees its own user name and password and the API host name. Over
  `https://` and `wss://` it sees nothing else; over `http://` and `ws://` it
  sees everything, the API key included. Basic authentication is not encrypted
  on the way to an `http://` proxy.
- A debug-level `log` logger in a Rust application shows the first character
  of the proxy user name in the output of the HTTP library.
- The SDK hides a user name and password in `base_url` in its own messages, but
  the logs of the libraries it uses may show them, and the query, once a Rust
  application turns on their debug or trace logs.
- Once a Rust application turns on trace logs, the WebSocket library logs the
  whole authentication message, the API key included. Do not turn them on in
  production.

See [errors.md](errors.md#proxy-errors) for how failures are reported.

---

## Redirects

REST follows up to 10 redirects (301, 302, 303, 307, 308 with a `Location`),
and picks the proxy or a direct connection anew for each. The API key, bearer
token or SDK token is sent only to the scheme, host and port of the original
URL, or to the same host over `https` when the original was `http` on the
default ports. It is never sent from an `https` address to an `http` one, and
once a redirect has left it out it stays out. A user name or password in a
`Location` is not used; one in your base URL follows the credential's rule.
Any other 3xx response is an API error (code 2003).

---

## Custom root CA

For a server whose certificate a private CA issued, give the client that CA's
certificate. It is trusted in addition to the operating system's.

| Language | Option |
|---|---|
| Python | `tls_ca_file` (a path) or `tls_root_cert_pem` (bytes) |
| Node.js | `tlsRootCertPem` |
| C# | `TlsRootCertPem` |
| Go / Java | `TlsConfigRecord` (`RootCertPem` / `rootCertPem`) |
| C++ | `TlsOptions` (`root_cert_pem`), in `tls` of `RestOptions` or `WebSocketOptions` |
| Rust | `TlsConfig::root_cert_pem` |

It must be PEM with at least one `-----BEGIN CERTIFICATE-----` block. Keep only
certificates in the file: other PEM blocks that can be read are ignored, but
one that cannot, such as a damaged private key or an encrypted one with a
`Proc-Type` header, makes the whole file a configuration error. A DER file
(often `.cer` or `.der`) has to be converted first:

```bash
openssl x509 -inform der -in a.cer -out a.pem
```

Content without a PEM certificate, or with one that cannot be read, is a
configuration error (code 1004). `RestClient` reports it when it is created, a
WebSocket client on `connect()`. The content is not read when certificate
checks are turned off (`tls_accept_invalid_certs` and its counterparts).

---

## Validation Error Messages

When configuration validation fails, you'll see one of these error messages:

### Authentication Errors

**"Configuration error: Provide exactly one non-empty credential: API key, bearer token, or SDK token"**

- **Cause:** Zero or multiple authentication methods provided, or the only one is empty or whitespace
- **Error:** code 1004 (`client`) — Python `ConfigError` (a `MarketDataError`), Node.js `Error`, C# `MarketDataException`, Go `*MarketDataError`, Java `FugleException`
- **Solution:** Pass exactly one non-empty auth method

**Example (Python):**

```python
# ✗ Wrong - no auth
client = RestClient()
# ConfigError: Configuration error: Provide exactly one non-empty credential: ...

# ✗ Wrong - multiple auth
client = RestClient(api_key="key", bearer_token="token")
# ConfigError: Configuration error: Provide exactly one non-empty credential: ...

# ✗ Wrong - empty key
client = RestClient(api_key="")
# ConfigError: Configuration error: Provide exactly one non-empty credential: ...

# ✓ Correct - exactly one auth
client = RestClient(api_key="key")
```

### ReconnectConfig Errors

**"initial_delay must be >= 100ms (got {value}ms)"**

- **Cause:** `initial_delay_ms` less than minimum 100ms
- **Solution:** Use at least 100ms delay

**"max_delay ({value}ms) must be >= initial_delay ({value}ms)"**

- **Cause:** `max_delay_ms` less than `initial_delay_ms`
- **Solution:** Ensure `max_delay_ms` >= `initial_delay_ms`

**Example (JavaScript):**

```typescript
// ✗ Wrong - initial delay too small
const ws = new WebSocketClient({
  apiKey: 'key',
  reconnect: { initialDelayMs: 50 }  // Error: must be >= 100ms
});

// ✗ Wrong - max_delay less than initial_delay
const ws = new WebSocketClient({
  apiKey: 'key',
  reconnect: { initialDelayMs: 5000, maxDelayMs: 2000 }
  // Error: max_delay (2000ms) must be >= initial_delay (5000ms)
});
```

### HealthCheckConfig Errors

**"heartbeat_timeout must be >= 5000ms (got {value})"**

- **Cause:** `heartbeat_timeout_ms` less than the 5000ms floor
- **Solution:** Use at least 5000ms; below 30000ms the server's heartbeat period causes false disconnects

**"idle_probe_after must be >= 5000ms (got {value})"** /
**"probe_timeout must be >= 1000ms (got {value})"**

- **Cause:** a probe setting below its floor (checked even with `probe_enabled` off)
- **Solution:** Use at least 5000ms / 1000ms

**Example (Python):**

```python
# ✗ Wrong - timeout below the floor
health_check = HealthCheckConfig(heartbeat_timeout_ms=2000)
# ConfigError: Configuration error: heartbeat_timeout must be >= 5000ms (got 2s)
```

---

## Defaults Summary

Quick reference of all default values:

| Configuration | Option | Default Value | Notes |
|---------------|--------|---------------|-------|
| **Reconnect** | `enabled` | true | On in every language (3.0.0) |
| | `max_attempts` | 0 | Unlimited |
| | `initial_delay_ms` | 1000 | 1 second |
| | `max_delay_ms` | 60000 | 1 minute |
| **Health Check** | `enabled` | true | On in every language (3.0) |
| | `heartbeat_timeout_ms` | 35000 | Server heartbeat (30 s) + 5 s; passive mode only |
| | `probe_enabled` | false | Opt-in |
| | `idle_probe_after_ms` | 30000 | Server heartbeat (30 s); probe mode only |
| | `probe_timeout_ms` | 5000 | Probe mode only |
| **REST** | `request_timeout_ms` | 30000 | For the whole request |
| **Connection** | `auth_timeout_ms` | 10000 | Auth handshake limit; the 10 s that was hardcoded before |

**Default values sourced from:**

- `core/src/websocket/reconnection.rs` constants
- `core/src/websocket/health_check.rs` constants
- `core/src/websocket/config.rs` (`DEFAULT_AUTH_TIMEOUT`)
- `core/src/rest/client.rs` (`REQUEST_TIMEOUT`)

---

## Additional Resources

- [MIGRATION.md](../MIGRATION.md) - Migration guide from v0.2.x
- [CHANGELOG.md](../CHANGELOG.md) - Full changelog with version history
- Example programs: [Go](../bindings/go/examples), [Java](../bindings/java/examples), [C++](../bindings/cpp/examples) and [Rust core](../core/examples); for the other languages, see their READMEs
