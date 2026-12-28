#!/usr/bin/env bash
# Build and run a throwaway consumer against an assembled Go module
# (scripts/assemble-go-module.sh output) on the current host.
#
# Usage:
#   scripts/smoke-go-module.sh <module-dir> <version>
#
# Running it (not just building) matters: the generated bindings verify UniFFI
# API checksums at init and panic if bindings/go/marketdata/marketdata_uniffi.go
# is stale. The consumer must link the static archive, not a shared library.
#
# Environment:
#   GOOS / GOARCH    Honoured by `go build`, e.g. GOARCH=amd64 on an arm64 Mac
#                    to link the darwin_amd64 archive.
#   GOFLAGS          Honoured too: -tags=musl links the musl archive on Alpine.
#   SMOKE_TLS        Set to 1 to also send one request with a fake key, which
#                    must come back as an authentication error. Shows that TLS
#                    works and the system's CA certificates are found.
#   SMOKE_LINK_ONLY  Set to 1 to build and check linking but not run the
#                    consumer, for a target the host cannot execute.
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <module-dir> <version>" >&2
  exit 2
fi

MODULE="$(cd "$1" && pwd)"
VERSION="${2#v}"
MODULE_PATH="$(awk '$1 == "module" { print $2; exit }' "$MODULE/go.mod")"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

cd "$WORK"
cat > go.mod <<GOMOD
module example.com/consumer

go 1.23

require ${MODULE_PATH} v${VERSION}

replace ${MODULE_PATH} => "${MODULE}"
GOMOD
sed "s|@MODULE_PATH@|${MODULE_PATH}|" > main.go <<'GO'
package main

import (
	"errors"
	"fmt"
	"os"

	// No alias: the package is named marketdata, not after the import path.
	"@MODULE_PATH@"
)

func main() {
	// The hand-written constructor, not the generated one: it is what
	// users call, and it once returned a typed-nil error on success.
	client, err := marketdata.NewFugleRestClient(marketdata.WithApiKey("smoke-test-key"))
	if err != nil {
		fmt.Println("constructor error:", err)
		os.Exit(1)
	}
	defer client.Destroy()
	fmt.Printf("ok: %T\n", client.Stock().Intraday())
	if os.Getenv("SMOKE_TLS") == "1" {
		_, err := client.Stock().Intraday().GetQuote("2330", nil)
		if !errors.Is(err, marketdata.ErrMarketDataErrorAuthError) {
			fmt.Println("expected an authentication error for the fake key, got:", err)
			os.Exit(1)
		}
		fmt.Println("ok: TLS request completed:", err)
	}
}
GO
# The module's go.mod may require a newer patch release than the consumer
# declares; let the go command reconcile it.
go mod tidy
CGO_ENABLED=1 go build -o consumer .
echo "Host: $(uname -m) / $(go env GOOS)/$(go env GOARCH)"
echo "Dynamic dependencies:"
if [[ "$(uname -s)" == "Darwin" ]]; then
  otool -L consumer | tee deps.txt
else
  ldd consumer | tee deps.txt
fi
if grep -q marketdata_uniffi deps.txt; then
  echo "error: consumer is dynamically linked to marketdata_uniffi; expected static linking" >&2
  exit 1
fi
# A plain alpine image has no libgcc; the docs promise it needs none.
if grep -q ld-musl deps.txt && grep -q libgcc_s deps.txt; then
  echo "error: consumer needs libgcc_s, which a plain Alpine image does not have" >&2
  exit 1
fi
if [[ "${SMOKE_LINK_ONLY:-0}" == "1" ]]; then
  echo "SMOKE_LINK_ONLY=1: consumer linked, not run"
  exit 0
fi
env -u LD_LIBRARY_PATH -u DYLD_LIBRARY_PATH ./consumer
