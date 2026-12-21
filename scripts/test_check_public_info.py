#!/usr/bin/env python3
"""Tests for scripts/check-public-info.py.

    python3 scripts/test_check_public_info.py

One positive and one negative case per rule, plus the allow marker and the
excluded paths. The example names below are made up.
"""
from __future__ import annotations

import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().with_name("check-public-info.py")
spec = importlib.util.spec_from_file_location("check_public_info", SCRIPT)
cpi = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = cpi
spec.loader.exec_module(cpi)


def rules(line: str) -> list[str]:
    return [rule for rule, _ in cpi.hits(line)]


class Rules(unittest.TestCase):
    def test_host(self):
        self.assertEqual(rules("see https://internal.fugle.tw/x"), ["host"])
        self.assertEqual(rules("wss://svc-dev.example.com/ws"), ["host"])
        self.assertEqual(rules("wss://box-staging.example.org"), ["host"])
        self.assertEqual(rules("https://api.fugle.tw/marketdata"), [])
        self.assertEqual(rules("https://developer.fugle.tw/docs"), [])
        self.assertEqual(rules("wss://staging.example.com/marketdata"), [])
        self.assertEqual(rules("package tw.com.fugle.marketdata;"), [])
        self.assertEqual(rules("make python-dev"), [])

    def test_mr(self):
        self.assertEqual(rules("fixed by !123"), ["mr"])
        self.assertEqual(rules("(MR !45, !46)"), ["mr", "mr"])
        self.assertEqual(rules("contractMonth=1!"), [])
        self.assertEqual(rules("if !x {}"), [])
        self.assertEqual(rules("a != 10"), [])
        self.assertEqual(rules("!!12"), [])

    def test_xref(self):
        self.assertEqual(rules("follows some-service #12"), ["xref"])
        self.assertEqual(rules("as in fugle-marketdata-node #3"), [])
        self.assertEqual(rules("see actions/setup-node#1551"), [])
        self.assertEqual(rules("fixed in #164"), [])

    def test_source(self):
        self.assertEqual(rules("see `chat.gateway.ts:13`"), ["source"])
        self.assertEqual(rules("the create-user.dto.ts file"), ["source"])
        self.assertEqual(rules("(`some-repo/apps/worker`)"), ["source"])
        self.assertEqual(rules("index.d.ts and client.ts"), [])

    def test_plans(self):
        self.assertEqual(rules("[plan]: ../.claude/plans/x.md"), ["plans"])
        self.assertEqual(rules("see `.planning/roadmap.md`"), ["plans"])
        self.assertEqual(rules(".claude/ in .gitignore"), [])

    def test_provenance(self):
        self.assertEqual(rules("Verified against prod."), ["provenance", "provenance"])
        self.assertEqual(rules("recorded from staging today"), ["provenance"])
        self.assertEqual(rules("checked against the dev gateway"), ["provenance"])
        self.assertEqual(rules("prod sends a string"), ["provenance"])
        self.assertEqual(rules("checked against core's table"), [])
        self.assertEqual(rules("cargo run --example prod_smoke"), [])
        self.assertEqual(rules("app id `trader-prod-3`"), [])
        self.assertEqual(rules("before upgrading in production"), [])

    def test_message(self):
        self.assertEqual(rules("400 `property x should not exist`"), ["message"])

    def test_allow_marker(self):
        self.assertEqual(rules("prod sends it  # public-info: allow"), [])


class Scan(unittest.TestCase):
    def test_reports_and_excludes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "a.md").write_text("ok\nverified against prod\n")
            (root / "Cargo.lock").write_text("verified against prod\n")
            (root / "bin.dat").write_bytes(b"\xff\xfe prod")
            old = cpi.ROOT
            cpi.ROOT = root
            try:
                report = cpi.scan(["a.md", "Cargo.lock", "bin.dat"])
            finally:
                cpi.ROOT = old
        self.assertEqual(
            report,
            [
                "a.md:2: [provenance] verified against prod",
                "a.md:2: [provenance] prod",
            ],
        )


if __name__ == "__main__":
    unittest.main()
