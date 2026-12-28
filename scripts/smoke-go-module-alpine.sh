#!/usr/bin/env bash
# Run scripts/smoke-go-module.sh in an Alpine (musl) container with
# `-tags musl` and one TLS request. Needs Docker.
#
# Usage:
#   scripts/smoke-go-module-alpine.sh <module-dir> <version>
#
# Environment:
#   DOCKER_DEFAULT_PLATFORM  Honoured by docker, e.g. linux/amd64 on an arm64
#                            host.
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <module-dir> <version>" >&2
  exit 2
fi

MODULE="$(cd "$1" && pwd)"
SCRIPTS="$(cd "$(dirname "$0")" && pwd)"

docker run --rm \
  -v "$SCRIPTS:/scripts:ro" \
  -v "$MODULE:/module:ro" \
  -e GOFLAGS=-tags=musl \
  -e SMOKE_TLS=1 \
  golang:1.23-alpine \
  sh -euc 'apk add --no-cache bash gcc musl-dev; exec /scripts/smoke-go-module.sh /module "$1"' _ "$2"
