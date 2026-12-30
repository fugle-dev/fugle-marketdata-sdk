# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- **Docs**: the Python samples in `docs/codesamples/codesamples.json` run on 2.x
  as well as 3.0. They used positional parameters and 3.0's own keywords, which
  2.x refuses or sends under a name the server ignores, and the `raw_message`
  event, which 2.x does not have.

## [3.0.0] - Unreleased

> **Draft.** Nothing in this section is released yet: it is the summary the
> stable release will carry, and its date is filled in when 3.0.0 is tagged.
> The release-candidate entries below list every change rc by rc.

Every package is version 3.0.0, from one `v3.0.0` tag. C#, Go and C++ are
offered from 3.0 (there is no 1.x or 2.x), and the Rust crates go from 0.9
straight to 3.0; from now on they all share the version number.

**Refused subscriptions are removed and reported.** The Fugle server echoes the
`requestId` that 3.0.0 puts on every `subscribe` (checked on 2026-12-30), so 3.0.0
removes a subscription that is refused at the account's limit and was never
confirmed, and reports error 3007 to the `error` callback
(`ConnectionEvent::Error` in Rust). The message names what was removed and what
was kept: a subscription that was confirmed before, or that may have taken
effect, is kept. With a server that does not echo it, the SDK keeps every
refused subscription and asks for it again on each reconnect
([guide](MIGRATION.md#refused-subscriptions-requestid-and-error-3007)).

### Python and Node.js 3.0.0, compared with `fugle-marketdata` 2.x and `@fugle/marketdata` 1.x

The full guide, with a before/after for each difference, is
[MIGRATION.md](MIGRATION.md#migrating-from-the-legacy-fugle-marketdata-sdks).
It compares 3.0 with 2.8.0 / 1.8.0.

- **One Rust core under both packages.** Networking, reconnection and
  parsing are shared, so Python and Node.js behave the same. Most call sites
  run unchanged: the constructors, the REST namespaces and parameters, and
  WebSocket `subscribe` / `unsubscribe` and events keep their 2.x / 1.x
  shapes ([drop-in list](MIGRATION.md#drop-in-compatible-no-changes-needed)).
- **Native packages.** Prebuilt for Linux (glibc and musl) x64 / arm64, macOS
  x64 / arm64 and Windows x64; Python 3.8+ and Node.js 18+. The Node.js
  package no longer runs in a browser or front-end bundle. On other
  platforms, pin `fugle-marketdata<3` / `@fugle/marketdata@<3`
  ([supported platforms](MIGRATION.md#supported-platforms)).
- **The changes most upgrades run into**
  ([summary](MIGRATION.md#the-five-changes-most-upgrades-run-into)):
  auto-reconnect and the health check are on by default; errors have
  different types and messages, and Node.js REST rejects on an HTTP error
  instead of resolving the error body; the Python `message` callback gets a
  `dict`; past 4096 unread messages (about 8192 for Node.js `message`
  listeners) the client drops new ones unless `message_overflow` /
  `messageOverflow` says otherwise.
- **Other defaults** ([table](MIGRATION.md#defaults-that-changed)): a 10 s
  authentication timeout and a 30 s REST request timeout.
- **Mistakes fail at the call.** An unknown REST parameter, client option or
  WebSocket channel raises (Python) or throws / rejects (Node.js) instead of
  being ignored.
- **`base_url` / `baseUrl` is the host and path prefix only**, as in 2.5+ /
  1.5+: the SDK appends the version segment, and the WebSocket version comes
  from `version`. Code written for Python 2.4 / Node 1.4 must drop `/v1.0`
  ([§22](MIGRATION.md#22-from-python-24--node-14-base_url-no-longer-includes-v10)).
- **The legacy plumbing is gone**: `get_client()`, `request()`, `options`,
  the 2.x submodules and the 1.x `lib/**` paths
  ([§19](MIGRATION.md#19-the-legacy-clients-plumbing-is-gone-get_client-request-options)).
- **New**: the `indices` channel, connection state and latency,
  `reconnect` and `messages_dropped` / `messagesDropped` events, Python
  `_async` REST methods and the `messages()` iterator, and changing
  credentials on a live client
  ([list](MIGRATION.md#new-things-the-legacy-sdks-did-not-have)).

How long 2.x and 1.x are maintained is in the
[support policy](docs/support-policy.md#legacy-sdks-python-2x-nodejs-1x).

### C#, Go and C++ 3.0.0

Their first stable release; the earlier pre-releases were numbered 0.1.0-rc.1
to 0.2.0-rc.N. The three languages run on the same Rust
core as Python and Node.js, with the same reconnect, health check, message
queue options and [error codes](docs/errors.md).

- **C#**: [`Fugle.MarketData`](bindings/csharp/README.md) on NuGet, for
  .NET Standard 2.0, .NET 8 and .NET 10.
- **Go**: [`github.com/fugle-dev/fugle-marketdata-go/v3`](bindings/go/README.md),
  linked statically against a prebuilt library; Go 1.23.4+ with cgo.
- **C++**: experimental. Tarballs attached to the GitHub Release; sync API
  only, C++20 ([install](docs/INSTALL.md#c-1)).
- **Java** is not published ([bindings/java/README.md](bindings/java/README.md)).
- Prebuilt for Linux (glibc) x64 / arm64, macOS x64 / arm64 and Windows x64;
  C# and Go also for Alpine (Linux musl) x64 / arm64, where Go needs
  `-tags musl` ([support policy](docs/support-policy.md#platforms)).

Code written against a 0.x pre-release: the **Breaking** sections in the
entries below list every change since.

### Rust crates 3.0.0

`fugle-marketdata` and `fugle-marketdata-core` go from the 0.9.0 release
candidates straight to 3.0.0. Depend on `fugle-marketdata`: the core crate is
for internal use and carries no compatibility promise. The minimum Rust version
is 1.88.

Coming from 0.7 or earlier, read [MIGRATION-0.8.md](MIGRATION-0.8.md) too:
`base_url` no longer takes a version segment, and FutOpt streaming now defaults
to v1.1, which sends trial-matching frames.

Changed since 0.7, and already so in the 0.9.0 release candidates:

- **REST returns the response body.** `send()` returns `serde_json::Value`
  instead of a typed response, and `tickers()` keeps the whole envelope. Index
  the value, or decode it into a type of your own
  ([§1](MIGRATION-0.9.md#1-rest-methods-return-the-response-body)).
- **One stream for messages and events.** `messages()`, `message_stream()`,
  `events()` and `state_events()` are replaced by `stream_receiver()` and, on
  the async client, `stream()`
  ([§11](MIGRATION-0.9.md#11-rust-one-stream-for-messages-and-events)).
- **Events and errors carry more.** `ConnectionEvent` variants have new fields
  ([§8](MIGRATION-0.9.md#8-rust-connection-events)), `ConnectionEvent::Error` holds an
  `ErrorInfo`, and `ApiError` / `AuthError` gain `http`
  ([§13](MIGRATION-0.9.md#13-errors-one-set-of-fields-in-every-language)).
- **`connect()` while connected fails** with `AlreadyConnected` (2011) instead
  of returning `Ok`
  ([§16](MIGRATION-0.9.md#16-websocket-connect-while-connected-code-2011)).
- **`WebSocketMessage::data` is a method**, parsed on first use: write
  `msg.data()`, and build a message with `WebSocketMessage::parse`
  ([§22](MIGRATION-0.9.md#22-rust-websocketmessagedata-is-a-method)).
- **REST parameters.** `sort("asc" | "desc")` replaces `sort_asc()` and
  `sort_desc()`
  ([§19](MIGRATION-0.9.md#19-sort-one-shape-on-every-builder)). `stddev` on `bb`, `period()`
  on `kdj` and `date()` on the corporate actions are removed
  ([§18](MIGRATION-0.9.md#18-parameters-the-documentation-does-not-list)).
- **A blank credential counts as none**, and the request or `connect()` fails
  with a configuration error
  ([§14](MIGRATION-0.9.md#14-credentials-checked-once-in-core)).
- **Reconnect attempts are unlimited by default**: `max_attempts` is `0`
  instead of `5`, so `ReconnectFailed` arrives only if you set a limit (#149).

Changed since the last 0.9.0 release candidate:

- **Fewer exports.** `fugle-marketdata` exports a list of names instead of
  everything in the core crate. The REST response types, the streaming data
  models and frame parsers, `AsyncRuntime`, `ReconnectionManager` and
  `SubscriptionManager` are among those gone
  ([§23](MIGRATION-0.9.md#23-rust-explicit-exports-builders-removed-and-non_exhaustive)).
- **The mock server is gone**: the `test-utils` feature is removed, and with it
  `testing::MockWsServer`. Run a WebSocket server of your own in tests
  ([§23](MIGRATION-0.9.md#23-rust-explicit-exports-builders-removed-and-non_exhaustive)).
- **Builders are removed** from `ReconnectionConfig` and `SubscribeRequest`.
  Use `ReconnectionConfig::default()` and assign fields, or
  `ReconnectionConfig::new(max_attempts, initial_delay, max_delay)`, and
  `SubscribeRequest::new(channel, symbol)`. `ConnectionConfig::builder` stays
  ([§23](MIGRATION-0.9.md#23-rust-explicit-exports-builders-removed-and-non_exhaustive)).
- **`#[non_exhaustive]`** is on the config, subscription and request structs,
  several enums and the variants with named fields. Struct literals no longer
  compile, a `match` needs a `_` arm and a pattern needs `..`
  ([§23](MIGRATION-0.9.md#23-rust-explicit-exports-builders-removed-and-non_exhaustive)).
- **FutOpt and config signatures.** `after_hours()` on the FutOpt intraday
  requests takes a `bool`, `offset()` and `limit()` of FutOpt `trades` take a
  `u32`, and `ConnectionConfig::read_timeout`, which had no effect, is removed
  (#413).
- **`RetryPolicy` and `RestClient::with_retry` are removed**; retry around the
  request, using `is_retryable()`
  ([example](MIGRATION.md#rust-09-to-30-retrypolicy-is-removed)).
- **A client's stream ends** once the client is closed for good, so a loop that
  reads it now finishes
  ([what to change](MIGRATION.md#rust-09-to-30-a-clients-stream-ends-when-the-client-is-closed)).
- **A subscription that names no symbol fails** with `InvalidParameter` (1005):
  an empty list, or symbols that are all blank.
  `subscribe()` and `subscribe_futopt()` used to return `Ok` and no data came
  (#526).
- **REST requests time out after 30 seconds in all**, not per phase; raise it
  with `RestClient::with_request_timeout`
  ([details](MIGRATION.md#rest-timeout-from-300-rc20-or-earlier)). A connection
  lost or timed out while the body is read is now code 2001 or 3001, not 9999
  (#400).
- **TLS failures.** A rejected server certificate is `TlsCertificate` (2013),
  and a custom root CA without a PEM certificate is a configuration error
  (1004) instead of being ignored
  ([upgrade steps](MIGRATION.md#tls-certificate-errors-from-300-rc20-or-earlier)).
- **WebSocket errors.** A connection lost while the sync client waits to be
  authenticated is `WebSocketError` (3002), as on the async client, instead of
  `ConnectionError` (2001)
  ([what to change](MIGRATION.md#rust-sync-websocketclient-from-300-rc25-or-earlier-a-connection-lost-while-authenticating)).
  A connection that ends without a Close frame is `WebSocketErrorKind::Io` and
  retryable, not `Protocol`
  ([what to change](MIGRATION.md#websocket-source_kind-from-300-rc25-or-earlier-a-connection-that-ends-without-a-close-frame)).
  On the async client, `ping()`, `subscriptions()` and `send()` fail with 2001
  while reconnecting instead of reporting success
  ([what to change](MIGRATION.md#websocket-ping-from-300-rc25-or-earlier-an-error-while-reconnecting)).

## [3.0.0-rc.27] - 2026-12-30

3.0.0-rc.26 was not released; its changes are part of this version.

### Breaking

- **Rust** (sync `WebSocketClient`): a connection that fails while `connect()`
  or an automatic reconnect waits to be authenticated is now a `WebSocketError`
  (code 3002), as on the async client. It was a `ConnectionError` (2001). For a
  lost connection `source_kind()` is still `Network` and `is_retryable()` still
  `true`; for an invalid or oversized frame from the server they are now
  `Protocol` and `false`. Automatic reconnect retries as before. A Close frame
  from the server is still 2001, or 2012 at the connection limit
  ([what to change](MIGRATION.md#rust-sync-websocketclient-from-300-rc25-or-earlier-a-connection-lost-while-authenticating))
  ([#564](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/564)).
- **Python, C#, Go, Java, C++, Rust** (async `WebSocketClient`): `ping()`, the
  `subscriptions()` query and, in Rust, `send()` fail with `ConnectionError`
  (code 2001) while the client is reconnecting. They reported success, and the
  frame was lost. `subscribe()` and `unsubscribe()` still succeed and are sent
  on the next connection. Node.js still does not report it
  ([what to change](MIGRATION.md#websocket-ping-from-300-rc25-or-earlier-an-error-while-reconnecting))
  ([#573](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/573)).
- **All languages**: when the server ends a WebSocket connection without a
  Close frame, or before it has answered the WebSocket upgrade, `source_kind` is
  now `network` instead of `protocol`, as it already was for a connection that
  is reset, or a `wss` one cut off without the TLS `close_notify`. In Rust,
  `WebSocketErrorKind` is `Io` instead of `Protocol` and `is_retryable()` is
  `true` instead of `false`. Where `connect()` or a reconnect attempt fails, the
  message of the error also starts differently. The code does not change, and
  automatic reconnect does not either. Invalid frames and invalid answers to the upgrade are still
  `protocol`
  ([what to change](MIGRATION.md#websocket-source_kind-from-300-rc25-or-earlier-a-connection-that-ends-without-a-close-frame))
  ([#580](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/580)).

### Added

- **All languages**: every `subscribe` frame carries a `requestId` made by the
  SDK (`fm:…`), which a server may echo in its `subscribed` or `error` answer.
  New error code 3007 (`SUBSCRIPTION_REFUSED`), reported through the `error`
  callback with the subscription keys removed and kept
  ([#624](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/624)).

### Changed

- **All languages**: when the server echoes `requestId` with `error` 1001, a
  subscription it never confirmed is removed instead of being asked for again
  on every reconnect. This depends on the server version and needs no SDK
  upgrade from 3.0.0
  ([#624](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/624)).
- **`fugle-marketdata-core`: `aio::admission::admit()` is replaced by
  `aio::connect_slot`** (#568), along with `StoredConnection`, `ConnectGate`
  and `ConnectClaim`. Only code that manages connections itself, as the
  language bindings do, used them; the `fugle-marketdata` crate is unchanged
  ([details](rust/PUBLIC-API.md)).
- **Node.js**: `futopt.intraday.products()` and `tickers()` with positional
  arguments accept `'FUTURES'` and `'OPTIONS'` for `type`, in any case, as
  Python does. They are sent as `FUTURE` and `OPTION`. The object form still
  sends `type` as given, and the TypeScript type is unchanged (#565).

### Removed

- **`fugle-marketdata-core` only**: the REST response types (`Quote`,
  `Ticker`, `TradesResponse`, `models::futopt::FutOptQuote` and the rest) are
  no longer part of the crate; no REST method returns them. This affects only
  projects that depend on `fugle-marketdata-core` directly, which carries no
  compatibility promise. Users of `fugle-marketdata` and of the Python,
  Node.js, C#, Go, Java and C++ packages are not affected: none of these
  export the types. REST responses are still `serde_json::Value`; for static
  types, declare a struct with the fields you use and decode into it with
  `serde_json::from_value`. The WebSocket types, `FutOptType` and
  `ContractType` stay (#566).

### Fixed

- **All languages**: a subscription the server refused no longer stops the
  others after a reconnect. The server refuses a `subscribe` frame whole (error
  1001) when it would exceed the account's subscription limit, and the SDK
  subscribed again with one frame per channel and modifier, the refused symbols
  included, so that none of them was streamed, on this and every later
  reconnect. The same could happen at the limit with a FutOpt alias (`TXF1!`)
  and its contract, which take one place. Now only the symbols the server
  acknowledged on the last connection are batched, except that symbols that
  share one subscription are sent one by one, and the others follow, one frame
  per `subscribe` call. This applies to `connect()` too: subscriptions made one
  call at a time before it are sent one frame each, so pass an array to send
  them in one
  ([#621](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/621)).
- **All languages**: unsubscribing a symbol by channel and symbol also removes
  the other symbols of the same subscription from the local subscriptions, as
  unsubscribing by server id did. A FutOpt alias (`TXF1!`) and the contract it
  stands for, or an index and its alias (`IX0002` and `TW50`), are one
  subscription on the server, so unsubscribing either ends both; the other one
  was still listed as subscribed, and came back on the next reconnect
  ([#622](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/622)).
- **Node.js, Python, C#, Go, Java, C++, Rust** (async `WebSocketClient`):
  subscribing again right after unsubscribing a symbol whose subscribe was not
  yet acknowledged no longer lets the unsubscribe owed for the first one cancel
  the new one. With the outbound queue full, sending that unsubscribe also no
  longer holds up `disconnect()` or the health check
  ([#623](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/623)).
- **Rust** (async `WebSocketClient`), **Python** (`subscribe_async` /
  `unsubscribe_async`), **Java** (cancelling the future of the generated
  `WebSocketClient`): giving up a `subscribe` or `unsubscribe` while the
  outbound queue was full changed the local subscriptions but never told the
  server. The call now takes effect: its frame is sent once there is room
  ([#628](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/628)).
- **All languages** (in Rust, the async `WebSocketClient`): the socket of a
  WebSocket connection that ends is closed at once, before a reconnect. After a
  Close frame from the server, which was not answered, a heartbeat timeout or a
  read or write error, it stayed open until the next connection was
  authenticated or, with no reconnect, until `disconnect()`. With room for one
  more connection only, the server could refuse the reconnect because of it. A
  server that has stopped reading delays the reconnect by up to 500 ms
  ([#573](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/573)).
- **Rust** (async `WebSocketClient`): `reconnect()` closes the old connection
  before it opens the new one, as on the sync client: it writes what is queued,
  sends a Close frame and waits up to 2 seconds for the answer, 5 seconds in
  all. After one that failed, `send()` returns `ConnectionError` (2001) instead
  of writing to the old connection
  ([#573](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/573)).
- **All languages** (in Rust, the async `WebSocketClient`): a write that fails
  after the server's Close frame has arrived no longer hides it now and then.
  The client looked for the Close once, which could be too early, then reported
  the failed write and reconnected, even after a Close with code 1000 or
  rejected credentials. It now waits for up to 500 ms, and reads up to 256
  frames. A connection that is gone ends the wait at once, as do
  `disconnect()`, `force_close()` and `reconnect()`. With no Close, the errors
  reported are the same as before, but an `error` frame with code 1000
  (credentials rejected) that used to be missed the same way now counts:
  `will_reconnect` can be `false` where it was `true`, and the client does not
  reconnect, as after any other end of such a connection (#201). The Close can
  still be missed on Windows if the server resets the connection: Windows then
  discards what has not been read yet
  ([#574](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/574)).
- **Rust** (sync `WebSocketClient`): a write that fails after the server's Close
  frame has arrived no longer hides it. `Disconnected` carries the server's
  code and reason with intent `Server`, without an `Error` or `HeartbeatTimeout`
  before it, and messages received before the Close are delivered. For this, up
  to 256 frames that have already arrived are read, for at most 500 ms. The
  client could reconnect once more after a Close with code 1000 or after its
  credentials were rejected. It still can on Windows when the server
  resets the connection: Windows then discards what has not been read yet, the
  Close included
  ([#574](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/574)).
- **All languages** (in Rust, the async `WebSocketClient`, and the sync one over
  `wss`): a Ping before the server's Close no longer hides the Close when the
  Pong for it cannot be written. The client reported a lost connection and
  reconnected, even after a Close with code 1000. With no Close it still does,
  with the same code (3002) and `source_kind`, but the message can differ: on
  the async client it names the failed write (`WebSocket write error: ...`) or
  how the connection ended (`WebSocket error: ...`), whichever is found first,
  and on the sync one it is `WebSocket write error: ...` where it was
  `WebSocket read error: ...`. The async client reports it up to 500 ms later
  if the connection is not gone, as after any failed write. Once it knows of a
  failed write, of any kind, it reads at most 256 more frames, for at most
  500 ms, also from a server that keeps sending: a Close further behind is not
  seen
  ([#584](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/584)).
- **Rust** (sync `WebSocketClient`, over `ws`): a Pong that cannot be written
  ends the connection at once, as on the async client and over `wss`: `Error`
  and `Disconnected` are reported, and the client reconnects if configured to.
  The failure was ignored, and a connection that stayed open without a word was
  only found lost by the next write or health check. If the connection is gone,
  the message is `WebSocket write error: ...` where it was
  `WebSocket read error: ...`. A Pong that merely finds no room in time still
  does not end the connection
  ([#584](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/584)).
- **Rust** (sync `WebSocketClient`), all as on the async client
  ([#564](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/564)):
  - A host name with several addresses is tried address by address, within
    `connect_timeout`. Only the first was tried, so `localhost` failed where it
    is `::1` first and the server listens on `127.0.0.1` only (#526).
  - A URL with an IPv6 address, such as `ws://[::1]:8080` or `wss://[::1]:8443`,
    works. Connecting to one directly always failed.
  - `auth_timeout` ends the wait on time. An unrelated message from the server
    could nearly double it, and one arriving in small pieces could extend it
    further.
- **Rust** (sync `WebSocketClient`): an automatic reconnect no longer hangs when
  other threads keep calling `send()`. They could fill the new connection's
  outbound queue before the stored subscriptions were on it, and the client then
  stayed in `Authenticating` for good, without an event or another attempt. The
  subscriptions are now queued first. Until they are, `send()` returns
  `ConnectionError` (2001), as it does during the rest of a reconnect; it works
  again once `Authenticated` is reported. No other language uses the sync
  client, and the async client was not affected
  ([#587](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/587)).
- **Python: a `disconnect()` during `connect()` always ends it with
  `ConnectionAborted` (2010)**, as in C# and Go
  ([#568](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/568)). In
  two cases `connect()` / `connect_async()` went on and opened a connection
  that the `disconnect()` was meant to prevent:
  - The `disconnect()` came after `connect()` was called and before its
    connection could be aborted, for `connect_async()` also before its task
    first ran. No connection is opened now, and `is_closed()` is `True`.
    As none was opened, there is no `disconnect` callback either, and
    `last_disconnect` stays as it was. A `connect()` made right after the
    `disconnect()` is not affected by the one that ends.
  - `connect()` was waiting for the automatic reconnect, the server closed
    the connection for good, and the `disconnect()` came before `connect()`
    had opened a new one.
- **Python: `disconnect_async()` closes only what was there when it was
  run**, not a `connect_async()` run right after it, as in
  `asyncio.gather(ws.disconnect_async(), ws.connect_async())` (#568).
- **Python: `connect()` no longer hangs when messages ahead of the server's
  `authenticated` fill the queue of `messages()`** (#586). With no `message`
  or `raw_message` callback, it waited for a message to be queued that could
  only be queued once `messages()` was read, that is, after `connect()` had
  returned. It took `message_buffer` messages (4096 by default) before
  `authenticated`, or 256 with `message_overflow="drop_oldest"` or
  `message_max_age_ms`. `connect()` now returns then, and `messages()` yields
  the same messages in the same order. Otherwise it still returns once
  `authenticated` has been delivered.
- **C++: a `disconnect()` that comes just as `connect()` begins ends it**
  with `ConnectionAborted` (2010), as in the other languages. It found
  nothing to close and returned, and the connection was opened (#568).
- **C#, Go and C++: a `connect()` right after a `disconnect()` is no longer
  refused with `AlreadyConnected` (2011)** when that `disconnect()` ended
  another `connect()` before its connection could be aborted. The one that
  ended calls no `on_disconnected`, as it opened no connection (#568).
- **Python:** on Linux before Python 3.14, a program could end with SIGABRT
  (`FATAL: exception not rethrown`) instead of its own exit code if a daemon
  thread started waiting for the next `messages()` item while the program was
  exiting (#563). The same could happen when the thread let go of a client
  whose connection was still open, because of the `ResourceWarning`; a daemon
  thread no longer issues it at that point.
- **Python:** a process forked while another thread was using the SDK could hang
  inside `os.fork()`, even if the child never used the SDK. It happened mostly
  while `*_async()` calls were in progress
  ([#583](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/583)).
  `*_async()` calls and `async for` over `messages()` still do not work in a
  forked child once the parent has used either; the
  [README](py/README.md#child-processes) says what to use instead.
  Two more things change with this fix:
  - An object that one of the SDK's threads is the last to hold, such as a
    WebSocket callback, is freed at once, and its `__del__` runs on that thread.
    It used to wait until some thread next called the SDK, and ran there. A
    `__del__` that must run on a particular thread, the event loop's for one,
    has to hand its work over to it.
  - On Linux before Python 3.14, a program could also end with SIGABRT if a
    daemon thread let go of a client while the program was exiting and one of
    its callbacks had a `__del__` written in Python (#577).

### Internal

- **Node.js:** `ws.stock` and `ws.futopt` share one WebSocket worker
  implementation instead of a copy each (#567). No behavior change.
- **Node.js, Python, C#, Go, Java and C++:** which messages of the stream reach
  the callbacks or the listeners is decided in core, in `websocket::delivery`,
  which also tells the server's `authenticated` frame from the others for the
  bindings that wait for it
  ([#569](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/569)). No
  behavior change. `core::testing::FakeStream` queues events and messages
  without a server, for tests of what reads them.

## [3.0.0-rc.25] - 2026-12-28

### Added

- Docs only: `docs/codesamples/codesamples.json` provides per-endpoint REST
  samples for Python, Node.js, C#, Go and Rust (#547, #552), and samples for
  each WebSocket channel, keyed `WS {stock|futopt} <channel>` (#557).
- **C# and Go: Linux musl (Alpine) x86_64 and aarch64** (#560). The NuGet
  package gains `linux-musl-x64` and `linux-musl-arm64` libraries, which .NET
  picks by itself; the package grows from about 16 MB to 22 MB. The Go module
  gains musl static libraries, selected with `go build -tags musl`
  ([Go on Alpine](docs/INSTALL.md#go-on-alpine)); its download grows by about
  9 MB. Nothing changes for builds without the tag.

## [3.0.0-rc.24] - 2026-12-25

### Added

- **C++:** `fugle_marketdata.hpp`, a hand-written header over the generated
  bindings, now in the tarballs (#538). `fugle::marketdata::RestClient`
  has the methods without the `_sync` suffix and takes optional parameters in a
  trailing `{}`; `WebSocketClient` takes a lambda per event instead of a
  `WebSocketListener` subclass, and disconnects and waits for a running handler
  when it is destroyed. The generated API is unchanged and still works. C++
  remains experimental.

### Fixed

- **Python**: a program that ends while a daemon thread is in an SDK call no
  longer crashes now and then (seen on 3.12, `Segmentation fault` or
  `Aborted`). It could happen as the thread started an `_async` call or a
  `messages()` wait or received the result of one, and, less likely, in a
  blocking REST call, `connect()` or `on()`. The exit waits up to a second for
  the thread to be done with that step. An `_async` call that a daemon thread
  starts once the program is exiting never completes, as before, and is no
  longer sent either (#549).

## [3.0.0-rc.23] - 2026-12-24

### Breaking

- **Rust**: WebSocket `subscribe()` and `subscribe_futopt()`, on both the sync
  and the async client, now fail with `InvalidParameter` (code 1005) when they
  name no symbol: `""`, a string of only spaces, a list of those or an empty
  list. They used to return `Ok` after sending `"symbols": []`, so no data came.
  Nothing is sent or recorded now. If your symbols come from a setting or a file
  that can be blank, check them first or handle the error. Blank entries next to
  a real symbol are dropped, and `unsubscribe()` is unchanged
  ([#526](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/526)).

### Fixed

- **Go**: a program using the module now links on Linux distributions with a
  glibc older than 2.38, such as Debian 12, Ubuntu 22.04 and the `golang:1.23`
  image. With 3.0.0-rc.22 and earlier, `go build` failed there with
  ``undefined reference to `__isoc23_strtol'``, although glibc 2.17 is the
  documented minimum (#533). The
  static libraries are now built against glibc 2.17, and CI links and runs a
  Go program on that version.

## [3.0.0-rc.22] - 2026-12-24

### Breaking

- **Java**: `historical()`, `snapshot()`, `technical()` and
  `corporateActions()` of `stock()`, and `historical()` of `futopt()`, now work
  like `intraday()`: `getXxx()` blocks and returns the JSON, `getXxxAsync()`
  returns the `CompletableFuture`, and both fail with `FugleException`. Before,
  `getXxx()` was the async one, `xxxSync()` (`candlesSync()`, `moversSync()`)
  the blocking one, and the exception was `MarketDataException`. Every method
  that takes params also has an overload without them. Only Java changes, and
  Java is not published yet, so this affects you only if you build it from
  source. Some old code still compiles and behaves differently: a `getXxx()`
  whose result is ignored now blocks and throws, and a
  `catch (MarketDataException e)` around your own method that declares it no
  longer catches anything
  ([before and after](MIGRATION.md#java-from-300-rc21-or-earlier-historical-snapshot-technical-and-corporateactions))
  ([#506](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/506)).
- **Java**: in the same change, a `null` period passed to `getSma()`, `getRsi()`,
  `getKdj()`, `getMacd()` or `getBb()` is a `FugleException` with code 1005 that
  names the parameter, and no request is sent. It used to be sent as 0. The
  `Async` methods report it through the future
  ([#506](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/506)).
- **Python, Node.js**: WebSocket `subscribe()` and `unsubscribe()` now fail when
  every symbol is blank, such as `""`, `" "` or `symbols: [""]`: `ValueError` in
  Python (also from the `_async` methods), code 1005 in Node.js, the same as for
  an empty list. They used to return as if they had worked: `subscribe()` sent
  an empty list and subscribed to nothing, so no data came, and `unsubscribe()`
  sent nothing. If your symbols
  come from a setting or a file that can be blank, check them first or handle
  the error. Blank strings next to a real symbol, as in `["2330", ""]`, are still
  dropped, and `unsubscribe()` by id is unchanged. C#, Go, Java and C++ already
  did this ([#521](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/521)).

### Fixed

- **Node.js**: a `worker_threads` worker that ends (`worker.terminate()`,
  `process.exit()` in the worker, or an uncaught exception) no longer takes the
  whole process down with `SIGABRT` when one of its REST requests or
  `measureLatency()` calls was still waiting for the response. Its WebSocket
  connections are now closed at once and not reconnected; they used to stay
  open, and reconnect, until the process ended. Other workers and the main
  thread are not affected
  ([#519](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/519)).
- **Python**: when a signal handler forks during a blocking WebSocket
  `connect()` and returns, that call now always raises `ConnectionError` in the
  child process, which can then connect itself or exit. If the connection had
  just been made or had just failed, it used to return as if connected, with a
  thread that kept the child from exiting, or to raise `PanicException`. The
  parent process is unaffected
  ([#510](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/510)).
- **Python**: when a WebSocket `connect()` has failed, calling `disconnect()`
  now always lets you `connect()` again at once, also in the `unauthenticated`
  or `error` callback of that attempt, or from another thread while the callback
  runs. It used to raise `Already connected` (code 2011) now and then. Once the
  new `connect()` begins, the failed one raises without waiting for the callback
  to end. Without the `disconnect()`, the new one still raises 2011. Do not
  wait in any callback for another thread that is calling `disconnect()`: that
  call may be waiting for the callback, and then neither goes on. Call
  `disconnect()` and `connect()` in the callback itself, or in a thread it does
  not wait for
  ([#480](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/480)).
- **C#**: a garbage collection while a WebSocket is connected no longer crashes
  the process at the next callback. It affected .NET 6, and .NET 8 and 10 when
  the SDK is loaded in an unloadable `AssemblyLoadContext`; .NET Framework uses
  the same build as .NET 6 but was not tested. Unloading that context while a
  client is still connected does crash: the README's new
  [section](bindings/csharp/README.md#unloadable-assemblyloadcontext) says what
  to do first
  ([#517](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/517)).

### Documentation

- **Java**: fixed the examples that did not compile in the README,
  `docs/configuration.md`, `uniffi/README.md` and `MIGRATION.md`: missing
  imports, a variable declared twice, unreachable code. The full REST example
  used a class that does not exist and called `lastPrice()` on a
  `String`, and `MIGRATION.md` set reconnect options on the REST builder, which
  has none; they belong to `FugleWebSocketClient.builder()`. The README's method
  list named `tryPoll()` and `getSubscriptions()`, which are `poll()` and
  `querySubscriptions()`. `./gradlew javadoc` no longer fails
  ([#505](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/505)).
- Examples that failed when copied now work: the first REST example in every
  README when no TXF contract is listed, which is the case early in the morning;
  the Node.js examples that used `await` next to `require`; the C# and Node.js
  ones that declared a variable twice; Go's, which read a missing HTTP body and
  went on reading `Errors()` after it was closed; and Java's build steps and
  listener. Corrected where the documentation differed from the SDK: the error
  codes and exception classes in `docs/errors.md` and the C#, Go and Java
  READMEs, what a zero or a versioned `base_url` does in each language, the
  fields of `StreamMessage`, and that C# `SubscribeAsync` does not wait for the
  server's answer. New: disconnect a C++ client before it is destroyed; on Java
  virtual threads use the `Async` methods, and `take()` does not end when the
  client is closed. Links in the published READMEs work on the package sites
  ([#520](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/520)).
- **Python**: Ctrl+C during a blocking REST call or WebSocket `connect()` is
  now tested on Windows too; it needed no change
  ([#510](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/510)).

### Internal

- Tests no longer call the production API with fake keys: those in C#,
  Node.js and Rust that did now use a server on `127.0.0.1`. The Node.js
  benchmarks that need the live API moved to `performance-integration.test.js`
  and are skipped without `FUGLE_API_KEY`. On Linux, CI runs the tests under
  `scripts/loopback-only.py`, which fails them if they try to reach another
  machine ([#488](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/488)).

## [3.0.0-rc.21] - 2026-12-23

### Breaking

- **Python**: every `*_async` method, REST and WebSocket, now returns a
  coroutine instead of an `asyncio.Future`, so `asyncio.create_task()`,
  `TaskGroup.create_task()` and `asyncio.run()` take it. The call itself no
  longer sends anything: without `await` or a task, `subscribe_async()` does
  not subscribe and `disconnect_async()` leaves the connection open, with only
  a `RuntimeWarning`. A call cancelled before it has started does nothing, and
  future methods such as `add_done_callback()` need a task. `await`,
  `asyncio.gather()` and `asyncio.wait_for()` work as before. A
  `disconnect_async()` created in a callback can also be waited for there while
  it runs on another thread's event loop. `connect_async()`,
  `disconnect_async()` and `subscribe_async()` give `None`, as the type stubs
  say, instead of `()`
  ([details](MIGRATION.md#1-python-rest-methods-sync-by-default-_async-siblings-available))
  ([#446](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/446)).
- **Node.js**: when the server rejects the credentials, WebSocket `connect()`
  now rejects with an `Error` instead of the server's `data` object, also
  when it waits for an automatic reconnect. It has the fields of a REST error
  (`code` 2002, `sourceKind` `'auth'`), and the server's object is in
  `e.data`. `e.message` is the same text (`Unknown error` if the server
  sent none), but `JSON.stringify(e)` and
  `Object.keys(e)` give different results. The `unauthenticated` event is
  unchanged ([before and after](MIGRATION.md#12-node-websocket-events-match-1x))
  ([#445](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/445)).
- **C#**: the properties of the generated records are now PascalCase, for
  example `message.DataJson`, `error.Code` and `disconnect.WillReconnect`.
  Rename property accesses and named constructor arguments; `ToString()` of a
  record prints the new names. The `msg` and `info` fields of the
  `MarketDataException` variants are unchanged
  ([name list](bindings/csharp/README.md#names-that-changed-since-300-rc20))
  ([#435](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/435)).
- **C#**: the types you need moved from `uniffi.marketdata_uniffi` to
  `FugleMarketData`, and the rest of that namespace is no longer public
  ([#443](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/443),
  [upgrade steps](MIGRATION.md#c-from-300-rc20-or-earlier)):

  | Before (`uniffi.marketdata_uniffi`) | Now (`FugleMarketData`) |
  |---|---|
  | `MarketDataException`, `ErrorInfo`, `ErrorSourceKind`, `StreamMessage`, `DisconnectInfo`, `DisconnectIntent` | Same names |
  | `RestClient`, `WebSocketClient`, `WebSocketListener`, `MarketdataUniffiMethods`, … | `RestClient`, `WebSocketClient`, `IWebSocketListener` |
  | `TlsConfigRecord` | New options `TlsRootCertPem` and `TlsAcceptInvalidCerts` on `RestClientOptions` and `WebSocketClientOptions` |
  | `UniffiException`, `PanicException` and the generator's other exceptions | Not public; `MarketDataException` now derives from `System.Exception` |

- **C#, Go, Java**: the text of an error is now its message alone, as in the
  other languages, not a dump of every field: `Message` of a
  `MarketDataException` in C#, `Error()` (and so `%v` and `%s`) in Go, and
  `getMessage()` of a `FugleException` in Java. All are the same as
  `ErrorInfo.Message`:

  | | Before | Now |
  |---|---|---|
  | C# | `@msg=HTTP 404: …, @info=ErrorInfo { Code = 2003, … }` | `API error (status 404): …` |
  | Go | `MarketDataError: ApiError: Msg=HTTP 404: …, Info={2003 …}` | `API error (status 404): …` |
  | Java | `msg=HTTP 404: …, info=tw.com.fugle.…ErrorInfo@1b2c3d` | `API error (status 404): …` |

  Java's `RateLimitException` had only `HTTP 429: …`, and now has
  `API error (status 429): …`. Code that searches the text for a code or a
  status should read `GetInfo()`, `ErrorInfoOf(err)` or `getInfo()`, which are
  unchanged, like the exception types, `errors.Is` and `errors.As`. In Go,
  `NewFugleRestClient` and the methods of `StreamingClient` still put what
  failed before the message, as in `subscribe failed: …`
  ([fields](docs/errors.md#field-names-per-language),
  [before and after](MIGRATION.md#c-go-and-java-from-300-rc20-or-earlier-the-text-of-an-error))
  ([#492](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/492)).
- **C#, Java**: `WebSocketClient.Dispose()` and `FugleWebSocketClient.close()`,
  and so `using` and try-with-resources, now disconnect. The connection used to
  stay open, and the listener went on receiving with nothing left to close it.
  This covers C#'s factory and event-style clients too. Both return at once, and
  the listener gets one more `OnDisconnected`, possibly after that; do not use
  the client there, as it throws. To keep receiving, keep the client; a client
  only garbage collected still keeps its connection
  ([C#](bindings/csharp/README.md#disposing-a-websocket-client),
  [Java](bindings/java/README.md#closing-a-client),
  [upgrade steps](MIGRATION.md#c-and-java-from-300-rc20-or-earlier-dispose-and-close-disconnect))
  ([#451](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/451)).
- **All languages: a rejected server certificate is error code 2013
  (`TLS_CERTIFICATE`) instead of 2001 (REST) or 3002 (WebSocket)**, and its
  `source_kind` is `auth` instead of `network`. That is a certificate that is
  expired, for another host name, or from an issuer that is not trusted. Code
  that checks for 2001 or 3002 to catch it needs to check 2013. The exception
  classes and variants are unchanged, other TLS failures keep their code, and
  automatic reconnect still retries. Rust's `is_retryable()` is
  now false for it, and Rust reports it as the new
  `MarketDataError::TlsCertificate` (REST) and
  `WebSocketErrorKind::TlsCertificate` (was `ConnectionError` and `Io`)
  ([upgrade steps](MIGRATION.md#tls-certificate-errors-from-300-rc20-or-earlier))
  ([#456](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/456)).
- **All languages: a custom root CA without a PEM certificate is a
  configuration error (1004)** instead of being ignored: a DER file, an empty
  one, or only a private key. REST clients report it when created, WebSocket
  clients on `connect()`. For a root CA the SDK cannot use, a malformed PEM
  included, Python's `RestClient` now raises `ConfigError` instead of
  `ValueError`, Node's `connect()` rejects with 1004 instead of 2010, and the
  Rust sync `WebSocketClient` returns the error from `connect()` instead of
  panicking when created
  ([upgrade steps](MIGRATION.md#tls-certificate-errors-from-300-rc20-or-earlier))
  ([#459](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/459)).
- **All languages: a REST request may take 30 seconds in all.** It used to be
  30 seconds for each phase (connect, send, wait for the response, read the
  body), so a slow request that kept making progress took longer and
  succeeded; it now fails with a `TimeoutError` (3001). The limit also covers
  what had none: looking up the host name, every redirect together, and the
  automatic resend. If your requests need longer, raise it with the new
  option: Python `request_timeout_ms`, Node `requestTimeoutMs`, C#
  `RestClientOptions.RequestTimeoutMs`, Go `WithRequestTimeout`, Java
  `requestTimeout(Duration)`, C++ `RestClientOptionsRecord::request_timeout_ms`
  with the new `new_rest_client_with_options`, and Rust
  `RestClient::with_request_timeout`. Zero, a negative value or less than 1 ms
  is a configuration error (1004)
  ([details](MIGRATION.md#rest-timeout-from-300-rc20-or-earlier))
  ([#444](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/444)).
- **Rust**: `RetryPolicy` and `RestClient::with_retry` are removed. No other
  language had them, and they were off by default. `is_retryable()` stays, so
  you can retry around the request
  ([example](MIGRATION.md#rust-09-to-30-retrypolicy-is-removed))
  ([#472](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/472)).
- **Rust**: a client's stream now ends once the client is closed for good and
  everything queued has been read: after `disconnect()`,
  `shutdown_with_timeout()` or `force_close()`, a close no reconnect follows,
  or an automatic reconnect that gave up. It used to stay open until the
  client was dropped, so a loop reading it never finished. A failed
  `connect()` or `reconnect()` and a reconnect in progress do not end it.
  Both the sync and the async client; the other languages are unchanged
  ([what to change](MIGRATION.md#rust-09-to-30-a-clients-stream-ends-when-the-client-is-closed))
  ([#441](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/441)).

### Added

- **Python**: `with ws.stock as client:` (and `ws.futopt`) connects on entry
  and disconnects on exit, also when the block raises, as `async with` does.
  `unsubscribe_async()` takes the arguments of `unsubscribe()`, except the 2.x
  `params=`. REST date
  parameters take a `datetime.date` as well as a string; a `datetime.datetime`
  still raises `TypeError`, which now says to pass its `.date()`. The package
  exports the classes only its type stub had: `StockHistoricalClient`,
  `StockSnapshotClient`, `StockTechnicalClient`, `StockOwnershipClient`,
  `StockCorporateActionsClient` and `FutOptHistoricalClient`
  ([#489](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/489)).
- **Java**: `FugleRestClient` now has every intraday REST method. New are
  `getTickers()` on `stock().intraday()`, and `getTickers()`, `getCandles()`,
  `getTrades()` and `getVolumes()` on `futopt().intraday()`, each with an
  `Async` version and an overload without params. They needed the generated
  client before
  ([#501](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/501)).

### Fixed

- **Python**: Ctrl+C during a blocking WebSocket `connect()`, or while
  `with ws.stock:` connects, now raises `KeyboardInterrupt` within about 0.1
  seconds and leaves no connection open. It used to wait until the server had
  answered or the attempt had timed out, and that `TimeoutError` came first;
  after a plain `connect()` the connection could stay open. A connection whose
  automatic reconnect the call was waiting for is closed too. The same client
  can connect again at once. If the connection was already up and the server does
  not answer the close, it takes up to 5 seconds. Once an attempt has failed by
  itself, the call still waits for your `error` or `unauthenticated` callback to
  return. A signal handler that raises something else ends the call the same
  way; one that does not raise now runs during the wait instead of after it. Not
  yet verified on Windows
  ([#498](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/498)).
- **Node.js**: the `stack` of an error rejected by a REST method, `connect()`
  or `measureLatency()` now says where the call was made; it was the message
  alone. For REST and `measureLatency()` this needs `await` in an `async`
  function ([details](js/README.md#error-handling))
  ([#491](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/491)).
- Documentation: the futures examples no longer use expired contract symbols,
  and show how to look up the current ones. The Rust README says how to call
  REST from tokio and how to unsubscribe. The C# README said wrongly that
  `OnMessage` of the event-style client does not get the `authenticated` frame
  ([#491](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/491)).
- **Rust**: the unused dependency `exponential-backoff` is removed
  ([#491](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/491)).
- **C++**: the header now includes `<unordered_map>`, without which it did not
  compile with clang 14 and libc++ on Linux
  ([#491](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/491)).
- **C++**: a null `WebSocketListener` is now refused: every function that
  creates a WebSocket client **throws a `ConfigError` (code 1004) at once**
  when it is passed `nullptr`. The client used to be created, and the process
  crashed when the first event arrived
  ([#490](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/490)).
- **C++**: a listener method that throws something not derived from
  `std::exception`, such as `throw 42;`, no longer aborts the process. It is
  reported to `on_error` with code 3004, like any other exception
  ([#490](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/490)).
- **C++**: `info` can be read from a caught `MarketDataError`, not only from
  its subclasses. Existing `catch` clauses and `e.info` compile unchanged. There
  is now a [README](bindings/cpp/README.md) with REST and WebSocket examples
  ([#490](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/490)).
- **Java**: `FugleRestClient.builder().baseUrl(...)` now takes effect. It was
  ignored, and the requests went to `https://api.fugle.tw/marketdata`. A
  program that sets it now really sends its requests, with the credential, to
  that address, so check the value before upgrading. One that includes the
  version (`.../v1.0`) makes `build()` throw code 1004; null or empty is the
  default address, as before
  ([#325](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/325)).
- **Python**: WebSocket `on()` no longer raises
  `ModuleNotFoundError: No module named 'inspect'` in a program bundled with
  PyInstaller on Python 3.8
  ([#446](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/446)).
- **Rust**, macOS: a child process that sent a REST request through a proxy on
  the thread that forked was killed (`SIGTRAP`) if the parent had sent one
  through a proxy on that thread before
  ([#444](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/444)).
- All languages: a signal that arrives while a REST request waits for the
  response no longer fails it with `ConnectionError` ("Interrupted system
  call"). The request goes on waiting, is not sent again, and ends at its
  timeout as before. A TLS handshake or a proxy that sends its answer a few
  bytes at a time can no longer go on past the timeout. `ureq` is now 3.6
  ([#464](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/464)).
- All languages: REST can now send a proxy user name or password containing a
  space, a non-ASCII character or any of `# / ? \ " < > ^ { | } [ ]` or a
  backtick, percent-encoded in the proxy URL, as WebSocket already could. It
  used to be a `ConfigError`
  ([#464](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/464)).
- C#, Go, C++, Java and Rust: the `symbol` of a `snapshot` or `data` message
  is no longer always empty. It is now read from `data.symbol`, where the
  server puts it; a top-level `symbol` still wins. In Rust, serializing such a
  `WebSocketMessage` therefore writes the symbol where it wrote
  `"symbol":null`
  ([#437](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/437)).
- C#, Go, Java and C++: `disconnect()` / `disconnect_sync()` during a
  `connect()` that is still connecting or authenticating now aborts it, and
  that `connect()` returns `ClientClosed` (2010) without waiting for the
  handshake to finish. C++ `disconnect_sync()` used to do nothing there, and
  a `connect()` replacing a connection the server had closed was not
  cancelled in any of these bindings. A connection aborted this way may get
  `on_disconnected` without `on_connected`. `disconnect()` called from a
  listener method now waits for no connection's listener, so two of them can
  no longer wait on each other forever.
  ([#411](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/411))
- **Node.js**: `disconnect()` during a `connect()` that is still connecting or
  authenticating now aborts it at once, and that `connect()` rejects with 2010.
  When the server did not answer the authentication, it used to take effect
  only after the timeout, 10 seconds by default, and `connect()` rejected with
  3001. If an earlier connection is still being closed, that finishes first.
  A connection aborted this way may get `disconnect` without `connect`
  ([#477](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/477)).
- C#, Go and Java: after `disconnect()` aborts a `connect()` that is still
  connecting or authenticating, the client can connect again at once. It often
  failed with `Already connected` (2011) until the aborted `connect()` had
  returned
  ([#474](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/474)).
- Go: calling a client after `Close()` or `Destroy()`, or while another
  goroutine closes it, no longer panics. Methods returning an error return
  `ClientClosed` (2010). On a closed `StreamingClient`, `IsConnected()` is
  false, `IsClosed()` is true, and `MessagesDroppedTotal()` and
  `LastDisconnect()` keep their last values. On a destroyed `RestClient`,
  `Stock()` and `Futopt()` return a client whose requests return 2010.
  `Connect()` and `Close()` may now run at the same time
  ([details](bindings/go/README.md#calls-after-close-or-destroy))
  ([#440](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/440)).
- Python: `disconnect()` followed by `connect()` in the `authenticated`
  callback no longer sometimes raises `Already connected` (2011), on a busy
  machine above all. `connect()` and `connect_async()` let the callback run
  before they had finished with the connection
  ([#452](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/452)).
- Python: after `disconnect()` or `disconnect_async()` aborts a connect that is
  still connecting or authenticating, the client can connect again at once, in
  the `disconnect` callback too. It could raise `Already connected` (2011) until
  the aborted connect had returned
  ([#461](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/461)).
- Rust (sync `WebSocketClient`): a server that stops reading no longer hangs
  the client. `reconnect()` gives the old connection 5 seconds, then drops it
  and opens the new one. A `subscribe()`, `unsubscribe()` or `send()` waiting
  on a full outbound queue returns after `force_close()` at once, and after
  `disconnect()` once 5 seconds pass without a whole frame written. Dropping
  such a client returns too, as do two of these calls made at once.
  `reconnect()`, `disconnect()` and dropping the client also no longer wait out
  the delay before the next automatic reconnect, nor more than 5 seconds for
  its unanswered authentication
  ([#426](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/426)).
- Python: Ctrl+C during a blocking REST call now raises `KeyboardInterrupt`
  within about 0.1 seconds. It used to raise `ConnectionError` ("Interrupted
  system call") first, so that `except MarketDataError` caught it, or to wait
  for the server during a TLS handshake or a response body. A signal handler
  that does not raise no longer fails the call. The interrupted request is
  completed in the background and can still count towards API usage. On the
  main thread each call now runs its request on a short-lived thread. Under
  `asyncio.run()` on Python 3.11 and later, the first Ctrl+C still waits for a
  blocking call to return: use the `_async` methods there. Not yet verified on
  Windows ([#439](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/439)).
- **C++: the `win-x64` tarball has the MSVC import library** (#401). It held
  only `marketdata_uniffi.dll`, which MSVC cannot link against;
  `lib\marketdata_uniffi.dll.lib` is now next to it, and
  [docs/INSTALL.md](docs/INSTALL.md#c-1) shows the Windows build command.
- **All languages**: error messages and `Debug` output no longer show a user
  name and password written into `base_url` / `baseUrl`, for example
  `http://user:password@host`: they show `http://***@host`. This covers REST
  requests that fail and the error for a URL with a version segment (code
  1004). Values of query parameters such as `token` and `apikey` are hidden
  too. An unescaped `@` in the path or query hides more of the URL, such as
  the host. The methods that return the URL still return it whole
  ([#494](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/494)).
- **C++: `what()`, record defaults and the macOS library**
  ([#442](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/442)).
  - `what()` of an SDK exception is its `info.message`; it was always empty.
  - A record declared without braces, such as `ReconnectConfigRecord r;`, has
    every field set. Fields such as `initial_delay_ms` used to be
    uninitialized. `MessageQueueConfigRecord::overflow` defaults to
    `kDropNewest`, the SDK's default, so `MessageQueueConfigRecord{}` now works
    instead of throwing. Other scalar fields default to zero.
  - The macOS library can be loaded through an rpath; its install name was a
    path on the build machine. [docs/INSTALL.md](docs/INSTALL.md#macos-and-linux)
    now links with an rpath instead of setting `DYLD_LIBRARY_PATH`.
- C#: blocking on an async method with `.Result` or `.Wait()` no longer hangs
  on a thread with a `SynchronizationContext`, such as the UI thread of WPF or
  WinForms. The thread that runs your callbacks is unchanged, so blocking there
  still hangs when a callback itself waits for the UI thread
  ([details](bindings/csharp/README.md#blocking-calls-on-a-ui-thread))
  ([#438](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/438)).
- Rust (async `aio::WebSocketClient`): dropping the client now closes its
  connection and stops reconnecting, inside or outside a runtime. It used to
  go on in the background. No Close frame is sent; call `disconnect()` first
  to close gracefully. `disconnect()` also closes the socket when the server
  does not answer its Close, instead of leaving it open, and a `connect()`
  racing the connection's final close can no longer open a connection on the
  closed client
  ([#441](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/441)).
- Rust (sync `WebSocketClient`): a `connect()` during which another thread
  calls `disconnect()` or `force_close()` returns `ConnectionAborted` (2010),
  like the async client. It could return `Ok` and leave a closed client
  reading `Connected`. A `connect()` waiting for authentication returns, and
  closes its socket, once the server answers or `auth_timeout` elapses
  ([#441](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/441)).
- Rust (async `aio::WebSocketClient`), Python, C#, Go and Java: `disconnect()`
  no longer hangs when the server has stopped reading. It returns within its
  timeout (5 seconds, or the one given to Rust's `shutdown_with_timeout()`)
  and closes the socket; frames not yet written are lost. A `subscribe()` or
  other call still waiting for room in the outbound queue when it elapses fails
  with `ConnectionError` (2001). Node.js and C++ `disconnect_sync()` have the fix
  too (for calls waiting on a full queue in Node.js, C++ and Java, see the
  entries below).
  In Rust, a close with a shorter timeout, or a `force_close()`, made during
  another close now ends both; it used to wait for the first one. When the
  server reads but does not answer the Close frame, `disconnect()` now waits
  for its whole timeout, as documented, instead of half of it: 5 seconds
  instead of 2.5
  ([#458](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/458)).
- **Node.js**: `disconnect()` closes the connection within 5 seconds also when
  the server has stopped reading and earlier calls such as `subscribe()` are
  waiting for room in the outbound queue. It used to wait for them, so the
  connection stayed open with no `disconnect` event, and a `connect()` made
  after it did not settle. Once `disconnect()` was called, calls that wait
  over 100 ms for the server are not sent; a `measureLatency()` among them
  rejects
  ([#465](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/465)).
- **C++**: `disconnect_sync()` no longer waits for another thread's
  `subscribe_sync()` or other `*_sync` call to finish. With the server no
  longer reading and the outbound queue full, it returned only once the server
  read again or closed the connection. It now closes the connection within 5
  seconds, and the waiting call fails with `ConnectionError` (2001)
  ([#465](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/465)).
- Rust (async `aio::WebSocketClient`): giving up on a `disconnect()` or
  `shutdown_with_timeout()` that waits for the server to answer its Close
  frame, for example with `tokio::time::timeout()`, closes the socket. It used
  to stay open for as long as the client existed or until another close
  ([#465](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/465)).
- C#, C++, Go, Java: a `disconnect()` now also ends a `connect()` that was
  waiting on an automatic reconnect when the server closed the reconnected
  connection at that moment: it fails with code 2010. It could open a new
  connection after the `disconnect()`, which then stayed open
  ([#451](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/451)).
- All languages: `disconnect()` sends what was queued before it, and only then
  its Close frame, as far as its timeout allows. The Close frame could overtake
  the last messages, so that a `subscribe()` or `unsubscribe()` made just before
  was lost although the server was reading.
  With a server that reads slowly, `disconnect()` takes as long as sending them
  does, up to its timeout as before; what is left then is lost. A `subscribe()`
  or other call waiting for room in the outbound queue is now sent, and
  succeeds, if the server makes room in time, instead of failing with
  `ConnectionError` (2001).
  In Node.js, a long run of calls made before `disconnect()` is no longer cut
  short after 100 ms while the server is reading; only a server that stops
  reading for over 100 ms cuts it short.
  In Rust, the sync `WebSocketClient` lost messages on Linux when the server was
  sending data at that moment, as it closed the socket without waiting for the
  server to answer its Close frame. It now waits, for at most 2 seconds, as
  documented; `reconnect()` and dropping the client do so too. Messages the
  server has not read by then may still be lost.
  The health check no longer ends a connection that is being closed, which cut
  off the messages still being sent. `force_close()` is unchanged
  ([#478](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/478)).
- Java: an async call no longer occupies a thread of
  `ForkJoinPool.commonPool()`, and a CPU core, until it completes. With as
  many calls waiting as that pool has threads (about one per CPU core), later
  ones did not start, `disconnect()` included, and neither did your own tasks
  on that pool. Cancelling `disconnect()`, or a call on a generated client,
  as it completes no longer crashes the JVM.
  What you chain with `thenApply()` and the like now runs on an SDK thread
  (`fugle-marketdata-async-*`, a daemon thread) instead of the common pool;
  a slow one holds up no other call
  ([threads](bindings/java/README.md#threads))
  ([#468](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/468)).
- A `subscribe()` or `unsubscribe()` that another thread or task closes the
  client under no longer reports success although nothing was sent. In Rust,
  sync and async, one made once the client is closing fails with
  `ClientClosed` (2010) and leaves the stored subscriptions as they were; it
  could also fail with `ConnectionError` (2001) and store the subscription.
  With `disconnect()`, Python, C#, Go, Java and C++ give 2010 (Python:
  `WebSocketError`) only if it begins during the call. A call made after it
  still gets their "not connected" error, as it does in Node.js. One already
  waiting for room in the outbound queue is still sent, or fails with 2001
  ([#502](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/502)).

## [3.0.0-rc.20] - 2026-12-23

### Fixed

- **All languages**: a `subscribe()` or `unsubscribe()` made while an
  automatic reconnect was taking over could be sent twice on the new
  connection, send an id of the lost connection, or (Rust sync client) be left
  out of it. Each subscription is now sent on the new connection once, and
  losing a connection at that moment is no longer an error from either call
  when another connection follows. On the Rust sync client, calls made during
  `reconnect()` no longer fail (for one, with `Client already closed`) or go
  unrecorded, and a `disconnect()` made during `reconnect()` now leaves the
  client closed. The docs now say that an `authenticated` callback need not
  subscribe again (#409).
- **Python**: a forked child process no longer panics and hangs when it
  disconnects, or only drops, a `WebSocketClient` the parent had connected,
  and no longer closes the parent's connection. The client is not connected in
  the child, which may call `connect()` to open a connection of its own. What
  the SDK sets up on the first connection or REST request no longer makes a
  child forked in the middle of it hang or be killed; `WebSocketClient()` now
  loads the system root certificates, as `RestClient()` does, so set
  `SSL_CERT_FILE` before constructing it (#424).

## [3.0.0-rc.19] - 2026-12-23

### Breaking

- **All languages**: a REST request whose connection times out or is lost
  while a successful response's body is being read now fails with the timeout (3001) or
  connection (2001) error, `source_kind` `network`, as `docs/errors.md` says.
  It was 9999 / `client`. Code that handled 9999 for this must handle the
  network errors instead; a body that is corrupt gzip or not valid JSON is still 9999
  (#400).
- **C#**: `new RestClient(RestClientOptions)` throws `MarketDataException` for
  a rejected option such as a `BaseUrl` that includes the version, like every
  other call. It was wrapped in an `InvalidOperationException` (#400).
- **Go**: the package is named `marketdata` instead of `marketdata_uniffi`;
  the import path is unchanged. Code that imports it under a name of its own
  (`mkt "github.com/fugle-dev/fugle-marketdata-go/v3"`) needs no change;
  otherwise write `marketdata.` for `marketdata_uniffi.` (#417).
- **Go**: `MessageChannel` and `NewMessageChannel` are no longer exported.
  One created outside the package never received anything; read
  `StreamingClient.Messages()` and `Errors()` (#413).
- **Rust**: `ConnectionConfig::read_timeout` and the builder's
  `read_timeout()` are removed. They had no effect; a silent connection is
  detected by `HealthCheckConfig` (#413).
- **Rust**: `after_hours()` of the seven FutOpt intraday requests takes a
  `bool`, like the historical ones and `odd_lot(bool)`: write
  `after_hours(true)`. `offset()` and `limit()` of FutOpt `trades` take a
  `u32` like the stock ones, not an `i32` (#413).
- **Python**: a negative `offset` or `limit` for
  `futopt.intraday.trades()` / `trades_async()` raises `OverflowError`, as for
  stock; it was sent to the server (#413).
- **Node.js**: `err.code` is a number where it was the string
  `'GenericFailure'`: 2001 for `ping()`, `subscribe()`, `unsubscribe()` and
  `subscriptions()` while not connected; 1004 for an invalid `messageBuffer`
  or `messageOverflow`; 1005 for `subscribe()` / `unsubscribe()` options that
  miss a field or contradict each other, an unknown event name in `on()`,
  `once()` or `addListener()`, a positional REST argument the SDK refuses
  before sending (an unknown `type` / `contractType` in
  `futopt.intraday.products()` / `tickers()`, or the old `date` form of
  `corporateActions`); 1003 for an internal failure of the SDK. Messages are
  unchanged (#412).
- **TypeScript**: the response types of `corporateActions.capitalChanges()`,
  `dividends()` and `listingApplicants()` describe what the API returns:
  `{ start_date, end_date, sort, data }`, with the 1.8.0 record fields.
  `CapitalChange` is a union told apart by `actionType`. The old fields, such
  as `exDividendDate` and `listingDate`, never existed at run time (#412).
- **TypeScript**: on `HistoricalCandle` every field but `date` is optional,
  since `fields` can leave it out; on `FutOptHistoricalCandle` the prices and
  `change` can be `null`, for a contract without trades. `symbol` is optional
  on `StockSubscribeOptions` and `FutOptSubscribeOptions`, next to the new
  `symbols`, and `WebSocketMessage.data` can be an array (#412).
- **TypeScript**: `sort` of the four `ownership` methods is
  `'asc' | 'desc'`, and `StreamingVersionOptions` lists the versions it
  accepts; both were `string`. `MacdDataPoint.histogram` and
  `BbResponse.stddev`, which the API does not send, are removed, and types
  the package never exported can no longer be imported (#412).

### Changed

- **All languages**: REST and WebSocket connect through the HTTP proxy in
  `HTTPS_PROXY` / `HTTP_PROXY` (lowercase first), except to hosts in
  `NO_PROXY` and to loopback addresses; earlier 3.0 release candidates
  ignored these variables. Only `http://` proxies with no or Basic
  authentication are supported; any other value fails with `ConfigError`
  (1004). Set `NO_PROXY=.fugle.tw` to keep connecting directly (#418).

### Fixed

- **Node.js**: `ping()`, `subscribe()`, `unsubscribe()` and `subscriptions()`
  made right after `disconnect()`, or from the listener of a disconnect with
  no reconnect, were dropped without an error. They now throw 2001 (#412).
- **TypeScript**: `subscribe({ channel, symbols: [...] })` compiles; it
  already worked at run time. The snapshot types gain `lastPrice`, and their
  `lastUpdated` is documented in microseconds (#412).
- **Python**: a `RestClient` used before a `fork` no longer shares its
  connections with the child process, where a call could return the data of
  another symbol, without an error, or fail. The child opens its own.
  `multiprocessing` forks by default on Linux up to Python 3.13; 2.x is not
  affected (#414).
- **Python**: a connection opened with the blocking `connect()` stays up,
  and keeps the program running, when nothing refers to its client any more,
  as in 2.x. The 2.x README's example, whose client is a local variable of
  `main()`, exited at once in the release candidates. It ends with
  `disconnect()`, a close with no reconnect to follow, or a reconnect that
  gives up; call `disconnect()` when done. A connection opened with
  `connect_async()` or `async with` still closes when its client is
  garbage-collected (#416).
- **Python**: cancelling `disconnect_async()`, for example with
  `asyncio.wait_for()`, only stops waiting. The close goes on, and a later
  `disconnect()` or `disconnect_async()` waits for it (#416).
- **Python**: freeing a client on a runtime thread, when the awaitable of
  `disconnect_async()` held the last reference to it, no longer raises a Rust
  panic (#416).
- **Python**: a connection that is over (a close with no reconnect to follow, a
  reconnect given up, or a failed `connect()`) keeps no thread or file
  descriptor, and its `messages()` iterators end once they have read what is
  queued, without waiting for `disconnect()`. A client whose callbacks referred
  to it was never freed, so replacing such clients ended in "Too many open
  files".
- **Python**: `connect()` returns after the `authenticated` callbacks have
  finished and the `authenticated` message has reached `message`, as in 2.x;
  it could return first (#415).
- **Python**: 2.x's keyword names work again: `on(event=, listener=)`,
  `subscribe(params=)`, `unsubscribe(params=)`, `ping(message=)` (#415).
- **All languages**: an empty `base_url` / `baseUrl` means the default
  endpoint, as in 2.x / 1.x, for REST and WebSocket; it made every call fail
  (#415).
- **Python**: the type stubs declare the `_async` methods as returning an
  `asyncio.Future`, which is what they return, instead of as coroutines. It
  can be awaited and gathered, but `asyncio.create_task()` does not take it
  (#415).
- **Rust**: `connect_timeout` of the sync WebSocket client covers TLS and the
  upgrade too, and `disconnect()` aborts them. A server or proxy that went
  silent after accepting the connection blocked `connect()` for good (#418).
- **All languages**: REST no longer sends the API key, bearer token or SDK
  token along a redirect to another scheme, host or port (the same host from
  `http` to `https` on the default ports excepted). API keys and SDK tokens
  went to any host a redirect named. Only 301, 302, 303, 307 and 308 are
  followed now; any other 3xx response is an `ApiError` (#421).
- **Rust**: `RetryPolicy` also covers a connection that times out or is lost
  while the response body is being read (#400).
- **Python**: a program that exits with REST `_async` calls still pending no
  longer crashes with SIGSEGV or prints a Rust panic now and then, as already
  fixed for WebSocket in 3.0.0-rc.18. Such calls are not completed once the
  program is exiting; the README lists what that means for daemon threads and
  `atexit` handlers (#397).
- **Python**: waiting in an `atexit` handler, registered before importing
  `fugle_marketdata`, for an SDK call such as `disconnect_async()` no longer
  crashes the program now and then once the handler returns, or prints a Rust
  panic if the call was cancelled. 3.0.0-rc.18 is affected: the crash was seen
  on Linux with Python 3.8 and 3.12, the panic on 3.14 as well. Such a handler
  must still wait for its calls, or cancel them, before it returns (#397).
- **All languages**: a WebSocket consumer that stopped reading long enough to
  fill the event queue no longer loses the `authenticated`, rejected
  credentials, `disconnected` or reconnect-failed event. Losing one could stop
  all later messages from being delivered, or keep the client from noticing
  that the connection had ended. Other events are still dropped while the
  queue is full (#406).
- **Rust**: subscriptions made before `connect()` are now sent once the first
  connection is authenticated, by both the sync and async clients. They were
  accepted but not sent until a reconnect (#407).
- **Python, C#, Go, Java, C++**: subscribing from the `authenticated`
  callback (`OnAuthenticated` and its counterparts) no longer fails now and
  then with "Not connected" although the connection is up. The callback for a
  new connection now runs once the client holds that connection, so the other
  calls that need it work there too. This works in Python `fugle-marketdata`
  2.x and failed intermittently in the 3.0.0 release candidates (#405).

## [3.0.0-rc.18] - 2026-12-22

### Breaking

- **Go: the module path is now `github.com/fugle-dev/fugle-marketdata-go/v3`**
  (#301). Go requires the major version in the path, so change every `import`
  and run `go get github.com/fugle-dev/fugle-marketdata-go/v3@<version>`. The
  `0.2.0-rc.N` pre-releases stay at the old path, which gets no new versions.
  The repository the module is published to is unchanged.
- **Intraday REST response types match what the API returns** (#363). The
  entries below are type changes only: REST methods still return the server's
  JSON unchanged.
- **Warrant tickers: `capPrice` / `floorPrice` are renamed to `knockInPrice` /
  `knockOutPrice`** (JS types; Rust `Ticker::knock_in_price` /
  `knock_out_price`). The old names never matched a response. The Rust type is
  in `fugle-marketdata-core` only; `fugle-marketdata` no longer exports it (see
  Breaking (Rust crate only)).
- **JS types: fields that may be absent are now optional**, which is a type
  error under `strictNullChecks`: `bids` / `asks` on `QuoteResponse` and
  `FutOptQuoteResponse`; `open` / `high` / `low` / `close` on
  `IntradayCandle`; `price` / `size` on `Trade`; `data` on `CandlesResponse`
  and `VolumesResponse`; `isHalted` on `TradingHalt`. The quote `serial` may
  also be `null`.
- **JS types: futopt products and tickers.** `ProductsResponse` has no `date`
  and gains `exchange`; `FutOptProduct` and the items of
  `FutOptTickersResponse.data` have no `exchange`; `session` is required on
  both responses; `FutOptProduct.endSession` is a `string`, not a `number`.
- **Rust models (`fugle-marketdata-core` only; `fugle-marketdata` no longer
  exports them).** `IntradayCandle::open` / `high` / `low` / `close` are
  `Option<f64>`, `volume` is `f64`, and `body()`, `range()`, `upper_wick()`
  and `lower_wick()` return `Option<f64>`. `Trade::price` / `size` are
  `Option`, `Trade::volume` is `Option<f64>` (the traded value for indices).
  `TradingHalt::is_halted` is `Option<bool>`. `Product::exchange` and
  `ProductsResponse::date` are removed; `ProductsResponse::exchange` is new.
  A missing `Trade::time` now decodes as `0` instead of failing.
- **Trade `serial` may be a string.** JS `Trade.serial` is `string | number`;
  Rust `Trade::serial` is `Option<String>` (was `Option<i64>`), like
  `TradeInfo::serial` (`fugle-marketdata-core` only).
- **Rust struct literals (`fugle-marketdata-core` only).** The new public fields on `TotalStats`,
  `FutOptTicker` and `ProductsResponse` (see Added) break code that builds
  these structs field by field without `..Default::default()`.

### Breaking (Rust crate only)

Python, Node.js and the UniFFI bindings are unaffected.

- **The `builder()` constructors of `RetryPolicy`, `ReconnectionConfig` and
  `SubscribeRequest` are removed**, along with the `bon` dependency.
  `ConnectionConfig::builder` is unchanged.

  ```rust
  // Before
  let reconnect = ReconnectionConfig::builder().max_attempts(10).build();
  let retry = RetryPolicy::builder()
      .max_attempts(5)
      .initial_backoff(initial)
      .max_backoff(max)
      .build();
  let request = SubscribeRequest::builder()
      .channel("trades".to_string())
      .symbol("2330".to_string())
      .build();

  // After
  use fugle_marketdata::models::SubscribeRequest;
  use fugle_marketdata::{Channel, ReconnectionConfig, RetryPolicy};

  let mut reconnect = ReconnectionConfig::default();
  reconnect.max_attempts = 10;
  let retry = RetryPolicy::new(5, initial, max);
  let request = SubscribeRequest::new(Channel::Trades, "2330");
  ```

- **`ConnectionConfig`, `HealthCheckConfig`, `ReconnectionConfig`, `TlsConfig`,
  `RetryPolicy`, `StockSubscription`, `FutOptSubscription`, `AuthRequest`,
  `SubscribeRequest`, `UnsubscribeRequest` and `WebSocketRequest` are
  `#[non_exhaustive]`.** Struct literals, including `..Default::default()`, no
  longer compile. Fields stay public: call the constructor or `Default`, then
  assign. A custom event is sent with `WebSocketRequest::new(event, data)`.

  ```rust
  // Before
  let tls = TlsConfig { accept_invalid_certs: true, ..Default::default() };

  // After
  let mut tls = TlsConfig::default();
  tls.accept_invalid_certs = true;
  ```

- **`ConnectionState`, `DisconnectIntent`, `Channel`, `FutOptChannel`, `Auth`,
  `FutOptType` and `ContractType` are `#[non_exhaustive]`.** A `match` on them
  needs a `_` arm.
- **The named-field variants of `MarketDataError`, `ConnectionEvent` and
  `ConnectionState` are `#[non_exhaustive]`.** Add `..` to patterns
  (`MarketDataError::TimeoutError { operation, .. }`); they can no longer be
  constructed outside the core crate.
- **`From<tungstenite::Error> for MarketDataError` is removed**, so the
  `tungstenite` dependency is no longer part of the public API. Errors the SDK
  returns are classified as before.
- **`ReconnectConflictHandle` and `WebSocketClient::{reconnect_conflict_handle,
  use_reconnect_conflict_handle, is_closed_sync, state_async}` are hidden from
  the documentation.** They are for the language bindings' internal use.
- **More methods for internal use are hidden from the documentation and are
  outside the compatibility promise** (#301): `StockSubscription` and
  `FutOptSubscription`'s `to_subscribe_data` and `to_subscribe_request`,
  `SubscribeRequest::expand` and `key`, `HealthCheckConfig::from_parts`,
  `ErrorInfo::new` and `HttpErrorContext::new`.
- **`fugle-marketdata` exports a list of names instead of everything in
  `fugle-marketdata-core`** (#301). The list is what 3.x keeps compatible; see
  [rust/README.md](rust/README.md#what-3x-keeps-compatible). No longer
  exported: the REST response types, the streaming data models and frame
  parsers (`parse_stream_message`, `parse_channel_data`), `AsyncRuntime`,
  `ReconnectionManager`, `SubscriptionManager`, `ReconnectConflictHandle`,
  `tls::build_rustls_config` and the other module paths of the core crate.
  Replacements are in [MIGRATION-0.9.md](MIGRATION-0.9.md) §23.
- **The `test-utils` feature of `fugle-marketdata` is removed**, so
  `testing::MockWsServer` is no longer available through it.
- **`fugle-marketdata-core` is for internal use** and carries no compatibility
  promise. `fugle-marketdata` pins it with `=`.

### Added

- `WebSocketRequest::new(event, data)`.
- `HistoricalClient`, `CorporateActionsClient` and `OwnershipClient` are
  exported from `rest`, so the return types of `StockClient`'s methods can be
  named.
- Index fields on `TotalStats` (`bidOrders`, `askOrders`, `bidVolume`,
  `askVolume`, `totalBidMatch`, `totalAskMatch`).
- Futopt ticker fields: `market`, `contractDate`, `settleDate`, `listType`,
  `openDatetime`, `closeDatetime`, `limitUpPrice`, `limitDownPrice`,
  `limitUpLevel`, `limitDownLevel` and `priceLimitLevels` (new
  `FutOptPriceLimitLevel`).
- JS types: the echoed request filters on `TickersResponse` and
  `FutOptTickersResponse`, and the latter's `date`.

### Changed

- **One version for every package** (#301). Python, Node.js, C#, Go, C++ and
  the Rust crates (and Java, which is not published) carry the same number and
  are released by one `vX.Y.Z` / `vX.Y.Z-rc.N` tag. 3.0.0 is the stable
  version of all of them: C#, Go and C++ are offered from 3.0, with no 1.x or
  2.x, and the Rust crates go from 0.9 straight to 3.0.
  `scripts/release-versions.py bump` takes a single version.
- **A release tag must be on `main`** (#301). A `v*` tag whose commit is not on
  `main` is rejected before anything is built. The
  [support policy](docs/support-policy.md#compatibility) states what 3.x keeps
  compatible.
- **The Rust crates are published by the release** (#301). After a `v*` tag's
  Release succeeds it starts `release-rust.yml` on that tag, which publishes to
  crates.io; `rust-v*` tags no longer publish anything. Verify Release also
  installs the crates.
- **Only a `v*` tag release uploads** (#301). Running a `publish-*.yml`
  workflow by hand is a rehearsal. A release candidate number with a leading
  zero (`rc.018`) is refused.
- **[py]** REST boolean query parameters (`adjusted`, `odd_lot`, `after_hours`,
  `is_trial`, `is_normal`, `is_attention`, `is_disposition`, `is_halted`,
  `is_spread`, and their `isTrial` / `oddLot` style spellings) also accept the
  strings `"true"` / `"false"` in any case, so 2.x calls such as
  `candles(symbol="2412", adjusted="true")` work again. Other strings and
  numbers still raise `TypeError`. Constructor and WebSocket booleans are
  unchanged.

### Fixed

- **Node: `connect()` resolves only after the server's `authenticated` frame
  has reached the `message` listeners** (#381). It could resolve first, so
  code right after `await connect()` sometimes saw no auth frame yet; 1.x had
  always delivered it by then.
- **Node: an event thread panic rejects `connect()` with the panic** (#386):
  code -1, `WebSocket event thread panicked: …`. Rarely it rejected with
  `ConnectionAborted` (2010) instead.
- **Python: a blocking `connect()` keeps the program running again while its
  connection lasts, as in 2.x** (#383). In the 3.0 release
  candidates, a script that called `connect()` and `subscribe()` and then
  reached its end exited about a second later, having received only
  `authenticated` and no data. The program now stays up until
  `disconnect()`, a close with no reconnect to follow, a reconnect that
  gives up, or the client being garbage-collected; an automatic reconnect
  in progress counts as connected. Ctrl+C still ends the wait. A script
  that relied on exiting without calling `disconnect()` now has to call it.
  `py/README.md` no longer says that dropping a client always leaves its
  connection open: a client connected with `connect()` that nothing refers
  to is garbage-collected, which closes the connection without a
  `disconnect` callback.
  `connect_async()` and `async with` are unchanged: the event loop decides
  how long the program runs.
- **Python: an async client that is garbage-collected closes its connection**
  (#388), as one connected with the blocking `connect()` does. After
  `connect_async()`, a client dropped without `disconnect_async()` left its
  connection open for as long as the program ran: callbacks kept being called,
  it reconnected and subscribed again by itself, and nothing could close it.
  It is now closed, without a `disconnect` callback, and a `ResourceWarning`
  is issued (hidden by default; shown with `python -X dev`). 2.x had no async
  API, so this only changes the 3.0 release candidates: code that relied on
  the old behaviour, such as a function that connects and returns without
  handing the client back, has to keep a reference to the client.
  `messages()` alone does not keep it.
- **Python: exiting with a WebSocket connection still open no longer crashes**
  (#395). The process could end with a segmentation fault or `Fatal Python
  error` when the program exited while an async client was still connected,
  on Ctrl+C while a blocking client was receiving, or with a WebSocket
  awaitable such as `measure_latency_async()` still pending. The SDK now stops
  calling callbacks as the program exits, waiting up to 1 second for one that
  is running. `atexit` handlers registered before `fugle_marketdata` is
  imported run after that point and get no callbacks; see the Python README.
  This covers WebSocket clients only: for the async REST methods see #397.

### Internal

- CI: Verify Release no longer fails when a registry is a few minutes behind
  the release (#376). The npm checks retry until the native addon loads, not
  only until `npm install` succeeds, and say which of the two failed. The npm
  and NuGet retries ask the registry again instead of reading the version list
  cached by the first attempt.

## [Bindings 3.0.0-rc.17 / core 0.9.0-rc.14 / uniffi 0.2.0-rc.15] - 2026-12-22

### Breaking

- **`stock.intraday.tickers` no longer takes `symbol`** (#368): it is not in
  the public API. Removed from core (`TickersRequestBuilder::symbol`), Python
  (`symbol=`), JS (`RestStockIntradayTickersParams.symbol`), UniFFI
  (`StockTickersParams.symbol`, and with it Go, Java and C++) and C#
  (`TickersRequest.Symbol`). Passing it as a JS object key or a Python
  keyword is now refused as an unknown parameter.
- **C#: `MarketType.PSB` is removed** (#368). The market no longer exists
  (merged into the emerging stock board); use `MarketType.ESB`.
- **JS types: `SnapshotMarket` no longer includes `'PSB'` and `SnapshotType`
  no longer includes `'ALL'`** (#368). TypeScript callers passing these
  literals get a type error.

### Fixed

- **Snapshot `type` lists only `ALLBUT0999` and `COMMONSTOCK`** (#368). The
  JS `SnapshotType` and the Python, UniFFI, C# and core docs also listed
  `ALL`, which is not in the public documentation. `PSB` is gone from the
  documented `market` values in every language.
- **Stock intraday candles accept `timeframe` `3`** (#368): JS
  `RestStockIntradayCandlesParams.timeframe` (new `StockIntradayTimeframe`)
  and C# `IntradayTimeFrame.ThreeMin`. Futopt intraday candles are
  unchanged.
- **`js/README.md`: the TLS example's `RestClient` used
  `baseUrl: 'wss://192.0.2.1/v1.0'`**, a WebSocket URL with a version
  segment, which throws when copied (#377). It is now `https://192.0.2.1`.
  Both READMEs now state the `base_url` / `baseUrl` rule for REST and
  WebSocket, and MIGRATION.md gains
  [§22](MIGRATION.md#22-from-python-24--node-14-base_url-no-longer-includes-v10)
  for code written for Python 2.4 / Node 1.4, whose `base_url` included
  `/v1.0`.

### Changed

- **The release pipeline can publish stable versions** (#350). Release
  candidates are published exactly as before (npm `next`, pip needs
  `--pre`). `X.Y.Z` is now accepted next to
  `X.Y.Z-rc.N` by `scripts/release-versions.py` (`bump`, `resolve`, and
  `require-releasable`, which replaces `require-rc`) and by the npm, NuGet,
  Go and Java publish guards; alpha and beta versions are still refused, and
  `bump` refuses a version lower than the current one. npm requires
  release candidates on `next` and stable versions on `latest`. Verify
  Release checks the npm dist-tag that `resolve` names, and what a plain
  `pip install fugle-marketdata` resolves to. `docs/RELEASING.md` describes
  a stable release, its stable-path rehearsal and how to roll one back.

### Documentation

- **Documentation, code comments and examples cite only public information**
  (#373): what the SDK itself does, or the public Fugle documentation
  (developer.fugle.tw). Custom `base_url` examples use `example.com`, and
  `--url` in `js/ws_stream.js` takes a URL without the version segment, as the
  SDK does since 0.8.0. `scripts/check-public-info.py` checks this in CI.
  Older entries in this file are reworded; what they record is unchanged.

### Internal

- CI: `smoke-real-api.yml`, started by hand, installs the Python, Node.js, C#
  and Go packages from their registries and runs one REST and one WebSocket
  check each against the real API with the `FUGLE_API_KEY` secret; the run
  summary goes into the release PR (#353). The key is a secret of the `smoke`
  environment, which only `main` can use; `java.yml` no longer runs the Java
  integration tests with it. `test.yml`, which overlapped `ci.yml` and had
  been failing, is removed (#346).
- Release: the pull requests a GitHub Release lists start at the previous
  published Release (#356). Left to GitHub, rc.2 to rc.7 started from rc.1
  and rc.8 to rc.16 from rc.7, so rc.15 listed every pull request since
  rc.7. `scripts/previous-release-tag.py` picks the tag; the rehearsal
  summary shows the range.
- CI: the `Node.js binding` job builds with Node 22 and then runs the unit
  tests on Node 18 and 20 as well as 22 (#375), covering the oldest version
  `engines` allows (`>= 18`).
- Release: the two macOS targets of each build are built in one job instead of
  two (#367), so a release queues for 5 macOS runners rather than 10. The
  artifacts and their names are unchanged.
- Tests: the check that `disconnect()` stops reconnecting counts the client's
  connection attempts instead of the connections the test server accepted,
  which could be counted late on a busy runner (#371). The SDK's behavior is
  unchanged.

## [Bindings 3.0.0-rc.16 / core 0.9.0-rc.13 / uniffi 0.2.0-rc.14] - 2026-12-22

### Breaking

- **Go: `NewStreamingClient` and `NewStreamingClientWithEndpoint` are
  removed** (#351). Create a WebSocket client with
  `NewFugleWebSocketClient(opts...)`: `NewStreamingClient(key, n)` becomes
  `NewFugleWebSocketClient(WithApiKey(key), WithChannelBuffer(n))`, and
  `NewStreamingClientWithEndpoint(key, ep, n)` adds `WithEndpoint(ep)`. The
  returned `*StreamingClient` is the same type, and its methods do not
  change. Two checks are new: `n` must be greater than zero (the old
  constructors turned 0 or less into 100; `WithChannelBuffer(0)` is a
  `ConfigError`, code 1004, so leave the option out for the default), and
  the credential is checked when the client is created (an empty key is a
  `ConfigError`, code 1004, rather than only surfacing when connecting). The generated
  `NewRestClientWith*`, `NewWebSocketClient`, `NewWebsocketClient*` and
  `WebSocketClientNew*` functions stay, documented as the low-level layer
  under `NewFugleRestClient` / `NewFugleWebSocketClient` rather than the way
  to create a client.

### Changed

- **Go: the README and examples use `NewFugleRestClient` /
  `NewFugleWebSocketClient` throughout** (#351), and the version in
  `bindings/go/README.md` is checked and bumped by
  `scripts/release-versions.py`.
- **docs/INSTALL.md marks C++ as experimental** and states that Java is not
  published yet (#351).

### Added

- **The Go module is published**: this is the first release of
  `github.com/fugle-dev/fugle-marketdata-go`, installed with
  `CGO_ENABLED=1 go get github.com/fugle-dev/fugle-marketdata-go@v0.2.0-rc.14`
  ([docs/INSTALL.md](docs/INSTALL.md)).

### Documentation

- **`MIGRATION.md` compares against 2.8.0 / 1.8.0**, the latest releases of the
  old SDKs, rather than 2.7.0 / 1.7.0 (#358). It adds a table for the futopt
  historical parameters those releases introduced (`product`, the deprecated
  `symbol`, `contractMonth`, `session`, `strikePrice` / `callPut`), noting
  that 3.0 rejects `daily` given both `product` and `symbol` (Python raises
  `TypeError`, Node.js returns error 1005) where 2.8.0 / 1.8.0 used
  `product`. The Go section shows how to replace `NewStreamingClient*` and
  names the options `WithReconnect` / `WithHealthCheck` correctly, on the
  WebSocket client.
- **A repository `README.md`** (#359): what the SDK is, the release-candidate
  status, each language's package, version track and support status, and an
  index of the documentation.
- **C#: `bindings/csharp/README.md` uses the real namespace and API** (#359).
  The low-level namespace is `uniffi.marketdata_uniffi`, not
  `MarketdataUniffi`; examples use `FugleMarketData` and qualify the
  `RestClient`, `WebSocketClient` and `SubscribeOptions` names both
  namespaces define (copied as they were, they failed with CS0104); the
  nonexistent `GetSubscriptions()` is replaced by `QuerySubscriptionsAsync()`.
  Requirements list .NET 8 or later, or any .NET Standard 2.0 runtime.
- **`SECURITY.md` and [docs/support-policy.md](docs/support-policy.md)**
  (#361): how to report a vulnerability privately, which versions receive
  fixes, the minimum runtime of each language (Python 3.8, Node.js 18,
  .NET Standard 2.0, Go 1.23.4 with cgo, Rust 1.88), the platform matrix,
  when a minimum may rise, and how long 2.x / 1.x are maintained after
  3.0.0.

### Internal

- **Release workflow: a registry is only published to when every build
  succeeded, and the GitHub Release is only created when every enabled
  registry was published** (#360). rc.15's run created a Release linking to
  an npm version that a cancelled macOS build never published, after PyPI and
  NuGet had already uploaded. `publish-ready` now waits for every build and
  smoke test before any upload, and `release-gate` fails the run, naming the
  registries, unless each enabled registry's publish job succeeded.
  Rehearsals can test the gate with the `simulate_skipped_publish` input.
  [docs/RELEASING.md](docs/RELEASING.md#finishing-a-partial-release) covers
  finishing a partial release.

## [Bindings 3.0.0-rc.15 / core 0.9.0-rc.13 / uniffi 0.2.0-rc.13] - 2026-12-21

### Breaking

- **Go: `NewFugleWebSocketClient` takes options only; the listener is
  `WithListener`** (#333). Its first parameter, a `WebSocketListener`, was
  accepted and never called: every client delivered through `Messages()` /
  `Errors()`. It is gone; `WithListener(l)` now hands every event to `l`
  (callback mode), and without it the client delivers through channels as
  before. The two modes are exclusive: in callback mode `Messages()` and
  `Errors()` are closed from the start, and `Disconnect()` may be followed by
  `Connect()` on the same client (only `Close()` ends it). Calls that list
  the options one by one, `NewFugleWebSocketClient(nil, mkt.WithApiKey(k))`,
  still compile and the `nil` is skipped (drop it when convenient);
  `NewFugleWebSocketClient(nil, opts...)` no longer compiles and becomes
  `NewFugleWebSocketClient(opts...)`. Every Go constructor
  (`NewFugleRestClient` and `SetCredentialsWith` too) now skips a `nil`
  option rather than panicking.
- **Go: invalid WebSocket options are a `ConfigError` (code 1004)** (#333).
  `WithMessageOverflow`, `WithMessageBuffer` and `WithAuthTimeout` returned a
  plain error that `ErrorInfoOf` could not read; they now return the
  `ConfigError` the constructor documents, with the same message.
- **The generated `MessageQueueConfigRecord` gains `max_age_ms`, and
  `MessageOverflowRecord` gains `DropOldest`** (#336). Code that builds the
  record itself (C++, or the generated C# / Java / Go types used directly)
  must set `max_age_ms` (0: no limit). The language wrappers fill it in.
  Rust: `ConnectionConfig` has a new public field, `message_max_age`; a
  struct literal must set it (`None`), the builder and `ConnectionConfig::new`
  need no change.

### Changed

- TLS crypto backend switched from `ring` to `aws-lc-rs` (#337). The `ring`
  provider is deprecated since rustls 0.23.48 and has no post-quantum key
  exchange; `aws-lc-rs` enables the hybrid X25519MLKEM768 key exchange. Building
  from source now needs a C compiler (and, on some platforms, cmake or NASM, as
  described in the `aws-lc-sys` documentation). Users of prebuilt packages are
  not affected, apart from a larger native library (about +1.5 MB for
  `libmarketdata_uniffi` on macOS arm64). TLS uses the process-default
  `CryptoProvider` when the host program has installed one (for example a FIPS
  build), and falls back to `aws-lc-rs` only when none is installed. The SDK no
  longer installs a process default itself, so a host that calls
  `install_default` after the SDK has started does not panic.

### Added

- **A latency bound for the WebSocket message queue: drop oldest, and a
  max age** (#336). Both optional; the default stays drop newest with no
  age limit.
  - `DropOldest` (Python `"drop_oldest"`, Node.js `'dropOldest'`, C#
    `MessageOverflow.DropOldest`, Go `MessageOverflowDropOldest`, Java
    `MessageOverflow.DROP_OLDEST`, Rust `MessageOverflow::DropOldest`): a
    full queue drops its oldest unread message to make room for each new
    one, so a slow consumer falls at most buffer ÷ arrival rate behind
    instead of staying buffer × handling time behind. Lifecycle events are
    never dropped this way.
  - A max age (Python `message_max_age_ms`, Node.js `messageMaxAgeMs`, C#
    `MessageMaxAgeMs`, Go `WithMessageMaxAge(d)`, Java
    `messageMaxAge(Duration)`, Rust `message_max_age`): unread messages that
    have waited longer are dropped when the next message arrives, with any
    overflow policy. Zero or less is a configuration error (code 1004 in
    Python (`ConfigError`), Node.js and Go; `ArgumentOutOfRangeException`
    in C#; `IllegalArgumentException` in Java).
  - Drops of queued messages are reported with the existing
    `MessagesDropped` / `messages_dropped` / `messagesDropped` /
    `OnMessagesDropped`, in the place of the first message dropped, so the
    consumer receives it next; drops on the same connection made while it
    is unread are added to it. Drop newest reports as before.
  - With either set, Node.js `message` listeners and Python's `messages()`
    iterator hold at most 256 messages on their side, so their own buffer
    does not add to the delay. Java's `queueCapacity` is left as set.

- **Go: `WithChannelBuffer(n)`** (#333) sets how many messages `Messages()`
  holds (default 100, as before); `NewFugleWebSocketClient` used a fixed
  100. It cannot be combined with `WithListener` (code 1004).
- **C#: `FugleWebsocketClientFactory.Create(WebSocketClientOptions)`** (#333)
  builds the FubonNeo-style factory from every option — reconnect, health
  check, message queue, auth timeout — not only a token, versions and base
  URL. The options are copied when it is called; their `Endpoint` is ignored,
  since `factory.Stock` / `factory.FutureOption` pick it. `SetCredentials`
  on the factory keeps those options: it used to rebuild its template from
  the credential, base URL and versions alone.
- **Go: a panic in a `WithListener` handler is recovered and reported to `OnError` as code 3004 CALLBACK_FAILED, at most once a second (an `OnError` that panics is logged)** (#333)
  instead of ending the process; that event is lost and later events are
  delivered. `Close()` called from two places at once (for example a handler
  and the main goroutine) no longer deadlocks: the second call returns at
  once while the first releases the client.

### Fixed

- **Go: an unread `Errors()` no longer stops message delivery** (#333).
  Once its 10 slots were full, the next error waited for room, and the
  messages behind it waited too; when reconnecting gave up, `Messages()` was
  never closed and a `range` over it never ended. A full `Errors()` now drops
  its oldest error to make room. `LastDisconnect()` still tells why a
  connection ended.
- **Go**: creating a WebSocket client could end the process with `fatal
  error: invalid pointer found on stack`, and always did under `-race`,
  `-msan`, `-asan` or `-gcflags=-d=checkptr` (`checkptr: pointer arithmetic
  computed bad pointer value`). The generated code passed the listener's
  handle (a small integer) to Rust as an `unsafe.Pointer`, which the runtime
  rejects when it moves the goroutine's stack. It is now passed as
  `uintptr_t`; the public API, the C ABI and the Rust side are unchanged.
  REST clients were not affected (#340).

- Go (macOS): the darwin static libraries in the Go module are no longer
  stripped, so Apple `strip -S` cannot corrupt aws-lc's assembly objects, which
  would make `go build` fail to link on macOS (#343). The darwin archives are
  about 6 MB larger. The static-library build also links a Go consumer against
  each darwin and Linux archive (and runs it where the runner can), so a broken
  archive fails the build instead of reaching users.

### Security

Locked dependencies with published advisories are updated, so release
artifacts built from `Cargo.lock` no longer contain them:

- `rustls` 0.23.45 → 0.23.49 (RUSTSEC-2026-0346, RUSTSEC-2026-0347,
  RUSTSEC-2026-0348, RUSTSEC-2026-0349).
- `rustls-webpki` 0.103.15 → 0.103.17 (RUSTSEC-2026-0382).
- `serde_json` 1.0.151 → 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650,
  RUSTSEC-2026-0659).
- `url` 2.5.8 → 2.5.9 (RUSTSEC-2026-0592).

### Documentation

- **`MIGRATION.md` no longer says 2.x / 1.x never dropped messages** (#336).
  A callback that fell behind left the backlog in TCP buffers and on the
  server, which drops new messages once its per-connection send queue is
  full, without telling the client; 3.0 drops in the client instead, counted
  and reported.
- **[Receiving messages and backpressure](docs/configuration.md#receiving-messages-and-backpressure)**:
  which layer drops messages, where each language's threshold actually is
  (Node.js `message` listeners and Python's `messages()` iterator drop at
  about twice `message_buffer`), and why a client takes callbacks or an
  iterator / channel, not both (#333); how far behind each policy lets a
  consumer fall, which policy suits which channel, and how the second
  buffer adds to the delay (#336).
- **Python: `messages()` says it receives nothing while a `message` or
  `raw_message` callback is registered** (#333).
- **C#: the FubonNeo migration table** covers the handler thread, dropped
  messages, the `authenticated` frame and `Create(WebSocketClientOptions)`
  (#333).

### Internal

- CI: Python 3.8 jobs (`Python binding (3.8)` in `ci.yml`, and the 3.8 row
  of `test.yml`) run on `ubuntu-24.04`; `ubuntu-latest` (Ubuntu 26.04) has no
  Python 3.8 for `actions/setup-python` (#337).
- CI: the macOS wheel builds in `build-python.yml` run on `macos-latest`;
  GitHub no longer offers the `macos-14` runner (#337).
- CI: the Go tests also run with `-gcflags=-d=checkptr` in `ci.yml` and
  `test.yml`, which rejects a non-pointer passed as a pointer on every run
  instead of only when a stack move happens to hit it (#340). `test.yml`'s Go
  job now runs in `bindings/go/marketdata` (it pointed at `bindings/go`, which
  has no `go.mod`) and builds the library with `--release`, where cgo links it.
- **`mise.toml` pins the development toolchain to the CI versions** (#335):
  Go 1.23, .NET SDK 10 / 8 / 6, Node.js 22, Python 3.12 and Java 21, plus a
  `py/.venv` virtualenv for `maturin develop`. Rust stays with rustup.
  [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) covers setup, each binding's test
  command, the C# native library path, and running the Go tests under
  `-race` and checkptr.
- **`make test-go` builds the native library first** (#335); before, it failed
  at link time when `target/release` had none. **`make test-python` runs the
  same tests as CI and fails when they fail** (#335): it no longer runs the
  integration tests and benchmarks, or reports success after a failure.

## [Bindings 3.0.0-rc.14 / core 0.9.0-rc.12 / uniffi 0.2.0-rc.12] - 2026-10-07

### Added

- **Rust, Node types**: `FutOptHistoricalCandlesResponse` gains optional
  `strikePrice` / `callPut`. An option query on `futopt.historical.candles()`
  (`strikePrice` + `callPut`) echoes them at the top
  level; futures responses have neither. The request side already took both
  in every binding (Node `RestFutOptHistoricalCandlesParams`, Python
  `strike_price` / `call_put`, UniFFI `FutOptHistoricalCandlesParams`, C#
  `HistoricalCandlesRequest`).

### Fixed

- **C#, Go, Java, C++ docs**: `FutOptHistoricalCandlesParams.call_put` is
  documented as `CALL` / `PUT`; it said `C` / `P`, which the server rejects.

## [Bindings 3.0.0-rc.13 / core 0.9.0-rc.11 / uniffi 0.2.0-rc.11] - 2026-10-06

> **Server dependency:** `futopt.historical.daily()` sends `contractMonth`
> as documented on developer.fugle.tw. If every contract month comes back
> and the response has no `contractMonth`, the parameter had no effect; a
> contract code in the path is an error.

### Added

- **All languages**: `futopt.historical.daily()` takes `contractMonth`
  (Python `contract_month`) to return one contract month instead of all of
  them: `YYYYMM`, a weekly `YYYYMMWn` / `YYYYMMFn`, a futures spread
  `YYYYMM/YYYYMM`, or (futures only) `1!` / `2!` / `3!`. Node appends it as
  the fourth positional argument; UniFFI adds `contract_month` to
  `FutOptDailyParams`; C# `DailyRequest` gains `ContractMonth`.
- **Rust, Node types**: `FutOptDailyResponse` gains an optional
  `contractMonth`, the month the request asked for after the server resolved
  it (`1!` comes back as e.g. `202610`).

### Changed

- **All languages**: `futopt.historical.daily()` names its path param
  `product`, as the server does. Rust: `FutOptDailyRequestBuilder::product()`;
  `symbol()` is kept and deprecated. Node: the first positional is `product`,
  and the object form accepts `product` or `symbol` as before. Python: the
  positional is `product`; `symbol=` is accepted in its place. **C#, Go,
  Java, C++**: the generated daily methods' path parameter is renamed
  `product` (C# `GetDaily` / `DailySync`, Go `GetDaily` / `DailySync`, Java
  `getDaily` / `dailySync`, C++ `daily_sync`) (C#'s FubonNeo-style `FutOpt.Historical.Daily(symbol, …)` keeps
  its name).
- **Node types**: `FutOptDailyData` follows the server payload. `exchange`
  and `volume` are always present; `openPrice` / `highPrice` / `lowPrice` /
  `closePrice` / `change` / `changePercent` / `openInterest` /
  `settlementPrice` are `number | null` (null on untraded and spread rows);
  `volumeSpread` is `?: number | null`, since some option rows may not have
  the key. Rust already models these as `Option`; `volume_spread` now
  also has `#[serde(default)]`.
- Docs: a contract code in the `futopt/historical` path (`TXFJ6`) is an
  HTTP 400, not a 404; use `product` + `contractMonth`.

### Removed

- **Rust**: `FutOptDailyResponse::total_volume()`. Spread rows count
  spread-to-spread volume, a different unit from the outright rows, so the
  sum had no clear meaning. No binding exposed it.
  `FutOptHistoricalCandlesResponse::total_volume()` and the other
  `total_volume()` methods are unchanged.

## [Bindings 3.0.0-rc.12 / core 0.9.0-rc.10 / uniffi 0.2.0-rc.10] - 2026-10-02

### Added

- **C#: published to nuget.org as `Fugle.MarketData`** (#326), starting
  with this release: `dotnet add package Fugle.MarketData --prerelease`.
- **C#, Go, Java, C++: `SetCredentials` / `setCredentials` /
  `set_credentials`** (#322), as Rust, Python and Node have below: UniFFI
  `WebSocketClient` and `RestClient` gain `set_credentials(CredentialsRecord)`.
  C#: `SetCredentials(apiKey:, bearerToken:, sdkToken:)` on `WebSocketClient`,
  `RestClient`, the event-style clients and `FugleWebsocketClientFactory`
  (both clients, built or not). Go: `SetCredentials(CredentialsRecord)` and
  `SetCredentialsWith(WithSdkToken(...))` on `StreamingClient` and
  `RestClient`. Java: `setCredentials(Credentials.sdkToken(...))` (or
  `Credentials.apiKey` / `Credentials.bearerToken`) on `FugleWebSocketClient`
  and `FugleRestClient`. C++: the generated
  `set_credentials`. Go's `Messages()` still closes when an automatic
  reconnect is rejected: create a new client to stream again.
- **Rust, Python, Node: `set_credentials()` / `setCredentials()`** (#322).
  Replaces the credential of a live client, with any of the three kinds and
  the same rule as at construction (exactly one non-blank value, otherwise
  code 1004 and the current one kept). On a WebSocket client it applies from
  the next connection attempt — `connect()`, an automatic reconnect, and in
  Rust `reconnect()` — so a long-running client can swap an SDK token (valid two
  days) before it expires; the live connection is not authenticated again,
  and rejected credentials still end automatic reconnection. Python and Node
  have it on `WebSocketClient` (both product clients) and on `ws.stock` /
  `ws.futopt` (that one only). On a `RestClient` it applies from the next
  request. Rust adds `CredentialsHandle` and
  `WebSocketClient::{credentials_handle, use_credentials_handle}` to carry a
  credential to a new client. **Behaviour change (Rust):** clones of a
  `RestClient` now share its credential, so `set_credentials` on one changes
  what every clone sends.
- **Go: `StreamingClient.Disconnect()`** (#318). It closes the connection and
  the `Messages()` / `Errors()` channels but keeps the client, so
  `LastDisconnect()` reads the `DisconnectIntentClient` record, and
  `IsClosed()` / `MessagesDroppedTotal()` the connection that ended. Call
  `Close()` afterwards to release it; to stream again, create a new client.

### Fixed

- **Python, Node, C#, Go, Java, C++: a `base_url` that ends in a version
  segment is refused in the caller's own terms** (#316). The WebSocket
  message ended with the Rust call `.futopt_version(FutOptVersion::V1_1)`;
  it now ends with `version={'futopt': 'v1.1'}` in Python,
  `version: { futopt: 'v1.1' }` in Node, and the version option's
  `stock` / `futopt` fields in C#, Go, Java and C++, which share one
  message. In Node the message, for `RestClient` and `WebSocketClient`
  alike, starts with `baseUrl` instead of `base_url`; the other languages
  keep `base_url`. The exception type and error code are unchanged, and so
  is the message from the Rust API.
- **Go: `LastDisconnect()` no longer panics after `Close()`** (#318).
  `Close()` keeps the last record before releasing the client:
  `LastDisconnect()` after it returns that record, or nil if there was none,
  instead of panicking with `object has already been destroyed`. Calling
  `Close()` a second time does nothing instead of panicking. C# and Java
  already have `DisconnectAsync()` / `disconnect()`; their docs now say that
  `LastDisconnect` throws after `Dispose()` / `close()`.
- **Go: `StreamingClient.Connect()` fails with `ClientClosed` (2010) once
  `Messages()` is closed** (#318) — after `Disconnect()`, or after the server
  closed the connection with no reconnect to follow. It used to connect and
  drop every message, since there was no open channel to deliver them to.
  Create a new client to stream again.
- **Python: a WebSocket client whose callback refers back to it is freed by
  the garbage collector** (#313). A callback that closes over a local `ws`
  (`ws` → `ws.stock` → the callback → `ws`) made a cycle the GC could not
  see, so the client and its callbacks were never freed; `ws.stock` being
  cached since #306 made it more common. Once `disconnect()` has returned,
  `gc.collect()` now frees it (after a `disconnect()` from a callback, once
  the callback has returned and the background thread has ended). A
  connected client is kept, as before: its background thread keeps calling
  the callbacks until `disconnect()`, which the README now recommends
  before letting go of a client.
- **Python: `off(event)` no longer deadlocks when a removed callback's
  finalizer calls `on()` or `off()`** (#313). The callbacks are now let go
  of after the registry's lock is released.

## [Bindings 3.0.0-rc.11 / core 0.9.0-rc.9 / uniffi 0.2.0-rc.9] - 2026-10-01

### Breaking

- **All languages: the connection limit is error code 2012
  (`CONNECTION_LIMIT`) instead of 2001** (#300). When the server refuses a
  WebSocket connection because the account is at its connection limit — a
  Close 1013, or an auth-phase `error` 1003 or Close 1001 whose message /
  reason is exactly `Maximum number of connections reached` — `connect()`
  fails, and each failed reconnect attempt is reported, with code 2012 instead
  of 2001, so it can be recognised without matching the message. A Close 1001
  with any other reason (a restart) and an `error` 1003 with any other
  message (a failed validation) are still 2001. The exception class or
  variant is unchanged: Python `ConnectionError`, C# / Go / Java / C++ the
  `ConnectionError` variant, Node an `Error` with `code`; Rust gains
  `MarketDataError::ConnectionLimit`. Reconnecting is unchanged too: it
  keeps retrying, since after a dropped connection the server can count the
  old one for a while
  ([configuration](docs/configuration.md#reconnectconfig--reconnectoptions)).
  Code that checks for 2001 to catch this case needs to check 2012. The
  error's message (Python `str()`, Node `message`, UniFFI `info.message`)
  starts with `Connection limit reached:` instead of `Connection error:`;
  what follows is unchanged.
- **Python (vs 3.0 release candidates): the `authenticated` and
  `unauthenticated` callbacks receive the server's whole frame, as 2.x did**
  (#304). The rc's passed only the frame's `data`; 2.x (and now 3.0) pass
  `{"event": "authenticated", "data": {...}}` and, for rejected credentials,
  `{"event": "error", "code": 1000, "data": {"message": ...}}`. A handler
  written against an rc reads `frame["data"]` instead of its argument.
  Node keeps 1.x's argument, the `data` object. The frames reach `message`
  and `messages()` as before.
- **Core: `ConnectionEvent::Authenticated` and `Unauthenticated` carry
  `frame`**, the server's auth frame as JSON text (#304). Code that builds
  these variants, or matches them without `..`, adds the field.

### Changed

- **All languages: reconnect jitter now shortens the wait, so it survives
  the `max_delay` cap** (#297). The jitter of #227 added 0–50% to the base
  and was then cut off by the cap: once a long outage had pushed the backoff
  to `max_delay`, every client retried exactly once per `max_delay` (60 s by
  default), all together. Each wait is now `base × (1 − U[0, 0.5))`, with
  `base` still `initial_delay` doubling up to `max_delay`, so it stays
  within `(base / 2, base]`: the first reconnect comes after 0.5–1 s instead
  of 1–1.5 s, and at the cap the clients spread over 30–60 s. `U` is drawn
  once per client when a reconnect starts and kept until it succeeds (or
  `reconnect()` is called), so one
  client's waits still never get shorter and never exceed `max_delay`.
  Which closes reconnect is unchanged; the docs now also name 1013: the
  server may end a connection at the limit either with
  `Close(1001, "Maximum number of connections reached")` or with an
  `error{1003}` then `Close(1013)`.

### Added

- **Core: `StockClient::resolved_base_url()` / `FutOptClient::resolved_base_url()`**
  (#306) — the client's resolved base URL plus the product segment
  (`https://api.fugle.tw/marketdata/v1.0/stock`); Python's
  `rest.stock.base_url` / `rest.futopt.base_url` read it.
- **WebSocket: who closed the connection, and whether a reconnect follows**
  (#293). Core's `Disconnected` event already carried `intent` and
  `will_reconnect`; the bindings now hand them on. All additive: 1.x
  handlers that take `{ code, reason }` / `(code, reason)` keep working.
  - **Node**: the `disconnect` event object adds `intent` (`'client'` = your
    `disconnect()`, `'server'` = the server's Close frame, any code,
    `'network'` = transport error, EOF without a Close frame, heartbeat
    timeout, or a panic of the SDK's worker thread) and `willReconnect` (`true`: a `reconnect` event follows unless
    you call `disconnect()` first; `false`: this connection is over). New
    type `WebSocketDisconnectIntent`. Code that deep-compares the event object
    sees the two new keys.
  - **Python**: `ws.stock.last_disconnect` / `ws.futopt.last_disconnect`, a
    read-only `DisconnectInfo` (`code`, `reason`, `intent`,
    `will_reconnect`; frozen, compares and hashes by value) or `None` before the first
    disconnect. It is written before the `disconnect` callbacks run, so a
    `(code, reason)` callback reads the disconnect it is handling; it is
    never cleared (`connect()`, a reconnect and `disconnect()` keep it), so
    after a `messages()` iterator ends it says why. A reconnect given up
    (`error` 3005) leaves it at the drop that started the reconnect.
  - **UniFFI (C#, Go, Java, C++)**: `WebSocketClient::last_disconnect()` →
    `Option<DisconnectInfo>` (record: `code`, `reason`, `intent:
    DisconnectIntent { Client, Server, Network }`, `will_reconnect`), same
    semantics as Python; set before `on_disconnected`, which keeps its
    `(will_reconnect)` signature. The wrappers expose it as C#
    `WebSocketClient.LastDisconnect` (`FugleMarketData.WebSocketClient`), Go
    `StreamingClient.LastDisconnect()` and Java
    `FugleWebSocketClient.lastDisconnect()`. The generated interfaces gain the
    method too — Java `WebSocketClientInterface.lastDisconnect()`, C#
    `IWebSocketClient.LastDisconnect()` — so code that implements them itself
    (a mock, say) has to add it.
  - **core**: `DisconnectIntent::as_str()` (`"client"`, `"server"`,
    `"network"`) and `Display`, the spelling every binding uses.
  - A heartbeat timeout is still reported by `disconnect` (intent `network`,
    code none, reason `Heartbeat timeout after …`), not by an `error` 3003.
  - A wrapper that decides from `code` whether the SDK will reconnect can
    read `willReconnect` / `will_reconnect` instead; note that core
    reconnects after a 4xxx close (#201).

### Fixed

- **Python: 2.x factory code runs again** (#306).
  - `ws.stock` / `ws.futopt` are built on first access and the same client
    is returned after, as 2.x's factory did. The rc's built a new client on
    every access, so `ws.stock.on(...)`, `ws.stock.connect()`,
    `ws.stock.subscribe(...)` reached three different clients: the handler
    never ran and `subscribe` raised `Not connected`. rc code that read
    `ws.stock` twice for two connections (`a = ws.stock; b = ws.stock`) now
    gets one client twice; create two `WebSocketClient`s instead.
  - `rest.stock.base_url` / `rest.futopt.base_url` include the product
    segment again (`https://api.fugle.tw/marketdata/v1.0/stock`); the rc's
    returned `RestClient.base_url`, and `rest.futopt` had no `base_url`.
  - `futopt.historical.candles(product="TXF", ...)`, 2.x's spelling, works
    (also on `candles_async`, `daily` and `daily_async`); it raised
    `TypeError`. Passing both `symbol` and `product` raises `TypeError`.
- **Python: `str(e)` of an SDK exception is its message** (#299), as the
  README said, not the `(message, code)` tuple:
  `Authentication error: Invalid authentication credentials` rather than
  `('Authentication error: Invalid authentication credentials', 2002)`.
  `args`, `repr()` and the error fields are unchanged; the WebSocket `error`
  callback's `WebSocketError` prints the same way. 2.x's `str(e)` was
  several lines with the URL, status, params and response; MIGRATION §6
  lists the differences.
- **Python: 2.x callback and config code runs again** (#304).
  - `HealthCheckConfig(ping_interval=..., max_missed_pongs=...)` no longer
    raises `TypeError`: the fields are ignored with a
    `FugleHealthCheckWarning` (new, a `UserWarning` with `code`
    `FUGLE_HEALTH_CHECK_LEGACY_OPTIONS`, as Node's) naming them, issued on
    every such call and shown as Python's warning filters decide. 2.x's
    positional order `HealthCheckConfig(enabled, ping_interval,
    max_missed_pongs)` works too.
  - `off(event, listener)` works: it removes every registration `==` to
    `listener` and ignores one that is not registered. 2.x documented this
    call but it raised `AttributeError` (its `pyee` has no `off`); the rc's
    raised `TypeError`. `off(event)` still removes every callback for the
    event.
  - `on(event, f)` registers `f` once per event: a callback `==` to one
    already registered is not added again, so a setup function that runs
    twice no longer handles each message twice. 2.x behaved this way (its
    `pyee` kept listeners keyed by the function); the rc's called it once
    per registration. Node is unchanged.
- **MIGRATION §9 described 2.x's `connect()` wrongly**: 2.x raised a plain
  `Exception` on rejected credentials too; the difference is the class
  (`AuthError`) and its text.
- **Docs: the Python README's examples run as written** (#298). The error
  callback took `(message, code)` instead of the one `WebSocketError` it
  gets; the futures example used `TXFC4`, a contract that expired in 2024
  (it now looks up the nearest TXF contract); `products("F")` raised
  `ValueError` (the type is `"FUTURE"`); intraday candles were read by `time` instead
  of `date`, and data messages' `symbol` from the frame instead of its
  `data`; `measure_latency()` was called before `connect()`. The README
  also says `subscriptions()` returns `None` (the reply is a message; the
  SDK's own list is `local_subscriptions()`), lists the `reconnect` event
  and the event aliases `on()` accepts, covers every REST group
  (`historical`, `snapshot`, `technical`, `ownership`, `corporate_actions`,
  futopt `historical`, the `_async` siblings, `with_bearer_token` /
  `with_sdk_token`) and `subscribe(channel, symbols=[...])`, and links to
  GitHub with absolute URLs, which also work on PyPI. The package and stub
  docstrings no longer call the REST methods async-only or mention a
  `quote_sync` that does not exist.
  `js/README.md`'s futures example used `TXFC4` too and now looks up the
  nearest TXF contract the same way; its Quick Start examples are wrapped in
  `async function main()`, since CommonJS has no top-level `await`.
- **Docs: MIGRATION errata and gaps against 2.7.0 / 1.7.0** (#314). The
  Node quickstart required `marketdata-js` (the package is
  `@fugle/marketdata`) and used top-level `await` in CommonJS; the Python
  examples awaited the sync REST methods; §4 said query params keep their
  order (they do not); Common Issues showed a `ValueError` for a missing
  credential (it is `ConfigError`, code 1004). New: a table of the five
  changes most upgrades run into, [Defaults that changed](MIGRATION.md#defaults-that-changed)
  (auto-reconnect, health check, the 4096-message queue, the 10 s auth
  timeout, the REST timeout of 30 s per phase of a request), §20 and §21 for the smaller Python and
  Node differences (WebSocket options refused by `RestClient`, submodule
  imports, `import *` shadowing `ConnectionError` / `TimeoutError`,
  constructor errors no longer `TypeError`, renamed TypeScript types and the
  missing `lib/**`), `e.message` and non-JSON responses in §6, the
  `disconnect` argument's lost `CloseEvent` fields and health-check reason
  in §12, the stricter REST value types and Python's `str`-only `ping()`,
  and the platforms and transitive dependencies 3.x no longer covers. Also
  fixed: §3 said 2.x's `message` got bytes (it got a `str`), and the
  drop-in table's REST namespaces lacked `ownership` and Python's
  `corporate_actions`.

- **Packages ship their license texts, and say the same license everywhere**
  (#300). The wheel's `dist-info/` had no `licenses/` and the npm packages
  had no license file at all (1.7.0 shipped `LICENSE`). The wheel now carries
  `LICENSE-MIT` and `LICENSE-APACHE` under `dist-info/licenses/`
  (`License-File` in its metadata), and so do `@fugle/marketdata` and each
  `@fugle/marketdata-<platform>` package. npm's `license` field, the Maven
  POM and every package's README said `MIT`; they now say
  `MIT OR Apache-2.0`, as the wheel, the NuGet package and the crates
  already did (the POM lists both licenses). Release checks fail if a wheel
  or an npm package would ship without the two files. 2.x and 1.x were
  MIT; MIT is still one of the two choices.

- **Python: no PyPy classifier** (#300). Only `cp38-abi3` wheels are
  published, so PyPy cannot install 3.0 — pip falls back to 2.7.0. The
  classifier claimed otherwise.

- **MIGRATION lists the legacy members 3.0 does not have** (#300):
  `get_client()` / `getClient()`, the generic `request()`, and the
  `options` / `config` attributes, with what to write instead
  ([§19](MIGRATION.md#19-the-legacy-clients-plumbing-is-gone-get_client-request-options)).

- **Node: WebSocket listeners work as on the 1.x EventEmitter again**
  (#307). `on()` replaced the event's previous listener, so a second
  `on('message', …)` silently disabled the first. Each `on()` now adds a
  listener, as in 1.x; every listener of an event is called in
  registration order with `this` set to the client (another wrapper of the
  same client once the `ws.stock` access it was registered through has been
  collected), a listener that throws
  does not stop the ones after it (each failure is reported as before,
  code 3004), and `addListener`, `once`, `off`, `removeListener`,
  `removeAllListeners(event?)` and `listenerCount(event)` are back, typed
  like `on()`. The client is still not an `EventEmitter` (`instanceof`,
  `emit`, `prependListener` and the like are absent). **From an earlier
  3.0 release candidate:** code that relied on `on()` replacing a listener
  now gets both; call `removeAllListeners(event)` before `on()` instead.
  There is no separate replacing method.
- **Node: a failed `connect()` no longer ends the process under the 1.x
  README's `connect().then(…)`** (#307). The rejection had no handler, and
  Node ends the process on an unhandled rejection; in 1.x the Promise never
  settled and the failure only reached `error`. When the client has an
  `error` listener (when `connect()` is called or when it fails), the
  rejection of a connection failure is now marked handled on `connect()`'s
  Promise and on `.then(f)` chains without a rejection handler. `await`,
  `.catch` and `.then(f, r)` still receive it. Not covered, and still
  unhandled: rejected credentials (rejected in 1.x too), code 2011
  (`connect()` while already connected, a mistake in the calling code), a
  client without an `error` listener, an error thrown by `f`, `.finally()` /
  `Promise.all()` / `Promise.race()` around `connect()`, an async function
  returning its promise, and anything chained after those or after a
  `.catch`. `connect()` now returns a `Promise` subclass (`ConnectPromise`
  in `console.log`; `await` takes two more microtask ticks). The package's
  `main` is now a hand-written `main.js` that loads the generated
  `index.js`; imports of `@fugle/marketdata` (CommonJS or ESM) are
  unchanged.
- **Node: `client.stock.baseUrl` includes `/stock` again, and
  `client.futopt.baseUrl` exists** (#307). 1.x returned the product
  client's prefix, `https://api.fugle.tw/marketdata/v1.0/stock`; 3.0 had
  dropped the product segment from `stock.baseUrl` and had no
  `futopt.baseUrl`. Both now return `…/v1.0/stock` / `…/v1.0/futopt`. The
  prefix without the product segment is `client.baseUrl`.
- **Arguments the SDK would not use are refused instead of dropped**
  (#294). Before, a misspelled or misplaced argument was silently ignored
  and the call went ahead with defaults — `version: 'v1.0'` still streamed
  futopt v1.1. Each case below is now a `TypeError` with only a message (no
  `code`; see [errors.md](docs/errors.md#arguments-of-the-wrong-shape)),
  except where noted. `undefined` and `null` count as not given (Python:
  `None`), except Node's `version: null`.
  - **Node `WebSocketClient` / `RestClient` options**: an unknown key (top
    level, or in `reconnect` / `healthCheck` / `version`), a value of the
    wrong type, an options argument or nested option that is not a plain
    object (`version: 'v1.0'`, `reconnect: 'x'`, a `Map`, a class instance;
    prototype other than `Object.prototype` or `null` — so
    `Object.create(defaults)`, whose keys napi used to read through the
    prototype, now has to be spread: `{ ...defaults, apiKey }`), or an
    integer option
    napi used to coerce (`messageBuffer: -1` / `1.5`,
    `reconnect.maxAttempts: NaN`). A bare `version` string gets 1.x's
    message naming the map to write (`Use version: { futopt: 'v1.1' }.`).
    Kept: a millisecond option only has to be a number — a negative, NaN or
    infinite one is still core's 1004, like any value out of range
    (`Infinity` for any of them — `reconnect.maxDelayMs`,
    `healthCheck.heartbeatTimeoutMs`, `idleProbeAfterMs`, `probeTimeoutMs` —
    used to pass as "no limit" and is now 1004 too); `healthCheck`'s 1.x `pingInterval` /
    `maxMissedPongs` are only warned about (#262); `RestClient` accepts the
    WebSocket-only keys and ignores them, so one options object still builds
    both clients. `null` for an option no longer throws napi's conversion
    error.
  - **Node REST**: a missing required first argument (`quote()`, which
    rejected with a plain `Error`; the corporate actions take none), an
    argument of the wrong type (`candles('2330', 5)`,
    `trades(2330)`, `etfHoldings(5)`), an integer argument that is negative,
    fractional or not finite (`sma('2330', u, u, u, -1)` used to send a
    coerced value), or a further argument — past a method's positional
    parameters (`trades('2330', { limit: 5 })`) or after its params object
    (`candles({ symbol }, '5')`) — rejects the returned promise with a
    `TypeError` and sends nothing; wrong types used to throw napi's `Error`
    synchronously. Only the first argument past the declared ones is
    checked: napi does not tell a method how many it was given, so one
    after an `undefined` / `null` there is still dropped.
    `quote({ symbol }, true)` still applies the flag. `stock.ownership.*`
    now checks its object against core's parameter table like every other
    object form: an unknown key rejects with 1005 instead of being dropped.
  - **Node and Python WebSocket `subscribe()` / `unsubscribe()`**: a key the
    call does not take, including the other product's session flag
    (`afterHours` on stock, `intradayOddLot` / `oddLot` on futopt), or a
    flag that is not a boolean. An `unsubscribe()` object / dict without
    `channel` takes only `id` / `ids` (`symbol` there used to be dropped).
    Node also refuses a non-string `symbol` / `id`, a non-string element of
    `symbols` / `ids` (it used to be skipped) and a further argument.
  - In Node, a getter or Proxy trap that throws while an argument is read
    throws its own error synchronously, as before. Only the client options
    and their nested options have to be plain objects; a REST params object
    or a `subscribe()` argument may be any object, as in 1.x.
  - **Python `subscribe()` / `unsubscribe()`**: `symbol` / `symbols` / the
    flag keyword passed next to a dict, and `ids=` next to an unsubscribe
    dict, raise instead of being ignored; so does a dict giving the flag
    under two spellings (`{"oddLot": True, "odd_lot": True}` used to take
    the first). The stock dict also takes the server's `intradayOddLot`
    spelling. `odd_lot=None` / `after_hours=None` are now accepted as not
    given (they were a `TypeError`), and a `None` value in the dict counts
    as not given too.
  - **Python `version`**: a bare string or another non-dict now says which
    dict to write, worded like Node; still a `TypeError`.
  - **Node error types**: in constructor options, `version`, the
    `subscribe()` / `unsubscribe()` argument and REST arguments, a value of
    the wrong type used to be napi's `Error` with `code` `'StringExpected'` /
    `'BooleanExpected'` / `'NumberExpected'` / `'InvalidArg'`, and an
    unsupported `version` was `'GenericFailure'`; these are now `TypeError`
    without `code`, with a message naming the field (REST: a rejection, no
    longer a synchronous throw). Code matching those `code` strings or
    messages needs updating.

- **A Close frame received during authentication is reported with its code
  and reason** (#292). When the server refuses a connection with a Close
  frame in place of the auth answer — as it does when the API key already
  has its maximum number of connections — the `ConnectionError` (2001) said
  only `Stream closed during authentication`. It now reads, for example,
  `Stream closed during authentication (close 1001: Maximum number of
  connections reached)`, both from `connect()` and in the `error` event of
  an auto-reconnect attempt. A Close without a code, or a stream that ends
  without one, keeps the old message. The error code is unchanged and such
  an attempt is still retried; code that compares the whole message should
  match its start instead. Control characters in the server's reason are
  replaced with spaces.
  - The async client reports the failure as soon as the Close arrives,
    rather than once the stream ends or the auth timeout elapses.
  - When the auth handshake fails or the credentials are rejected, both
    clients now close the connection (replying to the server's Close, or
    sending their own) within 500 ms before giving it up, so the server sees
    the close completed rather than a dropped connection (1006).

## [Bindings 3.0.0-rc.10 / core 0.9.0-rc.8 / uniffi 0.2.0-rc.8] - 2026-10-01

### Breaking

- **Python: a `messages().__anext__()` awaitable can already be done, and
  discarding a done one drops its message** (#267). `async for` over
  `messages()` no longer makes a thread hop per message: while messages are
  queued, `MessageIterator.__anext__` takes the next one on the event loop's
  thread and returns an awaitable that is already done. One delivery in
  every 32 in a row goes through the event loop instead, so other tasks on
  it run; how long they wait is about 32 times what your loop body takes per
  message. (On one machine, a 50,000-message burst and a loop body of about
  5 µs per message: about six times the messages per second, and another
  task on the loop at most 0.5 ms late.)
  - `async for` and a plain `await` of the awaitable lose no message.
  - **Code that holds the awaitable itself must not discard one that is
    done.** `asyncio.ensure_future(it.__anext__()).cancel()` returns False
    and the message is its `result()`; cancelling "the rest" after
    `asyncio.wait({step, stop})` because `stop` finished drops the message a
    done `step` holds; a cancelled `asyncio.gather(it.__anext__(), other)`
    drops the message its done step holds. Check `done()` before cancelling,
    or read `result()`.
  - `asyncio.wait_for(it.__anext__(), timeout)` loses no message when
    `timeout` is longer than one turn of the event loop, in practice about
    1 ms or more; `timeout=0` now returns the message when one is queued (it
    always timed out). With a shorter `timeout` it can lose a queued message
    whose delivery was left to the loop (one in 32): a timeout that expires
    in the turn between the delivery and the task resuming cancels the task
    with the message already in the awaitable (seen on Python 3.12 with
    `timeout=1e-6`); before, such a call only timed out.
  - Up to Python 3.11 `wait_for` spends a turn of the loop even on a done
    awaitable. A task cancelled in that turn gets the message back instead
    of `CancelledError` (3.8.6 and later; run on 3.8.10 only), so
    `task.cancel()` on a `while True: await wait_for(...)` loop may only
    take effect at a step with nothing queued. Python 3.8.0 to 3.8.5 raise
    `CancelledError` there and drop that message.
  - Awaitables of one iterator held at the same time may not get the
    messages in the order they were created.

  With nothing queued the wait is unchanged, and cancelling it still takes
  no message. See MIGRATION.md §17.

### Added

- **Python WebSocket: `raw_message` event and `messages(raw=True)`** (#246).
  `ws.stock.on("raw_message", cb)` / `ws.futopt.on(...)` call `cb` with each
  message as the `str` the server sent; `json.loads` of it equals the dict
  `message` gets. With only `raw_message` callbacks registered the binding
  does not build the dict, so code that forwards or stores messages, filters
  before parsing, or still calls `json.loads(message)` as with the 2.x SDK
  no longer pays for a parse it does not use. `messages(raw=True)`
  (keyword-only) is the iterator counterpart, for `for` and `async for`.
  `message` and `messages()` are unchanged and keep delivering dicts. A
  `raw_message` callback, like a `message` one, takes the messages from the
  iterators; with both registered each message goes to `raw_message` first.
  Python only.
- **WebSocket clients: `url`, the endpoint the client connects to** (#245).
  The old Python and Node SDKs had it and 3.0 did not: Python raised
  `AttributeError`, Node read `undefined`. It is core's resolved endpoint —
  `base_url`, the version segment picked by `version`, then the product
  path, e.g. `wss://api.fugle.tw/marketdata/v1.1/futopt/streaming` — and is
  readable before connecting. Python `ws.stock.url` / `ws.futopt.url`, Node
  the same; C# `Url`, Go `URL()`, Java `url()`, C++ `url()`. In C#, Go,
  Java and C++, whose constructors do not validate the base URL (or, where
  the binding takes one, the version), it fails with the `ConfigError`
  (code 1004) `connect()` would.
- **Rust core: `websocket::stream_config` and `StreamProduct`** (#252).
  `stream_config(auth, base_url, product, stock_version, futopt_version)`
  returns the `ConnectionConfig` for one product's streaming endpoint,
  through `WebSocketFactory`. The Python, Node and UniFFI bindings each
  carried a copy of this and now call core's; the URLs, error codes and
  messages they produce are unchanged.
- **CI: the Python binding tests also run on Python 3.8 on every pull
  request** (#253). 3.8 is the oldest supported version, but pull requests
  only ran 3.12 and the 3.8 job was in the manually triggered `test.yml`,
  so code that breaks only on 3.8 was not seen before merging. The new job
  is "Python binding (3.8)" and runs the same commands as the 3.12 one.
- **Node: a warning when `healthCheck` is given the 1.x fields
  `pingInterval` or `maxMissedPongs`** (#262). 3.0 does not have them and
  ignored them silently, so a client written for 1.x ran with the default
  detection without saying so. They are still ignored and not converted,
  and the client is built as before, but the first client constructed with
  either emits a process warning (once per process) naming the fields it
  was given and the ones to use instead: `FugleHealthCheckWarning`, code
  `FUGLE_HEALTH_CHECK_LEGACY_OPTIONS`. `HealthCheckOptions` in TypeScript
  is unchanged. Node only; Python already raises `TypeError`.
- **Rust core: `aio::admission`** (#271). `admit(gate, current)` decides
  what a `connect()` does when each connection is opened on a new
  `aio::WebSocketClient`: open one under the `ConnectGate`, wait on the
  automatic reconnect of the stored one, or fail with 2011
  (`AlreadyConnected`). With it come `Admission`, `StoredConnection`,
  `Delivered`, `ConnectGate` and `ConnectClaim`. The Python and UniFFI
  bindings each carry a copy of this decision, which is why #268 had to be
  fixed three times; they move to core's in later changes and do not use it
  yet. Nothing changes for callers of any binding, and `connect()` on
  core's own clients behaves as before.

- **Python: `FutOptWebSocketClient` async methods** (#272).
  `connect_async()`, `disconnect_async()`, `subscribe_async()` (with
  `after_hours=` in place of the stock client's `odd_lot=`),
  `measure_latency_async()` and `async with ws.futopt`, which only the stock
  client had; asyncio code had to call the blocking `connect()` and stall the
  event loop. They behave as the stock client's do — joining an automatic
  reconnect (#230), concurrent calls not refusing one another (#268) — and
  both clients run the same code for them.

### Fixed

- **C#, Go, Java, C++: `disconnect()` with nothing to close no longer waits
  for a `connect()` that starts after it** (#278). When no connection was
  open, `disconnect()` read the in-flight connect in a second step, so a
  `connect()` that began in between was waited on: `connect()` succeeded and
  the earlier `disconnect()` did not return until the next `disconnect()`
  closed that connection. It now only waits for a connection or connect that
  exists when it is called.
- **Python: the type stubs declare `tickers()` and `products()` as returning
  a dict** (#288). `.pyi` declared stock `intraday.tickers()` and futopt
  `intraday.tickers()` / `products()` (and their `_async` forms) as returning
  `list[dict]`, but they return the server's envelope, a dict with the query
  fields and the items under `data`. Runtime behaviour is unchanged.
- **Python: the type stubs declare the WebSocket `subscribe()` flags as
  `bool`** (#285). `.pyi` declared `odd_lot` (stock `subscribe()` and
  `subscribe_async()`) and `after_hours` (futopt `subscribe()`) as
  `Optional[bool] = None`, but they take a `bool` and passing `None` raises
  `TypeError`. They are now `bool = False`; runtime behaviour is unchanged.
- **Node.js: `connect()` during an automatic reconnect no longer resolves
  when the restored connection ends before it settles** (#273). It resolved
  with the reconnect's `authenticated` data even when that connection was
  lost again before its subscriptions were re-sent and nothing brought it
  back, so the caller took a closed client for connected. It now rejects as
  it does when the reconnect itself does not come back: 3005 when the
  attempts run out, the server's `data` object when the credentials are
  rejected, 2010 when no reconnect follows. A later reconnect that succeeds
  still resolves it.
- **Python: `connect_async()` uses the TLS settings** (#272). The stock
  client's `connect_async()` built its connection without the
  `WebSocketClient`'s `tls_ca_file`, `tls_root_cert_pem` and
  `tls_accept_invalid_certs`: it checked the server's certificate against
  the system roots only, so a server with a certificate from a private CA
  was rejected and `tls_accept_invalid_certs=True` had no effect.
  `connect()` was not affected.
- **Python: `async with ws.stock as client` binds the client** (#272).
  `__aenter__` resolved to `None`, so `client` was `None`, although the stub
  declared the client and its docstring example used it.

- **Python: `disconnect()` no longer waits for a connection that a concurrent
  `connect()` opened** (#277). While `disconnect()` waited for the server to
  answer its Close, a `connect()` from another thread could open a new
  connection; `disconnect()` then waited for that connection's stream reader
  until it was closed too — for good if nothing closed it — and the closed
  connection's reader was waited for by no one. `disconnect()` and
  `disconnect_async()` now wait for the reader of the connection they close.
  A `connect()` that replaces a lost connection leaves its reader to the next
  `disconnect()` from another thread, and until that `disconnect()` the lost
  connection's `messages()` iterators still get what was queued for them.
- **Python: two callbacks that each call `disconnect()` no longer wait for
  each other forever** (#277). For example, a lost connection's `disconnect`
  callback calling `connect()` and then `disconnect()`, while the new
  connection's `connect` or `authenticated` callback called `disconnect()`.
  The same happened when that `connect()` was rejected and the new
  connection's `unauthenticated` callback called `disconnect()`. Called from
  a callback of any client — including another client's, such as a
  `ws.stock` callback calling `ws.futopt.disconnect()`, which used to wait —
  `disconnect()` now waits for no stream reader, so no `disconnect` callback
  is guaranteed to have fired when it returns. The next `disconnect()` called
  outside a callback waits for those readers.
- **Python: a callback waiting for `disconnect_async()` no longer hangs**
  (#280). A callback that ran it to completion, such as with
  `asyncio.run()` on a coroutine awaiting it, waited forever: the
  disconnect waited for the callback's own stream reader. Like
  `disconnect()` there, a `disconnect_async()` called in a callback of any
  client now waits for no stream reader; the next `disconnect()` or
  `disconnect_async()` called outside a callback waits for them.
- **Python: an `__anext__` left pending by a closed event loop no longer
  keeps a thread waiting** (#267). Its wait on the blocking pool lasted until
  a message arrived or the connection ended, so repeated `asyncio.run` calls
  that each left one behind piled up threads. The wait now ends within about
  a second of the loop closing.
- **`connect()` calls made at the same moment during an automatic reconnect
  all wait on it** (#268). A call that joins the reconnect briefly held the
  gate that admits one connection attempt at a time, so another call
  arriving in that instant was refused with 2011 (`AlreadyConnected`) although
  the reconnect was still under way. Affected core's async
  `WebSocketClient::connect()`, Python's `connect_async()` and the UniFFI
  bindings' `connect()` when called from several threads or tasks at once; a
  call that joins no longer takes the gate. A `connect()` made while the
  first `connect()` is still in progress, or on a connected client, is
  refused with 2011 as before. Node.js was not affected.
- **Python: a cancelled `MessageIterator.__anext__` no longer loses a
  message** (#260). Cancelling a pending `async for` step — `asyncio.wait_for`
  timing out, a cancelled task — left its wait running for up to 100 ms, and
  a message arriving in that time was taken and discarded. The message is
  now taken on the event loop's thread, only for an awaitable that is still
  pending, so the next read gets it. An `__anext__` left pending when its
  event loop closed printed `RuntimeError: Event loop is closed` once the
  connection ended; it is now dropped silently. `recv_timeout` wakes every
  100 ms to let Python handle signals, as `__next__` does, so Ctrl+C no
  longer waits for the timeout; and a `timeout_ms` too large for the clock
  waits until a message arrives.
- **Python: `MessageIterator.recv_timeout` docs and stub match the method**
  (#250). The README example passed `5.0` "in seconds"; the argument is an
  int of milliseconds, so that call raised `TypeError`. The stub declared
  the method `async`; it is a plain blocking method, and code written to
  the stub (`await it.recv_timeout(...)`) failed at run time. The stub also
  made `timeout_ms` of `messages()` keyword-only, where the method accepts
  it positionally, so `messages(100)` ran but failed type checking; it now
  passes. Further stub corrections on `MessageIterator`: `__anext__` returns
  an awaitable rather than being a coroutine function, `__iter__` /
  `__aiter__` return `Self`, and `recv_timeout` documents
  `ConnectionError` (code 2001). No run-time change.
- **Node: `on()` returns the client it was called on** (#245). It returned
  `undefined`, so 1.x code chaining on it —
  `ws.stock.on('message', cb).subscribe({ ... })` — threw `TypeError`.
  `ws.stock` still returns a new wrapper on every access, so the value
  returned is the wrapper `on()` was called on, not `=== ws.stock`.

## [Bindings 3.0.0-rc.9 / core 0.9.0-rc.7 / uniffi 0.2.0-rc.7] - 2026-09-22

### Breaking

- **Rust: `WebSocketMessage::data` is a method, parsed on first use** (#236;
  [migration guide §22](MIGRATION-0.9.md#22-rust-websocketmessagedata-is-a-method)).
  Reading a frame built its whole `data` payload as a `serde_json::Value`
  and then dropped it, although Node, Python and the uniffi bindings hand
  the caller `raw` and core only reads `data` on control frames. The field
  is now private: `msg.data` becomes `msg.data()` (`Option<&Value>`,
  parsed the first time and cached), `msg.data_json()` returns the payload
  as JSON text without parsing it, and `WebSocketMessage::parse(text)`
  replaces struct literals. Parsing a 289-byte `trades` frame drops from
  1.23 µs to 0.40 µs; a frame whose `data()` is then read costs 1.49 µs.
  `Serialize` and `Deserialize` output and input are unchanged; a message
  built by `Deserialize` still has an empty `raw`.

### Changed

- **C#, Go, C++, Java: `StreamMessage.dataJson` is the frame's own text**
  (#236). It was the `data` value re-serialized; it is now that part of
  the frame as the server sent it, the same bytes as in `raw`. The Fugle
  server already sends compact JSON in key order, so in practice nothing
  changes; a difference would show only for number spellings such as
  `1e+21`, escapes, or a repeated key. No interface change, no generated
  code change.

- **All languages: `connect()` during an automatic reconnect waits for the
  reconnect instead of failing with 2011** (#230). 1.x / 2.x code often
  calls `connect()` again from a `disconnect` handler; with auto-reconnect
  on by default, that call found the reconnect under way and failed with
  2011 — in Node, where 1.x code rarely has a `.catch`, as an unhandled
  rejection that exited the process with code 1. Such a `connect()` now
  opens no connection of its own and settles with the reconnect:

  | `connect()` while | Before | After |
  |---|---|---|
  | connected | 2011 | 2011 (unchanged) |
  | the first / another `connect()` is in progress | 2011 | 2011 (unchanged) |
  | an automatic reconnect is under way | 2011 | waits: returns once the connection is back and the subscriptions have been re-sent (Node: resolves with the reconnect's `authenticated` data); 2010 on `disconnect()` (Node: also when the connection ends without reconnecting); 3005 when the attempts run out; `AuthError` (2002) when the credentials are rejected (Node: the server's `data` object) |
  | closed | new connection | new connection (unchanged) |

  Several callers can wait at once and all get the same result. Whether the
  client counts as connected follows the events delivered to your code
  (`authenticated` delivered, or `connect()` returned), so a `connect()`
  from a `disconnect` handler waits even if core has already reconnected.
  Python: a `connect()` called from a callback holds up that client's
  callbacks until the reconnect ends. The `subscribe()` calls that usually
  follow repeat subscriptions the SDK has already re-sent, which is
  harmless ([migration guide §5](MIGRATION.md#5-auto-reconnect-is-on-by-default)).
  The Rust sync client is unchanged and still fails with 2011.

- **All languages: the 2011 message no longer says "call disconnect()
  first"** (#226). It is now `Already connected; connect() is not needed
  while the connection is open or being opened`; the code and the `Already
  connected` prefix are unchanged. Following the old advice after an
  automatic reconnect closes the connection the reconnect restored, and with
  a `disconnect` handler that reconnects, loops forever.
- **Migration guide §5: your own reconnect code or auto-reconnect, not
  both** (#226, #228). The guide now explains how 2.x recovery code that
  calls `disconnect()` then `connect()` loops with auto-reconnect, and asks
  to remove that code or turn auto-reconnect off.

- **All languages: reconnect delays carry random jitter, and `max_delay` is a
  hard cap** (#227). The jitter was a fixed function of the attempt number
  (0–15%), so every client waited exactly the same 1.03 s, 2.12 s, 4.36 s …
  and clients dropped together (a server restart closing every connection
  with 1001) reconnected and authenticated in the same millisecond. Each
  wait is now `base × (1 + U[0, 0.5))`, drawn per client, with `base`
  still `initial_delay` doubling up to `max_delay`: the first reconnect
  comes after 1–1.5 s instead of 1.03 s. The wait no longer exceeds
  `max_delay` (it could by up to 15%), so once the backoff reaches the cap
  every attempt waits exactly `max_delay`; the jitter of the earlier
  attempts has spread the clients out by then. No new dependency.

### Added

- **All languages: a warning when own reconnect code fights auto-reconnect**
  (#226, #242). When `connect()` is called less than 30 seconds after
  `disconnect()` or `force_close()` closed a connection that automatic
  reconnect restored less than 30 seconds earlier, the SDK warns once per
  client: Python with a `RuntimeWarning`, Node with a process warning
  (`FugleReconnectWarning`, code `FUGLE_RECONNECT_CONFLICT`), C#, Go, Java
  and C++ with code 3006 (`RECONNECT_CONFLICT`) in their error callback,
  Rust with a `ConnectionEvent::Error` of that code before the `connect()`'s
  `Connecting` (and a `tracing` warning). A close with no `connect()` after
  it — a script or test that ends soon after a reconnect — is not warned
  about (#242; the first version warned at the close). Only a warning: the
  `connect()` goes ahead, and the logins go on until the code is changed
  ([migration guide §5](MIGRATION.md#5-auto-reconnect-is-on-by-default)).
  Rust code that builds a new client for each connection shares the new
  `ReconnectConflictHandle` between them to get it, as the bindings do.

- **Python and Node.js: Linux musl (Alpine) x86_64 and aarch64** (#229).
  PyPI gains `musllinux_1_2` wheels and npm gains
  `@fugle/marketdata-linux-x64-musl` / `-linux-arm64-musl`. Before, pip on
  Alpine skipped 3.x and installed 2.x, and npm installed 3.x but failed at
  `require`. The release now smoke-tests both in `python:3.12-alpine` and
  `node:22-alpine`, including one TLS request, before publishing. There is
  still no sdist, so on other platforms (armv7, Windows arm64, 32-bit) pip
  keeps installing 2.x. [`docs/INSTALL.md`](docs/INSTALL.md#unsupported-platforms)
  documents this and how to pin `<3` or build from source.
- **Rust: `WebSocketClient::wait_connected()` and
  `MarketDataError::ReconnectFailed { attempts }` (code 3005,
  `RECONNECT_FAILED`, kind `Network`)** (#230). `wait_connected()` waits for
  a `connect()` or automatic reconnect under way and returns `Ok` once the
  connection is up and the subscriptions have been re-sent; it fails at once
  when there is nothing to wait for. It ends as the waiting `connect()` does
  (`ConnectionAborted` on `disconnect()`, `ReconnectFailed` when the attempts
  run out, `AuthError` on a rejection), can be awaited by several callers
  and is cancel-safe. The enum is `#[non_exhaustive]`, so the new variant is
  additive. Python and the C#, Go, Java and C++ bindings map
  `ReconnectFailed` to `WebSocketError` with code 3005.

### Fixed

- **Python and the C#, Go, Java and C++ bindings: `connect()` between two
  reconnect attempts opened a second connection** (#230). The check that
  refused `connect()` during a reconnect missed the `Disconnected` state the
  reconnect loop is in between attempts, so a `connect()` landing there
  built a new client while the old reconnect loop kept running: two server
  connections, the subscriptions replayed twice and every callback called
  twice. `connect()` now joins that reconnect (see Changed).
- **Node: 1.x reconnect code in a `disconnect` listener no longer crashes
  the process** (#230). `connect().then(subscribe)` without a `.catch`
  survives an automatic reconnect with the default settings (see Changed).

### Documentation

- **Python: 2.x upgrade notes and lifecycle docs match the SDK** (#228).
  `is_closed()` no longer says a closed client cannot be reused: after
  `disconnect()` the same client can `connect()` again, as it always could.
  The PyPI README gains an "Upgrading from 2.x" section linking the
  migration guide, and says that a server close with code 1000 is not
  reconnected. The migration guide gains §15 (callbacks run one at a time
  on one thread; one that blocks holds up every event and, once
  `message_buffer` is full, messages are dropped, reported through
  `messages_dropped`) and §16 (`off(event)` takes no listener; a
  `subscribed` message's `data` can be a list after an automatic
  reconnect).

- **Migration guide §5 no longer says 4xxx closes are not reconnected**
  (#230). Since #201 only a normal closure (1000) and rejected credentials
  end the connection; every other close reconnects. §5 now also explains
  that a `disconnect` handler that reconnects on its own keeps working,
  and why the repeated `subscribe()` is harmless (with one extra `error`
  1001 from the server when the subscription quota is exactly full). §11
  and §12 cover `connect()` during a reconnect for Node; `docs/errors.md`
  (2010 / 2011 / 3005), `docs/configuration.md` (Giving up) and the Node and
  Python READMEs are updated to match.

## [Bindings 3.0.0-rc.8 / core 0.9.0-rc.6 / uniffi 0.2.0-rc.6] - 2026-09-20

### Breaking

- **Python: every REST method's optional parameters are keyword-only**
  (#217; [migration guide §21](MIGRATION-0.9.md#21-python-optional-parameters-are-keyword-only)).
  The implementation took every parameter positionally while the stub said
  keyword-only for most of them, so `candles("2330", "5")` ran but failed
  mypy / pyright, and `historical.candles("2330", "2024-01-01", "D")` sent
  the date as `to` — seven optional strings in a row, and the wrong slot is
  not an error anywhere. Both now agree, with the same rule as the uniffi
  bindings (#202): the path parameter (`symbol`, `market`, `type`) and the
  query parameters core's table marks required — `direction` and `change`
  on `movers`, `trade` on `actives`, `period` / `r_period`, `k_period`,
  `d_period` / `fast`, `slow`, `signal` on the technical methods — stay
  positional; everything else is keyword-only, and passing it positionally
  is `TypeError: candles() takes 1 positional arguments but 2 were given`.
  On the technical
  methods the periods therefore move ahead of `from_date` / `to_date` /
  `timeframe`: `sma("2330", 5, from_date=...)`. The corporate-actions
  methods take keywords only. Keyword calls are unchanged, and so are the
  API-name and `from_` spellings through `**_extra`. The stub gains `*` on
  the 29 signatures that lacked it or had it in the wrong place, and
  `tests/test_rest_signatures.py` compares every REST method's
  `inspect.signature` with the stub so the two cannot drift again.

- **C# / Go / Java / C++: every REST method takes the endpoint's required
  parameters positionally and its optional ones as one params record**
  (#202; [migration guide §20](MIGRATION-0.9.md#20-c-go-java-c-one-params-record-per-rest-method)).
  The uniffi bindings exposed a fraction of the parameter table from #164:
  no `oddLot` on the single-symbol stock intraday methods, no `offset` /
  `limit` / `sort` / `isTrial` on `trades`, no filters on `tickers`, no
  `fields` / `sort` / `adjusted` on `stock.historical.candles`, no
  thresholds on `movers`, no `exchange` / `sort` on the corporate-actions
  methods, no filters on the futopt list methods; intraday `candles`
  required `timeframe` and always sent it (#196 in another form). There is
  now one `uniffi::Record` per parameter set (`StockTradesParams`,
  `OddLotParams`, `MoversParams`, `TechnicalParams`,
  `CorporateActionsParams`, `OwnershipParams`, `AfterHoursParams`,
  `FutOptHistoricalCandlesParams`, … 16 in all), every field optional and
  unset meaning "not sent", so an omitted record (`null` / `nil` /
  `std::nullopt` / `Record{}`) applies the server's defaults. The keys and
  the flag literals (`type=oddlot`, `session=afterhours` /
  `session=AFTERHOURS`) come from core's table, not from the records, and a
  field an endpoint does not take (`exchange` on `capital-changes`) is code
  1005 before any request. `movers` now requires `direction` and `change`
  and the technical methods require their periods — the server answered 400
  without them. The old signatures are replaced, not overloaded; C#, Go and
  Java have never been published. (The C# wrapper takes the FubonNeo request
  models instead of the records — see #203 under Added.)
- **C# / Go / Java / C++: WebSocket `subscribe` / `unsubscribe` take a list
  of symbols and a `SubscribeOptions` record** (#202). One symbol is sent as
  `symbol`, as before; several as `symbols` in one frame, each its own
  subscription. `SubscribeOptions` carries `afterHours` (FutOpt only, as
  before) and the new `intradayOddLot` (Stock only); either on the other
  endpoint is code 1005, as is an empty list. The wrappers keep their
  single-symbol forms — C# `SubscribeAsync(channel, symbol[, afterHours])`,
  Go `Subscribe(channel, symbol, opts...)`, Java `subscribe(channel,
  symbol[, afterHours])` — and add the list forms (C# `SubscribeAsync(channel,
  symbols[, options])`, Go `SubscribeMany` / `WithIntradayOddLot`, Java
  `subscribe(channel, List<String>[, SubscribeOptions])`). The C++
  `subscribe_sync` gains the options it lacked.
- **C# / Go / Java / C++: the code 2001 error variant is `ConnectionError`,
  raised for both a refused connection and a command sent while not
  connected** (#223). The uniffi enum had it as `NetworkError` — C#
  `MarketDataException.NetworkException`, Go `MarketDataErrorNetworkError`,
  Java `MarketDataException.NetworkException`, C++
  `market_data_error::NetworkError` — a name no README or `docs/errors.md`
  used (they all said `ConnectionError`, after core), and only for core's
  `ConnectionError`; any WebSocket command before `connect()` (`subscribe`,
  `ping`, `measure_latency`, …) carried the same code 2001 in `info` but was
  raised as the `WebSocketError` variant, so one `catch` / `errors.As` did
  not cover both.
  The variant is now `ConnectionError` (C# / Java
  `MarketDataException.ConnectionException`, Go
  `MarketDataErrorConnectionError`, C++ `market_data_error::ConnectionError`)
  with the message prefix `Connection error:` as in core, and the
  not-connected errors are that variant too — which the Java wrapper
  therefore wraps as `ApiException`, like every other 2001, where it used
  to be the base `FugleException`. `info.code` (2001) and `sourceKind`
  (`network`) are unchanged.

### Changed

- **All languages: `Unauthenticated` (`unauthenticated`, `OnUnauthenticated`)
  now means exactly one thing — the server answered the auth frame with an
  `error` frame of code `1000`, credentials rejected** (#201). Any other
  auth-phase `error` (`1011` auth service unavailable, `1004` no auth request
  received, an unknown code, or a frame without a code) is no longer reported
  as a rejection: `connect()` fails with `ConnectionError` (2001) whose
  message names the server's code, the stream carries an `Error` with that
  code instead of `Unauthenticated`, and during an auto-reconnect the loop
  goes on to the next attempt. Only the server's `error{1000}` shape is a
  rejection; a test server that rejects with a code-less `error` frame must
  now send `code: 1000`.
- **Rust: `ReconnectionManager::should_reconnect` takes the last `error`
  frame's code as well** — `should_reconnect(close_code, last_error_code)` —
  and 4xxx close codes reconnect (#201). The server never sends 4xxx; a code
  the SDK does not know is not a reason to give up. What is *not* retried is
  the enumerated set documented on the method: reconnect disabled, close
  `1000`, or a connection whose last `error` frame had code `1000`.
- **Python: core's `ConnectionError` (2001) is raised as `ConnectionError`,
  no longer as `WebSocketError`** (#219). A REST request that cannot reach
  the server (DNS, connection refused, TLS), a WebSocket command sent while
  the connection is down, `messages().recv_timeout()` on a closed stream,
  and an auth handshake that fails for a reason other than rejected
  credentials were all mapped to `WebSocketError`, so the `ConnectionError`
  class the package exports — and the one `docs/errors.md` and the README
  list for 2001 — was never raised, and `except ConnectionError:` caught
  nothing. Both classes remain
  `MarketDataError` subclasses, so `except MarketDataError:` and the
  `FugleAPIError` alias are unaffected; code that caught a REST transport
  failure with `except WebSocketError:` must catch `ConnectionError` (or
  `MarketDataError`) instead. `WebSocketError` (3002, including a WebSocket
  `connect()` that cannot reach the server), `ClientClosed` /
  `ConnectionAborted` (2010) and `AlreadyConnected` (2011) still raise
  `WebSocketError`, and the WebSocket `error` callback still receives a
  `WebSocketError` whatever the code.

### Added

- **C#: the REST wrapper is FubonNeo's `FugleMarketData` client** (#203).
  FubonNeo 2.3.0 ships a `FugleMarketData` REST client whose shape
  (`Task<HttpResponseMessage>`, request objects, enums) had nothing in common
  with the wrapper's, so moving code over meant rewriting every call. The
  wrapper now reproduces it: the request classes and enums under
  `FugleMarketData.QueryModels.*` (same namespaces, class names, constructor
  signatures — `TickersRequest`, `TradeRequest`, `HistoryCandlesRequest`,
  `MoverRequest`, `KdjRequest`, `CorporateActionsRequest`,
  `EtfHoldingsRequest`, `ProductsRequest`, `HistoricalCandlesRequest`, …,
  all deriving from `BaseRequest`; its `ToQueryString()` is not reproduced —
  the core builds the query),
  the FubonNeo method names (`Tickers`, `Trades`, `Volume`, `Movers`,
  `Kdj`, `Dividends`, `Products`, `Daily`, …) and the aliases
  `RestClient.FutureOption` / `StockClient.History`. Every endpoint has the
  FubonNeo name and `GetXxxAsync` (both `Task<string>`) plus the blocking
  `GetXxx`, and one parameter shape: the request class replaces the
  generated params record on the wrapper (`GetTradesAsync(symbol,
  StockTradesParams?)` from #202 is gone; the records stay on the raw
  `uniffi.marketdata_uniffi` clients). Each request converts to its record
  with FubonNeo's `SetQuery()` rules (`HistoryTimeFrame.Day` → `D`,
  `FieldsType` flags → `open,close`, `FutOptExchangeType.TaiFex` → `TAIFEX`,
  `TickerType.OddLot` → `type=oddlot`, …). Beyond FubonNeo: nullable
  properties for the keys core has and FubonNeo lacked
  (`TradeRequest.Sort` / `IsTrial`, `TickersRequest.Symbol`,
  `IntradayCandlesRequest.Sort`, `CorporateActionsRequest.Exchange`,
  `HistoricalCandlesRequest.StrikePrice` / `CallPut`, `MoverRequest.Type`)
  and two request types it did not have (`SnapshotRequest` for `Quotes` /
  `Actives`, `OwnershipRequest` as the base of `EtfHoldingsRequest` for all
  four ownership methods). Deliberate differences, each in the README's
  migration section: `IsNormal = true` still sends `isAttention=false` and
  `isDisposition=false` but no longer overwrites the caller's object;
  `DailyRequest.AfterHours = true` sends `session=afterhours` (FubonNeo's
  `afterhours=` was never a key the server read) and `false` sends nothing;
  `SessionType.Regular` is not sent; `MoverRequest.Price` is formatted
  invariantly; a negative `Offset` / `Limit` / period is an
  `ArgumentOutOfRangeException` instead of a 400.
- **C#: event-style WebSocket clients in the FubonNeo shape** (#204).
  `FugleMarketData.WebsocketClient.FugleWebsocketClientFactory`
  (`Create(sdkToken, versions, baseUrl)` / `CreateWithApiKey(apiKey, …)`;
  lazy `Stock` / `FutureOption`), `FugleWebsocketStockClient` /
  `FugleWebsocketFutOptClient` (also constructible over your own
  `WebSocketClientOptions`) with `Subscribe(StockChannel, string)`,
  `Subscribe(StockChannel, params string[])`,
  `Subscribe(StockChannel, StockSubscribeParams)` (and the
  `FutureOptionChannel` / `FutureOptionParams` forms), and the abstract
  `FugleWebsocketClient`: `Action<string>` events `OnMessage`, `OnError`,
  `OnConnected`, `OnDisconnected`, `OnClose`, `Action<Exception>
  OnException` (a `MarketDataStreamException` carrying core's `ErrorInfo`),
  plus `OnReconnecting`, `OnReconnectFailed`, `OnMessagesDropped`;
  `Connect()`, `Disconnect(msg)`, `Ping(msg)`, three `Unsubscribe` forms,
  `IsConnected`, `Inner`. `FugleMarketData.WebsocketModels` holds
  `StockChannel`, `FutureOptionChannel`, `BaseParams`,
  `StockSubscribeParams`, `FutureOptionParams`, `UnsubscribeParams`. Each
  client owns one `WebSocketClient` and an internal `IWebSocketListener`
  that maps the callbacks onto the events (README: "Event-style client");
  `IWebSocketListener` and `WebSocketClient` are unchanged. No `Mode` and
  no `Connect(timeout, enablePingPong)`: Speed/Normal is a Fubon endpoint
  concept and liveness is the SDK's health check.
- **CI: C# net6 runtime smoke** (#204). A net6.0 console consumes the
  library's netstandard2.0 assets and makes one REST and one WebSocket call
  across the FFI, since that is the runtime most FubonNeo users are on and
  nothing else loaded those assets.
- **C#: `WebSocketClientOptions.Versions`** (`WebsocketVersionOptions
  { Stock, FutOpt }`) selects the streaming version, which the wrapper used
  to fix at the latest (#202).
- **Go: `Bool`, `String`, `Uint32`, `Float64`** take the address of a
  literal for the params records' pointer fields (#202).
- **WebSocket auth timeout is configurable, symmetric with `connect_timeout`**
  (#199). The auth handshake — from the auth frame being sent until the
  server's verdict — was capped at a hardcoded 10 s in three places (the
  async first `connect()`, the async reconnect and the sync owner thread);
  `ConnectionConfig.connect_timeout` (30 s) covered only the upgrade before
  it, so on a slow route to the server the first connect failed with
  `TimeoutError` and no retry. Core: `ConnectionConfig::auth_timeout`
  (`DEFAULT_AUTH_TIMEOUT`, 10 s — behaviour is unchanged by default),
  `ConnectionConfigBuilder::auth_timeout(Duration)` (panics on zero, like
  `message_buffer`) and `websocket::auth_timeout_from_millis(u64)`, the
  check the bindings share (zero is a `ConfigError`, 1004); all three call
  sites read the config. No ordering against `connect_timeout` is enforced;
  the server itself allows 60 s. Node: `authTimeoutMs` on
  `WebSocketClientOptions`; Python: `auth_timeout_ms` kwarg on
  `WebSocketClient` (both a configuration error, code 1004, when not > 0;
  Python: `ConfigError`). UniFFI: `ConnectionConfigRecord { auth_timeout_ms }`
  (0 = default) as a new trailing `connection` argument of
  `WebSocketClient::new_with_options` and `new_with_credentials`, so the
  generated C#, Go, Java and C++ constructors take one more (optional)
  argument. C# wrapper: `WebSocketClientOptions.AuthTimeoutMs` (`ulong?`;
  `ArgumentOutOfRangeException` on 0); Go: `WithAuthTimeout(time.Duration)`.
  The Java wrapper passes the default through; its builder does not expose
  the option yet. `MockWsServer::set_answer_auth(false)` (test-utils) makes
  the mock leave the auth frame unanswered.
- **Rust: `WebSocketMessage::code` and `WebSocketMessage::error_code()`**
  (#201): the server's error code, which it sends at the top level of the
  frame (`{"event":"error","code":1000,"data":{...}}`), not inside `data`.
- **Rust: `WebSocketMessage::message`** (#209): the top-level `message` of
  the server's code-less error shape (`{"event":"error","message":"…"}`).
  `error_message()` reads `data.message` first and falls back to it, so an
  auth failure in that shape reports the server's text instead of
  `Unknown error`.

### Fixed

- **C# / Go / Java / C++: `StreamMessage.errorCode` is set on server error
  frames** (#209). It was read from `data.code`, but the server sends the
  code at the top level of the frame
  (`{"event":"error","code":1000,"data":{"message":"…"}}`), so the field
  was always null and `onMessage` could not tell `1000` (credentials
  rejected) from `1001` (subscription limit), `1003` (request validation)
  or `1011` (auth service unavailable). It now comes from core's
  `error_code()`, and `errorMessage` falls back to a top-level `message`
  for the code-less `{"event":"error","message":"…"}` shape the server
  also sends — `data.message` still wins when both are present. Core
  changes too: `WebSocketMessage` gains the `message` field that carries
  the fallback (see Added).
- **All languages: rejected credentials no longer make the client retry
  forever** (#201). The server rejects credentials with `error{1000}` and
  then closes the connection *without* a close code, which the reconnect
  policy read as "reconnect"; each attempt was then rejected again, and the
  loop went on every ≤ 60 s with the same key, reporting an `Unauthenticated`
  each time (unlimited by default). Now the connection's last `error` code
  takes part in the decision: `error{1000}` followed by a Close without a
  code ends in `Disconnected { will_reconnect: false }` and the state
  `Closed`, and a reconnect attempt whose credentials are rejected stops the
  loop at once — `Reconnecting { n }` → `Connecting` → `Connected` →
  `Unauthenticated` → `ReconnectFailed { n }`, then nothing, the state
  `Closed { intent: Server, .. }` with a reason naming the rejection (Node /
  Python: the `unauthenticated` event, then `error` code 3005). A first `connect()` that is rejected already stopped; the three
  paths now agree. A Close without a code and no `error{1000}` before it
  still reconnects, as do `1001`, `1006`, `1008` and unknown codes.
- **Rust sync client: a refused reconnect attempt reports the same `Error`
  as the async client** (#201). The sync client wrapped DNS, TCP and
  handshake failures in `ConnectionError` (2001, message `TCP connect
  failed: …`); the async client reports tungstenite's error (3002, kind
  `Io`, `sourceKind` `network`, and the HTTP status of a rejected upgrade).
  Both now report the latter, on `connect()` and on every reconnect attempt,
  and a TCP connect that runs out of `connect_timeout` is `TimeoutError`
  (3001) on both, so a consumer switching between the two clients sees one
  code.
- **Rust sync client: the state between a failed reconnect attempt and the
  next `Reconnecting` is `Disconnected`, as on the async client** (#201). It
  used to stay at `Connecting` or `Authenticating`, where the attempt had
  failed. The `connection_event` module's delivery guarantees 2 and 3
  document the reconnect policy, the rejection sequence and this state.
- **All languages: every failed auto-reconnect attempt now reports an
  `Error`** (#200). A reconnect attempt the server refused, that timed out,
  or whose auth response never came used to leave nothing on the stream but
  the next `Reconnecting { n + 1 }` (or `ReconnectFailed`), so a consumer
  could not tell a refused TCP connection from a server that accepts the
  socket and stays silent. The async client now reports each failed attempt
  as `Reconnecting { n }` → `Connecting` → (`Connected` →) `Error(e)` before
  the next `Reconnecting`, as the Rust sync client already did; a rejection
  is still reported as `Unauthenticated` alone. The Node `error` listener,
  the Python error callback and the C# / Go / Java / C++ `on_error` (all
  built on the async client) are therefore called once per failed attempt.
  No reconnect decision changes, and nothing is reported after
  `disconnect()`. The `connection_event` module's delivery guarantee 3
  documents the sequence.

## [Bindings 3.0.0-rc.7 / core 0.9.0-rc.5 / uniffi 0.2.0-rc.5] - 2026-09-20

### Fixed

- **Python: `stock.intraday.candles` / `futopt.intraday.candles` no longer
  send `timeframe=1` when the caller gives no `timeframe`** (#196). The four
  signatures (sync and async) defaulted `timeframe` to `"1"` and always put
  it in the query, so a call like `candles("2330")` reached the server as
  `?timeframe=1` and `meta` came back with an extra `timeframe` key that the
  2.x SDK, the Node binding and `stock.historical.candles` do not produce.
  `timeframe` is now `Optional[str] = None` and is sent only when given; the
  server's own default (1 minute) applies otherwise, so the candle data is
  unchanged. Passing `timeframe="5"` (or positionally) behaves as before.

## [Bindings 3.0.0-rc.6 / core 0.9.0-rc.5 / uniffi 0.2.0-rc.5] - 2026-09-19

### Breaking

- **Rust: `sort` is `sort(&str)` on every builder** (#179;
  [migration guide §19](MIGRATION-0.9.md#19-sort-one-shape-on-every-builder)).
  `stock.intraday.trades` loses `sort_asc()` / `sort_desc()` and gains
  `sort("asc" | "desc")`; the four `stock.ownership` builders take `&str`
  instead of the `HoldingsSort` enum, which is removed. Same server contract
  (`asc|desc`), one shape, and — as for every other parameter since #164 —
  the value is sent as given and a bad one gets the server's error.
- **Python / Node / C# / Go / Java / C++: `sort` is no longer checked
  client-side.** `stock.intraday.trades(sort=...)` (Python) and the four
  `stock.ownership.*` methods (every binding) raised / rejected / threw on a
  `sort` other than `"asc"` / `"desc"`; they now send it and return the
  server's error, like every other parameter. Signatures are unchanged; the
  Python stub widens the ownership methods' `sort` from
  `Literal["asc", "desc"]` to `str`.
- **Python: `ReconnectConfig` and `HealthCheckConfig` raise `ConfigError`,
  not `ValueError`** (#171; [migration guide §13](MIGRATION-0.9.md#13-errors-one-set-of-fields-in-every-language)).
  A value below its floor (`initial_delay_ms` < 100, `max_delay_ms` <
  `initial_delay_ms`, `heartbeat_timeout_ms` / `idle_probe_after_ms` < 5 000,
  `probe_timeout_ms` < 1 000) used to raise the built-in `ValueError` with
  the message only, so Python was the one language whose configuration error
  carried no `code`. It now raises the new `ConfigError`, a
  `MarketDataError` subclass carrying the unified fields (`code == 1004`,
  `source_kind == "client"`, `args == (message, 1004)`), as Node and the C#,
  Go, Java and C++ bindings report it (#153). `except ValueError` no longer
  catches it; catch `ConfigError` or `MarketDataError`. `ConfigError` is
  deliberately not also a `ValueError`: the 2.x SDK on PyPI had neither
  config class, so only code written against a 3.0 pre-release is affected.
  Core's `ConfigError` reaches Python as this class everywhere it is raised,
  so the credential check of `RestClient` and `WebSocketClient` (#69) now
  raises `ConfigError` too — a `MarketDataError` as before, with the same
  code.
  Argument validation (`ValueError` for a bad `type` or `session` value,
  `TypeError` for an unknown keyword) is unchanged.

### Added

- **C#, Go, Java and C++: Linux arm64** (#190). The UniFFI track now builds
  `aarch64-unknown-linux-gnu` on the native `ubuntu-24.04-arm` runner, like
  the Python and Node.js tracks already did: the NuGet package gains
  `runtimes/linux-arm64/native/`, the Go module `lib/linux_arm64/` with a
  `cgo_linux_arm64.go`, the Java resources `native/linux-arm64/`, and each
  release attaches a `fugle-marketdata-cpp-linux-arm64-<version>.tar.gz`.
  Same glibc 2.17 baseline as x64. AWS Graviton, arm64 CI runners and
  Linux containers on Apple Silicon no longer need the x86_64 build under
  emulation. Android (`aarch64-linux-android`) is a different target and
  still not built.
- Every Linux platform the NuGet package, the Go module and the C++
  tarballs ship is now installed, linked and run before it is pushed or
  attached: `publish-nuget.yml` packs, installs the nupkg from a local
  feed on `linux-x64` and `linux-arm64` and constructs a client, then
  pushes; `publish-go.yml` runs its consumer on both; `release.yml`
  compiles and runs against both C++ tarballs. `verify-release.yml` adds
  `ubuntu-24.04-arm` to the NuGet, Go and C++ install matrices.

### Fixed

- Three checks existed but did not run when they should, the same failure
  mode as #148: jest's `testMatch` took `.test.js` only, so the 25 tests in
  `js/tests/config.test.ts` had never executed (#170); CI ran `cargo test`
  for three of the five workspace crates, leaving the 34 `#[test]`s in
  `marketdata-py` and `marketdata-js` unrun (#181); and `version-check.yml`
  filtered on a hand-written list of nine manifests while the script read
  fourteen files (#184). All three now run — jest through `ts-jest`, the
  binding crates in the Rust job (`marketdata-py` with pyo3's
  `extension-module` off), the version check unconditionally through
  `ci.yml`. `scripts/test_release_versions.py` turned out to be a fourth:
  no workflow ran it either; `version-check.yml` does now.
- New `scripts/check-ci-coverage.py`, run on every pull request, derives
  what each check should cover from the workspace manifest, the test
  directories, the runners' own configuration and the workflow files, and
  fails when a `cargo test -p` list, a jest `testMatch`, a pytest
  `python_files`, or a workflow `paths` filter falls behind. A script run
  from a path-filtered workflow must print what it reads
  (`release-versions.py inputs`), so its inputs are checked too. It found
  one more gap on the way in: `docs-validation.yml` did not trigger on its
  own lint configuration.
- **Rust sync client: a resubscribe failure after a reconnect is reported
  after `Authenticated`, not before** (#174). When a stored subscription
  could not be replayed on the reconnected connection, the sync client
  queued its `Error` (`Failed to resubscribe …`) *before* that connection's
  `Authenticated`, in the state `Authenticating`, where it reads as a
  failure of the handshake; the async client reported it after
  `Authenticated`, in `Connected`. Both now use the async order, which the
  `websocket::connection_event` module's delivery guarantees now state.
  The frames themselves are still queued before `Authenticated`, so what
  goes on the wire, and when, is unchanged. The failure is all but
  unreachable in practice (a stored subscription always serializes and the
  channel it is queued to is never full there); the fix is for the two
  clients to agree on the order.

## [Bindings 3.0.0-rc.5 / core 0.9.0-rc.4 / uniffi 0.2.0-rc.4] - 2026-09-18

### Breaking

- **Python: a REST keyword the endpoint does not take raises `TypeError`**
  (#164; [migration guide §17](MIGRATION-0.9.md#17-rest-query-parameters-checked-against-the-documented-parameters)).
  It used to produce one `UserWarning` and be dropped, so the call
  succeeded with the wrong data: `trades("2330", limit=5, sort="asc")`
  returned 50 trades and `ticker("2330", type="oddlot")` board-lot data. The
  error names the method, the nearest accepted spelling when there is one,
  and every accepted keyword. As for Node below, only
  `stock.corporate_actions.capital_changes` / `listing_applicants` already
  failed on an unknown keyword; every other method used to succeed with the
  wrong data. Every extra keyword is now resolved through core's table of the
  endpoint's documented parameters, so the spellings the 2.x SDK and
  developer.fugle.tw use work as they did before 3.0: the API's names
  (`isTrial`, `isNormal`, `isSpread`, `contractType`, `rPeriod`,
  `contractMonth`, `from` / `to`, `type="oddlot"`, `session="afterhours"`,
  `type="COMMONSTOCK"` on the snapshot endpoints) and the 2.x `from_` alias.
  The 3.x snake_case keywords are unchanged. One parameter given under two
  spellings (`from_date` with `from`, `is_trial` with `isTrial`,
  `odd_lot=True` with `type="oddlot"`) raises `TypeError` instead of one
  being dropped. The two boolean flags interpret the wire value because the
  keyword behind them is a boolean: `type` must be `"oddlot"` exactly, as on
  the server; `session` is case-insensitive, `"regular"` meaning the default,
  as on the server. Any other value is sent as given. So that an explicit
  `False` counts as a value in that check, `odd_lot` and `after_hours`
  default to `None` instead of `False`; `True` / `False` mean what they did.
- **Node: the object form of every REST method rejects a key the endpoint
  does not accept** (#164; [migration guide §17](MIGRATION-0.9.md#17-rest-query-parameters-checked-against-the-documented-parameters)).
  Keys are checked against core's table of the endpoint's documented
  parameters before the request is sent; an unknown key rejects with
  `code` 1005 (`sourceKind: 'client'`) and a message that names the
  endpoint, a "did you mean" when the key differs only in case or
  underscores, and the accepted keys. Values are still sent as given. For
  `stock.corporateActions.capitalChanges` / `listingApplicants` the call
  failed already on any unknown key; the rejection is now the client's
  (code 1005, `status: null`) instead of the server's (code 2003,
  `status: 400`), with a clearer message. Every other
  endpoint used to forward the key and the server ignored it, so a typo
  (`isTrail`, `oddlot`, `prodcut`) silently returned the unfiltered data; it
  now fails at the call. Two other object-form errors that used to be plain
  `Error`s carry the same fields now: a missing path param and a nested
  object value. Giving one parameter under two spellings (`type: 'oddlot'`
  with `oddLot: true`, `symbol` with `product`) is rejected instead of one
  of them being dropped. The `Rest*Params` types lose their
  `[key: string]: unknown` index signature for the same reason, so
  TypeScript flags the typo at compile time; they list every key the
  endpoint takes, including the ones added in #169. The snake_case
  spellings (`is_trial`, `contract_month`, `odd_lot`, `after_hours`) are
  accepted at runtime as aliases of the API names, and `oddLot` now works on
  `ticker` / `candles` / `trades` / `volumes` as it did on `quote`.
- **C#, Go, Java, C++: `ReconnectConfigRecord.enabled` and
  `HealthCheckConfigRecord.enabled` are optional** (#158, #161). A record
  that did not set `enabled` got `false` and silently turned auto-reconnect
  or health check off: C++ `ReconnectConfigRecord{}`, or a Go
  `ReconnectConfigRecord{MaxAttempts: 3}` literal. Unset now means "use the
  core default" (on), so a zero-valued record is the full default. The
  wrapper options (`ReconnectOptions`, `HealthCheckOptions`, `WithReconnect`,
  `WithoutReconnect`, `WithHealthCheck`, `WithoutHealthCheck`) are unchanged;
  only code that builds the generated records directly is affected:
  - **C++**: `enabled` is `std::optional<bool>`; `ReconnectConfigRecord{}`
    now keeps auto-reconnect on. `.enabled = false` still turns it off.
  - **Go**: `Enabled` is `*bool`; leave it nil for the default, or point it
    at `false` to turn the feature off.
  - **C#**: `enabled` is `bool?` and an optional constructor argument, so it
    moves after the required ones: `ReconnectConfigRecord(maxAttempts,
    initialDelayMs, maxDelayMs, enabled = null)` and
    `HealthCheckConfigRecord(heartbeatTimeoutMs, enabled = null, ...)`.
    Positional calls no longer compile; use named arguments.
  - **Java**: the constructor is unchanged, and `null` for `enabled` now
    means the default instead of failing.
- **All languages: Bollinger Bands no longer takes `stddev`, and the Rust
  KDJ builder no longer has `period()`** (#166; [migration guide §18](MIGRATION-0.9.md#18-parameters-the-documentation-does-not-list)).
  Neither is a documented parameter: `stddev` had no effect, so every result
  used the default multiplier, and a lone KDJ `period` failed with HTTP 400.
  Nothing you get back changes; only calls that pass them stop compiling.
  - **Rust**: `BbRequestBuilder::stddev` and `KdjRequestBuilder::period` are
    removed; use `r_period` / `k_period` / `d_period` for KDJ.
  - **Python**: `bb()` / `bb_async()` drop the `stddev` keyword.
  - **Node**: `bb()` drops the trailing `stddev` argument.
  - **C#, Go, Java, C++**: `GetBb` / `BbSync` / `bb_sync` drop the trailing
    `stddev` argument.
- **All languages: the corporate-actions methods no longer take `date`**
  (#168; [migration guide §18](MIGRATION-0.9.md#18-parameters-the-documentation-does-not-list)).
  It is not a documented parameter of these endpoints: on `capital-changes`
  and `listing-applicants` it failed with HTTP 400, and on `dividends` it had
  no effect (the default range came back). Use `start_date` / `end_date`.
  - **Rust**: `CapitalChangesRequestBuilder::date`, `DividendsRequestBuilder::date`
    and `ListingApplicantsRequestBuilder::date` are removed.
  - **Python**: `capital_changes()` / `dividends()` / `listing_applicants()`
    and their `_async` forms drop the `date` keyword.
  - **Node**: `startDate` moves into the first slot:
    `capitalChanges(startDate?, endDate?)`, and likewise `dividends` and
    `listingApplicants`. The old calls `dividends(undefined, start, end)`
    and `dividends(undefined, start)` would otherwise run with a shifted
    range, so a third positional argument, or an `undefined` first argument
    with a second one, is rejected with a message that says how to rewrite
    the call. That second shape also covers a call that only wants
    `endDate`: use `dividends({ end_date })`. The object form is unchanged.
  - **C#, Go, Java, C++**: `GetCapitalChanges` / `CapitalChangesSync` /
    `capital_changes_sync` and the dividends / listing-applicants
    counterparts drop the leading `date` argument.

### Added

- **Python**: every REST keyword core can send now exists on the method
  (#164, #165). The keywords are added after the existing ones, so
  positional calls keep their meaning. Before, a keyword the method did not
  list landed in `**kwargs` and was dropped with a `UserWarning`, which is
  why `stock.intraday.ticker("2330", odd_lot=True)` returned board-lot data
  (#165).
  - `stock.intraday.ticker` / `volumes`: `odd_lot`
  - `stock.intraday.candles`: `odd_lot`, `sort`
  - `stock.intraday.trades`: `odd_lot`, `offset`, `limit`, `sort`
    (`"asc"` / `"desc"`; another value raises `ValueError`), `is_trial`
  - `stock.intraday.tickers`: `is_attention`, `is_disposition`, `is_halted`,
    `symbol`
  - `stock.snapshot.movers`: `type_filter` (sent as `type`), `gt`, `gte`,
    `lt`, `lte`, `eq`
  - `stock.snapshot.actives`: `type_filter`
  - `stock.corporate_actions.dividends` / `listing_applicants`: `exchange`,
    `sort`; `capital_changes`: `sort`
  - `futopt.intraday.products`: `exchange`, `after_hours`, `status`
  - `futopt.intraday.tickers`: `product`
  - `futopt.historical.candles`: `strike_price`, `call_put`
- **Rust**: REST builders gain the query parameters the server accepts but
  core could not send (#164). Node's object form and, with the entry above,
  Python's keywords cover them; the C#, Go, Java and C++ methods still
  expose the narrower set they had.
  - `stock.intraday.candles`: `sort`
  - `stock.intraday.tickers`: `is_attention`, `is_disposition`, `is_halted`,
    `symbol`
  - `stock.snapshot.movers`: `type_filter` (sent as `type`), `gt`, `gte`,
    `lt`, `lte`, `eq`
  - `stock.snapshot.actives`: `type_filter` (sent as `type`)
  - `stock.corporate_actions`: `sort` on all three; `exchange` on
    `dividends` and `listing_applicants`
  - `futopt.intraday.tickers`: `product`
  - `futopt.intraday.products`: `status`
  - `futopt.historical.candles`: `strike_price`, `call_put`

### Fixed

- **All languages: nothing follows the terminal disconnect any more** (#159).
  `close_reported` gated the reconnect loop (#145) but not the live
  connection's own reporting: reading the stop flag and queueing the event
  were two separate lock acquisitions, so a `disconnect()` or `force_close()`
  landing in between let an `Error` or `HeartbeatTimeout` queue *after* the
  final `Disconnected { intent: Client, will_reconnect: false }`. The
  deserialization-failure paths were wider still — they checked no flag at
  all, so any malformed frame arriving in the poll window after
  `force_close()` returned was reported after the close. Both the event and
  the disconnect are now queued under one lock, and every current-connection
  report goes through the same gate the reconnect loop already used.

- **C#, Go, Java, C++: `ReconnectConfigRecord` is validated by core** (#153).
  `initial_delay_ms` below 100 ms (the connection-storm floor) and
  `max_delay_ms` below `initial_delay_ms` were silently accepted, where Node
  and Python reject the same values; the record did not go through
  `ReconnectionConfig::new()`. Both are now a configuration error (code
  1004), carried the same way as the health check error (#150):
  `newWithCredentials` (used by the C#, Go and Java wrappers) raises it; the
  constructors that cannot fail return it from `connect()`. Zero fields
  still take the core defaults before validation, so a zero-valued record
  stays the full default (#158, #161).
- **Node.js: an invalid `reconnect` option threw a plain `Error`** without
  the unified fields (#81), unlike the credential and `healthCheck` errors
  thrown by the same constructor. It now carries `code: 1004` and
  `sourceKind: 'client'`; it is still an `Error` (#153). Python kept
  raising `ValueError` for both `ReconnectConfig` and `HealthCheckConfig`
  until #171 (unreleased, above).

## [Bindings 3.0.0-rc.4 / core 0.9.0-rc.3 / uniffi 0.2.0-rc.3] - 2026-09-18

### Breaking

- **Behaviour change — Node, C#, Go, Java, C++: WebSocket auto-reconnect is
  on by default** (#149). A client created without a reconnect config used to
  stay closed after the connection dropped; it now reconnects with
  exponential backoff and subscribes again, like Rust and Python already did.
  The bindings no longer override the core default with
  `ReconnectionConfig::disabled()`. If you reconnect yourself from a
  disconnect handler, remove that or turn auto-reconnect off:
  - **Node**: `reconnect: { enabled: false }`
  - **Python**: `reconnect=ReconnectConfig.disabled()`
  - **C#**: `Reconnect = new ReconnectOptions { Enabled = false }`
  - **Java**: `.reconnect(ReconnectOptions.builder().enabled(false).build())`
  - **Go**: the new `WithoutReconnect()` option. `ReconnectConfig` has no
    on/off field, so `WithReconnect(...)` keeps reconnect on.
  - **C++**: a `ReconnectConfigRecord` with `enabled = false`
- **Go**: `HealthCheckConfig.Enabled` is removed; turn liveness detection
  off with the new `WithoutHealthCheck()` option (#152). Passing a
  `HealthCheckConfig` used to send its `Enabled` as given, so one that set
  only `HeartbeatTimeoutMs` or the probe fields silently turned detection
  off; `WithHealthCheck(...)` now always keeps it on, like `WithReconnect`.
  Between `WithHealthCheck` and `WithoutHealthCheck`, the last option given
  wins. Replace `HealthCheckConfig{Enabled: false}` with
  `WithoutHealthCheck()` and drop `Enabled: true`.
- **Behaviour change — all languages: reconnect attempts are unlimited by
  default** (#149). `max_attempts` defaults to `0`, which now means
  unlimited, instead of `5`; each wait is capped at `max_delay` (60 s), so an
  outage is retried about once a minute instead of being given up on after
  about 35 seconds. `ReconnectFailed` (Node/Python `error` code 3005,
  `OnReconnectFailed` / `onReconnectFailed`) is only emitted when you set a
  non-zero `max_attempts`. `max_attempts: 0` used to be rejected as a
  configuration error in Node and Python and meant "default (5)" in
  C#/Go/Java/C++; it is now valid and means unlimited everywhere.
- **Rust**: `DEFAULT_MAX_ATTEMPTS` is `0`; `ReconnectionConfig::new` accepts
  `max_attempts == 0`; `ReconnectionManager::attempts_remaining()` returns
  `Option<u32>`, `None` when attempts are unlimited (#149).
- **UniFFI**: `ReconnectConfigRecord` gains `enabled: bool` as its first
  field, so C++ code that builds the record must set it (#149). C#
  `ReconnectOptions.Enabled` and Java `ReconnectOptions.enabled(Boolean)`
  default to `true`.
- **Rust**: `HealthCheckConfig` gains `probe_enabled`, `idle_probe_after` and
  `probe_timeout` (#150). A struct literal must name them or end in
  `..HealthCheckConfig::default()`.
- **UniFFI**: `HealthCheckConfigRecord` gains `probe_enabled`,
  `idle_probe_after_ms` and `probe_timeout_ms` (defaults `false` / `0` / `0`),
  so C++ code that builds the record with every field must add them (#150).
- **Behaviour change — C#, Go, Java, C++: health check values are validated**
  (#150). The UniFFI record now goes through the same core validation as
  Node, Python and Rust: a `heartbeat_timeout_ms` below 5000 used to be
  accepted as is and is now a configuration error (code 1004), like a probe
  setting below its floor. `newWithCredentials` (used by the C#, Go and Java
  wrappers) raises it; the constructors that cannot fail return it from
  `connect()`.
- **Node**: a health check value below its floor throws an error carrying
  `code` 1004 (it used to have only a message) (#150).

### Added

- **Health check probe, every language** (#150). `probeEnabled` /
  `probe_enabled` (default off) makes the health check ask before it gives up:
  after `idleProbeAfterMs` (default 30000) without any inbound frame the SDK
  sends one `{"event":"ping"}`, and it declares the connection dead only if
  nothing arrives within `probeTimeoutMs` (default 5000). With probing on,
  `heartbeatTimeoutMs` does not apply. The defaults match the server's 30 s
  heartbeat, so turning on `probeEnabled` alone keeps detection at 35 s and
  sends no ping while heartbeats are on time — it only stops a late
  heartbeat from dropping a healthy connection. Lower `idleProbeAfterMs` for
  faster detection; below 30000 a ping goes out in every quiet gap between
  heartbeats. A probe that cannot even be written in time counts as
  unanswered. Probing does not detect a half-open connection (the server
  still sends, our writes no longer arrive). Floors: 5000 for
  `idleProbeAfterMs`, 1000 for `probeTimeoutMs`. See
  `docs/configuration.md` for the trade-offs and the server cost.
- **`measureLatency()` / `measure_latency()`, every language** (#150): sends
  one ping, waits for its pong and returns the round trip (`Duration` in
  Rust, milliseconds elsewhere; C# `MeasureLatencyAsync`, Go
  `MeasureLatency`, Python also `measure_latency_async` on `ws.stock`). The
  timeout defaults to 5000 ms. It fails with `ClientClosed` (2010) when not
  connected, `ConnectionError` (2001) when the connection closes first and
  `TimeoutError` (3001) on timeout. The existing `ping()` is unchanged: fire
  and forget, pong delivered to the message handler. The pongs of the SDK's
  own pings are not delivered.

### Removed

- **Rust (internal)**: the unused control-frame `send_pings()` in
  `aio::dispatch`; the probe is an application-level JSON `ping` (#150).

### Fixed

- **Docs**: several places said health check is off by default; it has been
  on since 3.0 (`DEFAULT_HEALTH_CHECK_ENABLED = true`, 35 s timeout) in every
  language, and it is what hands a dead connection to auto-reconnect.
  Corrected in the C# `WebSocketClientOptions.Reconnect` / `HealthCheck` docs
  (which also claimed omitting `Reconnect` meant 5 attempts),
  `docs/configuration.md`, the Python type stubs (`__init__.pyi`, where
  `HealthCheckConfig` still listed the removed `ping_interval` /
  `max_missed_pongs` and `enabled=False`), the Node `HealthCheckOptions` doc
  and the Node and Python READMEs, whose examples also used the removed
  ping/pong fields instead of `heartbeatTimeoutMs` / `heartbeat_timeout_ms`.
- **Docs**: the Node `WebSocketClient` constructor doc, the Node README's
  combined-configuration example and `ws_stream.js` passed
  `healthCheck: { pingInterval }`, an option that does not exist (it was
  silently ignored), the UniFFI README documented `intervalMs` /
  `maxMissedPongs` for C#, Go and Java, and `MIGRATION.md` listed
  `ping_interval` / `pingInterval` as a kept legacy field. They now use the
  probe options that do exist (#150).

## [Bindings 3.0.0-rc.3 / core 0.9.0-rc.2 / uniffi 0.2.0-rc.2] - 2026-09-18

### Added

- **Rust**: `Auth::from_credentials(api_key, bearer_token, sdk_token)`,
  `Auth::validate()`, `AuthRequest::validate()` and `From<Auth> for
  AuthRequest`; **UniFFI**: `validate_credentials()` returning a
  `CredentialKind` (#69).
- **C#, Go, Java**: the WebSocket client accepts a bearer token or an SDK
  token, not just an API key (#91). They used to throw or return
  "not yet supported". **UniFFI**: the new constructor
  `WebSocketClient::new_with_credentials(CredentialsRecord, ...)` takes all
  three credentials and returns the `ConfigError` (code 1004) unless exactly
  one is given.
- **All languages**: an exception raised by a WebSocket callback or listener
  no longer crashes the process or silences later events; it is reported
  through the error callback with the new code 3004 `CALLBACK_FAILED`, or
  printed when there is none (#83). Reports are throttled like
  `messagesDropped`: the first at once, later ones at most once per second
  with the number of failures since the previous one. See
  [docs/errors.md](docs/errors.md#callback-failures).
  - **Node**: the `error` event carries `event`, `count` and `cause` (what
    the listener threw); a Promise returned by a listener that rejects is
    reported the same way. Without an `error` listener it goes to
    `console.error`.
  - **Python**: the `error` callback gets a `WebSocketError` with `event`,
    `count` and the exception as `__cause__`; otherwise it goes to
    `sys.unraisablehook`. `KeyboardInterrupt` / `SystemExit` are only printed.
  - **C#, Java**: the wrappers catch listener exceptions and report them to
    `OnError` / `onError`; previously a C# listener exception ended the
    process and a Java one stopped event delivery.
  - **C++ and the generated bindings**: the stream reader catches a failing
    listener call and reports it to `on_error` instead of stopping.
- **Rust**: `ConnectionStateHandle::is_active()`, true while connecting,
  authenticating, connected or reconnecting: when `connect()` is refused with
  `AlreadyConnected` (#119).
- **Rust**: `websocket::ReportThrottle` / `REPORT_INTERVAL`, the throttle
  behind `MessagesDropped` and the bindings' callback failure reports, and
  `error_code::CALLBACK_FAILED` (3004) / `error_code::RECONNECT_FAILED` (3005).
- **All languages**: one set of error fields everywhere, defined in core
  (#81): `code`, `source_kind`, `message`, `status`, `body`, `request_id`,
  `headers`. REST errors now keep the HTTP status, the raw response body and
  the response headers (401 / 403 included). Names per language and every
  error code are in [docs/errors.md](docs/errors.md).
  - **Rust**: `ErrorInfo` via `MarketDataError::info()`, `HttpErrorContext`,
    `error_code` constants, `ErrorKind::as_str()`.
  - **Node**: errors thrown or rejected by the SDK and the WebSocket `error`
    event carry `code`, `sourceKind`, `status`, `body`, `requestId`,
    `headers` (TypeScript `MarketDataError`).
  - **Python**: exceptions gain `code`, `source_kind`, `status`, `body`,
    `request_id`, `headers`; `status_code` / `response_text` stay as aliases
    and `response_text` is no longer always `None`.
  - **C#, Go, Java, C++**: `ErrorInfo` / `ErrorSourceKind` records; C#
    `MarketDataException.GetInfo()`, Go `ErrorInfoOf(err)`, Java
    `FugleException` getters.
- **Rust**: `aio::WebSocketClient::state_handle()` returns a
  `ConnectionStateHandle` that reads the client's `ConnectionState` and stays
  readable after the client is dropped, like `messages_dropped_handle()` (#67).
- **Node**: every REST method accepts the legacy `@fugle/marketdata` 1.x
  object param, e.g. `stock.intraday.trades({ symbol: '2330', limit: 5 })`.
  The path param (`symbol` / `market`) goes into the path and every other key
  is forwarded verbatim as a query param, so params the positional form lacks
  (`type=oddlot`, `limit`, `sort`, `session=afterhours`, `product`, movers'
  `gt`/`lt`, …) are reachable. Previously only `quote` and `ownership.*`
  accepted an object; every other method threw `Failed to convert JavaScript
  value`. `Rest*Params` types are exported for each method.
- **Node**: `futopt.historical.*` object params accept the product code as
  `product` (the API's own name) as well as `symbol`.
- **C#, Go, Java**: `stock.ownership.*` gain the blocking `*_sync` variants
  (`etf_holdings_sync`, `institutional_trades_sync`, `director_holdings_sync`,
  `tdcc_distribution_sync`) that only the C++ binding had, so ownership offers
  both async and sync like every other REST client (#32).
- **Java**: `client.stock().ownership()` returns a wrapper with
  `getEtfHoldings` / `getInstitutionalTrades` / `getDirectorHoldings` /
  `getTdccDistribution` (blocking) and their `*Async` counterparts, throwing
  `FugleException` like the other wrappers. Previously Java callers had to use
  the generated `StockOwnershipClient` directly (#37).
- **Core**: `ConnectionConfigBuilder::message_overflow(MessageOverflow)`
  chooses what happens while the inbound message queue is full:
  `DropNewest` (default) keeps at most `message_buffer` messages and drops
  new ones; `Unbounded` never drops and lets the queue grow. Both the sync
  and async clients honour it (#46).
- **Core**: `ConnectionEvent::MessagesDropped { dropped, total }` reports
  dropped messages: the first drop on a connection at once, then at most once
  per second, and any remainder right before that connection's
  `Disconnected`. `total` counts from the start of the connection. Previously
  drops were only counted (#46).
- **Core**: `messages_dropped_handle()` on both clients returns a
  `MessagesDroppedHandle` that reads `messages_dropped_total()` and stays
  readable after the client is dropped (#46).
- **Python**: `WebSocketClient(message_overflow="drop_newest"|"unbounded",
  message_buffer=...)`, the `messages_dropped` callback `(dropped, total)` and
  `messages_dropped_total()` on the stock / futopt clients (#46).
- **Node**: `messageOverflow: 'dropNewest' | 'unbounded'` and `messageBuffer`
  options, the `messagesDropped` event `{ dropped, total }` and the
  `messagesDroppedTotal` getter (#46). Frames waiting for a `message` listener
  count against `messageBuffer`: once that many are pending, the SDK stops
  handing over more, so a slow listener leads to drops (per
  `messageOverflow`) instead of an ever-growing queue in Node. Events behind
  those frames wait with them, keeping their order; a listener blocked long
  enough for more than 1024 events to back up loses events as well.
- **C#, Go, Java, C++**: `WebSocketClient::new_with_options(...)` takes a
  `MessageQueueConfigRecord { overflow, buffer }`; `WebSocketListener` gains
  `on_messages_dropped(count)` and the client `messages_dropped_total()`. The
  C#, Go and Java wrappers expose them as options (#46). Go's
  `StreamingClient` reports drops on `Errors()` (skipping a report when
  `Errors()` is full rather than holding up `Messages()`), Java's pull mode
  on the error queue.
- **C#, Go, Java**: WebSocket subscribe and unsubscribe take the FutOpt
  after-hours (盤後) session, like Python and Node (#123): C#
  `SubscribeAsync(channel, symbol, afterHours: true)`, Go
  `Subscribe(channel, symbol, WithAfterHours(true))`, Java
  `subscribe(channel, symbol, true)`; unsubscribe takes the same value, since
  an after-hours subscription is separate from the regular one. On the Stock
  endpoint any after-hours value, `false` included, is 1005
  `INVALID_PARAMETER`.
- **C#, Go, Java, C++**: WebSocket unsubscribe by the ids the server issued in
  its `subscribed` messages, like Python and Node (#136): C#
  `UnsubscribeAsync(IEnumerable<string> ids)`, Go `UnsubscribeIds(ids...)`,
  Java `unsubscribe(List<String> ids)`, C++ `unsubscribe_ids_sync(ids)`
  (generated layer: `unsubscribe_ids`). An empty list is 1005
  `INVALID_PARAMETER`.
- **Node, Python**: WebSocket `unsubscribe()` also takes the `subscribe()`
  arguments (#136). Node: `{ channel, symbol | symbols, intradayOddLot? }`
  (FutOpt `afterHours?`), used when the object has no `id` / `ids`. Python: a
  dict `{"channel", "symbol" | "symbols", "oddLot"?}` (FutOpt `"afterHours"`),
  or `unsubscribe(channel=..., symbol=... | symbols=[...], odd_lot=...)`
  (FutOpt `after_hours=`). A channel together with an id is 1005
  `INVALID_PARAMETER`.
- **Rust**: `MarketDataError::ConnectionAborted`, code 2010 `CLIENT_CLOSED`
  (the same code as `ClientClosed`, `source_kind` `client`), with the message
  `Connection aborted: disconnect() called before the connection was
  established` (#121). Node's aborted `connect()` and the UniFFI bindings'
  (the `ClientClosed` variant) now carry this message.

### Changed

- **All languages**: `disconnect()` / `force_close()` while the WebSocket
  client is auto-reconnecting now emits a final `Disconnected` with intent
  `Client` and `will_reconnect: false` (#98). It used to emit nothing, so the
  last event read `will_reconnect: true` and only the state or the end of
  the stream told that the reconnect had stopped. Node's `disconnect` event,
  Python's disconnect callback and UniFFI's `on_disconnected(false)` fire
  once more. Every disconnect still ends in exactly one final event: a
  `Disconnected` with `will_reconnect: false`, or `ReconnectFailed`.
- **All languages**: WebSocket unsubscribe sends the id the server issued and
  keeps the local subscriptions in step with it (#136). Unsubscribing by the
  server id now also removes the local subscription, so a reconnect no longer
  subscribes it again. Unsubscribing before the `subscribed` ack arrived used
  to send the local key (e.g. `trades:2330`) as the id, which the server
  acknowledged without removing anything; the unsubscribe is now sent when
  the ack brings the id. Since a FutOpt symbol alias and the contract it
  resolves to share one server id, unsubscribing either also removes the
  other on the server, and that id is sent once rather than per key.
- **All languages**: a reconnect (automatic, or `reconnect()`) re-sends the
  stored subscriptions as one `subscribe` frame per channel and modifier
  (`intradayOddLot`, `afterHours`), with `symbols: [...]`, instead of one
  frame per symbol. A 1000-symbol batch comes back as one frame, not 1000.
  If a batch cannot be re-sent, the `Error` message names its channel,
  modifier and symbol count, e.g. `trades:oddlot (1000 symbols)`; a single
  subscription is still named by its key (#111).
- **Node**: WebSocket `subscribe()` throws for an unknown channel name, e.g.
  `{ channel: 'trade' }`, with code 1005 `INVALID_PARAMETER` and a message
  listing the valid channels. It used to send nothing and report nothing.
  Names are still matched ignoring case (#113).
- **Rust**: `Channel` and `FutOptChannel` implement `FromStr`, ignoring case;
  an unknown name is `MarketDataError::InvalidParameter` listing the valid
  channels (#113).
- **Node**: a listener that throws no longer surfaces as an uncaught
  exception; it is reported through `error` (code 3004), see Added (#83).
- **Node**: the `error` event for "Reconnection failed after N attempts" has
  code 3005 `RECONNECT_FAILED` (`sourceKind` `'network'`) and the other
  unified fields, instead of being a plain `Error` (#83).
- **Python**: the `error` callback for "Reconnection failed after N attempts"
  has code 3005 instead of -1 (#83); every `WebSocketError` passed to `error`
  now also carries `code`, `source_kind` and the other unified fields.
- **Python**: `on()` raises `TypeError` for an `async def` callback (#83).
- **Rust**: when a connection is lost and no reconnect follows,
  `ConnectionState::Closed` carries the `code`, `reason` and `intent` of the
  `Disconnected` it came with, e.g. `Closed { code: Some(4001), reason: "bye",
  intent: Server }` for a server close. It used to be `reason: "Non-retriable
  error"` with `intent: Network` whatever the cause. While a reconnect is
  about to start, the state is `Disconnected` until `Reconnecting` (#86).

- **C#**: the blocking `Stock.Ownership.Get*` methods call the native `*Sync`
  exports directly instead of running the async call via `Task.Run` (#37).
- **Node**: `stock.intraday.candles` and `futopt.intraday.candles` no longer
  require `timeframe`; the server defaults to `1`, as in 1.x.
- **Core**: `aio::WebSocketClient::stream_receiver()` (formerly `messages()`)
  needs no tokio runtime context. It can be called from any thread, before or
  after `connect()`, instead of panicking with `there is no reactor running`
  (#26). The receiver reads the client's stream directly; no bridge task runs
  (#46).
- **Core**: messages read through the blocking receiver are capped at
  `message_buffer` (default 4096) like every other consumer. The bridge behind
  the former `messages()` queued without limit, so a slow consumer (a Node,
  Python or UniFFI callback) grew memory without bound instead of dropping.
  Use `MessageOverflow::Unbounded` to keep the old behaviour (#46).
- **All languages**: messages and connection events arrive in one order.
  Every message of a connection, including the server's `authenticated`
  frame, comes after that connection's `authenticated` event and before its
  `disconnect`; frames that arrive after the connection was reported closed
  are discarded (not counted as dropped). Messages and events used to travel
  on separate channels, so e.g. the last messages could follow `disconnect`
  (#68).
- **Node, Python, C#, Go, C++, Java**: frames read while authenticating a
  connection that is then rejected (the server's `error` frame) no longer
  reach the `message` callback, including on a reconnect, where they used to
  (#68).
- **Python**: whether a `message` callback is registered is checked for each
  message. A callback registered after `connect()` now receives messages; one
  registered before `connect()` used to be the only way to get them through
  callbacks. Without one, messages wait for a `messages()` iterator: at most
  `message_buffer` of them, and while that many are unread, lifecycle
  callbacks (`disconnect`, `reconnect`, …) that follow them wait until the
  iterator reads or `disconnect()` is called. The iterator releases the GIL
  while it waits. Events and messages share one background thread, so a panic
  on it (#25) now stops lifecycle callbacks as well as messages (#68).
- **Node, Python**: messages that arrive while `disconnect()` closes the
  connection, before its `disconnect` event, still reach the `message`
  listeners. They used to be dropped from the moment `disconnect()` was called
  (#68). C#, Go, C++ and Java still stop `OnMessage` at `disconnect()`.
- **Core**: `messages_dropped_total()` counts the current connection's drops:
  it restarts from zero when `connect()` or a reconnect attempt opens a new
  connection, and still reads the last connection's count after
  `disconnect()`. It used to count from client construction. The `metrics`
  counter is unchanged and keeps counting across connections (#46).
- **Core**: while the message queue is full, the auth handshake of a
  reconnect drops the server's `authenticated` frame from the stream instead
  of waiting for room, which could stall the reconnect until its 10 s
  auth timeout (#46).
- **All languages**: a WebSocket connection emits `Disconnected` (the
  `disconnect` callback in the bindings) at most once. A server Close or
  transport error that raced `disconnect()` could emit it twice, once with
  `Server` / `Network` intent and once with `Client`. As a consequence,
  `disconnect()` / `force_close()` on a connection already reported lost, or
  a second `disconnect()`, no longer emits another `Disconnected`; the state
  still becomes `Closed`. A successful reconnect starts a new connection that
  reports its own close (#41).
- **Core**: `aio::WebSocketClient::connect()` while the client is connected
  (or auto-reconnecting) is a no-op returning `Ok(())`, and `reconnect()`
  stops the running connection before opening a new one, as the sync client
  already did. Previously both left the old dispatch task running, whose
  later close was reported as the new connection's `Disconnected` (#41).
- **Core**: a heartbeat timeout emits `HeartbeatTimeout` followed by exactly
  one `Disconnected { intent: Network }` for the connection. Previously it
  emitted no `Disconnected`, so the Node, Python and UniFFI bindings
  synthesized a `disconnect` of their own, and a later `disconnect()`
  reported the same connection closed a second time (#47).
- **Core**: `ReconnectFailed` is emitted only after at least one reconnect
  attempt. A close the reconnect policy does not retry (reconnect disabled,
  code 1000 or 4xxx) is reported solely as
  `Disconnected { will_reconnect: false }`; previously it also emitted
  `ReconnectFailed { attempts: 0 }`, which Node and Python surfaced as an
  `error` "Reconnection failed after 0 attempts" (#55).
- **Core**: `aio::WebSocketClient::connect()` emits `Error` and returns the
  client to `Disconnected` when sending the auth frame fails; previously it
  returned the error silently and left the state at `Authenticating`. The sync
  client emits `Disconnected { intent: Network }` after a failed write, as it
  already did after a failed read (#55).
- **Core**: `disconnect()` while the client is waiting to reconnect stops the
  reconnect: no further `Connecting` / `Connected` / `Authenticated` is
  emitted and the state stays `Closed { intent: Client }`. Previously the
  async client finished the pending attempt (reconnecting and resubscribing)
  until its drain timeout aborted it, and both clients could report an attempt
  already in progress (#55).
- **Python**: WebSocket `connect` fires from core's `Connected` event, once
  the transport is open and before authentication, so it also fires when the
  server then rejects the credentials. Previously the binding called it itself
  after `connect()` had authenticated (#56).
- **Python**: `disconnect()` / `disconnect_async()` return only after the
  connection-event callbacks for that connection (`disconnect`, a final
  `error`, …) have run, and a failed `connect()` / `connect_async()` raises
  only after `unauthenticated` / `error` have run. Previously they could fire
  after the call returned. `disconnect()` therefore also waits for calls still
  in flight on the same client from other threads (`subscribe()`, `ping()`, …)
  to return (#54).
- **C#, Go, Java, C++**: WebSocket `disconnect()` (`DisconnectAsync()`,
  `Disconnect()`, `disconnect_sync()`) returns only after the listener has
  handled the connection's remaining events, including the last
  `on_messages_dropped` and `on_disconnected`, as in Python. Before, these
  could arrive after it returned (#126). A slow listener now also slows
  `disconnect()` down, with no timeout on that wait. Called from a listener method, `disconnect()` returns
  without waiting, since those events come on that same thread once the method
  returns. This holds for the Java wrapper's `FugleWebSocketClient`. Calling the
  generated Java `WebSocketClient.disconnect()` from a listener method and
  blocking on its future still never returns. The Go `StreamingClient.Close()`
  now closes its channels before disconnecting, so a full `Messages()` or
  `Errors()` channel that nobody reads can no longer block it.
- **C#, Go, Java, C++**: `disconnect()` called while `connect()` is still
  handshaking now closes that connection instead of being ignored, and
  `connect()` fails with the `ClientClosed` variant, code 2010
  `CLIENT_CLOSED`, as Node does for the same case (#126, the UniFFI half of
  #121). Before, `connect()` went on to a live connection the caller had
  already asked to close — which a listener hits by calling `disconnect()`
  from `onAuthenticated`, since that event is delivered during the handshake.
  The `disconnect()` returns once that connection is closed and its events
  have reached the listener, as any other `disconnect()` does.

### Breaking

- **Rust**: `MarketDataError` is `#[non_exhaustive]` and gains
  `AlreadyConnected` (code 2011, `source_kind` `client`) (#119). A `match` on
  it needs a `_` arm. `connect()` on `aio::WebSocketClient` and
  `WebSocketClient` returns `AlreadyConnected` while the client is connected,
  connecting or auto-reconnecting; it used to return `Ok(())` without doing
  anything, and two concurrent calls could both open a connection.
  `reconnect()` is unaffected. See
  [MIGRATION-0.9.md](MIGRATION-0.9.md#16-websocket-connect-while-connected-code-2011).
- **C#, Go, Java (generated UniFFI layer)**: `WebSocketClient.subscribe` and
  `unsubscribe` take a third argument, `after_hours` (C# `bool? afterHours =
  null`, Go `afterHours *bool`, Java `Boolean afterHours`); pass null / nil
  for the regular session (#123). The C#, Go and Java wrappers keep their
  two-argument calls. Go's `StreamingClient.Subscribe` / `Unsubscribe` now wrap
  the `*MarketDataError`, so `ErrorInfoOf` reads its code.
- **C#, Go, Java, C++**: WebSocket unsubscribe checks the channel name like
  subscribe does: an unknown name is 1005 `INVALID_PARAMETER`, before the
  connection (#123).
- **Python, C#, Go, Java, C++**: WebSocket `subscribe()` with an unknown
  channel name fails with code 1005 `INVALID_PARAMETER`, parsed by core, and
  the same message as Node (#114). Python raised `ValueError` (now
  `MarketDataError`); UniFFI returned `ConfigError` 1004 (now `ApiError`
  1005) and matched names case-sensitively (now ignoring case). The name is
  checked before the connection, so an unconnected client reports 1005 rather
  than "Not connected". Python's `subscribe_async()` still raises on await.
  See [MIGRATION-0.9.md](MIGRATION-0.9.md#15-websocket-unknown-channel-code-1005-everywhere).
- **All languages**: credentials are checked in core (#69). Exactly one of
  API key, bearer token and SDK token must be given, and an empty or
  whitespace-only value counts as not given; otherwise constructors throw a
  configuration error, code `1004`. Python, Node and Java used to accept an
  empty credential. The error type changes: Python `TypeError` →
  `MarketDataError`, C# `ArgumentException` / `ArgumentNullException` →
  `MarketDataException`, Go `errors.New` → `*MarketDataError`, Java and Node
  errors gain the unified fields. Rust `RestClient` reports a blank
  credential from the first request and WebSocket `connect()` before
  connecting. See [MIGRATION-0.9.md](MIGRATION-0.9.md#14-credentials-checked-once-in-core).
- **Node**: error messages no longer start with `[code]` (REST rejections,
  constructor errors, `connect()` rejections), matching the WebSocket `error`
  event; `err.code` is a number on every SDK error (REST errors used to carry
  the string `"GenericFailure"`). Check `err.code` instead of the message
  (#81). See [MIGRATION-0.9.md](MIGRATION-0.9.md#13-errors-one-set-of-fields-in-every-language).
- **Rust**: `MarketDataError::ApiError` and `MarketDataError::AuthError` gain
  `http: Option<Box<HttpErrorContext>>`; `ConnectionEvent::Error { message,
  code }` becomes `ConnectionEvent::Error(ErrorInfo)` (#81).
- **C#, Go, Java, C++**: every `MarketDataError` variant gains
  `info: ErrorInfo` (`ClientClosed` included) and `WebSocketListener::on_error`
  receives an `ErrorInfo` instead of a string (#81).
- **All languages**: WebSocket `error` events report the code matching the
  failure (#81): an unparsable frame `1002` (was `2003`), a failed read
  `3002` (was `2001`), a failed write on the Rust blocking client `3002`
  (was `2002`).
- **Python**: `messages()` iteration (`for` and `async for`) yields messages
  only and stops only once the connection is gone, raising `StopIteration` /
  `StopAsyncIteration` (#68). It no longer yields `None`, and no longer ends
  when no message arrives in time: with `timeout_ms`, the sync iterator used
  to end the loop at the first timeout and the async one yielded `None`.
  `messages(timeout_ms=...)` is deprecated and ignored, with a
  `DeprecationWarning`. A waiting sync iterator wakes every 100 ms to let
  Python handle signals, so Ctrl+C interrupts it. For periodic work while no
  data arrives, use `message` callbacks or `async for` alongside other tasks.
- **Rust**: one ordered stream of messages and connection events (#46, #68).
  See [MIGRATION-0.9.md](MIGRATION-0.9.md#11-rust-one-stream-for-messages-and-events).
  - `messages()`, `message_stream()`, `events()` and `state_events()` are
    replaced by `stream_receiver()` (blocking `StreamReceiver`, both clients)
    and `stream()` (async `ConnectionStream`, `aio` client), which yield
    `StreamItem::Message` / `StreamItem::Event`. `MessageReceiver` and the
    `websocket::message` module are removed.
  - `ConnectionStream` has `recv()`, `try_recv()` and `poll_recv()`, and
    implements `futures::Stream`.
  - `ConnectionConfig` gains the public field `message_overflow`.
  - `ConnectionEvent` and `StreamItem` are `#[non_exhaustive]`;
    `ConnectionEvent` gains `MessagesDropped`. Matches need a `_` arm.
- **Rust**: `ConnectionEvent` carries what bindings previously had to
  re-derive (#55). See [MIGRATION-0.9.md](MIGRATION-0.9.md#8-rust-connection-events).
  - `Authenticated` becomes `Authenticated { data }`, the server frame's
    `data` (`Value::Null` when absent).
  - `Unauthenticated { message }` gains `data`.
  - `Disconnected` gains `will_reconnect: bool`, `true` only when a
    `Reconnecting` follows.

  The event channel's delivery guarantees are documented on the
  `websocket::connection_event` module.
- **Node**: WebSocket listener arguments, `connect()` settlement and `ping()`
  match `@fugle/marketdata` 1.x (#23). Every event is now forwarded from
  core's connection events. See
  [MIGRATION.md](MIGRATION.md#12-node-websocket-events-match-1x).
  - `connect` fires with no arguments when the socket opens, before
    authentication (was `"connected"`, after authentication).
  - `authenticated` / `unauthenticated` receive the server's `data` object
    (was the string `"authenticated"` / the error message); a failed
    authentication fires `connect` then `unauthenticated`, no longer `error`.
  - `connect()` resolves with the server's `authenticated` `data`, and on
    rejected credentials rejects with the server's `data` object instead of
    `Error("[2002] ...")`. Other failures reject with an `Error` carrying
    the numeric `code` (no `[code]` prefix in the message).
  - `disconnect` receives `{ code, reason }` (`code` is `null` without a close
    code) instead of a JSON string; `reconnect` receives `{ attempt }`.
  - `error` receives an `Error` whose `message` has no `[code]` prefix, with
    the numeric code as `err.code` (absent for "Reconnection failed after N
    attempts"). Without an `error` listener errors are ignored.
  - `ping()` accepts an object sent verbatim as the frame's `data`, e.g.
    `ping({ state: 'x' })`; a string is still sent as `{ state }`.
- **Python**: WebSocket `authenticated` and `unauthenticated` callbacks
  receive the server frame's `data` — a `dict`, or `None` when the frame has
  none — instead of `{"event": "authenticated"}` and the rejection message
  string (#56). See
  [MIGRATION-0.9.md](MIGRATION-0.9.md#9-python-connection-callbacks).
- **C#, Go, C++, Java**: the WebSocket listener mirrors core's connection
  events (#57). Listener implementations must add the new methods; see
  [MIGRATION-0.9.md](MIGRATION-0.9.md#10-c-go-c-java-websocket-listener).
  - New `on_authenticated(data_json)` and `on_unauthenticated(data_json)`,
    where `data_json` is the server frame's `data` as a JSON string, or
    null / `None` when the frame has none. A credential rejection no longer
    reaches `on_error` as `"Unauthenticated: ..."`.
  - `on_disconnected()` becomes `on_disconnected(will_reconnect)`.
  - `on_connected` fires when the transport is up, before authentication,
    and again after every successful reconnect. Previously it fired once,
    after `connect()` had authenticated. Wait for `on_authenticated` before
    treating the connection as usable.
- **C#, Go, C++, Java**: `WebSocketListener` gains
  `on_messages_dropped(count)` (#46). Every listener implementation must add
  it, including C# `IWebSocketListener.OnMessagesDropped(ulong count)`, which
  has no default implementation; see
  [MIGRATION-0.9.md](MIGRATION-0.9.md#12-c-go-c-java-dropped-messages).
- **Java**: pull mode no longer drops messages silently when the
  `queueCapacity` queue is full. The client waits for `poll()` to make room
  (until `disconnect()` or `close()`), so messages you do not keep up with are
  dropped by the SDK per `messageOverflow`, counted in
  `messagesDroppedTotal()` and reported on the error queue (#46).

> **Server dependency:** the `futopt/historical` changes below follow the
> endpoints as documented on developer.fugle.tw. If an after-hours query
> returns the regular session, `session=afterhours` had no effect.

- **All languages**: `futopt.historical.daily()` takes a single `date`
  (Python `date=`) in place of `from` / `to`. The endpoint returns one trading
  day with a row per contract month; the old range params were never honoured
  by the server. Python raises `TypeError` if `from_date` / `to_date` are
  still passed. Core no longer marks `daily()` deprecated: the "always 404"
  was caused by passing a contract code instead of a product code.
- **All languages**: `futopt.historical.candles()` gains `contractMonth` /
  `fields` / `sort` (Python `contract_month` / `fields` / `sort`). Appended
  to the JS positional signature and the Python kwargs; in the C# / Go / Java
  generated bindings the extra positional parameters change the signature.
- **All languages**: `futopt.historical.*` after-hours now sends
  `session=afterhours` instead of `afterHours=true`, which the server ignored.
- **Rust**: `FutOptHistoricalCandlesResponse`, `FutOptHistoricalCandle`,
  `FutOptDailyResponse` and `FutOptDailyData` follow the new response shape:
  `product` replaces `symbol`, `session` / `contractMonth` are added, candle
  prices are optional (the `fields` param selects them), and daily rows are
  per contract month with `openPrice` / `highPrice` / … / `volumeSpread`.
  `FutOptDailyResponse::highest_high()` and `lowest_low()` are removed: with
  one row per contract month they no longer describe a single series.
  The Node `.d.ts` types change the same way.
- **All languages**: `stock.technical.kdj()` takes `rPeriod` / `kPeriod` /
  `dPeriod` (Python `r_period` / `k_period` / `d_period`) in place of
  `period`. `period` is not a documented parameter of the endpoint and
  failed with HTTP 400, so the method could not succeed from any binding
  before.
- **Node**: the unused `SymbolParams` interface is no longer exported. No
  method took it; each method has its own `Rest*Params` type (#32).

### Fixed

- **All languages**: a REST GET whose connection the server closed before a
  full response header arrived failed with `ConnectionError`
  (`io: Peer disconnected`) unless a `RetryPolicy` was installed (#106). This
  is how a reused keep-alive connection fails when the server or a load
  balancer closed it on idle timeout just before reuse. The SDK now sends
  such a GET once more on its own, with or without a policy and without
  counting against `max_attempts`; if the second send fails too, its error is
  returned. On macOS the same close can also surface as
  `io: Invalid argument (os error 22)`, which ureq gets when it sets a
  timeout on the dead socket; that case is resent too. It is verified only
  by a manual stress run, not end to end in CI. Refused connections,
  timeouts and HTTP error statuses are not resent.
- **Rust**: `aio::WebSocketClient::disconnect()` or `force_close()` called
  while `connect()` was still opening the socket or authenticating left the
  client connected: `connect()` went on to install the connection, return
  `Ok(())` and set the state back to `Connected` after the client had been
  marked `Closed` and `Disconnected` reported (#121). `connect()` now stops
  at once and returns `ConnectionAborted` (2010); a socket it had opened is
  closed with a Close frame, and the state stays `Closed { intent: Client }`.
  `disconnect()` / `force_close()` do not wait for that Close frame, which
  `connect()` gives at most 500 ms, so a short `shutdown_with_timeout()`
  budget is kept.
- **C#, Go, C++, Java**: WebSocket `connect()` while connected, connecting or
  auto-reconnecting opened a second connection and switched event delivery
  and `is_connected()` to it; if that connection failed, `is_connected()`
  read `false` while the first one stayed open (#119). It now fails with the
  `WebSocketError` variant, code 2011 `ALREADY_CONNECTED` (Node's code for
  the same case), and the live connection is untouched. Call `disconnect()`
  first. C++ `connect_sync()` no longer replaces the live connection's
  runtime when refused, and a refused Java pull-mode `connect()` no longer
  keeps `disconnect()` from ending a wait for queue room.
- **Python**: WebSocket `connect()` / `connect_async()` while connected,
  connecting or auto-reconnecting opened a second connection and replaced the
  first one's event delivery; two concurrent calls could both connect (#130).
  It now raises `WebSocketError` with `code` 2011 `ALREADY_CONNECTED`, and the
  live connection is untouched. Call `disconnect()` first. See
  [MIGRATION-0.9.md](MIGRATION-0.9.md#16-websocket-connect-while-connected-code-2011).
- **Go**: errors returned by `StreamingClient.Connect`, `Ping` and
  `QuerySubscriptions` wrapped the SDK error with `%v`, so `ErrorInfoOf(err)`
  returned `false` and the code (for example 2011) was unreachable. They now
  wrap it with `%w`, like `Subscribe` / `Unsubscribe` (#123); the message is
  unchanged (#119).
- **C#, Go, Java, C++**: a WebSocket client on the FutOpt endpoint parsed
  subscribe channels as stock channels and sent a stock subscription, so
  `indices` was accepted and after-hours could not be requested. It now takes
  FutOpt channels (an unknown one is 1005 listing `trades, candles, books,
  aggregates`) and sends a FutOpt subscription (#123). Unsubscribe also
  matched the channel name case-sensitively and never found an after-hours
  subscription; it now uses core's subscription keys.
- **C#, Go, C++, Java**: `is_closed()` stayed `false` after the server closed
  the connection with no reconnect to follow; it only reflected
  `disconnect()`. It now reads core's connection state, like `is_connected()`:
  `true` after `disconnect()` or once the connection ends for good, `false`
  while reconnecting. One visible change: a `connect()` that fails after a
  `disconnect()` now leaves `is_closed()` `false` (the failed attempt's state);
  it used to stay `true` (#95).
- **Python**: the `futopt` WebSocket client can be used from a callback or
  any other thread, like the `stock` client. Calling one of its methods
  (`is_connected()`, `subscribe()`, `disconnect()`, …) from a callback used to
  panic with "FutOptWebSocketClient is unsendable, but sent to another
  thread" (#94).
- **Python, Node**: the WebSocket auth frame sends a bearer token as `token`
  and an SDK token as `sdkToken`, as the server expects. Every credential used
  to go out as `apikey`, so token authentication failed (#91).
- **Node, Python, UniFFI, Rust async client**: a failed write (a subscribe,
  unsubscribe or other frame that cannot be sent) ends the connection, as it
  already did on the blocking client. The client emits `Error`, then
  `Disconnected { intent: Network }`, records the matching state, and
  reconnects when the reconnect policy allows. It used to emit only `Error`
  and keep reporting itself connected, without reconnecting, until a read
  failed too. The `Error` message now reads `WebSocket write error: …`, the
  wording of the blocking client, instead of `Writer error: …` (#97).
- **Node, Python, UniFFI, Rust async client**: after a reconnect (automatic
  or `reconnect()`), frames queued for the previous connection are no longer
  written to the new one, and a write that fails on the lost connection no
  longer emits an `Error` that looks like the new connection's. Frames
  queued but not yet sent when the connection was lost are now dropped:
  subscriptions are still restored by the reconnect, but a raw `send()`
  request still waiting in the queue is not sent (#105).
- **Rust**: `Debug` for `AuthRequest` no longer prints the API key, bearer
  token or SDK token; a set credential shows as `Some(***)`, matching `Auth`
  (#69).
- **All languages**: a `disconnect` listener or callback that reads the
  connection state already sees the close it reports: not connected, and
  closed when no reconnect follows (Node `isConnected` / `isClosed`, Python
  `is_connected()` / `is_closed()`, UniFFI `is_connected()`, Rust `state()`).
  Core queued `Disconnected` before recording the new state, so a listener
  could still read "connected". Both the async and the sync client now record
  the state first (#86).
- **All languages**: calling `disconnect` after the server closed the
  connection, or the network dropped it, with no reconnect following, keeps
  the `Closed` state that close recorded, e.g. `intent: Server` with the
  server's code (Rust `force_close()` likewise). It used to be overwritten
  with `Closed { intent: Client }`, disagreeing with the `Disconnected`
  already delivered. Called while reconnecting, it still closes the client
  with `intent: Client`. When the blocking Rust `reconnect()` races
  such a server close, the client stays closed and `reconnect()` returns
  `ClientClosed`, as the async client does (#93).
- **Rust**: the blocking `WebSocketClient::reconnect()` works on a connected
  client. Stopping the old connection marked the client closed, so the
  `connect()` that followed always failed with `ClientClosed`. After
  reconnect attempts run out the client stays closed and `reconnect()` returns
  `ClientClosed`, as on the async client. `reconnect()` now also re-sends the
  stored subscriptions, which it used to skip (#82).
- **All languages**: a subscription that cannot be re-sent after a reconnect
  (automatic, or the async and blocking `reconnect()`) emits an `Error` event
  whose message names the subscription key; the other subscriptions are still
  sent. Failures used to be ignored, so the subscription looked restored but
  received nothing. `reconnect()` returns the first failure (#82).
- **Rust**: the blocking client's automatic reconnect no longer hangs with
  more than 64 stored subscriptions. Replaying them filled the write queue
  before anything drained it (#82).

- **Rust**: the blocking `WebSocketClient::force_close()` aborts the
  connection like the async one: it sends no Close frame and discards queued
  writes, and the socket is closed within about 200 ms. It used to run the
  graceful `disconnect()` sequence in the background, so the socket stayed
  open for up to about 2 seconds waiting for the server's Close ack (#79).
- **Python**: `async for msg in ws.stock.messages()` ends once the connection
  is gone. `__anext__` returned `None` for a closed channel instead of raising
  `StopAsyncIteration`, so the loop spun on `None` forever after
  `disconnect()` (#68).
- **All languages**: under a fast, continuous stream the async client no
  longer stalls message delivery. The network loop never yielded while the
  socket had data, so a consumer on the same tokio runtime (every binding's
  message bridge, or a `message_stream()` reader) got to run only every
  ~4096 messages, and most messages in between were silently dropped. Against
  a loopback server sending about 200,000 messages per second, Rust and Node
  received about 4,500 of them per second and Python about 8,700 (#46).
- **Node**: WebSocket listeners run in the order core emits the connection
  events (`connect` → `authenticated`, `disconnect` → `reconnect` → …), and
  `connect()` settles after the listener of the event that settles it, even
  when that event has no listener. Each listener had its own threadsafe
  function, and Node-API does not order calls across them; all events now go
  through one per connection. A listener is looked up when its event runs, so
  one registered after the event was queued (e.g. by an earlier listener, or
  while the JS thread was busy) receives it, and one replaced by `on()` while
  events are queued receives none of them (#62). `message` frames that arrive
  while no `message` listener is registered are dropped rather than queued, and
  are not delivered to a listener registered later. `message` keeps its place
  among the other events since #68.
- **Node, Python**: a panic on a WebSocket background thread no longer leaves
  the connection silently dead (#25). Node's worker and event threads report
  it as an `error` (`Error` with `code` -1, "WebSocket <thread> thread
  panicked: ..."), followed by `disconnect({ code: null, reason })` if the
  client was connected; `isConnected` turns false, a `connect()` whose
  authentication was not yet reported rejects with an `Error` with code -1, and the
  connection is closed so the process can exit. Python's event and message threads report it to the `error`
  callbacks as `WebSocketError(message, -1)`.
- **Core**: `aio::WebSocketClient::state()` and `is_closed_sync()` no longer
  panic with `Cannot start a runtime from within a runtime` when called on a
  tokio runtime thread, and no longer report a fake `Disconnected` /
  not-closed when called outside a runtime. They now read the state directly
  from any thread (#33).
- **All languages**: REST query values are form-urlencoded, in the typed
  builders and in the Node object form alike. A value was interpolated into
  the URL as-is, so one carrying `&`, `=`, `#`, `+` or a space split into
  extra params, was truncated, or made the URL invalid — e.g.
  `industry = "24&type=ETF"` overrode `type`. Ordinary values are
  unaffected; on the wire a comma is now `%2C`, a space `+` and `!` `%21`
  (`contractMonth=1%21`), the standard form-urlencoded encoding.
- **All languages**: `stock.snapshot.{quotes,movers,actives}` percent-encode
  the `market` path segment, as every other path param already was.
- **Node**: calling WebSocket `connect()` again on a client that was already
  connected or still connecting started a second connection sharing
  `isConnected` and the listeners, so events fired twice and `disconnect()`
  stopped only one of them. It now rejects with an `Error` with code 2011
  (`Already connected; call disconnect() first`).
  Reconnecting after `disconnect()`, from a `disconnect` handler once no
  auto-reconnect follows, or after a failed auth still works, and `isClosed`
  turns back to false on the new connection. A `connect()` that is still
  authenticating when `disconnect()` is called now rejects with
  an `Error` with code 2010 (`Connection aborted: ...`) and fires no
  `authenticated` event, instead of resolving and connecting anyway (#44).

- Intraday `quote` / `ticker` / `candles` / `trades` / `volumes` sent
  `oddLot=true`, which is not a documented parameter and had no effect, so
  odd-lot requests silently returned board-lot data. They now send `type=oddlot`.
- Corporate actions `dividends` / `capital-changes` / `listing-applicants`
  sent `startDate` / `endDate` instead of the documented `start_date` /
  `end_date`. On `dividends` the range had no effect; the other two failed
  with HTTP 400.
- **Node**: the WebSocket worker thread panicked right after `connect()`
  resolved (`there is no reactor running`), so no `message` ever arrived and a
  later `subscribe()` threw `Failed to send subscribe command`. Stock and
  futopt were both affected (#13).
- **Python**: the synchronous `connect()` on stock and futopt panicked the same
  way before connecting. `connect_async()` was unaffected.
- **C#, Go, C++, Java**: `on_disconnected` fired twice for one close — once
  from the binding itself and once from core's event — both on `disconnect()`
  and when the connection was lost. It now fires once per connection. A rejected `connect()` delivers its events: the binding only
  started forwarding them after a successful connect (#57).
- **C#, Go, C++, Java**: `is_connected()` could stay `true` after a connection
  that dropped right as `connect()` returned, until the next lifecycle event.
  It now reads core's connection state, so it is `false` as soon as the
  connection drops or starts reconnecting (#64).
- **Node**: `isConnected` stayed `true` while an auto-reconnect was in
  progress. `isConnected` / `isClosed` now read core's connection state
  instead of flags the binding kept, so `isConnected` is `false` from the
  moment a reconnect starts until it authenticates again (#67).
- **Go**: `StreamingClient` closed `Messages()` / `Errors()` on the first
  disconnect even when the client was about to reconnect, ending a
  `range` loop mid-session. The channels now close on the final disconnect or
  after reconnection gives up. Closing them while a callback was sending no
  longer panics with `send on closed channel` (#57).
- **Node**: a single `disconnect()` fired the `disconnect` event three times
  (`{"code":0,"reason":"Server initiated close"}`, `"disconnected"`,
  `{"code":1000,"reason":"Normal closure"}`). It now fires once, with the
  last payload; a server-initiated close likewise fires once (#22).
- **All languages**: a caller-initiated disconnect no longer emits an error
  (`[2001] WebSocket error: ...`) when the peer tears the transport down
  without a clean close (e.g. no TLS close_notify), nor a second
  `Disconnected { intent: Server }` for the peer's Close ack (#22).
- **Node**: a WebSocket client kept the process alive forever once any
  listener was registered with `on()`, even without connecting and after
  `disconnect()`, so scripts and Jest never exited. Listeners no longer hold
  the event loop; only an open connection does, as with 1.x. The process can
  exit after `disconnect()`, a failed `connect()`, or a server close / network
  loss with no reconnect left — in that last case `isConnected` now also turns
  `false` (#30).
- **Python**: the synchronous WebSocket methods (`connect`, `disconnect`,
  `subscribe`, `unsubscribe`, `subscriptions`, `ping`, `is_connected`,
  `is_closed`) on stock and futopt release the GIL while they wait.
  `disconnect()` could deadlock forever when called while `message` callbacks
  were being delivered, and `disconnect_async()` likewise; a server running on
  a Python thread of the same process could never answer `connect()`. These
  methods are no longer serialized by the GIL, so calls on one client from
  several threads can now interleave (#39).
- **Python**: after `stock.connect_async()` no connection-event callback
  except `connect` ever fired — `authenticated`, `disconnect`, `reconnect`
  and `error` were silently dropped. A rejected API key never fired
  `unauthenticated` on either `connect()` or `connect_async()` (#56).
- Long JSON decimals could decode to the neighbouring double, so a value
  such as `51.708947112827516` arrived as `51.70894711282752` — not the number
  `JSON.parse` gives for the same body. serde_json now uses its
  correctly-rounded float parser (`float_roundtrip`) in every binding.
- **C++**: every REST client except `stock.ownership` had no methods — the
  `cpp` feature stripped the async methods together with the sync ones sharing
  their `impl` block, so `stock.intraday`, `historical`, `snapshot`,
  `technical`, `corporateActions` and `futopt.intraday` / `historical` were
  unreachable. Their `*_sync` methods are now exported (#32).

## [Bindings 3.0.0-rc.2 / core 0.9.0-rc.1 / uniffi 0.2.0-rc.1] - 2026-09-16

Responses are now handed to the caller exactly as the server sent them.

Every language previously decoded the JSON into a hand-maintained struct and
re-encoded it on the way out. That cost data in both directions: a field the
struct did not declare was silently dropped, and a field the struct declared
but the server omitted was materialised with a default. A stock quote came
back missing `referencePrice` and `serial` while carrying a dozen invented
`false` flags.

The structs were maintained separately in four places — core's serde models,
the UniFFI mirror, the TypeScript declarations, and a hand-written Python dict
builder — so each one drifted on its own. An audit found 22 fields missing in
the UniFFI mirror and 41 discrepancies in the TypeScript declarations. Two of
those layers are now gone.

### Breaking

- **All languages**: REST methods return the raw response body. Rust and Node
  get `serde_json::Value` / a plain object, Python a `dict`, and C#, Go, C++
  and Java a JSON string to decode with their own library. Rust callers who
  want the old static types can still `serde_json::from_value::<Quote>(v)` —
  `marketdata_core::models` remains public.
- **All languages**: WebSocket messages carry the frame verbatim. Node and
  Python deliver the untouched frame; C#, Go, C++ and Java gain
  `StreamMessage.raw` alongside the existing routing fields.
- **All languages**: `tickers()` no longer unwraps the response envelope. It
  used to return just the array, discarding the sibling `date` / `type` /
  `exchange` / `market` metadata and diverging from the official SDK. The
  array is now at `.data`.
- **All languages**: fields the server omits are absent rather than `false`
  or `null`. Code that relied on, say, `quote.isOpen` always being a boolean
  must now treat it as optional.
- **C#, Go, C++, Java**: the mirrored response records are gone. Decode the
  returned JSON with your platform's usual library.
- **Rust**: `send()` returns `serde_json::Value`.

### Fixed

- `Quote` was missing `referencePrice` and the top-level `serial`.
  `referencePrice` is the basis the exchange computes `change`,
  `changePercent` and the limit prices from — not `previousClose`, which
  differs whenever the reference is adjusted. Callers could not reach it at
  all.
- JSON object keys were being reordered alphabetically, so responses arrived
  as `amplitude, asks, avgPrice, …` instead of the server's own ordering.
- Python's `stock.intraday.quote()` dropped `lastTrade`, `lastTrial`,
  `tradingHalt`, `isContinuous`, the delayed-open/close flags, several
  limit-price flags, and `total`'s `tradeVolumeAtBid` / `tradeVolumeAtAsk` /
  `time`.
- The UniFFI mirror was missing 22 fields, 11 of them on `FutOptQuote`
  (`isOpen`, `isClose`, `isContinuous`, `tradingHalt`, `priceLimits`,
  `lastTrial`, `serial`, `market` and more), which left futures quotes
  largely unusable from C#, Go, C++ and Java. `FutOptTotalStats` mirrored 3
  of 8 fields, losing `tradeValue` entirely.
- TypeScript: four field names were simply wrong, so correct-looking code got
  `undefined` — `FutOptHistoricalCandlesResponse.candles` (really `data`),
  `MacdDataPoint.macd`/`.signal` (really `macdLine`/`signalLine`),
  `KdjResponse.period` (really `rPeriod`/`kPeriod`/`dPeriod`) and
  `IntradayCandle.time: number` (really `date: string`). Futures `quote()`
  and `ticker()` were declared with the stock response types, and
  `FutOptTickerResponse` and `UnsubscribeOptions` were referenced but never
  defined. A stray Rust raw identifier (`r#type`) also made the whole
  declaration file unparseable by `tsc`.
- C#: `RestClientOptions.BaseUrl` was accepted and silently discarded, so a
  client aimed at a test server still talked to production.

### Testing

- The "response compatibility" suites in JavaScript, Python, Go, C# and Java
  asserted against fixture files and reflection rather than against anything
  the SDK produced, so they could not fail. The JavaScript one was actively
  vouching for the three fields the SDK was dropping, and the Python
  cassettes recorded a v0.3-era API whose schema this SDK never parsed. All
  are replaced with tests that run a real loopback HTTP server and compare
  the SDK's output against the bytes the server sent.
- `core/tests/model_fidelity.rs` decodes a recorded response into the
  optional typed models and asserts every field survives the round trip.
- `js/scripts/check-dts-drift.mjs` compares the TypeScript declarations
  against the serde wire names in `core/src/models`, and CI now also runs
  `tsc` over them.
- C# tests skipped themselves when the native library was not on the loader
  path — 36 of 55 never ran in CI. CI now sets it, and the suite passes with
  no skips.

## [Bindings 3.0.0-rc.1 / uniffi 0.1.0-rc.1] - 2026-09-16

First release of the Python, Node and UniFFI bindings, aligned with core
0.8.0-rc.1 and therefore with official `@fugle/marketdata` 1.6.0 /
`fugle-marketdata` 2.6.0 from day one.

Because these bindings have never shipped, **none of core's 0.8.0 breaking
changes are breaking for them** — a binding user has never seen the 0.6-era
`base_url` rule. The reversal described below affects only the Rust crates on
crates.io.

### Version tracks

| Artifact | Registry | Version | Why |
|---|---|---|---|
| `fugle-marketdata` | PyPI | `3.0.0rc1` | must exceed the official package's 2.6.0 |
| `@fugle/marketdata` | npm (`next` tag) | `3.0.0-rc.1` | must exceed the official package's 1.6.0 |
| `Fugle.MarketData` (C#) | NuGet | `0.1.0-rc.1` | never published, no namespace to supersede |
| `github.com/fugle-dev/fugle-marketdata-go` | Go modules | `v0.1.0-rc.1` | same |
| C++ | GitHub Release tarballs | `0.1.0-rc.1` | same |
| Java | not published | `0.1.0-rc.1` | JNA callbacks benchmark far below the other bindings |

### Security

Dependencies with published advisories are updated, so the shipped wheels,
npm addons, NuGet package and Go static libraries no longer contain them:

- `rustls` 0.23.45 (RUSTSEC-2026-0285, TLS 1.3 handshake messages accepted
  across encryption levels), `bytes` 1.12 (RUSTSEC-2026-0007).
- Python: PyO3 0.27 → 0.29 and pyo3-async-runtimes 0.27 → 0.29
  (RUSTSEC-2026-0176, RUSTSEC-2026-0177).
- The unmaintained `rustls-pemfile` is replaced by rustls' built-in PEM parser.
- UniFFI 0.29.4 drops the unmaintained `bincode` and `paste` crates from the
  build.

CI now runs `cargo audit` on every pull request.

### Performance

Every binding sends REST requests through core, so all of them get core's
faster JSON decoding and connection reuse for concurrent calls. See the Rust
0.8.0-rc.1 section.

### Distribution

- Registries come online one at a time. This release candidate is published
  to npm first; PyPI, NuGet and the Go module follow under the same versions
  once their publishing credentials are in place.

- Pre-releases are published to the real registries on channels that are
  never selected by default: pip needs `--pre`, npm uses the `next` dist-tag
  (the official 1.x keeps `latest`), NuGet needs `--prerelease`, Go needs an
  explicit version. See [docs/INSTALL.md](docs/INSTALL.md).
- The NuGet package ID is `Fugle.MarketData`. C# namespaces are unchanged.
- Go is published as a standalone module that links prebuilt static
  libraries for `darwin/arm64`, `darwin/amd64`, `linux/amd64` and
  `windows/amd64` (MinGW), so no `LD_LIBRARY_PATH` is needed. `linux/arm64`
  is not supported yet.
- npm ships one optional-dependency package per platform
  (`@fugle/marketdata-<platform>`); PyPI wheels carry full project metadata.
- Every release is verified after publishing by installing each package from
  its registry on Linux, macOS and Windows. See
  [docs/RELEASING.md](docs/RELEASING.md).

### Added — all bindings

- The three `stock.ownership` endpoints added by official 1.6.0 / 2.6.0,
  with the same `from` / `to` / `sort` contract as ETF holdings:
  institutional investors' trades (`institutional_trades` /
  `institutionalTrades`), director and supervisor holdings
  (`director_holdings` / `directorHoldings`) and TDCC shareholding
  distribution (`tdcc_distribution` / `tdccDistribution`). C# and Go get them
  through UniFFI.

### Changed — Python

- **Minimum Python is 3.8** (wheels are tagged `cp38-abi3`). PyO3 0.29 no
  longer supports 3.7, which reached end of life in June 2023. pip on
  Python 3.7 keeps resolving to the 2.x series through `requires-python`.

### Changed — Node

- `engines.node` is `>= 18`, the oldest version CI tests. napi-rs 3.12.

### Added — Python

- `RestClient(base_url=...)` takes host + path prefix only; a version segment
  raises `TypeError` at construction, matching the official SDK.
- `RestClient.base_url` and `client.stock.base_url` expose the resolved prefix.
- `WebSocketClient(version={"futopt": "v1.0"})`. Omitted products get their
  latest (stock v1.0, futopt v1.1). An unsupported pairing raises `TypeError`
  with the official SDK's wording.
- `client.stock.ownership.etf_holdings(...)` (async + sync). `sort` accepts
  only `"asc"` / `"desc"`; anything else raises `ValueError` rather than being
  dropped, since a typo would otherwise return the opposite series.
- `futopt.intraday.tickers(is_spread=...)`.
- Ownership methods accept the official 2.x spellings `from_=`, `to=` and
  `**{"from": ...}`. Previously these were dropped with a warning and the
  date range silently did not apply.
- `cargo test -p marketdata-py --no-default-features` now links and runs.
  `extension-module` became an optional (default-on) feature; previously the
  crate's Rust tests could not build at all.

### Added — Node

- Same surface as Python: `baseUrl` semantics, `RestClient.baseUrl` /
  `StockClient.baseUrl` getters, `version` option (typed as
  `StreamingVersionOptions`, so TypeScript rejects an unknown product at
  compile time), `stock.ownership.etfHoldings(...)`, `isSpread`.
- `types.d.ts` gains `EtfHoldingComponent` / `EtfHoldingsEntry` /
  `EtfHoldingsResponse` — `etfHoldings` referenced `EtfHoldingsResponse` in its
  return type without defining it.

### Changed — UniFFI (C# / Go / Java / C++)

- UniFFI 0.29.4 (from 0.28.3), the highest version every shipped generator
  supports: C# v0.10.0, Go v0.5.0, C++ v0.9.0, Java 0.2.1.
- C#: the package targets `netstandard2.0`, `net8.0` and `net10.0`. `net6.0`
  reached end of support in November 2024 and is dropped. Generated records
  expose sequences as arrays (`T[]`) instead of `List<T>`; the wrapper's
  `GetTickers` / `GetTickersAsync` still return `List<T>`.
- Go: generated constructors return `error` (untyped nil on success) instead
  of `*MarketDataError`; use `errors.As` to inspect the concrete error.
  `NewFugleRestClient` is unaffected.
- Java: CI installs the generator from `IronCoreLabs/uniffi-bindgen-java`; the
  previously referenced repository does not exist. Java is still not
  published.

### Added — UniFFI (C# / Go / Java / C++)

- `StreamingVersionRecord` for per-product version selection.
- `stock.ownership.etf_holdings` (async + `cpp`-feature sync variant) and the
  three ETF holdings records.
- `RestClient.base_url` / `StockClient.base_url`, `is_spread` on futopt
  tickers.
- C#: `RestClient.Stock.Ownership`. The C# wrapper previously exposed no
  ownership endpoints at all, not even ETF holdings. FutOpt `GetTickers`
  gains `isSpread`.

### Fixed — UniFFI

- **The crate did not compile at all**, on `main`, for an unknown span: 29
  type errors where the mirror records had drifted from core after the
  0.7.2/0.7.3 decode fixes loosened fields to `Option`. Mirrors now match core
  rather than papering over absence with `unwrap_or_default()`.
- `KdjResponse` exposed a single `period`; the endpoint has taken
  `r_period` / `k_period` / `d_period` since 0.7.2.
- **The committed C# and Go generated bindings predated 0.8.0**, so loading
  them failed with a UniFFI checksum mismatch. They are regenerated, and CI
  now fails if they drift from the Rust interface again.
- Go: `NewFugleRestClient` returned an error on every call (a typed-nil
  `*MarketDataError` wrapped in `error`), and `WithBaseUrl` was stored but
  never applied. Both are fixed.
- C# / Go health-check options use `HeartbeatTimeoutMs`. The removed
  `IntervalMs` / `MaxMissedPongs` never had a counterpart in core and were
  silently ignored. C# `HealthCheckOptions.Enabled` now defaults to true,
  matching core.

### Fixed — Tauri GUI

- `StreamTrade` construction and an `Option<u64>` cast; the latter had been
  broken on `main` since core loosened the futopt candle volume field.

### Fixed — Python test suite

- 102 of 138 tests were failing on `main`. They constructed clients
  positionally (removed in 0.4.0), asserted the 2.x `HealthCheckConfig` shape
  (`interval_ms` / `max_missed_pongs` — this SDK has neither), and expected
  `ValueError` where both this SDK and the official one raise `TypeError`.
  Now 142 passed.

  Note: run `maturin develop` before `pytest` — a stale gitignored `.so` under
  `py/fugle_marketdata/` shadows the installed wheel.

## [Rust 0.8.0-rc.1] - 2026-09-16

Aligns with the official `@fugle/marketdata` 1.6.0 and `fugle-marketdata`
2.6.0.

See [MIGRATION-0.8.md](MIGRATION-0.8.md).

### ⚠️ Breaking

- **`base_url` no longer accepts a version segment — this reverses 0.6.0.**
  A base URL carries the host and path prefix only; the SDK appends the
  version. Passing a 0.6-era base URL (one ending in `/v1.0`) is now
  rejected with a `ConfigError` naming the prefix to use instead.

  This follows the official SDKs, whose rationale is that letting two
  options decide the same path segment forces precedence rules — and those
  rules make anyone who only wants to change host manage the version by
  hand. That matters more now that streaming versions are per-product: with
  `futopt` on `v1.1` and `stock` on `v1.0`, one baked-in segment cannot be
  right for both.

  Unlike the 0.6.0 change, this failure is loud rather than silent.

- **MSRV is 1.88** (`rust-version`), up from a declared 1.82 that no longer
  built. The current releases of `bon` and `napi` need 1.88, and a toolchain
  without the MSRV-aware resolver would pick them up anyway, so a lower
  declaration was nominal. CI builds the declared MSRV against an
  MSRV-aware lockfile.

- **The HTTP client is no longer part of the public API.** `impl
  From<ureq::Error> for MarketDataError` and `Auth::apply_to_request` are
  removed. Neither was needed to call the API: transport failures still
  surface as `ConnectionError` / `TimeoutError` and error statuses as
  `AuthError` / `ApiError`. Replacing the HTTP client in the future is
  therefore not a breaking change.

- **ureq 2.12 → 3.4.** ureq 2 has had no release since December 2024 and
  re-exported pre-1.0 crates such as rustls, so a rustls major bump forced
  its own breaking changes. Observable REST behaviour is unchanged and pinned
  by new end-to-end tests: OS trust store plus optional extra root CA,
  `accept_invalid_certs`, error bodies on 4xx/5xx, retries, timeouts, gzip,
  and proxy environment variables staying ignored (ureq 3 would read them by
  default). Two small differences: idle pooled connections now close after
  15 seconds, and a credential containing characters that are invalid in an
  HTTP header is reported as `ConfigError` instead of a connection error.
  Small requests cost about 1.5 µs more in ureq 3 itself; large responses are
  unaffected.

- **`tungstenite` 0.29 → 0.30.** `MarketDataError` implements
  `From<tungstenite::Error>`, so the error type in that impl changed. Client
  behaviour is unchanged.

- **`WebSocketFactory::stock()` / `::futopt()` now return `Result`**, so a
  rejected `base_url` surfaces at the earliest honest point. `RestClient`
  keeps an infallible `base_url()` and surfaces the rejection from the first
  request; `try_base_url()` reports it immediately instead.

### ⚠️ Behaviour change

- **futopt streaming defaults to `v1.1`**, which delivers trial-matching
  (試撮, TAIFEX I022/I082) frames on `trades` / `books`. A trial frame is a
  simulated match, not a trade — branch on `is_trial` before acting on a
  price. Pin `FutOptVersion::V1_0` to opt out.

  `urls::FUTOPT_WS` and `ConnectionConfig::fugle_futopt` moved to `v1.1`
  in step, so they cannot drift from the factory.

  Note that `aggregates` is **not** version-gated: it carries trial data on
  every version, and pinning `V1_0` does not opt out of it.

### Added

- `stock().ownership().etf_holdings()` — `GET
  /stock/ownership/etf-holdings/{symbol}` with `from` / `to` / `sort`.
- `stock().ownership().{institutional_trades, director_holdings,
  tdcc_distribution}()` with their request builders and response models,
  matching official 1.6.0 / 2.6.0. Numeric fields are `Option` because they
  have not been checked against live payloads yet.
- `StockVersion` / `FutOptVersion` enums and
  `WebSocketFactory::{stock_version, futopt_version}`. One enum per product
  makes an unsupported pairing unrepresentable, so unlike the official SDKs'
  runtime-validated version map, a bad combination does not compile.
- `RestClient::resolved_base_url()` — the fully resolved request prefix.
  Since the SDK owns the version segment, this is the only way to see what a
  client actually resolved to.
- `RestClient::try_base_url()`.
- `futopt().intraday().tickers().is_spread(bool)` filter, and `is_spread` on
  `FutOptTicker`.
- `FutOptQuote`: `market`, `price_limits`, `last_trial`, `trading_halt`,
  `is_trial`, `is_delayed_open`, `is_delayed_close`, `is_continuous`,
  `is_open`, `is_close`, `serial`. `FutOptTotalStats` goes from 3 fields to
  8; `FutOptLastTrade` gains `bid` / `ask` / `serial`. New
  `FutOptPriceLimits` and `FutOptTradingHalt`.
- Streaming frames: `is_trial` on `TradesData` / `BooksData` /
  `AggregatesData`; `derived_bid` / `derived_ask` / `data_type` / `exchange`
  on `BooksData`; `time` / `serial` / `is_replaced` on `StreamTrade`;
  `last_trial` on `AggregatesData`.
- `TradeInfo` gains `serial: Option<String>` — stock's `lastTrade` /
  `lastTrial` carry one and it was previously discarded.
- Optional boolean flags (`is_trial`, `is_replaced`) now tolerate an explicit
  JSON `null` as well as an absent key. `#[serde(default)]` alone only covers
  the absent case; a literal `null` failed the whole decode. The API
  demonstrably uses explicit nulls for unset fields on dormant contracts.
  Precautionary — no `isTrial: null` has been observed in the wild.
- `prod_smoke` probes for etf-holdings, the three new ownership endpoints,
  the `isSpread` filter, and spread contracts (discovered dynamically).

### Performance

- REST responses are buffered before JSON decoding instead of being parsed
  byte by byte from the socket. Measured with `benches/rest_decode.rs`: a
  stock quote takes 18% less time, 2000 historical candles 59% less, and the
  same response gzip-encoded 82% less.
- The HTTP agent keeps up to 16 idle connections per host instead of ureq's
  default of one. Concurrent requests on a shared client previously opened a
  new TCP and TLS connection each time and could exhaust local ports.

### Fixed

- **`lastTrade.serial` / `lastTrial.serial` decode correctly on futopt.**
  The server sends a zero-padded **string** (`"00379320"`) for futopt and a
  **number** (`17738549`) for stock — the same field, different JSON types
  per product. The official TypeScript interface declares `serial: number`
  for both, which is wrong for futopt; typing it that way made
  `futopt/intraday/quote` fail to decode outright, and would have broken
  futopt's streaming `aggregates` frame too, since it carries the same
  object. Both spellings now normalise to `String` — a serial is an opaque
  identifier, never an operand, and futopt's padding is significant.

  Found by running the sweep against a live environment. Same class of bug
  as 0.7.2/0.7.3: the published type did not match the payload.

- **Symbol path segments are percent-encoded.** Spread contract symbols
  carry a `/` (e.g. `BRFJ6/F7`). Applied to all 19 endpoints that put a
  symbol in the path. The encoder reproduces `encodeURIComponent`'s reserved
  set exactly, so a symbol encodes identically here and in the Node SDK.

  This is correctness-by-spec and protection against any symbol containing
  reserved characters, not the repair of an observed outage.

### Notes

- The official SDKs' 1.5.0 health-check rework (freshness-based detection
  plus a disconnect reason, and the `maxMissedPongs >= 1` clamp) needs no
  counterpart: this SDK has used a single async-native timeout window since
  0.3.0, and has no missed-pong counter to clamp. `health_check`'s module
  docs now carry a mapping table for anyone porting config from Node or
  Python.
- `core/PUBLIC-API.txt` is now a real `cargo public-api` snapshot; it was a
  placeholder, so the public-api CI check could never pass.
- `name` / `previous_close` were dropped from the official futopt quote
  response in 1.5.0 but are retained here as `Option`, so payloads still
  carrying them keep decoding.

## [Rust 0.7.3] - 2026-05-16

Follow-up to 0.7.2: fixes the after-hours session value on two futopt
endpoints.

### Fixed

- **`futopt/intraday/tickers` & `futopt/intraday/products`**:
  `after_hours()` emitted `session=afterhours`, but these two endpoints
  take the **uppercase** `session=AFTERHOURS`. So `.after_hours()` on
  tickers/products appeared to "work" while always yielding an empty list.
  Now emit `AFTERHOURS`. (quote/ticker/candles/trades/volumes correctly keep
  lowercase `afterhours`: the value differs between endpoints.)

### Changed

- `core/examples/prod_smoke`: futopt contract discovery now queries the
  (populated) after-hours tickers list and prefers a `TXF*` contract,
  falling back to the current near-month `TXFF6` (was the long-expired
  `TXFE5`, which 404'd the entire futopt REST+WS sweep).

## [Rust 0.7.2] - 2026-05-16

Decode-correctness patch: response models now match the payloads the
endpoints return. Several endpoints were **completely unusable** before
this fix.

### Fixed

- **`stock/intraday/tickers` & `futopt/intraday/tickers`**: `send()`
  deserialised the body straight into `Vec<Ticker>` / `Vec<FutOptTicker>`,
  but the server wraps the list in an envelope object
  (`{date,type,exchange,data:[…]}`). Every call failed with
  `invalid type: map, expected a sequence`. Now decodes the envelope and
  returns `.data`. **Both endpoints were 100% broken.**
- **`futopt/intraday/products`**: `Product.end_session` was `Option<i32>`
  but the server sends it as the string `"1"`. New `de_opt_i32_flexible`
  deserializer accepts a JSON int, a numeric string, `null`, or `""`.
- **`stock/historical/stats`**: `StatsResponse.change_percent` was a
  required `f64`; the server never sends `changePercent`. Now `Option<f64>`.
- **`stock/technical/{sma,rsi,kdj,macd,bb}`**: responses required
  `type`/`exchange`/`market`/`timeframe`; the server returns none of them. All
  four are now `Option`.
- **`stock/technical/macd`**: data points expected `macd`/`signal`/
  `histogram`; the server sends `macdLine`/`signalLine` and no histogram.
  Renamed via serde; `histogram` is now `Option<f64>`.
- **`stock/technical/kdj`**: `KdjResponse` expected a single `period`;
  the server returns `rPeriod`/`kPeriod`/`dPeriod`. Response fields corrected.

### Added

- `KdjRequestBuilder::r_period` / `k_period` / `d_period` setters. The
  endpoint requires `rPeriod`/`kPeriod`/`dPeriod`; previously only
  `period` could be set, so the endpoint was unreachable (HTTP 400) via
  the SDK.
- `core/examples/prod_smoke` — re-runnable REST+WS decode sweep that
  classifies each probe by `MarketDataError` variant (Schema vs HTTP vs
  param) and emits one JSON record per endpoint.

## [Rust 0.7.1] - 2026-05-16

Refactor-only patch on top of 0.7.0. **Zero public API or behaviour
changes.** Internal cleanup driven by a code-reuse / quality / efficiency
review of the 0.7.0 diff.

### Changed

- Extracted shared `await_auth_response` helper in `websocket::aio::reconnect`.
  Both `WebSocketClient::connect` and the internal `try_connect` reconnect
  path now share a single 22-line auth-frame read loop, removing a copy-paste
  risk where the WebSocket auth protocol could drift between fresh-connect
  and reconnect.
- `metrics_compat::build_drop_counters` now passes `client_id` as
  `&str` (`.as_deref().unwrap_or("")`) instead of a freshly allocated
  `String`, saving one allocation per `WebSocketClient::new`.
- Inlined the `delay_ms` binding into the `tracing_compat::warn!` macro
  call in `try_reconnect` so the `Duration::as_millis()` cast is dropped
  along with the rest of the macro tokens when the `tracing` feature is
  disabled. Also clears a stale `unused_variable` warning under that
  feature combo.

## [Rust 0.7.0] - 2026-05-16

Monitor-readiness followups bundle. **Zero breaking changes.** Five
additive improvements driven by SDK user feedback after 0.6.0
integration: macro hygiene, `WebSocketErrorKind::Http` doc relocation,
multi-client mock, transport-drop intent injection, and an opt-in
`metrics` crate integration. See `MIGRATION-0.7.md` for the opt-in
patterns; existing 0.6.0 code compiles unchanged.

### Added

- **Optional `metrics` feature** (`features = ["metrics"]`). When
  enabled, `WebSocketClient::new` registers
  `fugle_marketdata_ws_messages_dropped_total` and
  `fugle_marketdata_ws_events_dropped_total` counters on the active
  `metrics::Recorder`, both labelled with `endpoint` (URL host) and
  `client_id`. Polling getters remain authoritative; the integration
  mirrors. Off by default — no transitive cost without the feature.
- **`ConnectionConfig::client_id(...)` builder field** —
  caller-supplied low-cardinality identifier used as a metric label.
  64-byte cap with `tracing::warn!` on truncation. New `client_id() ->
  Option<&str>` accessor.
- **`MockWsServer::start_with_capacity(n)`** + per-client targeting via
  `inject_frame_for(idx, …)`, `next_subscribe_id_for(idx, …)`,
  `close_for(idx, code, reason)`. New convenience `aio_pair_n(n)`. The
  bare `inject_frame` / `next_subscribe_id` / `close` panic on
  multi-client mocks with a message naming the `_for` alternative.
- **`MockWsServer::drop_transport(...)`** + `drop_transport_for(idx)` —
  closes the underlying TCP socket without sending a Close frame,
  forcing `DisconnectIntent::Network` on the client side. Idempotent.
- **`metrics_compat::DropCounter`** internal wrapper around
  `Arc<AtomicU64>` + optional `metrics::Counter`. Single bump path
  guarantees the polling-getter atomic and the `metrics` recorder stay
  in lock-step.
- **`core/PUBLIC-API.txt` snapshot** + `core/tests/public_api_snapshot.rs`
  (ignored by default; CI runs explicitly) + new
  `.github/workflows/public-api.yml` job filtered on `core/src/lib.rs`,
  `core/src/tracing_compat.rs`, `core/Cargo.toml`. Acknowledge
  intentional surface changes in `core/PUBLIC-API.md`.

### Changed

- **`WebSocketErrorKind::Http(u16)` doc-comment** now contains the full
  status-code → `ErrorKind` / `is_retryable()` mapping table.
  `MarketDataError::source_kind`'s rustdoc cross-references the
  variant. A `#[cfg(test)]` consistency assertion in `core/src/errors.rs`
  exercises representative status codes against both methods so
  doc-vs-impl drift fails CI.
- **`tracing_compat` module-level rustdoc** explains why
  `__tracing_noop` is exported at crate root via `#[macro_export]` and
  reaffirms it is internal-only (carries `#[doc(hidden)]`).

### Documentation

- **`MIGRATION-0.7.md`** — opt-in patterns for the four feature
  additions plus the REST + WebSocket dual-host pattern (already
  supported in 0.6.0; 0.7.0 makes it discoverable). Uses
  `your-ws-host.example.com` as the placeholder host name; never
  references internal-only hostnames.
- **`core/README.md`** — new "Feature flags" table covering
  `tokio-comp` / `tracing` / `test-utils` / `metrics`. New "Independent
  endpoints" paragraph in "Which constructor should I use?" cross-
  referencing `MIGRATION-0.7.md`.

### Origin

Five-point feedback list from 0.6.0 SDK consumer reviews
(2026-05-15…16):

1. `tracing_compat` macro hygiene clarification.
2. `WebSocketErrorKind::Http` mapping table relocation.
3. `MockWsServer` multi-client support for monitor's dual-probe topology.
4. `MockWsServer` `DisconnectIntent::Network` injection for incident-
   classifier testing.
5. `metrics` ecosystem integration so consumers don't hand-roll
   `gauge.set(client.messages_dropped_total())` boilerplate.

## [Rust 0.6.0] - 2026-05-15

Minor-version pass: `WebSocketError` structured-kind split, `MockWsServer`
test utility, and an OpenAI-aligned `WebSocketFactory::base_url` semantic
shift. See `MIGRATION-0.6.md` for the full migration recipe.

### Breaking — SILENT (no compile error; behaviour changes)

- **`WebSocketFactory::base_url(...)` now expects the full URL prefix
  including the API version segment.** Pre-0.6.0 the factory silently
  injected `/v1.0`; 0.6.0 does not. Code that worked in 0.5.x compiles
  against 0.6.0 but produces a 404 on first connect because the URL
  lacks `/v1.0`. Aligns with OpenAI / Stripe / AWS / Anthropic SDK
  conventions. **READ `MIGRATION-0.6.md` §1 BEFORE UPGRADING IN PRODUCTION.**

### Breaking — type-level (compile error)

- **`MarketDataError::WebSocketError` reshape**:
  `{ msg: String }` → `{ kind: WebSocketErrorKind, msg: String }`. Pattern
  matches need the new `kind` field (or use `..`).
- **`is_retryable()` retry verdict refined.**
  Protocol violations (`Protocol`, `Capacity`, `Utf8`) and TLS failures
  are now **non-retryable** — they were retryable in 0.5.x. Migration
  table in `MIGRATION-0.6.md` §2.
- **`From<tungstenite::Error>` no longer routes to `ConnectionError` /
  `AuthError` for WebSocket transport failures.** Every upstream variant
  produces a `MarketDataError::WebSocketError { kind, msg }`.

### Added

- **`WebSocketErrorKind` enum** (`#[non_exhaustive]`): `Protocol`,
  `Capacity`, `Utf8`, `Tls`, `Io`, `Http(u16)`, `Other`. Re-exported at
  crate root.
- **`MarketDataError::source_kind()` mapping refined** to honour
  `WebSocketErrorKind` — `Io` → `Network`, `Tls` → `Auth`,
  `Http(429)` → `RateLimit`, etc.
- **`core::testing::MockWsServer`** behind `features = ["test-utils"]`.
  In-process WebSocket server with subscribe-ACK echo, frame injection,
  and server-initiated close. `aio_pair()` convenience constructor pairs
  it with a pre-configured async client. Replaces hand-rolled echo
  servers in monitor / py / js / uniffi test suites.
- **`test-utils` cargo feature** (off by default; pulls `tokio-comp`
  transitively).
- **`tests/mock_server_smoke.rs`** — 5-scenario smoke test catching
  drift between the mock's subscribe protocol and production
  `protocol.rs`.

### Internal

- `core/src/websocket/factory.rs`: `endpoint_for(kind)` now reads from
  `urls::STOCK_WS` / `urls::FUTOPT_WS` directly on the no-override path;
  appends only `/{kind}/streaming` on the override path.
- `uniffi/src/errors.rs`: shadow `WebSocketError { msg }` retained for
  FFI ABI stability; conversion at boundary stringifies `kind` into `msg`.

## [Rust 0.5.1] - 2026-05-15

Polish pass between 0.5.0 (databento patterns) and 0.6.0 (WebSocketError
split + mock server). All changes are additive or doc-only; no API
removals.

### Added

- **`MarketDataError::source_kind() -> ErrorKind`** — coarse-grained
  classification helper returning one of `Network`, `Protocol`, `Auth`,
  `RateLimit`, or `Client`. Lets monitor / downstream code branch on
  failure category without pattern-matching every variant.
- **`ErrorKind` enum** — `#[non_exhaustive]`, re-exported at the crate
  root. Includes a dedicated `RateLimit` variant for HTTP 429 so the
  incident-response action ("reduce request volume") doesn't get mixed
  with `Network` failures ("retry with backoff").
- **`events_dropped_total() -> u64`** on both sync and async
  `WebSocketClient`. Mirrors `messages_dropped_total()` for the
  lifecycle event channel; increments when the bounded channel drops
  events under the drop-newest backpressure policy.

### Documentation

- **`Symbols::normalized` case-sensitivity policy** is now explicit in
  the module rustdoc: dedup is **byte-for-byte case-sensitive**.
  `"TXFB6"` and `"txfb6"` are distinct subscriptions, matching the
  TWSE / Fugle wire contract.
- **"Which constructor should I use?"** section in `core/README.md`
  pinning the idiomatic choice for the four construction paths
  (`bon` builder, positional `new(...)`, typestate factory,
  convenience constructors).
- **Stability promise** sections on
  `ReconnectionConfig::disabled()`,
  `RetryPolicy::conservative()`, and `RetryPolicy::aggressive()`.
  These functions are FFI-load-bearing and will be preserved across
  every `0.x` release.

### Internal

- `emit_event` now takes a `&Arc<AtomicU64>` drop counter; 56 call
  sites updated. `dispatch_messages`, `try_reconnect`, `try_connect`,
  and `run_writer_task` carry the counter through to the saturation
  point.

## [Rust 0.5.0] - 2026-05-15

Minor-version pass adopting three patterns observed in databento-rs:
`Symbols` rename + dedup contract, typestate `WebSocketFactory`, and
`bon::Builder` derives on `RetryPolicy`, `ReconnectionConfig`, and
`SubscribeRequest`. See `MIGRATION-0.5.md` for the full migration
guide.

### Breaking

- **`SymbolSpec` renamed to `Symbols`** and moved out of
  `models/subscription.rs` into a dedicated `models/symbols.rs`. All
  nine existing `From` impls retarget the renamed type. Mechanical
  migration: `sed -i '' 's/SymbolSpec/Symbols/g'` over downstream
  sources.
- **Subscription dispatch deduplicates symbols.**
  `SubscribeRequest::with_symbols`, `StockSubscription::new`, and
  `FutOptSubscription::new` now run their input through
  `Symbols::normalized()` (trim whitespace, drop empty, dedup
  preserving insertion order, collapse `Many` of length 1 to `Single`)
  before producing the request. Duplicate symbols that previously
  produced two server ACKs now collapse to one subscription.
- **`WebSocketFactory` is typestate-enforced.**
  `WebSocketFactory::new(auth)` becomes
  `WebSocketFactory::new().auth(auth)`. Calling `.stock()` / `.futopt()`
  before `.auth(...)` is now a compile-time error
  (`compile_fail` doctests guard the contract).
- **`ReconnectionConfig::with_max_attempts` / `with_initial_delay` /
  `with_max_delay` removed.** These fallible chainable validators are
  superseded by the unvalidated `ReconnectionConfig::builder()` (bon)
  and the existing validating `ReconnectionConfig::new(...)`
  positional constructor.

### Added

- **`Symbols::normalized()`, `len()`, `is_empty()`, `iter()`,
  `chunked(n)`** helpers on the renamed enum.
- **`SUBSCRIPTION_BATCH_LIMIT: Option<usize>`** const (currently `None`)
  in `models::symbols`, reserved for a future server-documented
  per-frame limit. Downstream code can branch on the constant without
  another version bump.
- **`bon::Builder` derives** on `RetryPolicy`, `ReconnectionConfig`,
  and `SubscribeRequest`. `bon` adds `maybe_*` setters for `Option<T>`
  fields. Existing constructors (`new`, `with_symbols`, presets) are
  preserved.

### Internal

- Adopted `bon = "3"` as a runtime dependency for builder generation.
- `ConnectionConfig` intentionally retains its hand-rolled builder so
  the `assert!`-based zero-capacity-buffer validation contract from
  the `websocket-config` spec is preserved.

## [Rust 0.4.1] - 2026-05-15

Documentation-policy and publish-readiness pass. No runtime changes; no
breaking API changes.

### Added

- **Declared MSRV: `rust-version = "1.82"`** in `core/Cargo.toml`. New
  `rust-core-msrv` CI job builds with Rust 1.82 to guard the contract.
- **Strict documentation lints** at crate root: `#![deny(missing_docs,
  rustdoc::broken_intra_doc_links, clippy::missing_errors_doc)]`.
  Backfilled doc comments and `# Errors` sections across the public API.
- **README is now the crate-level rustdoc** via
  `#![doc = include_str!("../README.md")]`. README code blocks tagged
  `rust,ignore` so doctests stay green.
- **`docs.rs` renders all features with feature badges.**
  `[package.metadata.docs.rs]` switched to `all-features = true` plus
  `--cfg docsrs`; `aio` and other `tokio-comp`/`tracing`-gated items
  carry `#[cfg_attr(docsrs, doc(cfg(...)))]`.
- **`check-cfg` declaration** for the `python` and `js` feature flags
  used by the FFI binding crates, silencing the `unexpected_cfgs` warnings
  that previously polluted `cargo build`/`cargo doc` output.

### Internal

- Auto-fixed 21 `elided_named_lifetimes` warnings via `cargo fix`.
- Tagged `aio::WebSocketClient::send_text` as `#[allow(dead_code)]` with
  a `reason` (kept for future direct-frame test harness).

## [Rust 0.4.0] - TBD

Production-readiness pass driven by the `monitor` integration: opt-in
`tracing`, secret-redacting `Debug`, sane reconnect default, REST retry
policy, multi-connection event labels, graceful shutdown drain, JS-style
WebSocket factory, and the removal of a small set of legacy constructors.
See `MIGRATION-0.4.md` for the full migration guide.

### Breaking

- **`ConnectionEvent::Disconnected` gains `intent: DisconnectIntent { Client, Server, Network }`.**
  `ConnectionState::Closed` mirrors the same `intent` field. Other
  `ConnectionEvent` variants are unchanged. Pattern matches on
  `Disconnected` need `..` or explicit `intent` destructuring.
- **`ReconnectionConfig::default().enabled` flipped `false` → `true`.**
  Rust callers on the `WebSocketClient::new(config)` happy path get
  auto-reconnect by default. Bindings explicitly call
  `ReconnectionConfig::disabled()` at the FFI boundary so end-user
  behavior is preserved (workspace-level CI gate in
  `core/tests/reconnect_default.rs`).
- **`Auth` and `ConnectionConfig` `Debug` redacted.** `Auth::ApiKey(***)`
  etc. instead of the raw token. `ConnectionConfig::url`'s sensitive
  query parameters (`token`, `key`, `apikey`, `api_key`, `secret`,
  `password` — case insensitive) are masked. Logs and `tracing` output
  now safe by default.
- **`SubscribeRequest::{trades, candles, books, aggregates}` removed.**
  Use `SubscribeRequest::new(Channel::*, symbol)`. Zero non-test callers
  in the workspace.
- **`disconnect()` is now a graceful drain, not fire-and-forget.**
  Default 5 s drain timeout sends Close, awaits peer Close ack, then
  force-closes on timeout. Use
  `WebSocketClient::shutdown_with_timeout(Duration)` for a custom
  budget; `Duration::ZERO` matches the old fire-and-forget behavior.

### Added

- **Opt-in `tracing` feature** (`features = ["tracing"]`). Hot-path
  `debug!` for received frames, lifecycle `info!`/`warn!` for
  connect/auth/reconnect/heartbeat, `error!` for runtime-init / close-
  frame failures. `#[tracing::instrument]` spans named
  `ws.connect` / `ws.subscribe` / `ws.unsubscribe` / `ws.disconnect`
  on cold path only — zero overhead on the per-frame dispatch loop.
  Replaces 3 of 5 `eprintln!` sites; the 2 panic-boundary sites stay as
  `eprintln!` so they survive subscriber teardown.
- **`RestClient::with_retry(RetryPolicy)`** — opt-in exponential backoff
  with uniform jitter. `RetryPolicy::conservative()` (3 attempts, 100 ms
  initial, 2 s ceiling) and `RetryPolicy::aggressive()` (5/250 ms/10 s)
  presets. Retries only errors classified by
  `MarketDataError::is_retryable()`.
- **`Auth::from_env()`** — probes `FUGLE_API_KEY` →
  `FUGLE_BEARER_TOKEN` → `FUGLE_SDK_TOKEN`, treats empty string as
  unset.
- **`WebSocketFactory`** — JS / Python SDK-equivalent factory taking one
  auth + optional shared base URL. `.stock()` / `.futopt()` return
  `ConnectionConfigBuilder` for further chaining. Mirrors
  `fugle-marketdata-node/src/websocket/factory.ts` shape.
- **`pub mod urls`** — centralized endpoint constants. Full canonical
  endpoints (`STOCK_WS`, `FUTOPT_WS`, `REST_BASE`) plus host roots and
  version (`WS_BASE_ROOT`, `REST_BASE_ROOT`, `API_VERSION`) for
  composing custom URLs.
- **Configurable channel buffers** — `ConnectionConfig::builder()`
  exposes `message_buffer(usize)` and `event_buffer(usize)`. Default
  `message_buffer` bumped 1024 → 4096 to give multi-symbol consumers
  ~2 s of headroom at TWSE 9:00 open burst (~2000 msg/s);
  `event_buffer` stays at 1024.
- **`messages_dropped_total()` counter** — monotonic `AtomicU64` on each
  client, incremented when the inbound message channel saturates and a
  frame is dropped (drop-newest). Paired with `tracing::warn!` per
  drop.
- **`is_subscribed(&Channel, &str)` + `subscription_count()`** on both
  sync and async clients.
- **`shutdown_with_timeout(Duration)`** + `DEFAULT_SHUTDOWN_TIMEOUT`
  const on both clients (5 s default).

### Internal

- `ConnectionEvent` saturation drop signal moved from `eprintln!` to
  `tracing::warn!` (gated, no-op when feature off).
- Sync `owner_thread` shutdown path now drains write queue → sends
  Close → awaits peer Close ack within `CLOSE_ACK_DEADLINE` (2 s).
  Supervisor exit signaled via mpsc one-shot so `shutdown_with_timeout`
  can bound its wait without `JoinHandle::join_timeout` (which std
  lacks).
- Async dispatch task short-circuits its reconnect loop via a new
  `shutdown_requested: AtomicBool` flag so `disconnect()` cannot race
  the auto-reconnect path.

### Migration

See `MIGRATION-0.4.md` at the repo root.

## [Rust 0.3.0] - TBD

Third Rust crate release — **sync-default `WebSocketClient` with optional
tokio runtime**, following the redis-rs `tokio-comp` pattern. REST already
ran on `ureq` (sync); WebSocket joins it as the default surface. Consumers
that need the async client opt in via a feature flag.

### Breaking — default `WebSocketClient` is now sync

```rust
// 0.2
let client = WebSocketClient::new(config);
client.connect().await?;
client.subscribe(StockSubscription::new(Channel::Trades, "2330")).await?;

// 0.3 (default, no tokio)
let client = WebSocketClient::new(config);
client.connect()?;
client.subscribe(StockSubscription::new(Channel::Trades, "2330"))?;

// 0.3 (async, requires `features = ["tokio-comp"]`)
use fugle_marketdata::aio::WebSocketClient;
let client = WebSocketClient::new(config);
client.connect().await?;
client.subscribe(StockSubscription::new(Channel::Trades, "2330")).await?;
```

`.await` on `connect()`/`subscribe()`/etc. is a compile error after the
upgrade — that's the migration signal. Names and arguments are identical
between the two clients (redis-rs convention).

### New — `tokio-comp` feature

```toml
[features]
default = []
tokio-comp = ["dep:tokio", "dep:tokio-tungstenite", "dep:futures-util"]
```

- `fugle-marketdata` and `fugle-marketdata-core` both expose `tokio-comp`.
- Sync consumers compile with **zero tokio** in `Cargo.lock` (~80 fewer
  transitive crates, ~30-40s faster cold build, ~600-900KB lighter binary).
- Async consumers see no change in dep graph: `tokio-tungstenite 0.29`
  already depends on the same `tungstenite 0.29` that the sync path uses.

### Moved — async API under `aio::`

| 0.2 path | 0.3 path |
|---|---|
| `marketdata_core::WebSocketClient` (async) | `marketdata_core::aio::WebSocketClient` |
| `marketdata_core::AsyncRuntime` | `marketdata_core::aio::AsyncRuntime` (gated) |
| `fugle_marketdata::WebSocketClient` (async) | `fugle_marketdata::aio::WebSocketClient` |

### Removed — redundant async wrappers

- `state_async()` — drop; the sync `state()` reads the same `RwLock`.
- `is_closed()` (async) — folded into the sync `is_closed()`. The 0.2
  `is_closed_sync()` rename intermediate is gone; just use `is_closed()`.
- `message_stream()` — only available on `aio::WebSocketClient` (returns
  `tokio::sync::mpsc::Receiver`). Sync callers use `messages()`.

### Internal refactors (no behavior change)

- New `core/src/websocket/protocol.rs`: framing/parsing helpers shared
  between sync + async paths (wraps existing `WebSocketRequest::{auth,
  subscribe, unsubscribe}` model constructors).
- New `core/src/websocket/connection_event.rs`: runtime-free
  `ConnectionState`, `ConnectionEvent`, `emit_event`.
- New `core/src/websocket/sync/`: blocking client backed by `tungstenite`
  and `std::thread`. Single owner thread per connection with a bounded
  outbound queue (`sync_channel(64)`) and `set_read_timeout`-based
  polling. Supervisor handles automatic reconnect with exponential
  backoff matching the async path.
- `core/src/runtime.rs` moved to `core/src/websocket/aio/runtime.rs`
  (only consumed by FFI bindings; gated behind `tokio-comp`).

### FFI bindings

Python / Node.js / UniFFI / Tauri all enable `tokio-comp` on their
`marketdata-core` workspace dep and import
`marketdata_core::aio::WebSocketClient` explicitly. No FFI surface
change.

Per-binding sync-vs-async evaluation completed in
[docs/FFI-BINDING-RUNTIME-DECISION.md](docs/FFI-BINDING-RUNTIME-DECISION.md):
**all four bindings keep `tokio-comp`** because each maps its target
language's idiomatic async surface (Python `await`, Node `Promise`,
UniFFI `suspend fun` / Swift async, Tauri's tokio runtime) onto the
async client. Sync core remains the canonical entry point for
third-party Rust applications that don't want a runtime imposed.

## [Rust 0.2.0] - TBD

Second Rust crate release — clean-slate subscribe/unsubscribe API and
async-friendly channel surface.

### Breaking — `WebSocketClient` subscribe/unsubscribe API

Seven older methods are removed without a deprecation cycle (0.1.0 was
published 2026-05-15 with zero downstream usage):

- `subscribe(req: SubscribeRequest)`
- `subscribe_channel(sub: StockSubscription)`
- `subscribe_symbols(channel, &[&str], odd_lot)`
- `subscribe_futopt_channel(sub: FutOptSubscription)`
- `unsubscribe(key: &str)`
- `unsubscribe_channel(sub: &StockSubscription)`
- `unsubscribe_futopt_channel(sub: &FutOptSubscription)`
- `unsubscribe_by_id(id: &str)`

Replaced by three methods:

- `subscribe(StockSubscription)` — stock channels
- `subscribe_futopt(FutOptSubscription)` — FutOpt channels
- `unsubscribe(impl IntoIterator<Item = impl Into<String>>)` — single id or batch

`StockSubscription` / `FutOptSubscription` schema changes from `symbol: String`
to `symbols: SymbolSpec`. `StockSubscription::new(channel, symbols)` accepts
`&str`, `String`, `Vec<String>`, array literals (`["A", "B"]`), and slices via
`impl Into<SymbolSpec>`.

`SubscribeRequest` is no longer re-exported from `marketdata_core` — it's an
internal wire type. User code should not construct it directly.

### Added — true batch subscribe / unsubscribe

`StockSubscription::new(Channel::Trades, vec!["A", "B", "C"])` sends one frame
with `{"symbols": ["A","B","C"]}`, gets one ACK array back, and registers N
internal rows in `SubscriptionManager` (one local key per symbol). Previously
each symbol was a separate frame — the Fugle server natively handles
both wire shapes so the batch path is a real 1-frame-in / 1-ACK-out
round-trip, not an N-frame loop.

### Added — async-friendly receive APIs

- `WebSocketClient::message_stream() -> tokio::sync::mpsc::Receiver<WebSocketMessage>`
  for pure-async Rust consumers. Avoids the std-mpsc bridge hop that `messages()`
  incurs.

Internal `message_tx` switches to `tokio::sync::mpsc::channel(1024)`. The
existing `messages()` API stays backward-compatible — first call lazily spawns
a bridge task that drains the tokio channel into a std mpsc for FFI bindings.

`messages()` and `message_stream()` are **mutually exclusive** — each takes
the receiver; calling the other afterwards panics.

### Changed — event channel bounded with drop semantics

`event_tx` switches from `std::sync::mpsc::channel()` (unbounded) to
`std::sync::mpsc::sync_channel(1024)`. All event emission goes through the new
internal `emit_event` helper which uses `try_send` and logs a stderr warning
on saturation. Saturation drops the **new** event (drop-newest) — drop-oldest
would require receiver-side access from the sender, which the
`Arc<Mutex<Receiver>>` public API does not expose without breaking callers.

### Binding changes

- **py / js**: external API unchanged (`subscribe({symbol|symbols})` and
  `unsubscribe({id|ids})` dicts still accepted). Internally the per-symbol
  loop is replaced by a single batch call to core, so the wire now sends
  one frame per `subscribe([...])` call instead of N.
- **UniFFI** (Java / Go / C#): unchanged in this release — UDL cannot express
  the generic `IntoIterator` signature. A dedicated batch surface
  (`subscribe_single` / `subscribe_many`) is planned for 0.3.0.

## [Rust 0.1.0] - 2026-05-15

Initial public release of the Rust SDK on crates.io. Two crates ship together:

- `fugle-marketdata-core` — internal kernel (also used by Python / Node.js /
  Java / Go / C# bindings via FFI)
- `fugle-marketdata` — user-facing facade; depend on this from your
  `Cargo.toml`

The Rust crate publishes on an independent 0.x track so the Rust API can
stabilize without being yoked to the unified 3.x release cadence for the
language-binding family. Once the public surface is judged stable, the crate
will graduate to 1.0.

All behavioral changes listed under [3.0.0] (especially the WebSocket
read-site liveness rework) apply equally to this release; the version split
is purely about release-cadence independence, not feature delta.

## [3.0.0] - TBD

Major release for the binding ecosystem — Python, Node.js, Java, Go, and C#
bindings bump together. The Rust crate publishes separately at 0.1.0 (see
above), sharing the same underlying core kernel.

### WebSocket connection liveness — read-site timeout (BREAKING)

The background activity-timer task is replaced with a `tokio::time::timeout`
wrapped at the WebSocket read site inside `dispatch_messages`. No more polling
task, no atomic timestamps, no `pause`/`resume` choreography during reconnect.
Detection latency improves from up to 90s (3 × 30s heartbeats missed) to the
configured `heartbeat_timeout` (default 35s).

#### Breaking

- `HealthCheckConfig` collapsed `interval` + `max_missed_pongs` into a single
  `heartbeat_timeout: Duration` field. Use
  `HealthCheckConfig::with_timeout(Duration::from_secs(35))?` to construct,
  or `HealthCheckConfig::default()` for the new 35s default.
- `HealthCheckConfig::enabled` default changed from `false` to `true`. Restore
  previous opt-out behaviour with `HealthCheckConfig::disabled()`.
- Removed the `HealthCheck` runtime struct (was `pub` but only used internally).
  All `touch` / `pause` / `resume` / `stop` / `spawn_check_task` / `ping`
  methods are gone — the read-site timeout doesn't need them.
- Removed constants `DEFAULT_HEALTH_CHECK_INTERVAL_MS`,
  `DEFAULT_HEALTH_CHECK_MAX_MISSED_PONGS`, `MIN_HEALTH_CHECK_INTERVAL_MS`.
  Replaced by `DEFAULT_HEARTBEAT_TIMEOUT_MS = 35_000` and
  `MIN_HEARTBEAT_TIMEOUT_MS = 5_000`.
- Binding-layer field renames (PyO3 / napi / UniFFI):
  - PyO3: `HealthCheckConfig.ping_interval` + `max_missed_pongs` →
    `heartbeat_timeout_ms`
  - napi: `HealthCheckOptions.ping_interval` + `max_missed_pongs` →
    `heartbeat_timeout_ms`
  - UniFFI: `HealthCheckConfigRecord.interval_ms` + `max_missed_pongs` →
    `heartbeat_timeout_ms`

#### Added

- `MarketDataError::HeartbeatTimeout { elapsed: Duration }` — first-class
  error variant for liveness timeout (error code 3003). PyO3 binding routes
  to the existing `TimeoutError` Python exception; UniFFI binding routes to
  the existing UniFFI `TimeoutError` variant.
- `ConnectionEvent::HeartbeatTimeout { elapsed: Duration }` — distinguishes
  "we stopped hearing from the server" from a server-initiated `Disconnected`
  close frame. Bindings reuse the existing disconnect callback path with a
  synthesized reason string for now; a dedicated `on_heartbeat_timeout`
  callback can be added in a follow-up if user code needs to discriminate.
- `AuthRequest.heartbeat_interval_ms` — wire-only optional field
  (`heartbeatIntervalMs` in JSON) for future client-requested heartbeat
  interval negotiation. Not exposed via builder method until server-side
  honoring lands.

#### Changed

- WebSocket dispatch loop now uses `tokio::time::timeout(heartbeat_timeout,
  ws_read.next())` at the read site, replacing the background polling task.
- `WebSocketClient` storage shifts from `Arc<HealthCheck>` to
  `HealthCheckConfig` (plain owned value).

### Python (fugle-marketdata on PyPI)

Drop-in successor to the pure-Python `fugle-marketdata` 2.4.1 maintained at
[fugle-dev/fugle-marketdata-python](https://github.com/fugle-dev/fugle-marketdata-python).
`pip install -U fugle-marketdata` brings you to this Rust-based rewrite.

#### Changed (BREAKING)

- Import path renamed from `marketdata_py` to `fugle_marketdata`, matching
  the 2.4.1 convention. A `marketdata_py` shim emits `DeprecationWarning`
  and re-exports for one release; it will be removed in 3.1.0.
- Exceptions now anchored at `fugle_marketdata.*` (previously
  `marketdata_py.*`). Affects traceback display and pickling.

#### Added

- Version aligned with official 2.x series — this is the 3.0 major.

### Node.js / Java / C# / Go

All bindings bump from 0.3.x to 3.0.0 to share a unified SDK version across
the workspace. No API changes in this version beyond the Python-specific
rename above.

## [0.3.0] - 2026-02-16

### Added

- Options object constructor for all language bindings (Python kwargs-only, Node.js options object, Java builder, Go functional options, C# options pattern)
- ReconnectConfig/ReconnectionConfig exposure for WebSocket auto-reconnect control (max_attempts, initial_delay_ms, max_delay_ms)
- HealthCheckConfig/HealthCheckOptions exposure for WebSocket health check control (enabled, interval_ms, max_missed_pongs)
- Exactly-one-auth validation at construction time (Python ValueError, Node.js Error, Java FugleException, Go error, C# ArgumentException)
- Configuration validation at construction time with descriptive error messages
- Java builder pattern for client and config classes
- Go functional options pattern (WithApiKey, WithBearerToken, WithSdkToken)
- C# options pattern with nullable properties
- Configuration constants exported from core (DEFAULT_*, MIN_* constants for binding layers)

### Changed

- **BREAKING**: Python constructors now require kwargs-only parameters (`RestClient(api_key=)`, not `RestClient("key")`)
- **BREAKING**: Node.js constructors now require options object (`new RestClient({ apiKey })`, not `new RestClient('key')`)
- **BREAKING**: Java constructors now require builder pattern (`FugleRestClient.builder().apiKey().build()`)
- **BREAKING**: Go constructors now require functional options (`NewFugleRestClient(WithApiKey("key"))`)
- **BREAKING**: C# constructors now require options classes (`new RestClient(new RestClientOptions { ApiKey = "key" })`)
- Health check default changed from `true` to `false` (aligned with official SDKs)
- ReconnectConfig field rename: `max_retries` → `max_attempts`, `base_delay_ms` → `initial_delay_ms`

### Deprecated

- Python: Positional string constructors (`RestClient("key")`, removed in v0.4.0)
- Python: Static methods `.with_bearer_token()` and `.with_sdk_token()` (removed in v0.4.0)
- Node.js: String constructors (`new RestClient('key')`, removed in v0.4.0)

## [0.2.0] - 2026-01-31

### Added

- Multi-language SDK support (Python, Node.js, C#, Java, Go)
- Complete REST API coverage (26+ endpoints across stock and futures/options)
  - Stock intraday: quote, ticker, candles, trades, volumes
  - Stock historical: candles, stats
  - Stock snapshot: quotes, movers, actives
  - Stock technical: SMA, RSI, KDJ, MACD, Bollinger Bands
  - Stock corporate actions: capital changes, dividends, listing applicants
  - FutOpt intraday: quote, ticker, candles, trades, volumes, products
  - FutOpt historical: candles, daily
- WebSocket streaming with automatic reconnection and exponential backoff
- WebSocket health check monitoring (ping-pong)
- Async support for all language bindings
  - Python: async/await with asyncio
  - Node.js: Promise-based API
  - C#: Task-based async
  - Java: CompletableFuture
  - Go: goroutines and channels
- Type definitions
  - TypeScript: Full .d.ts definitions for Node.js
  - Python: PEP 484 type stubs (.pyi files)
- Error handling with consistent error codes across all languages
- Three authentication methods: API key, bearer token, SDK token
- FFI bindings via PyO3 (Python), napi-rs (Node.js), UniFFI (Java/Go/C#)

[unreleased]: https://github.com/yourusername/fugle-marketdata-sdk/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/yourusername/fugle-marketdata-sdk/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/yourusername/fugle-marketdata-sdk/releases/tag/v0.2.0
