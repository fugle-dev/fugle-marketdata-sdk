# fugle-marketdata-go

Go SDK for the [Fugle Market Data API](https://developer.fugle.tw), built on the
Rust core of [fugle-marketdata-sdk](https://github.com/fugle-dev/fugle-marketdata-sdk)
via UniFFI.

> **This repository is generated.** Every release is assembled by CI from
> `bindings/go/` in fugle-dev/fugle-marketdata-sdk. Please open issues and pull
> requests there, not here.

Version: `v@VERSION@`

## Installation

```bash
go get github.com/fugle-dev/fugle-marketdata-go/v3@v@VERSION@
```

The module ships a prebuilt static library for each supported platform, so no
Rust toolchain and no `LD_LIBRARY_PATH` / `DYLD_LIBRARY_PATH` are needed. cgo
must be enabled and a C toolchain must be available for the final link. Go
1.23.4 or later is required.

| Platform | GOOS/GOARCH | Minimum OS | C toolchain |
|----------|-------------|------------|-------------|
| macOS Apple Silicon | `darwin/arm64` | macOS 11 | Xcode Command Line Tools |
| macOS Intel | `darwin/amd64` | macOS 11 | Xcode Command Line Tools |
| Linux x86-64 (glibc) | `linux/amd64` | glibc 2.17 | gcc or clang |
| Linux ARM64 (glibc) | `linux/arm64` | glibc 2.17 | gcc or clang |
| Linux x86-64 (musl, e.g. Alpine) | `linux/amd64` with `-tags musl` | musl 1.2 | gcc and `musl-dev` |
| Linux ARM64 (musl, e.g. Alpine) | `linux/arm64` with `-tags musl` | musl 1.2 | gcc and `musl-dev` |
| Windows x86-64 | `windows/amd64` | Windows 10 | [mingw-w64](https://www.mingw-w64.org/) gcc on `PATH` |

```bash
export CGO_ENABLED=1
```

Go cannot tell musl from glibc, so on Alpine build with the tag `musl`:

```bash
apk add gcc musl-dev
go build -tags musl .
```

`go run` and `go test` need it too. Without it the link fails with
``undefined reference to `fopen64'``.

Not supported in this release: Windows builds using MSVC. `go mod vendor` is not supported because it does not
copy the `lib/` directories.

## Quick start

The package is named `marketdata`, which differs from the last part of the
module path, so the examples write the name on the import line. It is optional.

```go
package main

import (
    "fmt"
    "log"

    marketdata "github.com/fugle-dev/fugle-marketdata-go/v3"
)

func main() {
    client, err := marketdata.NewFugleRestClient(marketdata.WithApiKey("your-api-key"))
    if err != nil {
        log.Fatal(err)
    }
    defer client.Destroy()

    quote, err := client.Stock().Intraday().GetQuote("2330", nil)
    if err != nil {
        log.Fatal(err)
    }
    fmt.Printf("%+v\n", quote)
}
```

Full API documentation and WebSocket examples:
<https://github.com/fugle-dev/fugle-marketdata-sdk/tree/main/bindings/go>

## Futures and options after hours

FutOpt requests and subscriptions are for the regular session unless you ask
for after hours; leaving it out is not an error. Contract symbols expire, so
look them up first:

```go
// client: a REST client; ws: a connected WebSocket client created with
// marketdata.WithEndpoint(marketdata.WebSocketEndpointFutOpt)
contracts, err := client.Futopt().Intraday().GetTickers("FUTURE", &marketdata.FutOptTickersParams{
    Product:    marketdata.String("TXF"),
    AfterHours: marketdata.Bool(true),
})

// symbol: one of the contracts listed above
quote, err := client.Futopt().Intraday().GetQuote(symbol,
    &marketdata.AfterHoursParams{AfterHours: marketdata.Bool(true)})

err = ws.Subscribe("trades", symbol, marketdata.WithAfterHours(true))
```

## Versioning

The Go module shares its version number with every other package of the SDK
(Python, Node.js, C#, C++ and the Rust crates). It is offered from `3.0.0`:
there is no 1.x or 2.x, and the major version is part of the import path
(`/v3`). The `0.2.0-rc.N` pre-releases used the path without it.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.
