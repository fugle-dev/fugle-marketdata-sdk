# Fugle MarketData SDK

REST and WebSocket clients for [Fugle](https://developer.fugle.tw) market data
(Taiwan stocks, futures and options). One Rust core does the networking,
reconnection and parsing; each language gets a thin binding on top of it, so
behaviour is consistent across languages.

> **Status:** 3.0 is in the release-candidate phase. Pre-releases are published
> to each registry but are never installed by default: `pip install
> fugle-marketdata` and `npm install @fugle/marketdata` still give you the
> legacy 2.x / 1.x SDKs. See [docs/INSTALL.md](docs/INSTALL.md) for how to
> install a pre-release.

## Packages

| Language | Package | Registry | Support | Docs |
|---|---|---|---|---|
| Python | `fugle-marketdata` | [PyPI](https://pypi.org/project/fugle-marketdata/) | Supported | [py/README.md](py/README.md) |
| Node.js | `@fugle/marketdata` | [npm](https://www.npmjs.com/package/@fugle/marketdata) | Supported | [js/README.md](js/README.md) |
| C# | `Fugle.MarketData` | [NuGet](https://www.nuget.org/packages/Fugle.MarketData) | Supported | [bindings/csharp/README.md](bindings/csharp/README.md) |
| Go | `github.com/fugle-dev/fugle-marketdata-go/v3` | Go modules | Supported | [bindings/go/README.md](bindings/go/README.md) |
| C++ | tarball | [GitHub Releases](https://github.com/fugle-dev/fugle-marketdata-sdk/releases) | Experimental | [bindings/cpp/README.md](bindings/cpp/README.md) |
| Rust | `fugle-marketdata` | [crates.io](https://crates.io/crates/fugle-marketdata) | Supported | [rust/README.md](rust/README.md) |
| Java | — | — | Not published | [bindings/java/README.md](bindings/java/README.md) |

The C++ API is sync-only; install it as described in [docs/INSTALL.md](docs/INSTALL.md#c-1).

## Versions

Every package has the same version number and is released from the same tag:
3.0.0 means the same core in Python, Node.js, C#, Go, C++ and Rust. C#, Go and
C++ are offered from 3.0, with no 1.x or 2.x. The Rust crates go from 0.9
straight to 3.0. A breaking change in any one language raises the major
version of all of them. The
[Releases page](https://github.com/fugle-dev/fugle-marketdata-sdk/releases)
lists each release.

## Documentation

- [Installation](docs/INSTALL.md): install commands, supported platforms, and
  what to do on an unsupported platform.
- [Migration guide](MIGRATION.md): moving from the legacy `fugle-marketdata`
  (PyPI) 2.x and `@fugle/marketdata` (npm) 1.x SDKs.
- [Configuration](docs/configuration.md): WebSocket options, the same in every
  language.
- [Errors](docs/errors.md): error fields and codes, the same in every language.
- [Support policy](docs/support-policy.md): supported runtimes and platforms,
  what [3.x keeps compatible](docs/support-policy.md#compatibility), and how
  long the legacy SDKs are maintained.
- [Security policy](SECURITY.md): how to report a vulnerability.
- [Changelog](CHANGELOG.md).
- [Development](docs/DEVELOPMENT.md): building and testing from source.
- API reference for the Fugle market data service:
  [developer.fugle.tw](https://developer.fugle.tw).

## Proxy

REST and WebSocket go through the HTTP proxy in `HTTPS_PROXY` / `HTTP_PROXY`,
except for hosts in `NO_PROXY` and loopback addresses. The variables are read
once per process. See [Proxy](docs/configuration.md#proxy) for the rules and limits.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
