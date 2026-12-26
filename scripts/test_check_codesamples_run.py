#!/usr/bin/env python3
"""Tests for scripts/check-codesamples-run.py.

Run with either of:

    python3 scripts/test_check_codesamples_run.py
    python3 -m pytest scripts/test_check_codesamples_run.py

Needs `node` and `cargo` on PATH, but no built SDK: the SMA samples are copied to a temp
directory together with a few lines standing in for each SDK.
"""
from __future__ import annotations

import importlib.util
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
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


if __name__ == "__main__":
    unittest.main()
