# Code samples for the API reference

`codesamples.json` holds the SDK code samples that developer.fugle.tw merges
into its OpenAPI spec as `x-codeSamples` (#547). The key is
`"<METHOD> <spec path>"`; the value is a list of `{ "lang", "label", "source" }`
with `lang` one of `python`, `node`, `csharp`, `go`.

The docs site copies the file from a release tag (for example `v3.0.0`), not
from `main`, so that the samples match a published SDK.

`codesamples.json` is generated: do not edit it by hand.

## Add or change a sample

1. `endpoints.json` maps each endpoint key to a slug, in output order. A new
   endpoint needs a line here.
2. The source of a sample is `python/<slug>.py`, `node/<slug>.js`,
   `csharp/<slug>.cs` or `go/<slug>/main.go`. It is a complete program that
   makes one call and prints the result, with the API key written
   `YOUR_API_KEY`. Where an SDK has no method for an endpoint, leave the file
   out.
3. Use the same parameter values in every language, taken from the endpoint's
   documentation page, so that the response example there matches.

## Rebuild and check

```sh
python3 scripts/build-codesamples.py          # write codesamples.json
python3 scripts/build-codesamples.py --check  # what CI runs
```

CI also compiles or runs every sample without calling the real API. To do the
same locally, from the repository root:

```sh
# Python, in an environment with the SDK installed (`maturin develop` in py/)
python3 scripts/check-codesamples-run.py python

# Node.js, after `npm ci` and `npm run build` in js/
(cd js && npx tsc -p ../docs/codesamples/node)
python3 scripts/check-codesamples-run.py node

# C# and Go, after `cargo build --release -p marketdata-uniffi`
scripts/check-codesamples-csharp.sh
(cd docs/codesamples/go && go vet ./... && go build ./...)
```
