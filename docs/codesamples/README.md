# Code samples for the API reference

`codesamples.json` holds the SDK code samples that developer.fugle.tw merges
into its OpenAPI spec as `x-codeSamples` (#547, #552). The key is
`"<METHOD> <spec path>"` for a REST endpoint and `"WS <stock|futopt> <channel>"`
for a WebSocket channel (#557), REST keys first; the value is a list of `{ "lang", "label", "source" }`
with `lang` one of `python`, `node`, `csharp`, `go`, `rust`.

The docs site copies the file from a release tag (for example `v3.0.0`), not
from `main`, so that the samples match a published SDK.

`codesamples.json` is generated: do not edit it by hand.

## Add or change a sample

1. `endpoints.json` maps each key, in output order, to a `slug` and to what its
   samples send: the `request` of a REST endpoint, or the `subscribe`
   (`channel` and `symbol`) of a WebSocket channel, whose slug is
   `ws-<stock|futopt>-<channel>`. A new key needs an entry here and a line in
   `EXPECTED` in `scripts/build-codesamples.py`.
2. The source of a sample is `python/<slug>.py`, `node/<slug>.js`,
   `csharp/<slug>.cs`, `go/<slug>/main.go` or `rust/<slug>.rs`. It is a
   complete program with the API key written `YOUR_API_KEY`: a REST sample
   makes one call and prints the result; a WebSocket sample connects,
   subscribes to one channel, prints every message and runs until it is
   stopped. Every key needs all five; where an SDK
   has no method for one, leave the file out and list the pair in `MISSING`
   in `scripts/build-codesamples.py`.
3. Use the same parameter values in every language, taken from the endpoint's
   documentation page, so that the response example there matches. The
   WebSocket samples use the symbols of the REST ones and the regular session.
4. A Python sample must also run on 2.x: pass every REST parameter by keyword
   under the API's own name (`from_` for `from`), `subscribe` a dict, and listen
   to `message`. 2.x sends an unknown keyword as it is and the server ignores
   it, so `from_date` would return the wrong dates without an error. `--check`
   refuses the other forms.

## Rebuild and check

```sh
python3 scripts/build-codesamples.py          # write codesamples.json
python3 scripts/build-codesamples.py --check  # what CI runs
```

CI also runs every sample against a local server, never the real API. A REST
sample must exit 0, write nothing to stderr and send exactly the recorded `request`
(parameter order aside). Where an SDK is known to send something else, that
difference is listed in `EXCEPTIONS` in `scripts/check-codesamples-run.py`.

A WebSocket sample is served by a local WebSocket server that accepts the
credentials, acknowledges the subscription and sends one `data` message. The
sample must authenticate with `YOUR_API_KEY` on the stock or futopt path of its
key, send exactly the one `subscribe` recorded, print that message, still be
running when it is stopped and write nothing to stderr.

C#, Go and Rust are run from copies pointed at the server; the sources are
also compiled as they are. The Rust samples have no `Cargo.toml` of their own:
the check builds them against `rust/` with the versions in `Cargo.lock`,
offline.

To do the same locally, from the repository root:

```sh
# Python, in an environment with the SDK installed (`maturin develop` in py/)
python3 scripts/check-codesamples-run.py python

# Node.js, after `npm ci` and `npm run build` in js/
(cd js && npx tsc -p ../docs/codesamples/node)
python3 scripts/check-codesamples-run.py node

# C# and Go, after `cargo build --release -p marketdata-uniffi`
scripts/check-codesamples-csharp.sh
(cd docs/codesamples/go && go vet ./... && go build ./...)
python3 scripts/check-codesamples-run.py csharp
python3 scripts/check-codesamples-run.py go

# Rust
cargo fetch --locked
python3 scripts/check-codesamples-run.py rust
```
