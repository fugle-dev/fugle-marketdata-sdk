#!/usr/bin/env python3
"""Tests for scripts/build-codesamples.py --check.

Run with either of:

    python3 scripts/test_build_codesamples.py
    python3 -m pytest scripts/test_build_codesamples.py

Every test breaks a copy of docs/codesamples in a temp directory, so nothing
here touches the real tree.
"""
from __future__ import annotations

import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
QUOTE = "GET /v1.0/stock/intraday/quote/{symbol}"
TRADES = "WS stock trades"


class CheckTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.dir = self.root / "docs" / "codesamples"
        shutil.copytree(ROOT / "docs" / "codesamples", self.dir)
        (self.root / "scripts").mkdir()
        shutil.copy(ROOT / "scripts" / "build-codesamples.py", self.root / "scripts")

    def script(self, *args):
        return subprocess.run(
            [sys.executable, str(self.root / "scripts" / "build-codesamples.py"), *args],
            capture_output=True,
            text=True,
        )

    def assertRejected(self, message):
        """--check fails, and still does after the JSON is rebuilt."""
        for _ in range(2):
            result = self.script("--check")
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn(message, result.stderr)
            self.script()

    def edit_endpoints(self, change):
        path = self.dir / "endpoints.json"
        endpoints = json.loads(path.read_text(encoding="utf-8"))
        change(endpoints)
        path.write_text(json.dumps(endpoints), encoding="utf-8")

    def add_endpoint(self, key):
        self.edit_endpoints(lambda e: e.update({key: {"slug": "extra", "request": "/x"}}))

    def test_the_committed_samples_pass(self):
        result = self.script("--check")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_missing_sample(self):
        (self.dir / "go" / "stock-intraday-quote" / "main.go").unlink()
        self.assertRejected(f"{QUOTE}: no go sample")

    def test_missing_rust_sample(self):
        (self.dir / "rust" / "stock-intraday-quote.rs").unlink()
        self.assertRejected(f"{QUOTE}: no rust sample")

    def test_real_looking_key_in_rust(self):
        path = self.dir / "rust" / "stock-intraday-quote.rs"
        path.write_text(path.read_text().replace('"YOUR_API_KEY"', '"abc123"') + "// YOUR_API_KEY\n", encoding="utf-8")
        self.assertRejected("the only API key allowed is YOUR_API_KEY")

    def test_missing_endpoint(self):
        self.edit_endpoints(lambda e: e.pop(QUOTE))
        for path in self.dir.glob("*/stock-intraday-quote.*"):
            path.unlink()
        shutil.rmtree(self.dir / "go" / "stock-intraday-quote")
        self.assertRejected(f"{QUOTE}: missing from endpoints.json")

    def test_unknown_key(self):
        self.add_endpoint("GET /v1.0/stock/intraday/extra")
        self.assertRejected("extra: not an endpoint of the API reference")

    def test_post(self):
        self.add_endpoint("POST /v1.0/stock/intraday/extra")
        self.assertRejected("POST /v1.0/stock/intraday/extra: the method must be GET")

    def test_unknown_path_parameter(self):
        self.add_endpoint("GET /v1.0/stock/intraday/quote/{code}")
        self.assertRejected("unknown path parameter {code}")

    def test_unknown_language_directory(self):
        (self.dir / "cpp").mkdir()
        (self.dir / "cpp" / "stock-intraday-quote.cpp").write_text("", encoding="utf-8")
        self.assertRejected("cpp/: not a sample of any endpoint")

    def test_request_of_another_endpoint(self):
        self.edit_endpoints(lambda e: e[QUOTE].update(request="/v1.0/stock/intraday/ticker/2330"))
        self.assertRejected("is not a request to this endpoint")

    def set_missing(self, key, lang):
        path = self.root / "scripts" / "build-codesamples.py"
        text = path.read_text(encoding="utf-8")
        self.assertIn("MISSING = set()", text)
        path.write_text(text.replace("MISSING = set()", f"MISSING = {{({key!r}, {lang!r})}}"), encoding="utf-8")

    def test_missing_pair_is_allowed_without_its_sample(self):
        self.set_missing(QUOTE, "go")
        (self.dir / "go" / "stock-intraday-quote" / "main.go").unlink()
        self.script()
        result = self.script("--check")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_missing_pair_that_has_a_sample(self):
        self.set_missing(QUOTE, "go")
        self.assertRejected("there is a sample, remove the entry")

    def test_missing_pair_of_an_unknown_key(self):
        self.set_missing("GET /v1.0/stock/extra", "go")
        self.assertRejected("MISSING (GET /v1.0/stock/extra, go): not an endpoint")

    def test_missing_pair_of_an_unknown_language(self):
        self.set_missing(QUOTE, "cpp")
        self.assertRejected(f"MISSING ({QUOTE}, cpp): lang must be one of")

    def edit_python(self, slug, old, new):
        path = self.dir / "python" / f"{slug}.py"
        text = path.read_text(encoding="utf-8")
        self.assertIn(old, text)
        path.write_text(text.replace(old, new), encoding="utf-8")

    def test_python_positional_parameter(self):
        self.edit_python("stock-intraday-quote", "symbol='2330'", "'2330'")
        self.assertRejected(f"{QUOTE} (python): pass every parameter by keyword")

    def test_python_parameter_2x_sends_under_another_name(self):
        self.edit_python("stock-historical-candles", "from_=", "from_date=")
        self.assertRejected("2.x sends from_date as it is spelled")

    def test_python_request_through_another_name(self):
        self.edit_python("stock-intraday-quote", "result = client.stock.", "stock = client.stock\nresult = stock.")
        self.assertRejected(f"{QUOTE} (python): make the one request as client.")

    def test_python_unpacked_parameters(self):
        self.edit_python("stock-intraday-quote", "symbol='2330'", "**{'symbol': '2330'}")
        self.assertRejected(f"{QUOTE} (python): write the parameters out")

    def test_python_positional_subscribe(self):
        self.edit_python("ws-stock-trades", "{'channel': 'trades', 'symbol': '2330'}", "'trades', '2330'")
        self.assertRejected(f"{TRADES} (python): subscribe must take one dict")

    def test_python_raw_message(self):
        self.edit_python("ws-stock-trades", "'message', print", "event='raw_message', callback=print")
        self.assertRejected(f"{TRADES} (python): 2.x has no raw_message event")

    def test_real_looking_key(self):
        path = self.dir / "python" / "stock-intraday-quote.py"
        path.write_text(path.read_text().replace("YOUR_API_KEY", "abc123"), encoding="utf-8")
        self.assertRejected("the only API key allowed is YOUR_API_KEY")

    def test_websocket_keys_come_last_in_order(self):
        keys = list(json.loads((self.dir / "codesamples.json").read_text(encoding="utf-8")))
        stock = [f"WS stock {c}" for c in ("trades", "candles", "books", "aggregates", "indices")]
        futopt = [f"WS futopt {c}" for c in ("trades", "candles", "books", "aggregates")]
        self.assertEqual(keys[-9:], stock + futopt)
        self.assertFalse([key for key in keys[:-9] if key.startswith("WS ")])

    def test_missing_websocket_sample(self):
        (self.dir / "node" / "ws-stock-trades.js").unlink()
        self.assertRejected(f"{TRADES}: no node sample")

    def test_missing_websocket_channel(self):
        self.edit_endpoints(lambda e: e.pop(TRADES))
        self.assertRejected(f"{TRADES}: missing from endpoints.json")

    def add_channel(self, key, slug, channel):
        entry = {"slug": slug, "subscribe": {"channel": channel, "symbol": "2330"}}
        self.edit_endpoints(lambda e: e.update({key: entry}))

    def test_websocket_key_of_another_form(self):
        self.add_channel("WS options trades", "ws-options-trades", "trades")
        self.assertRejected("WS options trades: a WebSocket key is")

    def test_indices_of_futopt(self):
        self.add_channel("WS futopt indices", "ws-futopt-indices", "indices")
        self.assertRejected("WS futopt indices: only stock has an indices channel")

    def test_other_channel_than_the_key(self):
        self.edit_endpoints(lambda e: e[TRADES]["subscribe"].update(channel="books"))
        self.assertRejected(f"{TRADES}: subscribes to the books channel")

    def test_other_subscribe_fields(self):
        for change in ({"symbol": ""}, {"afterHours": True}):
            with self.subTest(change=change):
                self.setUp()
                self.edit_endpoints(lambda e: e[TRADES]["subscribe"].update(change))
                self.assertRejected(f"{TRADES}: subscribe must have a channel and a symbol")

    def test_websocket_request(self):
        self.edit_endpoints(lambda e: e[TRADES].update(request="/x"))
        self.assertRejected(f"{TRADES}: a WebSocket entry has no request")

    def test_websocket_slug(self):
        self.edit_endpoints(lambda e: e[TRADES].update(slug="stock-trades"))
        self.assertRejected(f"{TRADES}: the slug must be ws-stock-trades")

    def test_real_looking_key_in_websocket_samples(self):
        # A short one, which only the constructor's spelling gives away.
        for name in (
            "python/ws-stock-trades.py",
            "node/ws-stock-trades.js",
            "csharp/ws-stock-trades.cs",
            "go/ws-stock-trades/main.go",
            "rust/ws-stock-trades.rs",
        ):
            with self.subTest(name=name):
                self.setUp()
                path = self.dir / name
                text = path.read_text(encoding="utf-8")
                text = text.replace("YOUR_API_KEY", "abc123") + "// YOUR_API_KEY\n"
                path.write_text(text, encoding="utf-8")
                self.assertRejected("the only API key allowed is YOUR_API_KEY")


if __name__ == "__main__":
    unittest.main()
