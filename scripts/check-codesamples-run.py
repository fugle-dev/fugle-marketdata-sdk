#!/usr/bin/env python3
"""Run the code samples against a local server (#547, #552, #557).

    scripts/check-codesamples-run.py python   # with the interpreter that has the SDK
    scripts/check-codesamples-run.py node     # after `npm run build` in js/
    scripts/check-codesamples-run.py csharp   # after `cargo build --release -p marketdata-uniffi`
    scripts/check-codesamples-run.py go       # the same
    scripts/check-codesamples-run.py rust     # after `cargo fetch`

C#, Go and Rust are compiled from copies of the samples that take the server's
address from the environment. `--build <dir>` only compiles them, and
`--prebuilt <dir>` runs what that left, so that CI can run them under
scripts/loopback-only.py.

A REST sample must exit 0, write nothing to stderr, and send exactly the
request endpoints.json records for its endpoint. The server answers `{}`.

A WebSocket sample runs until stopped. It must authenticate with the
placeholder key on the stock or futopt path of its key, send exactly the one
subscription endpoints.json records, print the data message the server then
sends, keep running, and write nothing to stderr.
"""

import argparse
import base64
import hashlib
import importlib.util
import json
import os
import re
import shutil
import socketserver
import struct
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qsl, unquote, urlencode, urlsplit

ROOT = Path(__file__).resolve().parent.parent
DIR = ROOT / "docs" / "codesamples"
URL_VARIABLE = "CODESAMPLES_BASE_URL"
API_KEY = "YOUR_API_KEY"
# Where the SDKs connect unless told otherwise; the version differs by product.
DEFAULT_BASE_URL = "wss://api.fugle.tw/marketdata"
WS_PATHS = {"stock": "/v1.0/stock/streaming", "futopt": "/v1.1/futopt/streaming"}
# How long to wait for the data message, and how long the sample must then go
# on running, in which a second subscription or a late error shows.
WS_TIMEOUT = 60
WS_SETTLE = 1.0

spec = importlib.util.spec_from_file_location("build_codesamples", ROOT / "scripts" / "build-codesamples.py")
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)

# Where an SDK is known to differ from what endpoints.json records, only the
# difference. For a REST sample, "add" holds the parameters the SDK adds to the
# request and "suffix" what it appends to a value. For a WebSocket sample, "add"
# holds the fields its subscribe frame has besides the channel and symbol.
EXCEPTIONS = {
    # FubonNeo's request classes add these two whenever isNormal is true.
    ("csharp", "stock-intraday-tickers"): {"add": {"isAttention": "false", "isDisposition": "false"}},
    # From and To are DateTime, so a month is sent as its first day; the server
    # reads the year and month only.
    ("csharp", "stock-ownership-director-holdings"): {"suffix": {"from": "-01", "to": "-01"}},
}

# What each language is run or compiled with, and what to install to get it.
TOOLS = {"node": ("node", "Node.js"), "csharp": ("dotnet", "the .NET SDK"), "go": ("go", "Go"), "rust": ("cargo", "Rust")}

# Each runs a sample unchanged, with the client pointed at the local server.
PYTHON_SHIM = """
import runpy, sys
import fugle_marketdata
real = fugle_marketdata.RestClient
fugle_marketdata.RestClient = lambda **options: real(base_url=sys.argv[2], **options)
runpy.run_path(sys.argv[1], run_name="__main__")
"""
NODE_SHIM = """
const Module = require('module');
const [sample, baseUrl, sdk] = process.argv.slice(1);
const load = Module._load;
Module._load = function (request, ...rest) {
  if (request !== '@fugle/marketdata') return load.call(this, request, ...rest);
  const real = load.call(this, sdk, ...rest);
  class RestClient extends real.RestClient {
    constructor(options) { super({ ...options, baseUrl }); }
  }
  return { ...real, RestClient };
};
require(sample);
"""
PYTHON_WS_SHIM = """
import runpy, sys
import fugle_marketdata
real = fugle_marketdata.WebSocketClient
fugle_marketdata.WebSocketClient = lambda **options: real(base_url=sys.argv[2], **options)
runpy.run_path(sys.argv[1], run_name="__main__")
"""
NODE_WS_SHIM = """
const Module = require('module');
const [sample, baseUrl, sdk] = process.argv.slice(1);
const load = Module._load;
Module._load = function (request, ...rest) {
  if (request !== '@fugle/marketdata') return load.call(this, request, ...rest);
  const real = load.call(this, sdk, ...rest);
  class WebSocketClient extends real.WebSocketClient {
    constructor(options) { super({ ...options, baseUrl }); }
  }
  return { ...real, WebSocketClient };
};
require(sample);
"""


def is_websocket(slug):
    return slug.startswith("ws-")


def parse(request):
    """A request as (path, query parameters in no particular order)."""
    url = urlsplit(request)
    return unquote(url.path), sorted(parse_qsl(url.query, keep_blank_values=True))


def expected_request(lang, slug, request):
    """What `lang` should send for `request`, parsed."""
    path, query = parse(request)
    difference = EXCEPTIONS.get((lang, slug), {})
    suffix = difference.get("suffix", {})
    query = [(name, value + suffix.get(name, "")) for name, value in query]
    return path, sorted(query + list(difference.get("add", {}).items()))


def problems(lang, slug, request, returncode, stderr, sent):
    """Why a run of a sample fails, `request` being the one recorded for it."""
    expected = expected_request(lang, slug, request)
    if returncode != 0:
        yield f"exit status {returncode}"
    if stderr:
        yield f"wrote to stderr:\n{stderr}"
    if [parse(r) for r in sent] != [expected]:
        path, query = expected
        wanted = path + ("?" + urlencode(query, safe=",!") if query else "")
        yield f"sent {sent}, expected ['{wanted}']"


def ws_problems(lang, slug, subscribe, returncode, stdout, stderr, marker, seen):
    """Why a run of a WebSocket sample fails. `returncode` is None if it was
    still running when it was stopped."""
    path = WS_PATHS[slug.split("-")[1]]
    expected = dict(subscribe, **EXCEPTIONS.get((lang, slug), {}).get("add", {}))
    if marker not in stdout:
        yield "did not print the data message"
    if returncode is not None:
        yield f"exited by itself with status {returncode}"
    if stderr:
        yield f"wrote to stderr:\n{stderr}"
    if seen["paths"] != [path]:
        yield f"connected to {seen['paths']}, expected ['{path}']"
    keys = [data.get("apikey") if isinstance(data, dict) else data for data in seen["auth"]]
    if keys != [API_KEY]:
        yield f"authenticated with {seen['auth']}, expected the apikey {API_KEY} once"
    if seen["subscribe"] != [expected]:
        yield f"subscribed {seen['subscribe']}, expected [{expected}]"
    for text in seen["unparseable"]:
        yield f"unparseable message: {text}"


class WebSocketHandler(socketserver.StreamRequestHandler):
    """Enough of RFC 6455 and of the streaming protocol to serve one sample."""

    def handle(self):
        try:
            if self.handshake():
                self.serve()
        except (ConnectionError, EOFError):
            pass  # the sample was stopped

    def handshake(self):
        request = self.rfile.readline().decode("latin-1").split()
        headers = {}
        while True:
            line = self.rfile.readline().decode("latin-1").strip()
            if not line:
                break
            name, _, value = line.partition(":")
            headers[name.lower()] = value.strip()
        if len(request) < 2 or "sec-websocket-key" not in headers:
            return False
        self.server.seen["paths"].append(request[1])
        accept = headers["sec-websocket-key"] + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        accept = base64.b64encode(hashlib.sha1(accept.encode()).digest()).decode()
        self.wfile.write(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Accept: {accept}\r\n\r\n".encode()
        )
        return True

    def read(self, length):
        data = self.rfile.read(length)
        if len(data) != length:
            raise EOFError
        return data

    def read_frame(self):
        first, second = self.read(2)
        length = second & 0x7F
        if length == 126:
            length = struct.unpack("!H", self.read(2))[0]
        elif length == 127:
            length = struct.unpack("!Q", self.read(8))[0]
        mask = self.read(4) if second & 0x80 else bytes(4)
        payload = bytes(byte ^ mask[i % 4] for i, byte in enumerate(self.read(length)))
        return bool(first & 0x80), first & 0x0F, payload

    def write_frame(self, opcode, payload):
        length = len(payload)
        if length < 126:
            header = struct.pack("!BB", 0x80 | opcode, length)
        else:
            header = struct.pack("!BBH", 0x80 | opcode, 126, length)
        self.wfile.write(header + payload)

    def send(self, event, **fields):
        self.write_frame(1, json.dumps(dict(event=event, **fields)).encode())

    def serve(self):
        message = b""
        while True:
            final, opcode, payload = self.read_frame()
            if opcode == 8:
                self.write_frame(8, payload[:2])
                return
            if opcode == 9:
                self.write_frame(10, payload)
            if opcode not in (0, 1, 2):
                continue
            message += payload
            if final:
                try:
                    self.answer(json.loads(message))
                except (ValueError, AttributeError, TypeError):
                    # Kept for ws_problems, and the connection goes on.
                    self.server.seen["unparseable"].append(message.decode("utf-8", "replace"))
                message = b""

    def answer(self, frame):
        event, data = frame.get("event"), frame.get("data")
        if data is not None and not isinstance(data, dict):
            raise TypeError("data is not an object")
        if event == "auth":
            self.server.seen["auth"].append(data)
            self.send("authenticated", data={"message": "Authenticated successfully"})
        elif event == "ping":
            self.send("pong", data=data or {})
        elif event == "subscribe":
            # Answered whatever it asks for: ws_problems compares it.
            self.server.seen["subscribe"].append(data)
            channel, symbol = data.get("channel"), data.get("symbol")
            self.send("subscribed", data={"id": "codesample", "channel": channel, "symbol": symbol})
            self.send(
                "data",
                data={"symbol": symbol, "marker": self.server.marker},
                id="codesample",
                channel=channel,
            )


class WebSocketServer(socketserver.ThreadingTCPServer):
    daemon_threads = True

    def __init__(self):
        super().__init__(("127.0.0.1", 0), WebSocketHandler)
        self.marker = f"codesample-{uuid.uuid4().hex}"
        self.seen = {"paths": [], "auth": [], "subscribe": [], "unparseable": []}


def run_ws_sample(lang, slug, subscribe, work, env):
    """Run one until it has printed the data message, then stop it."""
    server = WebSocketServer()
    threading.Thread(target=server.serve_forever, args=(0.05,), daemon=True).start()
    base_url = f"ws://127.0.0.1:{server.server_address[1]}"
    # The output goes to a pipe, which Python would hold back.
    env = dict(env, PYTHONUNBUFFERED="1", NO_PROXY="127.0.0.1", no_proxy="127.0.0.1", **{URL_VARIABLE: base_url})
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        process = subprocess.Popen(
            command(lang, slug, work, base_url), env=env, stdin=subprocess.DEVNULL, stdout=out, stderr=err
        )

        def read(file):
            file.seek(0)
            return file.read().decode("utf-8", "replace")

        try:
            deadline = time.monotonic() + WS_TIMEOUT
            while server.marker not in read(out) and process.poll() is None and time.monotonic() < deadline:
                time.sleep(0.05)
            if server.marker in read(out):
                time.sleep(WS_SETTLE)
            returncode = process.poll()
        finally:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            server.shutdown()
            server.server_close()
        stdout, stderr = read(out), read(err)
    return list(ws_problems(lang, slug, subscribe, returncode, stdout, stderr, server.marker, server.seen))


def replace_once(path, slug, old, new):
    text = path.read_text(encoding="utf-8")
    if text.count(old) != 1:
        sys.exit(f"{slug}: expected `{old}` exactly once in {path.name}")
    path.write_text(text.replace(old, new), encoding="utf-8")


def rewrite_csharp_websocket(path, slug):
    """Point the client at the server, keeping the endpoint the sample chose."""
    pattern = r'new WebSocketClient\("YOUR_API_KEY", new PrintListener\(\)(?:, (WebSocketEndpoint\.\w+))?\)'

    def options(match):
        endpoint = f", Endpoint = {match.group(1)}" if match.group(1) else ""
        return (
            'new WebSocketClient(new WebSocketClientOptions { ApiKey = "YOUR_API_KEY", '
            f'BaseUrl = Environment.GetEnvironmentVariable("{URL_VARIABLE}"){endpoint} }}, new PrintListener())'
        )

    text, count = re.subn(pattern, options, path.read_text(encoding="utf-8"))
    if count != 1:
        sys.exit(f"{slug}: expected `new WebSocketClient(\"YOUR_API_KEY\", new PrintListener()` exactly once in {path.name}")
    path.write_text(text, encoding="utf-8")


def compile_csharp(slugs, work):
    sources = work / "src"
    sources.mkdir(parents=True, exist_ok=True)
    for slug in slugs:
        copy = sources / f"{slug}.cs"
        shutil.copy(DIR / "csharp" / copy.name, copy)
        if is_websocket(slug):
            rewrite_csharp_websocket(copy, slug)
            continue
        replace_once(
            copy,
            slug,
            'new RestClient("YOUR_API_KEY")',
            'new RestClient(new RestClientOptions { ApiKey = "YOUR_API_KEY", '
            f'BaseUrl = Environment.GetEnvironmentVariable("{URL_VARIABLE}") }})',
        )
    script = ROOT / "scripts" / "check-codesamples-csharp.sh"
    subprocess.run([str(script), str(sources), str(work / "build")], check=True)


def compile_go(slugs, work):
    sources = work / "src"
    shutil.rmtree(sources, ignore_errors=True)
    shutil.copytree(DIR / "go", sources)
    replace_once(sources / "go.mod", "go.mod", "=> ../../../bindings", f"=> {(ROOT / 'bindings').as_posix()}")
    for slug in slugs:
        copy = sources / slug / "main.go"
        replace_once(copy, slug, '\t"log"\n', '\t"log"\n\t"os"\n')
        replace_once(
            copy,
            slug,
            'marketdata.WithApiKey("YOUR_API_KEY")',
            f'marketdata.WithApiKey("YOUR_API_KEY"), marketdata.WithBaseUrl(os.Getenv("{URL_VARIABLE}"))',
        )
    (work / "bin").mkdir(exist_ok=True)
    subprocess.run(["go", "build", "-o", str(work / "bin") + os.sep, "./..."], cwd=sources, check=True)


def compile_rust(slugs, work):
    """Build them as a package of their own that depends on rust/ by path,
    with the versions of the workspace's Cargo.lock, so nothing is resolved
    anew and the SDK never comes from crates.io."""
    package = work / "src"
    shutil.rmtree(package, ignore_errors=True)
    for directory in ("src/bin", "examples"):
        (package / directory).mkdir(parents=True)
    # `[workspace]`: this is not a member of any workspace above it.
    sdk = (ROOT / "rust").as_posix()
    manifest = (
        '[package]\nname = "codesamples"\nversion = "0.0.0"\nedition = "2021"\npublish = false\n\n'
        f'[dependencies]\nfugle-marketdata = {{ path = "{sdk}" }}\n\n'
        '[lints.rust]\nwarnings = "deny"\n\n[workspace]\n'
    )
    (package / "Cargo.toml").write_text(manifest, encoding="utf-8")
    shutil.copy(ROOT / "Cargo.lock", package / "Cargo.lock")
    for slug in slugs:
        source = DIR / "rust" / f"{slug}.rs"
        # The sample as it is, which is only checked, and the copy that is run.
        shutil.copy(source, package / "examples" / source.name)
        copy = package / "src" / "bin" / source.name
        shutil.copy(source, copy)
        if is_websocket(slug):
            # Only the host changes: the product and version stay the sample's.
            replace_once(
                copy,
                slug,
                "let client = WebSocketClient::new(config);",
                "let mut config = config;\n"
                f'    let local = std::env::var("{URL_VARIABLE}")?;\n'
                f'    config.url = config.url.replacen("{DEFAULT_BASE_URL}", &local, 1);\n'
                '    assert!(config.url.starts_with(&local), "unexpected default URL");\n'
                "    let client = WebSocketClient::new(config);",
            )
            continue
        replace_once(
            copy,
            slug,
            'RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()))',
            'RestClient::new(Auth::ApiKey("YOUR_API_KEY".to_string()))'
            f'.base_url(&std::env::var("{URL_VARIABLE}")?)',
        )
    target = Path(os.environ.get("CARGO_TARGET_DIR") or work / "target").resolve()
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    for arguments in (["check", "--examples"], ["build", "--bins"]):
        subprocess.run(["cargo", *arguments, "--offline"], cwd=package, env=env, check=True)
    (work / "bin").mkdir(exist_ok=True)
    for slug in slugs:
        shutil.copy(target / "debug" / slug, work / "bin" / slug)


def command(lang, slug, work, base_url):
    if lang == "python":
        shim = PYTHON_WS_SHIM if is_websocket(slug) else PYTHON_SHIM
        return [sys.executable, "-c", shim, str(DIR / "python" / f"{slug}.py"), base_url]
    if lang == "node":
        shim = NODE_WS_SHIM if is_websocket(slug) else NODE_SHIM
        return ["node", "-e", shim, str(DIR / "node" / f"{slug}.js"), base_url, str(ROOT / "js")]
    if lang == "csharp":
        return ["dotnet", str(work / "build" / slug / "bin" / "Debug" / "net8.0" / f"{slug}.dll")]
    return [str(work / "bin" / slug)]


requests = []


class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        requests.append(self.path)
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", "2")
        self.end_headers()
        self.wfile.write(b"{}")

    def log_message(self, *args):
        pass


def run(lang, samples, work):
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    base_url = f"http://127.0.0.1:{server.server_port}"

    env = dict(os.environ, **{URL_VARIABLE: base_url})
    library = str(ROOT / "target" / "release")
    for name in ("LD_LIBRARY_PATH", "DYLD_LIBRARY_PATH"):
        env[name] = os.pathsep.join(filter(None, [library, env.get(name)]))

    failed = 0
    for slug, request in samples.items():
        if is_websocket(slug):
            found = run_ws_sample(lang, slug, request, work, env)
        else:
            requests.clear()
            result = subprocess.run(
                command(lang, slug, work, base_url), env=env, capture_output=True, text=True, timeout=60
            )
            found = list(problems(lang, slug, request, result.returncode, result.stderr, requests))
        if found:
            failed += 1
            print(f"FAIL {lang} {slug}: " + "; ".join(found))

    server.shutdown()
    print(f"{len(samples)} {lang} samples run, {failed} failed")
    return failed


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("lang", choices=list(build.LANGS))
    phase = parser.add_mutually_exclusive_group()
    phase.add_argument("--build", type=Path, metavar="DIR")
    phase.add_argument("--prebuilt", type=Path, metavar="DIR")
    args = parser.parse_args()
    compiler = {"csharp": compile_csharp, "go": compile_go, "rust": compile_rust}.get(args.lang)
    if compiler is None and (args.build or args.prebuilt):
        parser.error("--build and --prebuilt are for csharp, go and rust")
    # What `--prebuilt` left of go and rust are programs of their own.
    if args.lang in TOOLS and not (args.prebuilt and args.lang in ("go", "rust")):
        tool, install = TOOLS[args.lang]
        if not shutil.which(tool):
            sys.exit(f"{tool} not found: install {install} to check the {args.lang} samples")

    endpoints = json.loads((DIR / "endpoints.json").read_text(encoding="utf-8"))
    samples = {
        endpoint["slug"]: endpoint["subscribe" if is_websocket(endpoint["slug"]) else "request"]
        for key, endpoint in endpoints.items()
        if (key, args.lang) not in build.MISSING
    }
    absent = [s for s in samples if not (DIR / build.LANGS[args.lang][1].format(s)).is_file()]
    if absent or not samples:
        sys.exit(f"no {args.lang} sample for: {', '.join(absent) or 'any endpoint'}")

    with tempfile.TemporaryDirectory() as temporary:
        work = (args.build or args.prebuilt or Path(temporary)).resolve()
        if compiler and not args.prebuilt:
            compiler(samples, work)
        if args.build:
            return
        sys.exit(1 if run(args.lang, samples, work) else 0)


if __name__ == "__main__":
    main()
