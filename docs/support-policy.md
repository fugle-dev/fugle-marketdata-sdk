# Support Policy

Which runtimes and platforms the SDK supports, how that changes over time,
and how long the legacy SDKs are maintained. For reporting a vulnerability,
see [SECURITY.md](../SECURITY.md).

## Compatibility

3.x follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
Python, Node.js, C#, Go and Rust share one version number, so a breaking
change in any one of them raises the major version of all of them. C# and Go
start at 3.0; they have no 1.x or 2.x releases. Release candidates are not
covered.

### What is covered

- **Python** (`fugle-marketdata`) and **Node.js** (`@fugle/marketdata`): the
  documented public API and the shipped type declarations.
- **C#** and **Go**: the hand-written wrapper, plus the
  [generated types](#generated-types-covered-in-c-and-go) you cannot use the
  wrapper without.
- **Rust**: the public items of the `fugle-marketdata` crate.
- **Error codes**: the numeric `code` values, which never change once
  released, and the error fields and `source_kind` values in the
  [error reference](errors.md).

### What is not covered

These may change in any release:

- All other code UniFFI generates for Go, including the low-level constructors
  and TLS factories the [Go README](../bindings/go/README.md) describes. In C#
  that code is internal, so you cannot use it.
- The `fugle-marketdata-core` crate. Depend on `fugle-marketdata` instead.
- Rust items marked `#[doc(hidden)]`, which are for internal use.
- The text of error and log messages. Branch on `code` or `source_kind`.
- The contents of server responses, including fields the Fugle API adds.
- C++, which is experimental. When it becomes stable, the promise will cover
  the `fugle::marketdata` names of `fugle_marketdata.hpp`, not the generated
  `marketdata_uniffi`.
- Java, which is not published yet.

### What counts as compatible

Compatible means that source code written against an earlier 3.x release
still builds and works after you rebuild it. Binary compatibility between
releases is not promised. A minor release may:

- add an optional parameter or an option;
- add an optional field to a parameter, options or result type. In Go, write
  struct literals with field names; in C#, do not construct or deconstruct
  the generated records by position;
- add a value to an enum, including a new error code or `source_kind`. Handle
  unknown values, for example with a `default` branch;
- change a default value, or lower the minimum a setting accepts. Raising a
  minimum is a breaking change, since a setting that worked would be rejected.

Adding a method to an interface you implement, such as the C#
`IWebSocketListener` or the Go `WebSocketListener`, is a breaking change.
Raising a minimum runtime or toolchain version follows
[Raising a minimum version](#raising-a-minimum-version) and does not by itself
raise the major version.

### Generated types covered in C# and Go

The covered part of each type is its public properties or fields, its enum
values, and, for the Go client types, their methods, `Destroy()` included.
Not covered: the `…Sync` methods of the Go REST clients, which do the same as
the `Get…` methods (use those), and the other functions and helpers UniFFI
adds to these types for its own use.

**C#** (namespace `FugleMarketData`):

- WebSocket events and state: `StreamMessage`, `ErrorInfo`,
  `ErrorSourceKind`, `DisconnectInfo`, `DisconnectIntent`.
- Errors: `MarketDataException` and its nested classes `ConnectionException`,
  `AuthException`, `RateLimitException`, `InvalidSymbol`, `ParseException`,
  `TimeoutException`, `WebSocketException`, `ClientClosed`, `ConfigException`,
  `ApiException` and `Other`.

**Go** (module `github.com/fugle-dev/fugle-marketdata-go/v3`):

- REST clients, from `NewFugleRestClient`: `RestClient`, `StockClient`,
  `StockIntradayClient`, `StockHistoricalClient`, `StockSnapshotClient`,
  `StockTechnicalClient`, `StockCorporateActionsClient`,
  `StockOwnershipClient`, `FutOptClient`, `FutOptIntradayClient` and
  `FutOptHistoricalClient`.
- REST parameters: `OddLotParams`, `StockCandlesParams`, `StockTradesParams`,
  `StockTickersParams`, `StockHistoricalCandlesParams`, `SnapshotParams`,
  `MoversParams`, `TechnicalParams`, `CorporateActionsParams`,
  `OwnershipParams`, `AfterHoursParams`, `FutOptProductsParams`,
  `FutOptTickersParams`, `FutOptCandlesParams`, `FutOptTradesParams`,
  `FutOptDailyParams` and `FutOptHistoricalCandlesParams`.
- WebSocket: `WebSocketListener`, `StreamMessage`, `DisconnectInfo`,
  `DisconnectIntent` (and its constants), `WebSocketEndpoint` (and its
  constants) and `CredentialsRecord`.
- Errors: `ErrorInfo`, `ErrorSourceKind` (and its constants),
  `MarketDataError`, its variants `MarketDataErrorConnectionError`,
  `MarketDataErrorAuthError`, `MarketDataErrorRateLimitError`,
  `MarketDataErrorInvalidSymbol`, `MarketDataErrorParseError`,
  `MarketDataErrorTimeoutError`, `MarketDataErrorWebSocketError`,
  `MarketDataErrorClientClosed`, `MarketDataErrorConfigError`,
  `MarketDataErrorApiError` and `MarketDataErrorOther`, and the matching
  `ErrMarketDataError…` values for `errors.Is`.

## Runtimes

The minimum versions come from each package's own metadata, which is what
package managers enforce.

| Language | Minimum | Declared in |
|---|---|---|
| Python | 3.8 | `requires-python` in [`py/pyproject.toml`](../py/pyproject.toml) |
| Node.js | 18 | `engines.node` in [`js/package.json`](../js/package.json) |
| C# | .NET Standard 2.0 (targets `netstandard2.0`, `net8.0`, `net10.0`; .NET 8 or later recommended) | `TargetFrameworks` in [`MarketdataUniffi.csproj`](../bindings/csharp/MarketdataUniffi/MarketdataUniffi.csproj) |
| Go | 1.23.4, with cgo enabled | `go` directive in [`bindings/go/marketdata/go.mod`](../bindings/go/marketdata/go.mod) |
| Rust | 1.88 (MSRV) | `rust-version` in [`rust/Cargo.toml`](../rust/Cargo.toml) and [`core/Cargo.toml`](../core/Cargo.toml) |

C++ needs a C++20 compiler.

## Platforms

Prebuilt binaries are published for these platforms. On any other platform,
pip installs the legacy 2.x SDK instead and the Node.js package fails at
`require`; see [Unsupported platforms](INSTALL.md#unsupported-platforms).

| Platform | Python | Node.js | C# | Go | C++ |
|---|---|---|---|---|---|
| Linux x64, glibc | ✓ | ✓ | ✓ | ✓ | ✓ |
| Linux arm64, glibc | ✓ | ✓ | ✓ | ✓ | ✓ |
| Linux x64, musl (e.g. Alpine) | ✓ | ✓ | ✓ (1) | ✓ (1)(2) | — |
| Linux arm64, musl | ✓ | ✓ | ✓ (1) | ✓ (1)(2) | — |
| macOS x64 | ✓ | ✓ | ✓ | ✓ | ✓ |
| macOS arm64 | ✓ | ✓ | ✓ | ✓ | ✓ |
| Windows x64 | ✓ | ✓ | ✓ | ✓ | ✓ |

(1) In releases after 3.0.0-rc.24. (2) Build with `-tags musl`; see
[Go on Alpine](INSTALL.md#go-on-alpine).

Rust is compiled from source and has no prebuilt binaries. Per-platform
details (glibc and macOS versions, toolchains) are in
[INSTALL.md](INSTALL.md) and the [Go README](../bindings/go/README.md).

## Raising a minimum version

During 3.x, a minimum runtime or toolchain version may be raised in a
**minor** release once that version has reached end of life upstream; this
includes the MSRV of the Rust crates. The change is announced in the
[CHANGELOG](../CHANGELOG.md) at least one minor release ahead, and the release
that makes it lists it again.

What happens to users still on the old runtime:

- **Python**: pip reads `requires-python` and keeps installing the last 3.x
  release that supports your Python. Nothing breaks, but you stop receiving
  updates.
- **Node.js**: npm only warns about `engines`, so a plain upgrade can install
  a release that does not run on your Node.js. Pin the last compatible
  version, for example `npm install @fugle/marketdata@~3.1`.
- **C#, Go, Rust**: if you cannot upgrade the runtime or toolchain, pin the
  last compatible version.

## Legacy SDKs (Python 2.x, Node.js 1.x)

After 3.0.0 is released, the legacy SDKs (`fugle-marketdata` 2.x on PyPI and
`@fugle/marketdata` 1.x on npm) receive security and critical fixes only, for
6 months. After that they are no longer maintained. The exact end date will be
added here when 3.0.0 is released.

To upgrade, see the [migration guide](../MIGRATION.md).
