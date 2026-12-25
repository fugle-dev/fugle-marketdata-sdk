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

    def test_real_looking_key(self):
        path = self.dir / "python" / "stock-intraday-quote.py"
        path.write_text(path.read_text().replace("YOUR_API_KEY", "abc123"), encoding="utf-8")
        self.assertRejected("the only API key allowed is YOUR_API_KEY")


if __name__ == "__main__":
    unittest.main()
