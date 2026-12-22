#!/usr/bin/env python3
"""Tests for scripts/previous-release-tag.py.

Run with either of:

    python3 scripts/test_previous_release_tag.py
    python3 -m pytest scripts/test_previous_release_tag.py
"""
from __future__ import annotations

import importlib.util
import subprocess
import sys
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().with_name("previous-release-tag.py")
spec = importlib.util.spec_from_file_location("previous_release_tag", SCRIPT)
prt = importlib.util.module_from_spec(spec)
spec.loader.exec_module(prt)

# The published Releases as of 3.0.0-rc.16, newest first as the API lists
# them, plus the Rust crate tags, which have no Release but must be ignored
# if they ever get one.
RELEASED = [f"v3.0.0-rc.{n}" for n in range(16, 0, -1)] + ["rust-v0.9.0-rc.13", "rust-v0.8.0-rc.1"]


def run(tag: str, stdin: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(SCRIPT), "--tag", tag],
        input=stdin, capture_output=True, text=True, check=False,
    )


class TestPreviousTag(unittest.TestCase):
    def test_next_rc_starts_from_the_last_rc(self):
        # rc.15 started from rc.7 when GitHub chose (#356).
        self.assertEqual(prt.previous_tag("v3.0.0-rc.15", RELEASED), "v3.0.0-rc.14")
        self.assertEqual(prt.previous_tag("v3.0.0-rc.17", RELEASED), "v3.0.0-rc.16")

    def test_rc_numbers_compare_as_numbers(self):
        self.assertEqual(prt.previous_tag("v3.0.0-rc.10", RELEASED), "v3.0.0-rc.9")
        self.assertEqual(prt.previous_tag("v3.0.0-rc.11", ["v3.0.0-rc.9", "v3.0.0-rc.10"]), "v3.0.0-rc.10")

    def test_stable_starts_from_its_last_rc(self):
        self.assertEqual(prt.previous_tag("v3.0.0", RELEASED), "v3.0.0-rc.16")

    def test_after_a_stable_release(self):
        released = ["v3.0.0", *RELEASED]
        self.assertEqual(prt.previous_tag("v3.1.0-rc.1", released), "v3.0.0")
        self.assertEqual(prt.previous_tag("v3.0.1", released), "v3.0.0")
        self.assertEqual(prt.previous_tag("v3.0.1-rc.1", released), "v3.0.0")
        self.assertEqual(prt.previous_tag("v3.1.0", ["v3.1.0-rc.2", "v3.1.0-rc.1", *released]), "v3.1.0-rc.2")
        self.assertEqual(prt.previous_tag("v10.0.0", ["v9.9.9", "v3.0.0"]), "v9.9.9")

    def test_first_release_after_the_rust_tags_were_folded_in(self):
        # One `vX.Y.Z` tag now releases the crates too: the old `rust-v*` tags
        # never decide where the notes start.
        released = ["rust-v0.9.0-rc.14", "v3.0.0-rc.17", *RELEASED]
        self.assertEqual(prt.previous_tag("v3.0.0-rc.18", released), "v3.0.0-rc.17")
        self.assertEqual(prt.previous_tag("v3.0.0", released), "v3.0.0-rc.17")

    def test_rerun_excludes_its_own_release(self):
        # A re-run after the Release exists must pick the same tag again.
        self.assertEqual(prt.previous_tag("v3.0.0-rc.16", RELEASED), "v3.0.0-rc.15")

    def test_a_tag_without_a_release_is_skipped(self):
        # rc.15's Release missing (say the gate failed): rc.16 starts from
        # rc.14, so rc.15's pull requests are listed once.
        released = [t for t in RELEASED if t != "v3.0.0-rc.15"]
        self.assertEqual(prt.previous_tag("v3.0.0-rc.16", released), "v3.0.0-rc.14")

    def test_other_tags_are_ignored(self):
        released = ["rust-v0.9.0-rc.13", "v3.0.0-alpha.1", "v3.0.0-beta.2", "3.0.0-rc.2", "v3.0.0-rc.3-x", "v3.0.0-rc.4"]
        self.assertEqual(prt.previous_tag("v3.0.0-rc.5", released), "v3.0.0-rc.4")

    def test_accepts_what_release_versions_accepts(self):
        # RELEASABLE in release-versions.py allows rc.0; a tag the pipeline
        # can release must not be skipped here (#379).
        self.assertEqual(prt.previous_tag("v3.0.0-rc.1", ["v3.0.0-rc.0"]), "v3.0.0-rc.0")
        self.assertEqual(prt.previous_tag("v3.0.0", ["v3.0.0-rc.0"]), "v3.0.0-rc.0")
        self.assertEqual(prt.previous_tag("v03.0.0", ["v2.9.9"]), "v2.9.9")
        # A zero-padded rc number is not releasable, so not a release tag.
        self.assertEqual(prt.previous_tag("v3.0.0-rc.10", ["v3.0.0-rc.09", "v3.0.0-rc.8"]), "v3.0.0-rc.8")
        with self.assertRaises(ValueError):
            prt.previous_tag("v3.0.0-rc.018", RELEASED)

    def test_matches_release_versions_releasable(self):
        spec = importlib.util.spec_from_file_location("release_versions", SCRIPT.with_name("release-versions.py"))
        rv = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = rv
        spec.loader.exec_module(rv)
        for version in ("3.0.0", "3.0.0-rc.1", "3.0.0-rc.0", "3.0.0-rc.01", "3.0.0-rc.018", "3.0.0-rc.10", "03.0.0", "10.20.30-rc.40",
                        "3.0.0-alpha.1", "3.0.0-beta.1", "3.0", "3.0.0-rc", "3.0.0-rc.1-x", "v3.0.0", " 3.0.0"):
            with self.subTest(version=version):
                self.assertEqual(prt.version_key("v" + version) is not None, bool(rv.RELEASABLE.match(version)))

    def test_nothing_below(self):
        self.assertIsNone(prt.previous_tag("v3.0.0-rc.1", RELEASED))
        self.assertIsNone(prt.previous_tag("v3.0.0-rc.1", []))
        self.assertIsNone(prt.previous_tag("v3.0.0-rc.1", ["v3.0.0-rc.2"]))

    def test_tag_must_be_a_release_version(self):
        for tag in ("rust-v0.9.0", "3.0.0", "v3.0.0-beta.1", "v3.0", "refs/tags/v3.0.0", "v3.0.0-rc.1\n"):
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                prt.previous_tag(tag, RELEASED)


class TestCli(unittest.TestCase):
    def test_prints_the_previous_tag(self):
        r = run("v3.0.0-rc.17", "\n".join(RELEASED) + "\n")
        self.assertEqual((r.returncode, r.stdout, r.stderr), (0, "v3.0.0-rc.16\n", ""))

    def test_blank_lines_and_whitespace(self):
        r = run("v3.0.0-rc.3", "\n  v3.0.0-rc.2  \n\nv3.0.0-rc.1\n")
        self.assertEqual((r.returncode, r.stdout), (0, "v3.0.0-rc.2\n"))

    def test_prints_an_empty_line_when_nothing_is_below(self):
        r = run("v3.0.0-rc.1", "")
        self.assertEqual((r.returncode, r.stdout), (0, "\n"))

    def test_rejects_a_tag_that_is_not_a_release_version(self):
        r = run("rust-v0.9.0", "v3.0.0-rc.1\n")
        self.assertEqual((r.returncode, r.stdout), (2, ""))
        self.assertIn("not a release tag", r.stderr)


if __name__ == "__main__":
    unittest.main()
