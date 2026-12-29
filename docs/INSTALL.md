# Installation Guide

The SDK is published to each language's own package registry. Pre-releases
(`-rc.N`) go to the same registries but are never selected by default, so
existing users of the legacy `fugle-marketdata` (PyPI) and
`@fugle/marketdata` (npm) packages are not upgraded by accident.

| Language | Package | Registry | Pre-release install |
|---|---|---|---|
| Python | `fugle-marketdata` | PyPI | `pip install --pre fugle-marketdata` |
| Node.js | `@fugle/marketdata` | npm | `npm install @fugle/marketdata@next` |
| C# | `Fugle.MarketData` | NuGet | `dotnet add package Fugle.MarketData --prerelease` |
| Go | `github.com/fugle-dev/fugle-marketdata-go/v3` | Go modules | `go get github.com/fugle-dev/fugle-marketdata-go/v3@<version>` |
| C++ (experimental) | tarball | GitHub Release | see [C++](#c-1) |
| Rust | `fugle-marketdata` | crates.io | `cargo add fugle-marketdata@=<version>` (see [Rust](#rust)) |

Every package shares one version number, released together from one
`vX.Y.Z` or `vX.Y.Z-rc.N` tag:

Current version: `3.0.0-rc.26` (PyPI spells it `3.0.0rc26`).

C#, Go and C++ are offered from 3.0: there is no 1.x or 2.x of them. The Rust
crates go from 0.9 straight to 3.0 and share the number from then on. Releases
up to 3.0.0-rc.17 numbered C#, Go and C++ `0.2.0-rc.N` and the Rust crates
`0.9.0-rc.N`; the first release after it is the first to publish them under
the shared number. See the
[Releases page](https://github.com/fugle-dev/fugle-marketdata-sdk/releases)
for what has been published.

Java bindings exist in the repository but are not published yet. C++ is
experimental (see [C++](#c-1)).

---

## Python

Wheels are built for CPython 3.8+ using the stable ABI (abi3):

| OS | Architectures |
|---|---|
| Linux (glibc 2.17+) | x86_64, aarch64 |
| Linux (musl 1.2+, e.g. Alpine) | x86_64, aarch64 |
| macOS | x86_64, arm64 |
| Windows | x64 |

On Alpine, expect lower Python throughput than on a glibc distribution. The
gap comes mostly from Alpine's own CPython build, not the SDK: 200,000
`json.loads` calls of a trade message take 515 ms on `python:3.12-alpine`
against 358 ms on `python:3.12-slim` (same aarch64 host), and the SDK's
WebSocket benchmark shows a similar ~20% gap. The Node.js addon shows no
slowdown on musl. If throughput matters, use a glibc image such as
`python:3.12-slim`.

No source distribution is published. On any other platform pip cannot use a
3.x release and installs 2.x instead; see
[Unsupported platforms](#unsupported-platforms).

```bash
pip install --pre "fugle-marketdata==3.0.0rc26"
```

```python
from fugle_marketdata import RestClient

client = RestClient(api_key="your-api-key")
print(client.stock.intraday.quote("2330"))
```

## Node.js

The main package pulls in one prebuilt native addon for your platform through
`optionalDependencies`:

| OS | Architectures |
|---|---|
| Linux (glibc) | x64, arm64 |
| Linux (musl, e.g. Alpine) | x64, arm64 |
| macOS | x64, arm64 |
| Windows | x64 |

```bash
npm install @fugle/marketdata@next
```

```javascript
const { RestClient } = require('@fugle/marketdata');

async function main() {
  const client = new RestClient({ apiKey: 'your-api-key' });
  console.log(await client.stock.intraday.quote({ symbol: '2330' }));
}

main().catch(console.error);
```

## C\#

The package targets `netstandard2.0`, `net8.0` and `net10.0`, and bundles native
libraries for `linux-x64`, `linux-arm64`, `osx-arm64`, `osx-x64` and `win-x64`.
Releases after 3.0.0-rc.24 add `linux-musl-x64` and `linux-musl-arm64`, which .NET
picks by itself on Alpine.

```bash
dotnet add package Fugle.MarketData --prerelease
```

```csharp
using FugleMarketData;

using var client = new RestClient(new RestClientOptions { ApiKey = "your-api-key" });
var quote = await client.Stock.Intraday.GetQuoteAsync("2330");
```

## Go

The module ships prebuilt static libraries and links them with cgo, so no
shared library or `LD_LIBRARY_PATH` is needed at runtime. The module path ends
in `/v3`, in `go get` and in every `import`; the repository it is published to
(`github.com/fugle-dev/fugle-marketdata-go`) has no such suffix.

| GOOS/GOARCH | Toolchain |
|---|---|
| `darwin/arm64`, `darwin/amd64` | Xcode command line tools |
| `linux/amd64`, `linux/arm64` (glibc) | gcc or clang |
| `linux/amd64`, `linux/arm64` (musl, e.g. Alpine) | gcc and `musl-dev`; build with `-tags musl` |
| `windows/amd64` | MinGW-w64 gcc |

```bash
CGO_ENABLED=1 go get github.com/fugle-dev/fugle-marketdata-go/v3@v3.0.0-rc.26
```

```go
import marketdata "github.com/fugle-dev/fugle-marketdata-go/v3"

client, err := marketdata.NewFugleRestClient(marketdata.WithApiKey("your-api-key"))

// WebSocket: messages arrive on stream.Messages(). For futures and options
// add marketdata.WithEndpoint(marketdata.WebSocketEndpointFutOpt).
stream, err := marketdata.NewFugleWebSocketClient(marketdata.WithApiKey("your-api-key"))
```

Create clients with `NewFugleRestClient` and `NewFugleWebSocketClient`. The
generated `NewRestClientWith*` / `NewWebsocketClient*` functions are a
low-level layer; see [bindings/go/README.md](../bindings/go/README.md).

### Go on Alpine

Needs a release after 3.0.0-rc.24. Go cannot tell Alpine's musl from glibc, so select
the musl library with the build tag `musl`:

```bash
apk add gcc musl-dev
CGO_ENABLED=1 go build -tags musl .
```

`go run` and `go test` need the tag too; `export GOFLAGS=-tags=musl` sets it for
every command. The program runs on a plain `alpine` image with no extra
packages. For a fully static executable add `-ldflags '-extldflags "-static"'`;
an image without CA certificates, such as `scratch`, also needs a copy of
`/etc/ssl/certs/ca-certificates.crt`.

## C++

> **Experimental.** The C++ binding is sync-only and its API may change in
> any release.

C++ has no package registry. Each release attaches one tarball per platform
containing the headers and the UniFFI shared library (and, on `win-x64`, the
MSVC import library). The headers need a C++20 compiler.

GitHub lists the SHA-256 of each tarball next to it on the release page. Compare
it with `shasum -a 256 <file>` (macOS), `sha256sum <file>` (Linux) or
`Get-FileHash <file>` (PowerShell).

The programs on this page use `fugle_marketdata.hpp`, which is in the tarballs
**from 3.0.0-rc.24**. With an earlier release, include `marketdata_uniffi.hpp` and see
[Using the generated API directly](../bindings/cpp/README.md#using-the-generated-api-directly);
the compile commands are the same.

### A first program

```cpp
#include "fugle_marketdata.hpp"

#include <iostream>

namespace md = fugle::marketdata;

int main() {
    try {
        md::RestClient rest({.api_key = "your-api-key"});
        std::cout << rest.stock.intraday.quote("2330") << '\n';
    } catch (const md::Error &e) {
        std::cerr << e.info.code << ' ' << e.what() << '\n';
        return 1;
    }
}
```

Save it as `my_app.cpp`.

### macOS and Linux

On macOS these commands need a release after 3.0.0-rc.20; see
[Troubleshooting](#c-dyld-library-not-loaded-libmarketdata_uniffidylib) for
that one and earlier.

```bash
VERSION=3.0.0-rc.26
PLATFORM=osx-arm64  # or linux-x64, linux-arm64, osx-x64

curl -LO "https://github.com/fugle-dev/fugle-marketdata-sdk/releases/download/v${VERSION}/fugle-marketdata-cpp-${PLATFORM}-${VERSION}.tar.gz"
tar -xzf "fugle-marketdata-cpp-${PLATFORM}-${VERSION}.tar.gz"
SDK_DIR="$PWD/fugle-marketdata-cpp-${PLATFORM}-${VERSION}"

c++ -std=c++20 -O2 \
    -I"${SDK_DIR}/include" \
    my_app.cpp "${SDK_DIR}/include/marketdata_uniffi.cpp" \
    -L"${SDK_DIR}/lib" -lmarketdata_uniffi \
    -Wl,-rpath,"${SDK_DIR}/lib" \
    -o my_app

./my_app
```

If your build turns warnings into errors, compile `marketdata_uniffi.cpp` on its
own with warnings off, as
[the C++ README](../bindings/cpp/README.md#install-and-compile) shows. Compile it
into one module of a program only.

`-Wl,-rpath` records in `my_app` the directory it loads the shared library
from, so use an absolute path. To ship the library next to your program, use
`-Wl,-rpath,@executable_path` on macOS or `-Wl,-rpath,'$ORIGIN'` on Linux
instead, and copy the file from `lib/` there.

### Windows (MSVC)

The `win-x64` tarball holds `lib\marketdata_uniffi.dll` and its import library
`lib\marketdata_uniffi.dll.lib`. Download
`fugle-marketdata-cpp-win-x64-<version>.tar.gz` from the release, then run the
following in an "x64 Native Tools Command Prompt for VS" (Visual Studio 2019
16.11 or later with the C++ tools):

```bat
tar -xzf fugle-marketdata-cpp-win-x64-<version>.tar.gz
set SDK_DIR=fugle-marketdata-cpp-win-x64-<version>

cl /nologo /std:c++20 /utf-8 /EHsc /MD /O2 /I%SDK_DIR%\include ^
    my_app.cpp %SDK_DIR%\include\marketdata_uniffi.cpp ^
    /Fe:my_app.exe /link /LIBPATH:%SDK_DIR%\lib marketdata_uniffi.dll.lib

set PATH=%CD%\%SDK_DIR%\lib;%PATH%
my_app.exe
```

- `/std:c++20`: the headers use C++20.
- `/utf-8`: the headers have UTF-8 comments, which MSVC otherwise reads in the
  system code page.
- `/EHsc`: errors are reported as C++ exceptions.
- Instead of changing `PATH`, you can copy `marketdata_uniffi.dll` next to
  `my_app.exe`. The DLL uses the Visual C++ runtime, so a machine without
  Visual Studio needs the Microsoft Visual C++ Redistributable.

### CMake

Declare the shared library as an imported target, and compile the generated
`marketdata_uniffi.cpp` with your program. Pass
`-DSDK_DIR=/absolute/path/to/fugle-marketdata-cpp-<platform>-<version>`:

```cmake
cmake_minimum_required(VERSION 3.16)
project(my_app CXX)

set(SDK_DIR "" CACHE PATH "The unpacked fugle-marketdata-cpp tarball")

add_library(marketdata_uniffi SHARED IMPORTED)
if(WIN32)
  set_target_properties(marketdata_uniffi PROPERTIES
    IMPORTED_IMPLIB "${SDK_DIR}/lib/marketdata_uniffi.dll.lib"
    IMPORTED_LOCATION "${SDK_DIR}/lib/marketdata_uniffi.dll")
else()
  set_target_properties(marketdata_uniffi PROPERTIES
    IMPORTED_LOCATION "${SDK_DIR}/lib/${CMAKE_SHARED_LIBRARY_PREFIX}marketdata_uniffi${CMAKE_SHARED_LIBRARY_SUFFIX}"
    # The Linux library has no SONAME: without this the program records the
    # path it was linked from instead of the file name.
    IMPORTED_NO_SONAME TRUE)
endif()
target_include_directories(marketdata_uniffi INTERFACE "${SDK_DIR}/include")

find_package(Threads REQUIRED)

# The generated code, apart from yours: it is not clean under -Wall -Wextra, so
# its warnings are off whatever yours are. Link it into one module only.
add_library(marketdata_generated OBJECT "${SDK_DIR}/include/marketdata_uniffi.cpp")
target_compile_features(marketdata_generated PUBLIC cxx_std_20)
target_link_libraries(marketdata_generated PUBLIC marketdata_uniffi Threads::Threads)
if(MSVC)
  target_compile_options(marketdata_generated PUBLIC /utf-8 /EHsc PRIVATE /w)
else()
  target_compile_options(marketdata_generated PRIVATE -w)
endif()

add_executable(my_app my_app.cpp)
target_link_libraries(my_app PRIVATE marketdata_generated)
if(WIN32)
  # Put the DLL next to the program.
  add_custom_command(TARGET my_app POST_BUILD
    COMMAND ${CMAKE_COMMAND} -E copy_if_different
      "${SDK_DIR}/lib/marketdata_uniffi.dll" "$<TARGET_FILE_DIR:my_app>")
endif()
```

On Windows, link against `marketdata_uniffi.dll.lib` (the import library) and
ship `marketdata_uniffi.dll` with the program. Build with
`cmake --build build --config Release`.

```bash
cmake -S . -B build -DCMAKE_BUILD_TYPE=Release -DSDK_DIR="$SDK_DIR"
cmake --build build
./build/my_app
```

On macOS and Linux, CMake records the library's directory in the program it
builds, so it runs from the build directory as is.

### API

The C++ API is **sync-only**: the `cpp` UniFFI feature strips async methods
because `uniffi-bindgen-cpp` does not support them. See
[bindings/cpp/README.md](../bindings/cpp/README.md) for how to use it, with
complete REST and WebSocket examples.

## Rust

Cargo compiles the SDK from source, as it does any crate: there are no prebuilt
binaries. It needs Rust 1.88 or later (`rust-version` in
[`rust/Cargo.toml`](../rust/Cargo.toml)) and a C compiler for the TLS library,
`aws-lc-sys`, whose documentation lists what else some platforms need.

A release candidate is selected only when you name it, so pin it with `=`.
Without a version, `cargo add` takes the latest stable release, which is still
0.x until 3.0.0 is out.

```bash
# Sync clients (the default): REST and WebSocket, without tokio
cargo add fugle-marketdata@=3.0.0-rc.26

# Adds the async WebSocket client, fugle_marketdata::aio::WebSocketClient
cargo add fugle-marketdata@=3.0.0-rc.26 --features tokio-comp
```

`tokio-comp` adds an async client for WebSocket only. The REST client is
blocking with or without it; see
[Calling REST from async code](../rust/README.md#calling-rest-from-async-code).

```rust
use fugle_marketdata::{Auth, RestClient};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let client = RestClient::new(Auth::ApiKey("your-api-key".to_string()));
    let quote = client.stock().intraday().quote().symbol("2330").send()?;
    println!("{quote}");
    Ok(())
}
```

See [rust/README.md](../rust/README.md) for the WebSocket clients and the other
features.

---

## Unsupported platforms

The Python and Node.js packages contain native code, so they only install on
the platforms listed above. Not covered: 32-bit ARM (e.g. armv7l Raspberry Pi
OS), Windows arm64, 32-bit Windows and x86, and Python 3.7.

**Python.** pip skips a release that has no wheel for your platform and
installs the newest one that does, so `pip install fugle-marketdata` on these
platforms installs the pure-Python 2.x SDK, which still works. Only an
explicit request for 3.x (an exact 3.x version, or `fugle-marketdata>=3`)
fails with `No matching distribution found`. You have two options:

- Stay on 2.x and make it explicit: `pip install "fugle-marketdata<3"`.
- Build 3.x from source. This needs a Rust toolchain (<https://rustup.rs>) and
  a C compiler (on some platforms also cmake or NASM, as described in the
  `aws-lc-sys` documentation):

  ```bash
  git clone https://github.com/fugle-dev/fugle-marketdata-sdk.git
  cd fugle-marketdata-sdk
  pip install maturin
  maturin build --release -m py/Cargo.toml
  pip install target/wheels/fugle_marketdata-*.whl
  ```

**Node.js.** npm does not fall back to an older version. `npm install` succeeds,
but `require('@fugle/marketdata')` throws `Cannot find native binding`. Pin
`@fugle/marketdata@<3` for the pure-JS 1.x SDK, or build the addon from source
(see [`js/README.md`](../js/README.md#from-source)).

---

## Troubleshooting

### pip installs 2.x instead of 3.x

Two causes:

- **Missing `--pre`.** Pre-releases need `--pre` or an explicit version such
  as `fugle-marketdata==3.0.0rc26`.
- **No wheel for your platform.** pip picks the newest release that installs
  (see [Unsupported platforms](#unsupported-platforms)); with an explicit 3.x
  version it reports `No matching distribution found` instead.
  `pip debug --verbose` lists the tags your interpreter accepts; compare them
  with the wheel names on <https://pypi.org/project/fugle-marketdata/#files>.

### npm installs 1.x instead of 3.x

The 3.x pre-releases are on the `next` dist-tag. Use
`npm install @fugle/marketdata@next` or an explicit version.

### Node.js: "Cannot find module '@fugle/marketdata-<platform>'"

npm skipped the optional dependency, usually because of `--no-optional`,
`--omit=optional`, or a lockfile created on another platform. Reinstall
without those flags, or delete `node_modules` and the lockfile and install
again. If your platform is not in the [table above](#nodejs), no addon exists
for it; see [Unsupported platforms](#unsupported-platforms).

### C#: "Unable to load DLL 'marketdata_uniffi'"

The package bundles native libraries under `runtimes/<rid>/native/`. Make sure
you run on one of the supported RIDs; `dotnet --info` shows the current one.

### Go: "cgo: C compiler not found" or linker errors on Windows

The module requires `CGO_ENABLED=1` and a C toolchain. On Windows, install
MinGW-w64 and make sure its `gcc` is on `PATH`.

### Go: "undefined reference to `fopen64'" on Alpine

The build linked the glibc library. Add `-tags musl`; see
[Go on Alpine](#go-on-alpine).

### C++: "dyld: Library not loaded: libmarketdata_uniffi.dylib"

The program does not know where the shared library is. On Linux the message is
`error while loading shared libraries: libmarketdata_uniffi.so`. Link with
`-Wl,-rpath,<directory>` as shown under [macOS and Linux](#macos-and-linux), or
set `DYLD_LIBRARY_PATH` (macOS) or `LD_LIBRARY_PATH` (Linux) before running.

Up to 3.0.0-rc.20 the macOS library ignores an rpath. Upgrade, or correct your
copy and then link your program again:

```bash
install_name_tool -id @rpath/libmarketdata_uniffi.dylib "${SDK_DIR}/lib/libmarketdata_uniffi.dylib"
codesign --force --sign - "${SDK_DIR}/lib/libmarketdata_uniffi.dylib"
```
