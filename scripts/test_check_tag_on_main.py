#!/usr/bin/env python3
"""Tests for check-tag-on-main.py, against throwaway git repositories.

    python3 scripts/test_check_tag_on_main.py
"""
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "check-tag-on-main.py"

# The developer's own git configuration (signing, hooks) must not apply.
ENV = {
    **{k: v for k, v in os.environ.items() if not k.startswith("GIT_")},
    "GIT_CONFIG_GLOBAL": os.devnull,
    "GIT_CONFIG_NOSYSTEM": "1",
    "GIT_AUTHOR_NAME": "test",
    "GIT_AUTHOR_EMAIL": "test@example.com",
    "GIT_COMMITTER_NAME": "test",
    "GIT_COMMITTER_EMAIL": "test@example.com",
}


def git(cwd, *args):
    return subprocess.run(
        ["git", *args], cwd=cwd, env=ENV, capture_output=True, text=True, check=True
    ).stdout.strip()


class CheckTagOnMain(unittest.TestCase):
    """`origin` holds main (two commits) and a branch one commit off the
    first; `clone` is what the workflow sees."""

    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(cls.tmp.cleanup)
        cls.origin = Path(cls.tmp.name) / "origin"
        cls.origin.mkdir()
        git(cls.origin, "init", "-q", "-b", "main")
        git(cls.origin, "commit", "-q", "--allow-empty", "-m", "first")
        git(cls.origin, "tag", "older")
        git(cls.origin, "switch", "-q", "-c", "other")
        git(cls.origin, "commit", "-q", "--allow-empty", "-m", "off main")
        git(cls.origin, "tag", "off-main")
        git(cls.origin, "tag", "-a", "off-main-annotated", "-m", "annotated")
        git(cls.origin, "switch", "-q", "main")
        git(cls.origin, "commit", "-q", "--allow-empty", "-m", "second")
        git(cls.origin, "tag", "tip")
        git(cls.origin, "tag", "-a", "annotated", "-m", "annotated")
        cls.clone = Path(cls.tmp.name) / "clone"
        git(cls.tmp.name, "clone", "-q", str(cls.origin), str(cls.clone))

    def check(self, *args, cwd=None):
        return subprocess.run(
            [sys.executable, str(SCRIPT), *args],
            cwd=cwd or self.clone, env=ENV, capture_output=True, text=True,
        )

    def assert_status(self, status, proc):
        self.assertEqual(proc.returncode, status, proc.stdout + proc.stderr)

    def test_tip_of_main(self):
        self.assert_status(0, self.check("tip"))

    def test_older_commit_on_main(self):
        self.assert_status(0, self.check("older"))

    def test_commit_sha(self):
        self.assert_status(0, self.check(git(self.clone, "rev-parse", "older")))

    def test_only_on_another_branch(self):
        proc = self.check("off-main")
        self.assert_status(1, proc)
        self.assertIn("::error::Refusing to release off-main", proc.stderr)
        self.assertIn("is not on origin/main", proc.stderr)

    def test_annotated_tag(self):
        self.assertEqual(git(self.clone, "cat-file", "-t", "annotated"), "tag")
        self.assert_status(0, self.check("annotated"))
        self.assert_status(1, self.check("off-main-annotated"))

    def test_local_main_is_not_consulted(self):
        clone = Path(self.tmp.name) / "moved-main"
        git(self.tmp.name, "clone", "-q", str(self.origin), str(clone))
        git(clone, "reset", "-q", "--hard", "off-main")
        self.assert_status(1, self.check("off-main", cwd=clone))

    def test_unknown_revision(self):
        self.assert_status(2, self.check("no-such-tag"))

    def test_revision_that_looks_like_an_option(self):
        self.assert_status(2, self.check("--", "--all"))

    def test_missing_main(self):
        self.assert_status(2, self.check("tip", "--main", "origin/nope"))

    def test_shallow_clone(self):
        shallow = Path(self.tmp.name) / "shallow"
        git(self.tmp.name, "clone", "-q", "--depth", "1", self.origin.as_uri(), str(shallow))
        proc = self.check("HEAD", cwd=shallow)
        self.assert_status(2, proc)
        self.assertIn("shallow", proc.stderr)

    def test_outside_a_repository(self):
        with tempfile.TemporaryDirectory() as empty:
            self.assert_status(2, self.check("tip", cwd=empty))


if __name__ == "__main__":
    unittest.main()
