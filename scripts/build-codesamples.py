#!/usr/bin/env python3
"""Build docs/codesamples/codesamples.json from the sample source files (#547).

    scripts/build-codesamples.py           write the file
    scripts/build-codesamples.py --check   fail if it is stale or a sample is invalid
"""

import ast
import json
import re
import sys
from pathlib import Path
from urllib.parse import parse_qsl, urlsplit

DIR = Path(__file__).resolve().parent.parent / "docs" / "codesamples"
OUTPUT = DIR / "codesamples.json"
PLACEHOLDER = "YOUR_API_KEY"

# In output order: lang -> (label, where the source of a slug lives).
LANGS = {
    "python": ("Python SDK", "python/{}.py"),
    "node": ("Node.js SDK", "node/{}.js"),
    "csharp": ("C# SDK", "csharp/{}.cs"),
    "go": ("Go SDK", "go/{}/main.go"),
    "rust": ("Rust SDK", "rust/{}.rs"),
}
# Files in the language directories that are not samples.
SUPPORT = {"go/go.mod", "node/tsconfig.json"}

# The endpoints (#547) and WebSocket channels (#557) of the API reference, kept
# here as well as in endpoints.json so that dropping one there is an error.
EXPECTED = (
    "GET /v1.0/stock/intraday/tickers",
    "GET /v1.0/stock/intraday/ticker/{symbol}",
    "GET /v1.0/stock/intraday/quote/{symbol}",
    "GET /v1.0/stock/intraday/candles/{symbol}",
    "GET /v1.0/stock/intraday/trades/{symbol}",
    "GET /v1.0/stock/intraday/volumes/{symbol}",
    "GET /v1.0/stock/snapshot/quotes/{market}",
    "GET /v1.0/stock/snapshot/movers/{market}",
    "GET /v1.0/stock/snapshot/actives/{market}",
    "GET /v1.0/stock/historical/candles/{symbol}",
    "GET /v1.0/stock/historical/stats/{symbol}",
    "GET /v1.0/stock/technical/sma/{symbol}",
    "GET /v1.0/stock/technical/rsi/{symbol}",
    "GET /v1.0/stock/technical/kdj/{symbol}",
    "GET /v1.0/stock/technical/macd/{symbol}",
    "GET /v1.0/stock/technical/bb/{symbol}",
    "GET /v1.0/stock/corporate-actions/dividends",
    "GET /v1.0/stock/corporate-actions/capital-changes",
    "GET /v1.0/stock/corporate-actions/listing-applicants",
    "GET /v1.0/stock/ownership/etf-holdings/{symbol}",
    "GET /v1.0/stock/ownership/institutional-trades/{symbol}",
    "GET /v1.0/stock/ownership/tdcc-distribution/{symbol}",
    "GET /v1.0/stock/ownership/director-holdings/{symbol}",
    "GET /v1.0/futopt/intraday/products",
    "GET /v1.0/futopt/intraday/tickers",
    "GET /v1.0/futopt/intraday/ticker/{symbol}",
    "GET /v1.0/futopt/intraday/quote/{symbol}",
    "GET /v1.0/futopt/intraday/candles/{symbol}",
    "GET /v1.0/futopt/intraday/trades/{symbol}",
    "GET /v1.0/futopt/intraday/volumes/{symbol}",
    "GET /v1.0/futopt/historical/candles/{product}",
    "GET /v1.0/futopt/historical/daily/{product}",
    "WS stock trades",
    "WS stock candles",
    "WS stock books",
    "WS stock aggregates",
    "WS stock indices",
    "WS futopt trades",
    "WS futopt candles",
    "WS futopt books",
    "WS futopt aggregates",
)
# (key, lang) pairs no SDK supports. Every other key needs all of LANGS.
MISSING = set()
PLACEHOLDERS = {"symbol", "market", "product"}

# What is passed as a credential in any of the languages.
CREDENTIAL = re.compile(
    r"""(?:api_key\s*=|[aA]piKey\s*[:=]|RestClient\(|WebSocketClient\(|WithApiKey\("""
    r"""|with_(?:api_key|bearer_token|sdk_token)\(|Auth::(?:ApiKey|BearerToken|SdkToken)\()\s*(['"])(.*?)\1"""
)
WS_KEY = re.compile(r"WS (stock|futopt) (\w+)")
# A long unbroken token with a digit in it, the shape of a real key.
KEY_LIKE = re.compile(r"(?=[A-Za-z0-9+=_-]*\d)[A-Za-z0-9+=_-]{32,}")


def load_endpoints():
    return json.loads((DIR / "endpoints.json").read_text(encoding="utf-8"))


def stray_files(slugs):
    for path in sorted(DIR.iterdir()):
        if path.is_dir() and path.name not in LANGS:
            yield f"{path.name}/"
    expected = {pattern.format(slug) for _, pattern in LANGS.values() for slug in slugs}
    for lang in LANGS:
        for path in sorted((DIR / lang).rglob("*")):
            name = path.relative_to(DIR).as_posix()
            if path.is_file() and name not in expected | SUPPORT:
                yield name


def build(endpoints):
    samples = {}
    for key, endpoint in endpoints.items():
        slug = endpoint["slug"]
        entries = []
        for lang, (label, pattern) in LANGS.items():
            path = DIR / pattern.format(slug)
            if path.is_file():
                source = path.read_text(encoding="utf-8")
                entries.append({"lang": lang, "label": label, "source": source})
        if entries:
            samples[key] = entries
    return samples


def check_request(key, endpoint):
    """A REST key and the request recorded for it."""
    method, _, path = key.partition(" ")
    if method != "GET":
        yield f"{key}: the method must be GET"
    for name in re.findall(r"\{([^}]*)\}", path):
        if name not in PLACEHOLDERS:
            yield f"{key}: unknown path parameter {{{name}}}"
    template = re.sub(r"\\\{\w+\\\}", "[^/?]+", re.escape(path))
    if not re.fullmatch(template + r"(\?.*)?", endpoint.get("request", "")):
        yield f"{key}: request {endpoint.get('request')} is not a request to this endpoint"


def check_channel(key, endpoint):
    """A WebSocket key and the subscription recorded for it."""
    match = WS_KEY.fullmatch(key)
    if not match:
        yield f"{key}: a WebSocket key is `WS stock <channel>` or `WS futopt <channel>`"
        return
    product, channel = match.groups()
    if channel == "indices" and product != "stock":
        yield f"{key}: only stock has an indices channel"
    subscribe = endpoint.get("subscribe", {})
    if set(subscribe) != {"channel", "symbol"} or not subscribe["symbol"]:
        yield f"{key}: subscribe must have a channel and a symbol, and nothing else"
    elif subscribe["channel"] != channel:
        yield f"{key}: subscribes to the {subscribe['channel']} channel"
    if "request" in endpoint:
        yield f"{key}: a WebSocket entry has no request"
    # check-codesamples-run.py tells the WebSocket samples by the slug.
    if endpoint["slug"] != f"ws-{product}-{channel}":
        yield f"{key}: the slug must be ws-{product}-{channel}"


def check_endpoints(samples, endpoints):
    for key in EXPECTED:
        if key not in endpoints:
            yield f"{key}: missing from endpoints.json"
    for key, endpoint in endpoints.items():
        if key not in EXPECTED:
            yield f"{key}: not an endpoint of the API reference"
        if key.startswith("WS "):
            yield from check_channel(key, endpoint)
        else:
            yield from check_request(key, endpoint)
        langs = {entry["lang"] for entry in samples.get(key, [])}
        for lang in LANGS:
            if lang not in langs and (key, lang) not in MISSING:
                yield f"{key}: no {lang} sample"


def check_missing(samples):
    """An entry of MISSING that no longer says anything true is an error."""
    for key, lang in sorted(MISSING):
        if key not in EXPECTED:
            yield f"MISSING ({key}, {lang}): not an endpoint of the API reference"
        if lang not in LANGS:
            yield f"MISSING ({key}, {lang}): lang must be one of {', '.join(LANGS)}"
        elif any(entry["lang"] == lang for entry in samples.get(key, [])):
            yield f"MISSING ({key}, {lang}): there is a sample, remove the entry"


def check_python(key, endpoint, source):
    """The Python samples also run on 2.x, which is installed by default until
    3.0.0 is out. Its REST methods take keywords only and send each one as it is
    spelled, so another spelling is ignored by the server, not refused. Its
    WebSocket subscribe takes a dict, and it has no raw_message event."""
    calls = [
        node
        for node in ast.walk(ast.parse(source))
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Attribute)
    ]
    if key.startswith("WS "):
        for call in calls:
            if call.func.attr == "subscribe" and (
                call.keywords or len(call.args) != 1 or not isinstance(call.args[0], ast.Dict)
            ):
                yield "subscribe must take one dict, for 2.x"
            arguments = call.args + [keyword.value for keyword in call.keywords]
            if call.func.attr == "on" and any(ast.unparse(value) == "'raw_message'" for value in arguments):
                yield "2.x has no raw_message event: use message"
        return
    names = {name for name in re.findall(r"\{(\w+)\}", key)}
    names |= {name for name, _ in parse_qsl(urlsplit(endpoint.get("request", "")).query)}
    names = {"from_" if name == "from" else name for name in names}
    calls = [call for call in calls if ast.unparse(call.func).startswith("client.")]
    if len(calls) != 1:
        yield "make the one request as client.<product>.<group>.<endpoint>(...), so that it can be checked"
    for call in calls:
        if call.args:
            yield "pass every parameter by keyword, for 2.x"
        for keyword in call.keywords:
            if keyword.arg is None:
                yield "write the parameters out instead of **"
            elif keyword.arg not in names:
                yield f"2.x sends {keyword.arg} as it is spelled: use one of {', '.join(sorted(names))}"


def validate(samples, endpoints):
    for key, entries in samples.items():
        if key not in endpoints:
            yield f"{key}: not in endpoints.json"
        for entry in entries:
            where = f"{key} ({entry.get('lang')})"
            if entry.get("lang") not in LANGS:
                yield f"{where}: lang must be one of {', '.join(LANGS)}"
            source = entry.get("source", "")
            credentials = [m.group(2) for m in CREDENTIAL.finditer(source)]
            if (
                PLACEHOLDER not in source
                or any(value != PLACEHOLDER for value in credentials)
                or KEY_LIKE.search(source)
            ):
                yield f"{where}: the only API key allowed is {PLACEHOLDER}"
            if entry.get("lang") == "python" and key in endpoints:
                try:
                    for problem in check_python(key, endpoints[key], source):
                        yield f"{where}: {problem}"
                except SyntaxError as error:
                    yield f"{where}: {error}"


def main():
    check = sys.argv[1:] == ["--check"]
    if sys.argv[1:] and not check:
        sys.exit(__doc__)

    endpoints = load_endpoints()
    samples = build(endpoints)
    text = json.dumps(samples, indent=2, ensure_ascii=False) + "\n"

    slugs = [endpoint["slug"] for endpoint in endpoints.values()]
    errors = [f"{name}: not a sample of any endpoint" for name in stray_files(slugs)]
    errors += check_endpoints(samples, endpoints)
    errors += check_missing(samples)
    errors += validate(samples, endpoints)
    if check:
        committed = OUTPUT.read_text(encoding="utf-8") if OUTPUT.is_file() else ""
        if committed != text:
            errors.append("codesamples.json is stale: run scripts/build-codesamples.py")
        try:
            errors += validate(json.loads(committed or "{}"), endpoints)
        except json.JSONDecodeError as error:
            errors.append(f"codesamples.json is not valid JSON: {error}")

    if errors:
        print("\n".join(dict.fromkeys(errors)), file=sys.stderr)
        sys.exit(1)
    if not check:
        OUTPUT.write_bytes(text.encode("utf-8"))
    count = sum(len(entries) for entries in samples.values())
    print(f"{len(samples)} keys, {count} samples")


if __name__ == "__main__":
    main()
