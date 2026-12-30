# @fugle/marketdata

Fugle market data REST and WebSocket client for Node.js and TypeScript,
powered by a Rust core through NAPI-RS.

## Installation

```bash
npm install @fugle/marketdata@next   # 3.x pre-release
```

Prebuilt native addons are published for macOS (x64, arm64), Linux glibc and
musl (x64, arm64) and Windows x64. npm installs the matching one automatically.
On other platforms the package installs but fails to load; see
[Unsupported platforms](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/INSTALL.md#unsupported-platforms).

### Upgrading from 1.x

Read the
[migration guide](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/MIGRATION.md#migrating-from-the-legacy-fugle-marketdata-sdks)
before upgrading. Not ready yet, or did an upgrade break your code? Go back to
1.x with `npm install "@fugle/marketdata@<3"`
([how long 1.x is maintained](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/support-policy.md#legacy-sdks-python-2x-nodejs-1x)).

Most 1.x code runs unchanged on Node.js 18+; 3.x does not run in a browser or a
front-end bundle. The changes most 1.x code runs into:

- Auto-reconnect is on by default; reconnect code of your own that calls
  `disconnect()` then `connect()` loops with it — keep one or the other
  ([§5](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/MIGRATION.md#5-auto-reconnect-is-on-by-default)).
- REST methods reject on an HTTP error instead of resolving the error body
  ([§8](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/MIGRATION.md#8-node-rest-rejects-on-http-errors-instead-of-resolving-the-error-body)).
- The health check is on by default; `healthCheck.pingInterval` and
  `maxMissedPongs` are ignored, with a warning
  ([drop-in table](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/MIGRATION.md#drop-in-compatible-no-changes-needed)).
- A `message` listener that falls behind loses messages past about 8192 unread
  ([defaults](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/MIGRATION.md#defaults-that-changed)).

### From source

```bash
# Requires a Rust toolchain
cd js
npm install
npm run build
```

## Quick Start

### REST API

```javascript
const { RestClient } = require('@fugle/marketdata');

async function main() {
  // Create client with API key
  const client = new RestClient({ apiKey: 'your-api-key' });

  // REST methods return Promises
  const quote = await client.stock.intraday.quote({ symbol: '2330' });
  console.log('TSMC Price:', quote.closePrice);

  // Get futures quote: contract symbols expire, so look up the TAIEX futures
  // (TXF) contracts listed today and take the nearest month
  const txf = await client.futopt.intraday.tickers({ type: 'FUTURE', product: 'TXF', isSpread: false });
  // The list can be empty, for example early in the morning
  const [front] = txf.data.sort((a, b) => a.settlementDate.localeCompare(b.settlementDate));
  if (!front) {
    console.log('No TXF contracts listed now');
  } else {
    const futoptQuote = await client.futopt.intraday.quote(front.symbol);
    console.log(`${front.symbol} Price:`, futoptQuote.closePrice);
  }
}

main().catch(console.error);
```

### WebSocket Streaming

```javascript
const { WebSocketClient } = require('@fugle/marketdata');

// Create client
const ws = new WebSocketClient({ apiKey: 'your-api-key' });

// Register handlers
ws.stock.on('message', (data) => {
  const msg = JSON.parse(data);
  console.log('Message:', msg);
});

ws.stock.on('connect', () => {
  console.log('Socket open, authenticating...');
});

ws.stock.on('authenticated', (data) => {
  console.log('Authenticated:', data.message);
});

ws.stock.on('disconnect', ({ code, reason, intent, willReconnect }) => {
  // intent: 'client' (your disconnect()), 'server' (the server's Close frame)
  // or 'network' (transport error, heartbeat timeout).
  // willReconnect: true if a 'reconnect' event follows; false if it is over.
  console.log('Disconnected:', code, reason, intent, willReconnect);
});

ws.stock.on('error', (err) => {
  console.error('Error:', err.code, err.message);
});

// A listener that throws (or whose Promise rejects) does not crash the
// process or stop later events: it is reported through `error` with code
// 3004, `err.event` (the listener's event), `err.count` and `err.cause`
// (what was thrown) — the first at once, then at most once per second.
// Without an `error` listener it is printed with console.error.

async function main() {
  // Connect: resolves with the server's authenticated data, or rejects with
  // an Error (code 2002 when the credentials are rejected). By then the
  // `authenticated` listeners have run and the server's authenticated frame
  // has reached the `message` listeners, in that order — unless the message
  // buffer dropped that frame (reported through `messagesDropped`).
  await ws.stock.connect();
  ws.stock.subscribe({ channel: 'trades', symbol: '2330' });

  // Disconnect after 30 seconds
  setTimeout(() => {
    ws.stock.disconnect();
  }, 30000);
}

main().catch(console.error);
```

### Futures and options after hours

FutOpt requests and subscriptions are for the regular session unless you ask
for after hours. Leaving it out is not an error: you just get regular-session
data. The option differs by call, and the case of the value matters:
`session: 'AFTERHOURS'` for `tickers()` and `products()`,
`session: 'afterhours'` for `quote()` and the other per-contract requests, and
`afterHours: true` on the WebSocket. Contract symbols expire, so look them up
with `tickers()`.

```javascript
const { RestClient, WebSocketClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'your-api-key' });
  const txf = await client.futopt.intraday.tickers({
    type: 'FUTURE', product: 'TXF', isSpread: false, session: 'AFTERHOURS',
  });
  const [front] = txf.data.sort((a, b) => a.settlementDate.localeCompare(b.settlementDate));
  if (!front) {
    console.log('No TXF contracts listed now');
    return;
  }
  console.log(await client.futopt.intraday.quote({ symbol: front.symbol, session: 'afterhours' }));

  const ws = new WebSocketClient({ apiKey: 'your-api-key' });
  ws.futopt.on('message', (data) => console.log(data));
  await ws.futopt.connect();
  ws.futopt.subscribe({ channel: 'trades', symbol: front.symbol, afterHours: true });
  setTimeout(() => ws.futopt.disconnect(), 10000);
}

main().catch(console.error);
```

### TypeScript

```typescript
import { RestClient, WebSocketClient } from '@fugle/marketdata';

const client = new RestClient({ apiKey: 'your-api-key' });
const quote = await client.stock.intraday.quote({ symbol: '2330' });
// quote is typed as QuoteResponse
```

## Authentication

Three authentication methods are supported:

```javascript
const { RestClient } = require('@fugle/marketdata');

// 1. API Key (most common)
const withApiKey = new RestClient({ apiKey: 'your-api-key' });

// 2. Bearer Token
const withBearerToken = new RestClient({ bearerToken: 'your-bearer-token' });

// 3. SDK Token
const withSdkToken = new RestClient({ sdkToken: 'your-sdk-token' });
```

### Changing credentials

A token that expires can be replaced without building a new client.
`setCredentials` takes an object with the same keys, exactly one of them, and
any kind may replace another; zero, several or a blank value throws code
1004 and keeps the current credential.

```javascript
// WebSocket: from the next connection attempt on — the next connect() or
// automatic reconnect. The live connection is not authenticated again, so
// call it before the token expires.
ws.setCredentials({ sdkToken: newToken });       // ws.stock and ws.futopt
ws.stock.setCredentials({ sdkToken: newToken }); // ws.stock only

// REST: from the next request on, product clients taken before included.
client.setCredentials({ sdkToken: newToken });
```

Rejected credentials still end automatic reconnection; set the new
credential, then call `connect()` again, and
[subscribe again](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#subscriptions-after-a-new-connect).

## Configuration

### Reconnection Options

Auto-reconnect is on by default: after an unexpected drop the client
reconnects with exponential backoff, without an attempt limit (waits capped
at `maxDelayMs`), and subscribes again. There is no need to subscribe again from an
`authenticated` listener; see
[Subscriptions after a reconnect](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#subscriptions-after-a-reconnect).
Pass `reconnect` to tune it:

```javascript
const { WebSocketClient } = require('@fugle/marketdata');

const ws = new WebSocketClient({
  apiKey: 'your-key',
  reconnect: {
    maxAttempts: 10,
    initialDelayMs: 2000,
    maxDelayMs: 120000
  }
});
```

To turn it off: `new WebSocketClient({ apiKey: 'your-key', reconnect: { enabled: false } })`.

**ReconnectOptions:**

- `enabled` (boolean): Whether auto-reconnect is enabled (default: true)
- `maxAttempts` (number): Maximum reconnection attempts; 0 means unlimited
  (default: 0). With a limit, the `error` event reports code 3005 once the
  last attempt fails; whatever the limit, it also does so when a reconnect
  attempt's credentials are rejected (after `unauthenticated`)
- `initialDelayMs` (number): Initial delay for exponential backoff (default: 1000, min: 100)
- `maxDelayMs` (number): Maximum delay cap (default: 60000)

`connect()` during an automatic reconnect opens no connection of its own: it
waits for the reconnect and resolves with its `authenticated` data once the
subscriptions have been re-sent (#230). So 1.x code that calls `connect()`
and subscribes again from a `disconnect` listener keeps working; the repeated
subscriptions are harmless ([migration guide §5](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/MIGRATION.md#5-auto-reconnect-is-on-by-default)).
It rejects if the reconnect does not come back — code 2010 on `disconnect()`
or when the connection ends without reconnecting, 3005 when the attempts run
out, 2002 when the credentials are rejected — so give
it a `.catch`. The same applies when the restored connection is lost again
before `connect()` settles and the reconnect that follows does not come back
(#273).

Like the `connect()` that opened the connection, one waiting for a reconnect
resolves after the reconnect's `authenticated` event and authenticated frame
have reached their listeners (#381). One called after the reconnect has
authenticated but before its `authenticated` event has been delivered (from a
`disconnect` listener, say) resolves at once instead, in no set order with
those two.

Reconnect code that first calls `disconnect()` — `disconnect()` then
`connect()` some time after a `disconnect` event — does not mix with
auto-reconnect: it closes the connection the SDK has just restored, which
emits `disconnect` again, and the two loop forever (#226). Remove that code
or turn auto-reconnect off. When `connect()` follows, within 30 seconds, a
`disconnect()` that closed a connection auto-reconnect restored less than
30 seconds earlier, the SDK emits a process warning (once per client)
pointing at this: `FugleReconnectWarning`, code `FUGLE_RECONNECT_CONFLICT`.
A `disconnect()` with no `connect()` after it is not warned about.

To tell whether the SDK will reconnect after a `disconnect`, read the event's
`willReconnect` rather than its `code` (#293): `true` means a `reconnect`
event follows, `false` that the connection is over. A reconnect that gives up
ends with an `error` of code 3005, not another `disconnect`.

### Health Check Options

Liveness detection is on by default: when no inbound frame (data, heartbeat or
pong) arrives within `heartbeatTimeoutMs`, the connection is declared dead and
auto-reconnect takes over. The server sends a heartbeat every 30 seconds.

With `probeEnabled`, a silent connection is asked before it is declared dead:
after `idleProbeAfterMs` of silence one ping is sent, and only if nothing
arrives within `probeTimeoutMs` is the connection declared dead. The defaults
keep detection at 35 seconds and send no ping while the server's heartbeat is
on time, so turning on `probeEnabled` alone only removes false disconnects
caused by a late heartbeat.

```javascript
const { WebSocketClient } = require('@fugle/marketdata');

const ws = new WebSocketClient({
  apiKey: 'your-key',
  healthCheck: { heartbeatTimeoutMs: 60000 }, // or { enabled: false } to turn it off
});

// Confirm before disconnecting; know within 10 seconds
const fast = new WebSocketClient({
  apiKey: 'your-key',
  healthCheck: { probeEnabled: true, idleProbeAfterMs: 5000, probeTimeoutMs: 5000 },
});

async function main() {
  await fast.stock.connect();
  // Round trip on demand, in milliseconds (default timeout 5000)
  const rtt = await fast.stock.measureLatency();
  console.log(`${rtt} ms`);
  fast.stock.disconnect();
}

main().catch(console.error);
```

**HealthCheckOptions:**

- `enabled` (boolean): Whether health check is enabled (default: true)
- `heartbeatTimeoutMs` (number): Maximum gap between inbound frames before the
  connection is declared dead (default: 35000, min: 5000). **Does not apply
  when `probeEnabled` is true.**
- `probeEnabled` (boolean): Confirm with a ping before declaring the connection
  dead (default: false). Detection is `idleProbeAfterMs + probeTimeoutMs`.
- `idleProbeAfterMs` (number): Silence before the ping (default: 30000, the
  server's heartbeat period; min: 5000). Below 30000 a ping is sent in every
  gap between heartbeats while no data flows.
- `probeTimeoutMs` (number): Wait for any inbound frame after the ping
  (default: 5000, min: 1000)

The 1.x fields `pingInterval` and `maxMissedPongs` do not exist in 3.0 and are
ignored; they are not converted to the fields above. The first client
constructed with either of them emits a process warning naming the fields it
was given (once per process): `FugleHealthCheckWarning`, code
`FUGLE_HEALTH_CHECK_LEGACY_OPTIONS`. "Once per process" includes worker
threads, and the warning is emitted on the thread that constructed the client:
if that was a worker, a `process.on('warning')` listener on the main thread
does not see it, and no later client warns.

Probing does not detect a half-open connection (the server still sends, our
writes no longer arrive). See [docs/configuration.md](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#healthcheckconfig--healthcheckoptions)
for the trade-offs and the server cost of short probe intervals.

### Message Queue

```javascript
const ws = new WebSocketClient({
  apiKey: 'your-key',
  messageOverflow: 'dropNewest', // default; or 'dropOldest', 'unbounded'
  messageBuffer: 4096,           // unread messages held (default 4096)
  messageMaxAgeMs: 2000,         // optional: drop messages unread for longer (> 0)
});

ws.stock.on('messagesDropped', ({ dropped, total }) => {
  console.warn(`dropped ${dropped} (${total} on this connection)`);
});
ws.stock.messagesDroppedTotal; // this connection's drops; still readable after disconnect()
```

A `message` listener that falls behind holds up delivery: once
`messageBuffer` frames are waiting for it, the SDK stops handing over more and
lets them queue, up to another `messageBuffer`. With `'dropNewest'`, frames
beyond that are dropped, counted and reported through `messagesDropped` (at
most once per second, and before `disconnect`). Events queued behind those
frames wait too, since the SDK keeps messages and events in order.
`'unbounded'` never drops; memory grows for as long as listeners lag.

To stay close to the latest data instead, `'dropOldest'` drops the oldest
unread message to make room for each new one, and `messageMaxAgeMs` drops
messages that have waited longer than that, with any `messageOverflow`. With
either set, at most 256 frames wait for `message` listeners on top of the
queue, so the bound holds. A `messagesDropped` for dropped queued messages
arrives in their place, as the next event. See
[Receiving messages and backpressure](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#receiving-messages-and-backpressure).

While a listener keeps delivery held up, events can be lost too: the SDK holds
up to 1024 unread events (connection events, errors and `messagesDropped`
reports) separately from messages, and drops any beyond that, except the
`authenticated`, `unauthenticated` and `disconnect` events and the `error` with
code 3005 that reports a failed reconnect, which are never dropped. This takes
a listener that stays blocked for a long time, since `messagesDropped` is
reported at most once per second.

### Auth Timeout

```javascript
const ws = new WebSocketClient({
  apiKey: 'your-key',
  authTimeoutMs: 15000, // auth handshake limit (default 10000)
});
```

Once the WebSocket is open the client sends its auth frame and waits for the
server's verdict for `authTimeoutMs` (default 10 s). It applies to the first
`connect()` and to every reconnect; elapsing it fails the attempt with a
`TimeoutError` (code 3001). Raise it on a slow route to the server; the
server itself allows 60 s. It must be greater than 0 (a config error, code
1004, otherwise).

### Combined Configuration

```javascript
const { WebSocketClient } = require('@fugle/marketdata');

const ws = new WebSocketClient({
  apiKey: 'your-key',
  reconnect: { maxAttempts: 10, initialDelayMs: 2000 },
  healthCheck: { probeEnabled: true, idleProbeAfterMs: 10000 },
  authTimeoutMs: 15000
});
```

## Proxy

REST and WebSocket go through the HTTP proxy in `HTTPS_PROXY` / `HTTP_PROXY`,
except for hosts in `NO_PROXY` and loopback addresses. The variables are read
once per process. See [Proxy](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#proxy) for the rules and limits.

## API Reference

### RestClient

```typescript
class RestClient {
  constructor(options: RestClientOptions);

  stock: {
    intraday: {
      quote(symbol: string | { symbol: string; oddLot?: boolean }): Promise<QuoteResponse>;
      ticker(symbol: string): Promise<TickerResponse>;
      candles(symbol: string, timeframe?: string): Promise<CandlesResponse>;
      trades(symbol: string): Promise<TradesResponse>;
      volumes(symbol: string): Promise<VolumesResponse>;
    }
    // also: historical, snapshot, technical, corporateActions, ownership
  };

  futopt: {
    intraday: {
      quote(symbol: string): Promise<QuoteResponse>;
      ticker(symbol: string): Promise<TickerResponse>;
      candles(symbol: string, timeframe: string): Promise<CandlesResponse>;
      trades(symbol: string): Promise<TradesResponse>;
      volumes(symbol: string): Promise<VolumesResponse>;
      products(type: 'FUTURE' | 'OPTION', contractType?: string): Promise<ProductsResponse>;
    }
    // also: historical
  };

  // See index.d.ts for the complete, generated type definitions.
}
```

**Object form and query parameters.** Every REST method also takes a single
object, the call shape of the 1.x SDK: the path param (`symbol`, or `market`
for `stock.snapshot.*`) goes into the path and every other key is a query
parameter, under the API's own name (`isTrial`, `contractMonth`,
`type: 'oddlot'`). The keys are checked against the endpoint's parameter
list (core's `rest::params`, built from developer.fugle.tw)
before the request is sent:

```javascript
await client.stock.intraday.trades({ symbol: '2330', limit: 5, isTrial: true });
await client.stock.intraday.ticker({ symbol: '2330', type: 'oddlot' });     // or oddLot: true
await client.futopt.intraday.tickers({ type: 'FUTURE', product: 'TXF' });

await client.stock.intraday.trades({ symbol: '2330', istrial: true });
// rejects: Invalid parameter 'istrial': `stock.intraday.trades` does not accept `istrial`;
//          did you mean `isTrial`? accepted keys: symbol, type, offset, limit, sort, isTrial
//          (err.code === 1005, err.sourceKind === 'client'; the suggestion appears when
//          the key differs only in case or underscores)
```

The `Rest*Params` types list exactly the accepted keys — there is no
`[key: string]: unknown` — so in TypeScript a typo is a compile error too.
The snake_case spellings (`is_trial`, `odd_lot`) are accepted at runtime as
aliases. Values are sent as given; the server reports a bad value.

**RestClientOptions:**

```typescript
interface RestClientOptions {
  apiKey?: string;        // API key for authentication
  bearerToken?: string;   // Bearer token for authentication
  sdkToken?: string;      // SDK token for authentication
  baseUrl?: string;       // Host and path prefix, no version segment (optional)
  requestTimeoutMs?: number; // Limit for a whole request in ms (default 30000; >= 1)
}
```

Exactly one of `apiKey`, `bearerToken`, or `sdkToken` must be provided. An empty or whitespace-only value counts as not provided; otherwise the constructor throws an error with `code` 1004.

`baseUrl` replaces the host and path prefix (default
`https://api.fugle.tw/marketdata`) and nothing else: the SDK appends the
version segment, `v1.0` for REST, which has no option to choose another. A
`baseUrl` that ends in a version segment (`.../v1.0`) throws an error with
`code` 1004. 1.5 and later refused it too; 1.4 required it, see
[MIGRATION.md](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/MIGRATION.md#22-from-python-24--node-14-base_url-no-longer-includes-v10).

```javascript
const client = new RestClient({ apiKey: 'your-api-key', baseUrl: 'https://api.example.com/marketdata' });
client.baseUrl;        // 'https://api.example.com/marketdata/v1.0'
client.stock.baseUrl;  // 'https://api.example.com/marketdata/v1.0/stock'
```

A request may take 30 seconds in all, then it rejects with a `TimeoutError`
(`code` 3001). `requestTimeoutMs` changes that, for example
`requestTimeoutMs: 60000` ([details](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/configuration.md#rest-request-timeout)).

### WebSocketClient

```typescript
class WebSocketClient {
  constructor(options: WebSocketClientOptions);

  stock: StockWebSocketClient;
  futopt: FutOptWebSocketClient;
}

class StockWebSocketClient {
  on<E extends WebSocketEvent>(event: E, callback: WebSocketEventMap[E]): this; // chainable
  connect(): Promise<WebSocketAuthData | undefined>;
  ping(params?: string | { state?: unknown }): void;   // fire and forget; pong via 'message'
  measureLatency(timeoutMs?: number): Promise<number>; // round trip in ms
  subscribe(options: { channel: string; symbol?: string; symbols?: string[]; intradayOddLot?: boolean }): void; // FutOpt: afterHours
  // A server id, { id } / { ids }, or the subscribe() options (FutOpt: afterHours)
  unsubscribe(options: string | { id?: string; ids?: string[] } | { channel: string; symbol?: string; symbols?: string[]; intradayOddLot?: boolean }): void;
  disconnect(): void;
  get isConnected(): boolean;
  get isClosed(): boolean;
  get url(): string;   // resolved endpoint, e.g. wss://api.fugle.tw/marketdata/v1.0/stock/streaming
}

// FutOptWebSocketClient has the same API
```

**WebSocketClientOptions:**

```typescript
interface WebSocketClientOptions {
  apiKey?: string;                     // API key for authentication
  bearerToken?: string;                // Bearer token for authentication
  sdkToken?: string;                   // SDK token for authentication
  baseUrl?: string;                    // Host and path prefix, no version segment (optional)
  version?: { stock?: 'v1.0'; futopt?: 'v1.0' | 'v1.1' }; // Per-product streaming version (default: latest)
  reconnect?: ReconnectOptions;        // Reconnection configuration (optional)
  healthCheck?: HealthCheckOptions;    // Health check configuration (optional)
  messageOverflow?: 'dropNewest' | 'dropOldest' | 'unbounded'; // While messageBuffer are unread (default 'dropNewest')
  messageBuffer?: number;              // Unread messages held (default 4096)
  messageMaxAgeMs?: number;            // Drop messages unread for longer, in ms (default: no limit; > 0)
  authTimeoutMs?: number;              // Auth handshake limit in ms (default 10000; > 0)
  tlsRootCertPem?: Uint8Array;         // Extra root CA, PEM bytes (a Buffer works)
  tlsAcceptInvalidCerts?: boolean;     // Disable TLS verification (dev only)
}
```

Any other key, a value of the wrong type, or a nested option that is not a
plain object throws a `TypeError` that names the field and what it takes; a
key set to `undefined` or `null` counts as not given (`version: null`
throws).
`RestClient` accepts these WebSocket-only keys and ignores them, so one
options object can build both clients.

As for `RestClient`, `baseUrl` is the host and path prefix (default
`wss://api.fugle.tw/marketdata`) without a version segment; one that ends in
`.../v1.0` throws an error with `code` 1004. The version comes from
`version` instead, per product; futopt defaults to `v1.1`, which adds
trial-matching (試撮) frames, and `version: { futopt: 'v1.0' }` keeps the
frames 1.4 delivered.

```javascript
const ws = new WebSocketClient({
  apiKey: 'your-api-key',
  baseUrl: 'wss://api.example.com/marketdata',
  version: { futopt: 'v1.0' },
});
ws.futopt.url; // 'wss://api.example.com/marketdata/v1.0/futopt/streaming'
```

## Error Handling

```javascript
const { RestClient } = require('@fugle/marketdata');

const client = new RestClient({ apiKey: 'your-api-key' });

async function main() {
  try {
    const quote = await client.stock.intraday.quote('2330');
    console.log(quote.closePrice);
  } catch (e) {
    if (e.code === 2002) {
      console.log('Authentication failed', e.status, e.body);
    } else if (e.sourceKind === 'rate_limit') {
      console.log('Throttled; retry after', e.headers['retry-after']);
    } else {
      console.error('Error:', e.code, e.message);
    }
  }
}

main();
```

`ping()`, `subscribe()`, `unsubscribe()` and `subscriptions()` throw an error
with `code` 2001 before `connect()` and once the connection is over (after
`disconnect()`, rejected credentials, or a drop that is not reconnected).
They do not throw while a connection is being made or re-made, so not
throwing does not mean the frame was sent. In 1.x these calls threw a
`TypeError` before `connect()` and `WebSocket is not open` while connecting;
only a closing or closed connection ignored them. If you call `ping()` on a
timer, stop it on `disconnect` and catch the error:

```javascript
const { WebSocketClient } = require('@fugle/marketdata');

const { stock } = new WebSocketClient({ apiKey: 'your-api-key' });
let timer;

stock.on('authenticated', () => {
  clearInterval(timer);
  timer = setInterval(() => {
    try {
      stock.ping();
    } catch (e) {
      if (e.code !== 2001) throw e;
    }
  }, 30000);
});
stock.on('disconnect', () => clearInterval(timer));
stock.on('error', (e) => console.error(e.code, e.message));

stock.connect().catch(console.error);
```

Errors thrown by constructors, rejected by REST methods and `connect()`, and
passed to the WebSocket `error` event carry the same fields
(TypeScript: `MarketDataError`):

| Property | Type | |
|---|---|---|
| `code` | `number` | Error code (table below) |
| `sourceKind` | `'network' \| 'protocol' \| 'auth' \| 'rate_limit' \| 'client'` | Category of the failure |
| `message` | `string` | Human-readable message, without a `[code]` prefix |
| `status` | `number \| null` | HTTP status |
| `body` | `string \| null` | Raw HTTP response body (REST) |
| `requestId` | `string \| null` | `x-request-id` response header |
| `headers` | `Record<string, string>` | HTTP response headers, lowercase names (REST) |

`stack` says where the call was made:

- errors thrown at once, by a constructor or `subscribe()` for example, and
  errors rejected by `connect()`: always;
- errors rejected by REST methods and `measureLatency()`: when the call is
  awaited, directly or through further `async` functions. A function that does
  `return call()` instead of `return await call()` is left out. With `.then()` or
  `.catch()` alone, `stack` is only the message, as recording the caller would
  slow down every call;
- errors passed to the `error` event: never, as no call of yours led to them.

When the server refuses the credentials, `connect()` rejects with `code` 2002,
and the error also has the server's data, the argument of the
`unauthenticated` event, as `data`. The
[error reference](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/docs/errors.md) has the same table for every language.

## Custom TLS / self-signed servers

For connecting to servers with a private CA (enterprise deployments) or
self-signed certs (dev / staging), both `RestClient` and
`WebSocketClient` accept optional TLS fields:

```javascript
const { readFileSync } = require('fs');

// Pin a custom CA (production-safe when your server cert has proper
// SANs and is issued by this CA).
const client = new RestClient({
  apiKey: 'your-api-key',
  tlsRootCertPem: readFileSync('/path/to/ca.crt'),
});

// Disable ALL TLS verification — dev / testing only. Exposes MITM risk.
const insecureClient = new RestClient({
  apiKey: 'your-api-key',
  baseUrl: 'https://192.0.2.1',
  tlsAcceptInvalidCerts: true,
});
```

Same fields work on `WebSocketClient`. When neither field is set the
client uses the OS trust store (rustls loads it via
`rustls-native-certs`).

`tlsRootCertPem` must be PEM. Convert a DER file (often `.cer`) first:
`openssl x509 -inform der -in a.cer -out a.pem`. Content the SDK cannot use is an error with code
1004: `RestClient` throws it from its constructor, `WebSocketClient` rejects
`connect()` with it.

## Error Codes

| Code | Error | Description |
|------|-------|-------------|
| 1001 | InvalidSymbol | Invalid symbol format |
| 1002 | DeserializationError | A WebSocket frame cannot be parsed |
| 1003 | RuntimeError | Internal runtime error |
| 1004 | ConfigError | Invalid configuration |
| 1005 | InvalidParameter | Invalid or missing parameter (an unknown WebSocket channel or event name, missing or conflicting `subscribe()` / `unsubscribe()` fields, only blank symbols, a REST argument value the SDK refuses before sending such as an unknown FutOpt `type` / `contractType` or the old `date` argument of `corporateActions`, or a key the REST endpoint does not take in the object form) |
| 2001 | ConnectionError | Network connection failed |
| 2002 | AuthError | Authentication failed |
| 2003 | ApiError | API returned an error |
| 2010 | ClientClosed | Client already closed, or `connect()` given up because `disconnect()` was called (also while it waits on an automatic reconnect, or when that connection ends without reconnecting) |
| 2011 | AlreadyConnected | WebSocket `connect()` called while connected or while the first `connect()` is in progress (during an automatic reconnect it waits instead) |
| 2012 | ConnectionLimit | The server refused the WebSocket connection because the account is at its connection limit (Close 1013, or `error` 1003 / Close 1001 with the message `Maximum number of connections reached`); automatic reconnect keeps retrying |
| 2013 | TlsCertificate | The server's certificate was rejected (expired, for another host name, or from an issuer that is not trusted), by REST or WebSocket; `sourceKind` is `auth`. Automatic reconnect keeps retrying |
| 3001 | TimeoutError | Operation timed out |
| 3002 | WebSocketError | WebSocket connect, read or write failed |
| 3003 | HeartbeatTimeout | No inbound WebSocket frame within the heartbeat window. Not reported as an `error`: `disconnect` fires with `code: null`, `intent: 'network'` and the reason `Heartbeat timeout after …` |
| 3004 | CallbackFailed | A WebSocket listener threw, or its Promise rejected (`error` event) |
| 3005 | ReconnectFailed | Reconnection gave up: after the last attempt, or because an attempt's credentials were rejected (`error` event); a `connect()` waiting on the reconnect rejects with it after the last attempt |
| 3007 | SubscriptionRefused | The server refused a subscribe at the subscription limit; the message names the subscriptions removed and kept (`error` event). See [configuration](../docs/configuration.md#subscriptions-after-a-reconnect) |
| 9999 | Other | Unexpected error, or a REST response body that cannot be parsed |
| -1 | ThreadPanic | A WebSocket worker thread panicked |

## License

Licensed under either of [MIT](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/LICENSE-MIT) or [Apache-2.0](https://github.com/fugle-dev/fugle-marketdata-sdk/blob/main/LICENSE-APACHE), at your option.
