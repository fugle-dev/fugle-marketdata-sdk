# Development

How to set up a local toolchain and run each binding's tests. For installing
the published packages, see [INSTALL.md](INSTALL.md); for cutting a release,
see [RELEASING.md](RELEASING.md).

## Toolchain

### Rust

Install Rust with [rustup](https://rustup.rs/). CI builds with `stable`; the
minimum supported version (1.88) is the `rust-version` in `core/Cargo.toml`.
Rust is not in `mise.toml`.

### Go, .NET, Node.js, Python, Java

[mise](https://mise.jdx.dev/) installs the versions pinned in `mise.toml` at
the repository root:

```sh
mise trust      # once per checkout: mise ignores an untrusted mise.toml
mise install
```

| Tool | Version | Used by |
| --- | --- | --- |
| Go | 1.23 | Go binding |
| .NET SDK | 10, 8, 6 | C# binding: built with SDK 10, tests run on net8.0, net6 for the smoke test |
| Node.js | 22 | Node.js binding |
| Python | 3.12 | Python binding |
| Java | Temurin 21 | Java binding |

Inside the repository mise also creates and activates a virtualenv at
`py/.venv`, which `maturin develop` needs. Install the Python build and test
tools into it once:

```sh
pip install maturin pytest pytest-asyncio pytest-timeout
```

To run one command with another version, without changing `mise.toml`:

```sh
mise exec python@3.8 -- python --version
```

These versions follow `.github/workflows/ci.yml`. **When a version changes
there, change `mise.toml` too.** `test.yml` and `benchmark.yml` run their own
version matrices and are not tracked here.

## Running the tests

The C#, Go and Java bindings load the native UniFFI library from
`target/release`. Build it before running their tests, and again after
changing Rust code:

```sh
cargo build --release -p marketdata-uniffi
```

`make test-go` and `make test-csharp` run this build themselves.

| Binding | Command | Notes |
| --- | --- | --- |
| Rust | `cargo test -p fugle-marketdata-core --all-features` | |
| Python | `make test-python` | Needs the virtualenv above. Skips integration tests and benchmarks, as CI does |
| Node.js | `cd js && npm ci && npm run build:debug && npx jest --ci --testPathIgnorePatterns=integration --testPathIgnorePatterns=performance --testPathIgnorePatterns=benchmarks` | Same selection as CI |
| C# | `make test-csharp` | See [C#: the native library path](#c-the-native-library-path) |
| Go | `make test-go` | See [Go: `-race`](#go--race) |
| Java | `cd bindings/java && ./gradlew test -PexcludeTags=integration -PrequireNative` | |

Integration tests call the live API and need an API key; CI does not run
them.

### C#: the native library path

The C# tests find the native library through `LD_LIBRARY_PATH` (Linux) or
`DYLD_LIBRARY_PATH` (macOS). Without it, every test that builds a client
stops at `Assert.Inconclusive` and is reported as skipped, so most of the
suite does not run and the run still looks green. Check the skipped count.

`make test-csharp` sets both variables. To run `dotnet test` yourself, put
the variable on the same command line:

```sh
cd bindings/csharp
DYLD_LIBRARY_PATH="$PWD/../../target/release" \
  dotnet test MarketdataUniffi.Tests --filter "Category!=Integration&TestCategory!=Integration"
```

On macOS, System Integrity Protection removes `DYLD_*` variables when a
protected binary such as `/bin/sh` starts a process, so an `export` in an
earlier line or a wrapper script may not reach `dotnet`.

### Go: `-race`

`go test -race` cannot run the whole package. The UniFFI-generated
`FfiConverterWebSocketListener.Lower` fails the race detector's pointer
checks (`fatal error: checkptr: pointer arithmetic computed bad pointer
value`), and with `-gcflags=all=-d=checkptr=0` it crashes with `invalid
pointer found on stack` instead. CI does not run `-race` either.

Run `-race` only on tests that do not cross the FFI boundary, for example the
channel and listener wrappers:

```sh
cd bindings/go/marketdata
CGO_ENABLED=1 go test -race -short \
  -run 'TestChannelListener|TestMessageChannel|TestGuardedListener|TestErrorInfoOf' .
```
