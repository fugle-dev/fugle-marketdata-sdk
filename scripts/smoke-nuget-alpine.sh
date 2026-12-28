#!/usr/bin/env bash
# Install the packed Fugle.MarketData nupkg from a local folder in an Alpine
# (musl) container, check which native library it loads and send one request
# with a fake key, which must come back as an authentication error. Needs
# Docker.
#
# Usage:
#   scripts/smoke-nuget-alpine.sh <nupkg-dir> <version> <rid>
#
# Example:
#   scripts/smoke-nuget-alpine.sh nupkg 3.0.0 linux-musl-x64
#
# Environment:
#   DOCKER_DEFAULT_PLATFORM  Honoured by docker, e.g. linux/amd64 on an arm64
#                            host.
set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo "usage: $0 <nupkg-dir> <version> <rid>" >&2
  exit 2
fi

NUPKG="$(cd "$1" && pwd)"

docker run --rm -i -v "$NUPKG:/nupkg:ro" -e VERSION="$2" -e RID="$3" \
  mcr.microsoft.com/dotnet/sdk:10.0-alpine sh -eu <<'SH'
# This script is the shell's stdin: keep dotnet from reading the rest of it.
dotnet new console -o /smoke < /dev/null
cd /smoke
# Only the local folder: a version that is already on nuget.org must not be
# tested instead of the nupkg packed here.
cat > nuget.config <<'XML'
<configuration>
  <packageSources>
    <clear />
    <add key="local" value="/nupkg" />
  </packageSources>
</configuration>
XML
dotnet add package Fugle.MarketData --version "$VERSION" < /dev/null
cat > Program.cs <<'CS'
using System;
using System.IO;
using System.Linq;
using FugleMarketData;

using var client = new RestClient(new RestClientOptions { ApiKey = "smoke-test-token" });
try
{
    await client.Stock.Intraday.GetQuoteAsync("2330");
    throw new Exception("expected an authentication error for the fake key");
}
catch (MarketDataException.AuthException e)
{
    Console.WriteLine($"TLS request completed: {e.Message}");
}

// The package also holds the glibc library; it must not be the one in use.
var rid = Environment.GetEnvironmentVariable("RID");
var loaded = File.ReadLines("/proc/self/maps").First(l => l.Contains("libmarketdata_uniffi"));
if (!loaded.Contains($"/runtimes/{rid}/native/")) throw new Exception($"expected the {rid} library, loaded: {loaded}");
Console.WriteLine($"OK: Fugle.MarketData works on Alpine with its {rid} library");
CS
dotnet run < /dev/null
SH
