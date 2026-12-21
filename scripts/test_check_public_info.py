#!/usr/bin/env python3
"""Tests for scripts/check-public-info.py.

    python3 scripts/test_check_public_info.py

Hits and non-hits for every rule, the marker, lines joined across a hard
wrap, and the excluded paths. The example names below are made up.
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
        self.assertEqual(rules("(https://box-staging.example.org)"), ["host"])
        self.assertEqual(rules("wss://svc-test.example.com/ws"), ["host"])
        self.assertEqual(rules("set it to svc-dev.example.com first"), ["host"])
        self.assertEqual(rules("wss://a.svc-dev.example.com/ws"), ["host"])
        self.assertEqual(rules("point it at svc-uat.example.com."), ["host"])
        self.assertEqual(rules("https://api.fugle.tw/marketdata"), [])
        self.assertEqual(rules("https://developer.fugle.tw/docs"), [])
        self.assertEqual(rules("wss://staging.example.com/marketdata"), [])
        self.assertEqual(rules("package tw.com.fugle.marketdata;"), [])
        self.assertEqual(rules("make python-dev"), [])
        self.assertEqual(rules("see ws-test.spec.ts and rest-test.d.ts"), [])
        self.assertEqual(rules("loads ./bench-dev.config.js"), [])
        self.assertEqual(rules("import x from '//bench-dev.config.js'"), [])

    def test_mr(self):
        self.assertEqual(rules("fixed by !123"), ["mr"])
        self.assertEqual(rules("(MR !45, !46)"), ["mr", "mr"])
        self.assertEqual(rules("see MR!640"), ["mr"])
        self.assertEqual(rules("see some-service!640"), ["mr"])
        self.assertEqual(rules("contractMonth=1!"), [])
        self.assertEqual(rules("if !x {}"), [])
        self.assertEqual(rules("a != 10"), [])
        self.assertEqual(rules("!!12"), [])
        self.assertEqual(rules("println!(\"{}\", 12)"), [])

    def test_xref(self):
        self.assertEqual(rules("follows some-service #12"), ["xref"])
        self.assertEqual(rules("follows some-service#12"), ["xref"])
        self.assertEqual(rules("as in fugle-marketdata-node #3"), [])
        self.assertEqual(rules("see actions/setup-node#1551"), [])
        self.assertEqual(rules("fixed in #164"), [])
        self.assertEqual(rules("a follow-up #201"), [])
        self.assertEqual(rules("made opt-in #46"), [])
        self.assertEqual(rules("re-run #12"), [])
        self.assertEqual(rules("the read-only #3 flag"), [])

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
        self.assertEqual(rules("verified in unit test"), [])
        self.assertEqual(rules("checked in test data"), [])
        self.assertEqual(rules("aws --profile prod s3 ls"), [])
        self.assertEqual(rules("checked against core's table"), [])
        self.assertEqual(rules("cargo run --example prod_smoke"), [])
        self.assertEqual(rules("app id `trader-prod-3`"), [])
        self.assertEqual(rules("before upgrading in production"), [])

    def test_message(self):
        self.assertEqual(rules("400 `property x should not exist`"), ["message"])


class Marker(unittest.TestCase):
    def test_exempts_only_the_named_rule(self):
        line = "prod sends !12  # public-info: allow provenance -- quoted for a test"
        self.assertEqual(rules(line), ["mr"])

    def test_needs_rule_and_reason(self):
        self.assertEqual(rules("prod  # public-info: allow"), ["provenance", "marker"])
        self.assertEqual(
            rules("prod  # public-info: allow provenance"), ["provenance", "marker"])
        self.assertEqual(rules("prod  # public-info: allow nope -- x"), ["provenance", "marker"])

    def test_exempted_lines_are_listed(self):
        report, exempted = cpi.scan_text(
            "a.md", "ok\nprod  <!-- public-info: allow provenance -- example -->\n")
        self.assertEqual(report, [])
        self.assertEqual(exempted, ["a.md:2: allow provenance"])


class Joined(unittest.TestCase):
    def test_reference_broken_across_lines(self):
        report, _ = cpi.scan_text("a.md", "follows some-service\n#12, as before.\n")
        self.assertEqual(report, ["a.md:1-2: [xref] some-service #12"])

    def test_comment_leaders_are_dropped(self):
        report, _ = cpi.scan_text("a.rs", "//! as in some-service\n//! #12.\n")
        self.assertEqual(report, ["a.rs:1-2: [xref] some-service #12"])

    def test_single_line_hit_is_not_reported_twice(self):
        report, _ = cpi.scan_text("a.md", "verified against prod\nnext line\n")
        self.assertEqual(
            report,
            ["a.md:1: [provenance] verified against prod", "a.md:1: [provenance] prod"],
        )

    def test_blank_line_ends_a_paragraph(self):
        report, _ = cpi.scan_text("a.md", "some-service\n\n#12\n")
        self.assertEqual(report, [])


class Scan(unittest.TestCase):
    def test_reports_and_excludes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "a.md").write_text("ok\nverified against prod\n")
            (root / "Cargo.lock").write_text("verified against prod\n")
            (root / "bin.dat").write_bytes(b"\xff\xfe prod")
            prof = root / "benchmarks/ws/results/d/p"
            prof.mkdir(parents=True)
            (prof / "sample-x.txt").write_text("prod\n")
            (prof / "report.json").write_text('{"note": "prod"}\n')
            old = cpi.ROOT
            cpi.ROOT = root
            try:
                report, _ = cpi.scan([
                    "a.md", "Cargo.lock", "bin.dat",
                    "benchmarks/ws/results/d/p/sample-x.txt",
                    "benchmarks/ws/results/d/p/report.json",
                ])
            finally:
                cpi.ROOT = old
        self.assertEqual(
            report,
            [
                "a.md:2: [provenance] verified against prod",
                "a.md:2: [provenance] prod",
                "benchmarks/ws/results/d/p/report.json:1: [provenance] prod",
            ],
        )


if __name__ == "__main__":
    unittest.main()
