# Support Policy

Which runtimes and platforms the SDK supports, how that changes over time,
and how long the legacy SDKs are maintained. For reporting a vulnerability,
see [SECURITY.md](../SECURITY.md).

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
| Linux x64, musl (e.g. Alpine) | ✓ | ✓ | — | — | — |
| Linux arm64, musl | ✓ | ✓ | — | — | — |
| macOS x64 | ✓ | ✓ | ✓ | ✓ | ✓ |
| macOS arm64 | ✓ | ✓ | ✓ | ✓ | ✓ |
| Windows x64 | ✓ | ✓ | ✓ | ✓ | ✓ |

Rust is compiled from source and has no prebuilt binaries. Per-platform
details (glibc and macOS versions, toolchains) are in
[INSTALL.md](INSTALL.md) and the [Go README](../bindings/go/README.md).

## Raising a minimum version

During 3.x and UniFFI 1.x, a minimum runtime or toolchain version may be
raised in a **minor** release once that version has reached end of life
upstream. For the Rust crates, the MSRV may be raised in a new 0.x minor
release (for example 0.10.0). The change is announced in the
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
