#!/usr/bin/env python3
"""Tests for scripts/check-codesamples-run.py.

Run with either of:

    python3 scripts/test_check_codesamples_run.py
    python3 -m pytest scripts/test_check_codesamples_run.py

Needs `node` and `cargo` on PATH, but no built SDK: the SMA samples and a
WebSocket sample are copied to a temp directory together with a few lines
standing in for each SDK.
"""
from __future__ import annotations

import importlib.util
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

ROOT = Path(__file__).resolve().parent.parent
SLUG = "stock-technical-sma"
KEY = "GET /v1.0/stock/technical/sma/{symbol}"

spec = importlib.util.spec_from_file_location("check_run", ROOT / "scripts" / "check-codesamples-run.py")
check_run = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_run)

FAKE_NODE = """
const http = require('http');
exports.RestClient = class {
  constructor({ baseUrl }) {
    const sma = ({ symbol, ...query }) => new Promise((resolve, reject) => {
      const url = `${baseUrl}/v1.0/stock/technical/sma/${symbol}?${new URLSearchParams(query)}`;
      http.get(url, (response) => response.resume().on('end', () => resolve({}))).on('error', reject);
    });
    this.stock = { technical: { sma } };
  }
};
"""
FAKE_PYTHON = """
from types import SimpleNamespace
from urllib.parse import urlencode
from urllib.request import urlopen


def RestClient(api_key, base_url):
    def sma(symbol, **query):
        names = {"from_date": "from", "to_date": "to"}
        query = urlencode({names.get(k, k): v for k, v in query.items()})
        return urlopen(f"{base_url}/v1.0/stock/technical/sma/{symbol}?{query}").read()

    return SimpleNamespace(stock=SimpleNamespace(technical=SimpleNamespace(sma=sma)))
"""
FAKE_RUST = r"""
use std::io::{Read, Write};

pub enum Auth {
    ApiKey(String),
}

pub struct RestClient(String);
impl RestClient {
    pub fn new(_: Auth) -> Self {
        Self(String::new())
    }
    pub fn base_url(self, url: &str) -> Self {
        Self(url.to_string())
    }
    pub fn stock(&self) -> Sma {
        Sma(self.0.clone(), Vec::new())
    }
}

pub struct Sma(String, Vec<(&'static str, String)>);
impl Sma {
    fn set(mut self, name: &'static str, value: impl ToString) -> Self {
        self.1.push((name, value.to_string()));
        self
    }
    pub fn technical(self) -> Self {
        self
    }
    pub fn sma(self) -> Self {
        self
    }
    pub fn symbol(self, value: &str) -> Self {
        self.set("symbol", value)
    }
    pub fn from(self, value: &str) -> Self {
        self.set("from", value)
    }
    pub fn to(self, value: &str) -> Self {
        self.set("to", value)
    }
    pub fn timeframe(self, value: &str) -> Self {
        self.set("timeframe", value)
    }
    pub fn period(self, value: u32) -> Self {
        self.set("period", value)
    }
    pub fn send(self) -> std::io::Result<String> {
        let host = self.0.trim_start_matches("http://");
        let query: Vec<String> = self.1[1..].iter().map(|(n, v)| format!("{n}={v}")).collect();
        let mut stream = std::net::TcpStream::connect(host)?;
        write!(
            stream,
            "GET /v1.0/stock/technical/sma/{}?{} HTTP/1.0\r\nHost: {host}\r\n\r\n",
            self.1[0].1,
            query.join("&")
        )?;
        let mut response = String::new();
        stream.read_to_string(&mut response)?;
        Ok("{}".to_string())
    }
}
"""


class RunTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        directory = self.root / "docs" / "codesamples"
        for name in ("scripts", "js", "fake", "docs/codesamples/node", "docs/codesamples/python"):
            (self.root / name).mkdir(parents=True)
        for script in ("check-codesamples-run.py", "build-codesamples.py"):
            shutil.copy(ROOT / "scripts" / script, self.root / "scripts")
        endpoints = json.loads((ROOT / "docs" / "codesamples" / "endpoints.json").read_text(encoding="utf-8"))
        (directory / "endpoints.json").write_text(json.dumps({KEY: endpoints[KEY]}), encoding="utf-8")
        self.samples = {}
        for lang, suffix in (("node", "js"), ("python", "py")):
            self.samples[lang] = directory / lang / f"{SLUG}.{suffix}"
            shutil.copy(ROOT / "docs" / "codesamples" / lang / f"{SLUG}.{suffix}", self.samples[lang])
        (self.root / "js" / "index.js").write_text(FAKE_NODE, encoding="utf-8")
        (self.root / "fake" / "fugle_marketdata.py").write_text(FAKE_PYTHON, encoding="utf-8")
        self.add_fake_rust(directory)

    def add_fake_rust(self, directory):
        for name in ("rust/src", "docs/codesamples/rust"):
            (self.root / name).mkdir(parents=True)
        (self.root / "rust" / "Cargo.toml").write_text(
            '[package]\nname = "fugle-marketdata"\nversion = "0.0.0"\nedition = "2021"\n\n[workspace]\n',
            encoding="utf-8",
        )
        (self.root / "rust" / "src" / "lib.rs").write_text(FAKE_RUST, encoding="utf-8")
        (self.root / "Cargo.lock").write_text("version = 3\n", encoding="utf-8")
        self.samples["rust"] = directory / "rust" / f"{SLUG}.rs"
        shutil.copy(ROOT / "docs" / "codesamples" / "rust" / f"{SLUG}.rs", self.samples["rust"])

    def check(self, lang, **variables):
        env = dict(os.environ, PYTHONPATH=str(self.root / "fake"), no_proxy="127.0.0.1")
        env.pop("CARGO_TARGET_DIR", None)
        env.update(variables)
        return subprocess.run(
            [sys.executable, str(self.root / "scripts" / "check-codesamples-run.py"), lang],
            env=env,
            capture_output=True,
            text=True,
        )

    def assertFails(self, lang, old, new, message):
        path = self.samples[lang]
        text = path.read_text(encoding="utf-8")
        self.assertIn(old, text)
        path.write_text(text.replace(old, new, 1), encoding="utf-8")
        result = self.check(lang)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn(message, result.stdout)

    def test_unchanged_samples_pass(self):
        for lang in self.samples:
            result = self.check(lang)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    # The request has been sent by the time these three go wrong.
    def test_node_type_error(self):
        # main().catch(console.error) still exits 0.
        self.assertFails("node", "console.log(result);", "null.oops();", "TypeError")

    def test_node_exit_status(self):
        self.assertFails("node", "console.log(result);", "process.exit(3);", "exit status 3")

    def test_stderr_output(self):
        self.assertFails("node", "console.log(result);", "console.error('oops');", "wrote to stderr")

    def test_python_exception(self):
        self.assertFails("python", "print(result)", "raise TypeError('oops')", "TypeError")

    def test_dropped_parameters(self):
        self.assertFails("node", "from: '2024-08-01',\n    to: '2024-08-10',", "", "expected")

    def test_other_symbol(self):
        self.assertFails("python", "'2330'", "'9999'", "sma/9999")

    def test_no_request(self):
        self.assertFails("python", "result = client.", "result = None and client.", "sent []")

    def test_rust_exit_status(self):
        self.assertFails("rust", 'println!("{result}");', "if !result.is_empty() {\n        std::process::exit(3);\n    }", "exit status 3")

    def test_rust_stderr_output(self):
        self.assertFails("rust", "println!", "eprintln!", "wrote to stderr")

    def test_rust_dropped_parameters(self):
        self.assertFails("rust", '.from("2024-08-01")', "", "expected")

    def test_rust_other_symbol(self):
        self.assertFails("rust", '"2330"', '"9999"', "sma/9999")

    def test_rust_no_request(self):
        self.assertFails("rust", "    let result = client", "    if std::env::args().count() > 0 {\n        return Ok(());\n    }\n    let result = client", "sent []")

    def assertDoesNotBuild(self, old, new, message):
        path = self.samples["rust"]
        path.write_text(path.read_text(encoding="utf-8").replace(old, new), encoding="utf-8")
        result = self.check("rust")
        self.assertNotEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn(message, result.stderr)

    def test_rust_compile_error(self):
        self.assertDoesNotBuild(".period(5)", ".perod(5)", "perod")

    def test_rust_warning(self):
        self.assertDoesNotBuild("fn main()", "use std::fmt;\n\nfn main()", "unused import")

    def test_rust_client_that_cannot_be_rewritten(self):
        self.assertDoesNotBuild('"YOUR_API_KEY".to_string()', 'String::from("YOUR_API_KEY")', f"{SLUG}: expected")

    def test_missing_tool(self):
        empty = self.root / "empty"
        empty.mkdir()
        for lang, tool in (("node", "node"), ("csharp", "dotnet"), ("go", "go"), ("rust", "cargo")):
            with self.subTest(lang=lang):
                result = self.check(lang, PATH=str(empty))
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn(f"{tool} not found: install ", result.stderr)
                self.assertIn(f" to check the {lang} samples", result.stderr)
                self.assertNotIn("Traceback", result.stderr)

    def test_missing_sample(self):
        self.samples["node"].unlink()
        result = self.check("node")
        self.assertEqual(result.returncode, 1)
        self.assertIn(f"no node sample for: {SLUG}", result.stderr)


WS_SLUG = "ws-stock-trades"
SUBSCRIBE = {"channel": "trades", "symbol": "2330"}
# Unmasked text frames of less than 126 bytes are all the two sides send.
FAKE_WEBSOCKET = r"""
import json
import socket
import threading


class Stream:
    def __init__(self, key, base_url, path):
        self.key, self.base_url, self.path = key, base_url, path

    def on(self, event, callback):
        self.callback = callback

    def connect(self):
        host, port = self.base_url[len("ws://"):].split(":")
        self.socket = socket.create_connection((host, int(port)))
        self.file = self.socket.makefile("rb")
        self.socket.sendall(
            f"GET {self.path} HTTP/1.1\r\nSec-WebSocket-Key: a2V5\r\n\r\n".encode()
        )
        while self.file.readline().strip():
            pass
        self.send("auth", {"apikey": self.key})
        self.receive()

    def send(self, event, data):
        payload = json.dumps({"event": event, "data": data}).encode()
        self.socket.sendall(bytes([0x81, len(payload)]) + payload)

    def receive(self):
        length = self.file.read(2)[1]
        if length == 126:
            length = int.from_bytes(self.file.read(2), "big")
        self.callback(self.file.read(length).decode())

    def subscribe(self, channel, symbol):
        self.send("subscribe", {"channel": channel, "symbol": symbol})
        threading.Thread(target=lambda: [self.receive(), self.receive()], daemon=True).start()


class WebSocketClient:
    def __init__(self, api_key, base_url):
        self.stock = Stream(api_key, base_url, "/v1.0/stock/streaming")
        self.futopt = Stream(api_key, base_url, "/v1.1/futopt/streaming")
"""


class WebSocketRunTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        (self.root / "python").mkdir()
        (self.root / "fugle_marketdata.py").write_text(FAKE_WEBSOCKET, encoding="utf-8")
        self.sample = self.root / "python" / f"{WS_SLUG}.py"
        shutil.copy(ROOT / "docs" / "codesamples" / "python" / f"{WS_SLUG}.py", self.sample)

    def found(self, old=None, new=None, timeout=20):
        if old is not None:
            text = self.sample.read_text(encoding="utf-8")
            self.assertIn(old, text)
            self.sample.write_text(text.replace(old, new, 1), encoding="utf-8")
        env = dict(os.environ, PYTHONPATH=str(self.root))
        with mock.patch.multiple(check_run, DIR=self.root, WS_TIMEOUT=timeout):
            return check_run.run_ws_sample("python", WS_SLUG, SUBSCRIBE, self.root, env)

    def assertFound(self, message, old, new):
        found = self.found(old, new)
        self.assertTrue(any(message in problem for problem in found), found)

    def test_unchanged_sample_passes(self):
        self.assertEqual(self.found(), [])

    def test_wrong_channel(self):
        self.assertFound("subscribed [{'channel': 'books'", "'trades'", "'books'")

    def test_wrong_symbol(self):
        self.assertFound("'symbol': '9999'}], expected", "'2330'", "'9999'")

    def test_futopt_path(self):
        self.assertFound("connected to ['/v1.1/futopt/streaming']", "client.stock", "client.futopt")

    def test_other_key(self):
        self.assertFound("expected the apikey", "'YOUR_API_KEY'", "'abc'")

    def test_two_subscriptions(self):
        line = "stock.subscribe('trades', '2330')\n"
        self.assertFound("subscribed [", line, line + line)

    def test_marker_not_printed(self):
        found = self.found("print)", "lambda message: None)", timeout=2)
        self.assertEqual(found, ["did not print the data message"])

    def test_stderr_output(self):
        self.assertFound("wrote to stderr", "import time", "import sys, time\nsys.stderr.write('oops')")

    def test_sample_that_ends(self):
        self.assertFound("exited by itself with status 0", "while True:\n    time.sleep(1)", "time.sleep(0.2)")

    def test_known_differences(self):
        seen = {"paths": ["/v1.0/stock/streaming"], "auth": [{"apikey": "YOUR_API_KEY"}]}
        seen["subscribe"] = [dict(SUBSCRIBE, extra=False)]
        seen["unparseable"] = []
        arguments = (WS_SLUG, SUBSCRIBE, None, "m", "", "m", seen)
        with mock.patch.dict(check_run.EXCEPTIONS, {("go", WS_SLUG): {"add": {"extra": False}}}):
            self.assertEqual(list(check_run.ws_problems("go", *arguments)), [])
            self.assertTrue(list(check_run.ws_problems("rust", *arguments)))


HANDSHAKE = b"GET /v1.0/stock/streaming HTTP/1.1\r\nSec-WebSocket-Key: a2V5\r\n\r\n"
SUBSCRIBE_TEXT = json.dumps({"event": "subscribe", "data": SUBSCRIBE}).encode()


def client_frame(opcode, payload, final=True):
    """A frame as a client sends it: masked."""
    mask = b"\x11\x22\x33\x44"
    length = len(payload)
    if length < 126:
        header = bytes([0x80 | length])
    elif length < 65536:
        header = bytes([0x80 | 126]) + length.to_bytes(2, "big")
    else:
        header = bytes([0x80 | 127]) + length.to_bytes(8, "big")
    masked = bytes(byte ^ mask[i % 4] for i, byte in enumerate(payload))
    return bytes([(0x80 if final else 0) | opcode]) + header + mask + masked


class FrameTest(unittest.TestCase):
    """The server's side of RFC 6455, fed bytes written here."""

    def serve(self, *frames):
        """Handle a connection that sends `frames`; returns what was recorded
        and the (first byte, payload) of each frame written back."""
        server = SimpleNamespace(seen={"paths": [], "auth": [], "subscribe": [], "unparseable": []}, marker="m")
        client, served = socket.socketpair()
        self.addCleanup(client.close)
        client.settimeout(10)
        served.settimeout(10)

        def send():
            client.sendall(HANDSHAKE + b"".join(frames))
            client.shutdown(socket.SHUT_WR)

        # A large frame does not fit the socket's buffer.
        sender = threading.Thread(target=send, daemon=True)
        sender.start()
        with served:
            check_run.WebSocketHandler(served, None, server)
        sender.join(10)
        replies = []
        with client.makefile("rb") as file:
            while file.readline().strip():
                pass
            while True:
                header = file.read(2)
                if not header:
                    return server.seen, replies
                length = header[1]
                if length == 126:
                    length = int.from_bytes(file.read(2), "big")
                replies.append((header[0], file.read(length)))

    def events(self, replies):
        return [json.loads(payload)["event"] for first, payload in replies if first == 0x81]

    def test_masked_text(self):
        seen, replies = self.serve(client_frame(1, SUBSCRIBE_TEXT))
        self.assertEqual(seen["paths"], ["/v1.0/stock/streaming"])
        self.assertEqual(seen["subscribe"], [SUBSCRIBE])
        self.assertEqual(self.events(replies), ["subscribed", "data"])

    def test_extended_lengths(self):
        # 16-bit and 64-bit.
        for size in (200, 70000):
            with self.subTest(size=size):
                data = dict(SUBSCRIBE, filler="x" * size)
                text = json.dumps({"event": "subscribe", "data": data}).encode()
                seen, _ = self.serve(client_frame(1, text), client_frame(1, SUBSCRIBE_TEXT))
                self.assertEqual(seen["subscribe"], [data, SUBSCRIBE])

    def test_fragments_with_a_ping_between(self):
        seen, replies = self.serve(
            client_frame(1, SUBSCRIBE_TEXT[:10], final=False),
            client_frame(9, b"hi"),
            client_frame(0, SUBSCRIBE_TEXT[10:]),
        )
        self.assertEqual(seen["subscribe"], [SUBSCRIBE])
        self.assertEqual(seen["unparseable"], [])
        self.assertEqual(replies[0], (0x8A, b"hi"))
        self.assertEqual(self.events(replies), ["subscribed", "data"])

    def test_close(self):
        code = (1000).to_bytes(2, "big")
        seen, replies = self.serve(client_frame(8, code), client_frame(1, SUBSCRIBE_TEXT))
        self.assertEqual(replies, [(0x88, code)])
        self.assertEqual(seen["subscribe"], [])

    def test_unparseable_messages(self):
        texts = ["nope", "[1]", '{"event": "subscribe", "data": [1]}']
        frames = [client_frame(1, text.encode()) for text in texts]
        seen, _ = self.serve(*frames, client_frame(1, SUBSCRIBE_TEXT))
        self.assertEqual(seen["unparseable"], texts)
        self.assertEqual(seen["subscribe"], [SUBSCRIBE])
        found = list(check_run.ws_problems("go", WS_SLUG, SUBSCRIBE, None, "m", "", "m", seen))
        self.assertIn("unparseable message: nope", found)


class CompareTest(unittest.TestCase):
    def problems(self, lang, slug, request, sent):
        return list(check_run.problems(lang, slug, request, 0, "", [sent]))

    def test_order_and_encoding_do_not_matter(self):
        self.assertEqual(self.problems("go", SLUG, "/a/TXF1!?x=1&y=a,b", "/a/TXF1%21?y=a%2Cb&x=1"), [])

    def test_extra_or_repeated_parameters(self):
        for sent in ("/a?x=1&y=2", "/a?x=1&x=1", "/a?x=1&y="):
            self.assertTrue(self.problems("go", SLUG, "/a?x=1", sent), sent)

    def test_known_differences_are_exact(self):
        tickers = "/t?type=EQUITY&exchange=TWSE&isNormal=true"
        holdings = "/d/2330?from=2026-07&to=2026-08"
        for slug, request, sent in (
            ("stock-intraday-tickers", tickers, tickers + "&isAttention=false&isDisposition=false"),
            ("stock-ownership-director-holdings", holdings, "/d/2330?from=2026-07-01&to=2026-08-01"),
        ):
            self.assertEqual(self.problems("csharp", slug, request, sent), [])
            # Neither a further difference, nor the difference left out, nor the
            # same one from another SDK.
            self.assertTrue(self.problems("csharp", slug, request, sent + "&x=1"))
            self.assertTrue(self.problems("csharp", slug, request, request))
            self.assertTrue(self.problems("go", slug, request, sent))

    def test_known_differences_follow_the_recorded_request(self):
        sent = "/t?type=EQUITY&exchange=TWSE&isNormal=true&isAttention=false&isDisposition=false"
        changed = "/t?type=EQUITY&exchange=TPEx&isNormal=true"
        self.assertTrue(self.problems("csharp", "stock-intraday-tickers", changed, sent))
        sent = "/d/2330?from=2026-07-01&to=2026-08-01"
        changed = "/d/2330?from=2026-06&to=2026-08"
        self.assertTrue(self.problems("csharp", "stock-ownership-director-holdings", changed, sent))

    def test_every_known_difference_names_an_endpoint(self):
        endpoints = json.loads((ROOT / "docs" / "codesamples" / "endpoints.json").read_text(encoding="utf-8"))
        slugs = {endpoint["slug"] for endpoint in endpoints.values()}
        for lang, slug in check_run.EXCEPTIONS:
            self.assertIn(lang, check_run.build.LANGS)
            self.assertIn(slug, slugs)


class RewriteTest(unittest.TestCase):
    """The edits that point the C# and Go copies at the local server."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)

    def test_string_not_there_exactly_once(self):
        path = self.root / "main.go"
        for text in ("nothing here", "old old"):
            path.write_text(text, encoding="utf-8")
            with self.assertRaises(SystemExit) as stopped:
                check_run.replace_once(path, SLUG, "old", "new")
            self.assertIn(SLUG, str(stopped.exception.code))
            self.assertEqual(path.read_text(encoding="utf-8"), text)

    def test_go_sample_that_cannot_be_rewritten(self):
        sources = self.root / "docs" / "go"
        (sources / SLUG).mkdir(parents=True)
        shutil.copy(ROOT / "docs" / "codesamples" / "go" / "go.mod", sources)
        (sources / SLUG / "main.go").write_text('import (\n\t"log"\n)\n', encoding="utf-8")
        with mock.patch.object(check_run, "DIR", self.root / "docs"):
            with self.assertRaises(SystemExit) as stopped:
                check_run.compile_go([SLUG], self.root / "work")
        self.assertIn(f"{SLUG}: expected `marketdata.WithApiKey", str(stopped.exception.code))

    def test_csharp_websocket_keeps_the_endpoint(self):
        path = self.root / "sample.cs"
        for endpoint, option in (("", ""), (", WebSocketEndpoint.FutOpt", ", Endpoint = WebSocketEndpoint.FutOpt")):
            path.write_text(f'new WebSocketClient("YOUR_API_KEY", new PrintListener(){endpoint});', encoding="utf-8")
            check_run.rewrite_csharp_websocket(path, WS_SLUG)
            self.assertIn(f'("{check_run.URL_VARIABLE}"){option} }}, new PrintListener());', path.read_text(encoding="utf-8"))

    def test_csharp_websocket_sample_that_cannot_be_rewritten(self):
        path = self.root / "sample.cs"
        path.write_text('new WebSocketClient("YOUR_API_KEY", listener);', encoding="utf-8")
        with self.assertRaises(SystemExit) as stopped:
            check_run.rewrite_csharp_websocket(path, WS_SLUG)
        self.assertIn(f"{WS_SLUG}: expected", str(stopped.exception.code))

    def test_rust_websocket_sample_that_cannot_be_rewritten(self):
        (self.root / "docs" / "rust").mkdir(parents=True)
        (self.root / "docs" / "rust" / f"{WS_SLUG}.rs").write_text("fn main() {}\n", encoding="utf-8")
        (self.root / "Cargo.lock").write_text("version = 3\n", encoding="utf-8")
        with mock.patch.multiple(check_run, DIR=self.root / "docs", ROOT=self.root):
            with self.assertRaises(SystemExit) as stopped:
                check_run.compile_rust([WS_SLUG], self.root / "work")
        self.assertIn(f"{WS_SLUG}: expected `let client = WebSocketClient::new(config);`", str(stopped.exception.code))


if __name__ == "__main__":
    unittest.main()
