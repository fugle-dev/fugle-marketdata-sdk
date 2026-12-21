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

| Language | Package | Registry | Version track | Support | Docs |
|---|---|---|---|---|---|
| Python | `fugle-marketdata` | [PyPI](https://pypi.org/project/fugle-marketdata/) | Bindings 3.x | Supported | [py/README.md](py/README.md) |
| Node.js | `@fugle/marketdata` | [npm](https://www.npmjs.com/package/@fugle/marketdata) | Bindings 3.x | Supported | [js/README.md](js/README.md) |
| C# | `Fugle.MarketData` | [NuGet](https://www.nuget.org/packages/Fugle.MarketData) | UniFFI 1.x | Supported | [bindings/csharp/README.md](bindings/csharp/README.md) |
| Go | `github.com/fugle-dev/fugle-marketdata-go` | Go modules | UniFFI 1.x | Supported¹ | [bindings/go/README.md](bindings/go/README.md) |
| C++ | tarball | [GitHub Releases](https://github.com/fugle-dev/fugle-marketdata-sdk/releases) | UniFFI 1.x | Experimental | [docs/INSTALL.md](docs/INSTALL.md#c-1) |
| Rust | `fugle-marketdata` | [crates.io](https://crates.io/crates/fugle-marketdata) | Rust crates 0.9.x | Published | [rust/README.md](rust/README.md) |
| Java | — | — | — | Not published | [bindings/java/README.md](bindings/java/README.md) |

¹ The Go module's first pre-release is pending
([#351](https://github.com/fugle-dev/fugle-marketdata-sdk/issues/351)).

The C++ API is sync-only; see [docs/INSTALL.md](docs/INSTALL.md#c-1).

## Versions

Versions follow three independent tracks:

| Track | Languages | Versions |
|---|---|---|
| Bindings | Python, Node.js | 3.x |
| UniFFI | C#, Go, C++ | 1.x (pre-releases before 1.0.0 use 0.x) |
| Rust crates | Rust (`fugle-marketdata`, `fugle-marketdata-core`) | 0.9.x |

Each release on the
[Releases page](https://github.com/fugle-dev/fugle-marketdata-sdk/releases)
lists the versions that ship together.

## Documentation

- [Installation](docs/INSTALL.md): install commands, supported platforms, and
  what to do on an unsupported platform.
- [Migration guide](MIGRATION.md): moving from the legacy `fugle-marketdata`
  (PyPI) 2.x and `@fugle/marketdata` (npm) 1.x SDKs.
- [Configuration](docs/configuration.md): WebSocket options, the same in every
  language.
- [Errors](docs/errors.md): error fields and codes, the same in every language.
- [Support policy](docs/support-policy.md): supported runtimes and platforms,
  and how long the legacy SDKs are maintained.
- [Security policy](SECURITY.md): how to report a vulnerability.
- [Changelog](CHANGELOG.md).
- [Development](docs/DEVELOPMENT.md): building and testing from source.
- API reference for the Fugle market data service:
  [developer.fugle.tw](https://developer.fugle.tw).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
