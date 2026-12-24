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
| Go | 1.23.4 | Go binding |
| .NET SDK | 10, 8, 6 | C# binding: built with SDK 10, tests run on net8.0, net6 for the smoke test |
| Node.js | 22 | Node.js binding |
| Python | 3.12 | Python binding |
| Java | Temurin 21 | Java binding |

Inside the repository mise also creates and activates a virtualenv at
`py/.venv`, which `maturin develop` needs. Install the Python build and test
tools into it once:

```sh
python -m pip install maturin pytest pytest-asyncio pytest-timeout
```

`python -m pip` fails loudly when the active interpreter has no pip (for
example a virtualenv created by uv) instead of installing somewhere else.

The virtualenv is activated only in a shell that runs `mise activate` (see
[Activate mise](https://mise.jdx.dev/getting-started.html#activate-mise) and
[automatic virtualenv activation](https://mise.jdx.dev/lang/python.html#automatic-virtualenv-activation)).
With only the mise shims on `PATH`, `python` and `maturin` inside `make` do not
resolve to `py/.venv`; prefix the command with `mise exec --` instead.

To run one command with another version, without changing `mise.toml`, use
`mise exec <tool>@<version> -- <cmd>`.

#### Python 3.8

CI's "Python binding (3.8)" job covers 3.8; run it locally only when you need
to. Install 3.8 with [uv](https://docs.astral.sh/uv/) (`uv python install`
checks each download against the hashes uv ships with) and give it a
virtualenv of its own. `--seed` puts pip in the virtualenv, which `uv venv`
otherwise leaves out. Without uv on your machine, prefix the `uv` commands with
`mise exec uv@latest --`.

```sh
uv python install 3.8
uv venv --seed --python 3.8 /tmp/venv38
/tmp/venv38/bin/python -m pip install maturin pytest pytest-asyncio pytest-timeout
cd py
VIRTUAL_ENV=/tmp/venv38 /tmp/venv38/bin/maturin develop
/tmp/venv38/bin/python -m pytest -k "not integration" tests \
  --ignore=tests/benchmarks --ignore=tests/test_performance.py
```

`VIRTUAL_ENV` has to be set on the `maturin develop` line: inside the
repository mise activates `py/.venv`, and `maturin develop` would install into
that 3.12 virtualenv instead.

These versions follow `.github/workflows/ci.yml`. **When a version changes
there, change `mise.toml` too.** `benchmark.yml` runs its own version matrix
and is not tracked here.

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
| Rust | `cargo test -p fugle-marketdata-core --all-features`, `cargo test -p fugle-marketdata --all-features`, `cargo test -p marketdata-uniffi` | See below for the binding crates |
| Python | `make test-python` | Needs the virtualenv above. Skips integration tests and benchmarks, as CI does |
| Node.js | `(cd js && npm ci)`, then `make test-nodejs` | Skips integration tests, performance tests and benchmarks, as CI does |
| C# | `make test-csharp` | See [C#: the native library path](#c-the-native-library-path) |
| Go | `make test-go` | See [Go: `-race` and checkptr](#go--race-and-checkptr) |
| Java | `cd bindings/java && ./gradlew test -PexcludeTags=integration -PrequireNative` | |

Integration tests call the live API and need an API key; CI does not run
them.

Every other test may only contact this machine: use a server on `127.0.0.1`,
even when the test expects an error. The Linux jobs of `ci.yml` run them under
`scripts/loopback-only.py`, which fails the command if it looked up a host
name or sent a packet to another address, and lists where to. Names under
`.invalid` are allowed. `scripts/check-ci-coverage.py` fails if a test command
in those jobs does not go through it. To check locally (Linux only; build and
download dependencies first):

```sh
cd js && ../scripts/loopback-only.py node_modules/.bin/jest --ci api-compatibility
```

CI also runs the binding crates' own Rust tests: `cargo test -p marketdata-py
--no-default-features` and `cargo test -p marketdata-js`. `marketdata-py`
links libpython for its tests, so it needs `PYO3_PYTHON` and the
interpreter's library directory on the loader path; see the "Test Python and
Node.js binding crates" step in `.github/workflows/ci.yml`.

### C#: the native library path

The C# tests find the native library through `LD_LIBRARY_PATH` (Linux) or
`DYLD_LIBRARY_PATH` (macOS). Without it, every test that builds a client
stops at `Assert.Inconclusive` and is reported as skipped, so most of the
suite does not run and the run still looks green. Check the skipped count.

`make test-csharp` sets both variables. To run `dotnet test` yourself (this
sets both, so it works on Linux and macOS):

```sh
cd bindings/csharp
LD_LIBRARY_PATH="$PWD/../../target/release" DYLD_LIBRARY_PATH="$PWD/../../target/release" \
  dotnet test MarketdataUniffi.Tests --filter "Category!=Integration&TestCategory!=Integration"
```

On macOS, System Integrity Protection removes `DYLD_*` variables when they
pass through a protected binary, such as `/bin/sh`, the shell `make` runs
recipes in, or the shell behind `npm run`. A `DYLD_LIBRARY_PATH` exported in
an interactive zsh does reach `dotnet`, but one exported before `make` or a
script does not; inside those, set it on the same command line as `dotnet`,
as the Makefile does.

### Go: `-race` and checkptr

The whole Go package runs under the race detector and under checkptr:

```sh
cd bindings/go/marketdata
CGO_ENABLED=1 go test -race -short .
CGO_ENABLED=1 go test -short -gcflags=-d=checkptr .
```

CI runs the checkptr variant on every pull request. Both used to fail on the
first WebSocket client, because uniffi-bindgen-go v0.5.0 passed the listener
handle as an `unsafe.Pointer`; `scripts/patch-go-bindings.py` now passes it as
an integer (#340). `make gen-go` runs that script after regenerating the
bindings, then renames the generated package clause to `package marketdata`
(the generator has no setting for it), so regenerate through `make gen-go`, not
`uniffi-bindgen-go` alone.
