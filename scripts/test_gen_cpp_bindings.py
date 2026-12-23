#!/usr/bin/env python3
"""Tests for scripts/gen-cpp-bindings.sh.

Run with either of:

    python3 scripts/test_gen_cpp_bindings.py
    python3 -m pytest scripts/test_gen_cpp_bindings.py

A stand-in for uniffi-bindgen-cpp is put on PATH, so neither the generator nor
a built library is needed, and nothing here touches the real tree.
"""
from __future__ import annotations

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

import test_patch_cpp_bindings as sample

SCRIPT = Path(__file__).resolve().with_name("gen-cpp-bindings.sh")
HPP, CPP = sample.pcb.HPP_FILE, sample.pcb.CPP_FILE
SCAFFOLDING = "marketdata_uniffi_scaffolding.hpp"

# Called as `uniffi-bindgen-cpp --library LIB -o DIR`; copies $FIXTURE there.
GENERATOR = '#!/usr/bin/env bash\nset -e\n[ "$1 $3" = "--library -o" ]\ncp "$FIXTURE"/* "$4"/ 2>/dev/null || true\n'


class GenerateTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.fixture, self.out, self.tmp, bin_dir = (root / n for n in ("fixture", "out", "tmp", "bin"))
        for d in (self.fixture, self.out, self.tmp, bin_dir):
            d.mkdir()
        self.lib = root / "lib.so"
        self.lib.touch()
        generator = bin_dir / "uniffi-bindgen-cpp"
        generator.write_text(GENERATOR, encoding="utf-8")
        generator.chmod(0o755)
        self.env = {
            **os.environ,
            "PATH": f"{bin_dir}{os.pathsep}{os.environ['PATH']}",
            "FIXTURE": str(self.fixture),
            "TMPDIR": str(self.tmp),
        }
        # What a checkout holds before generating.
        for name in (HPP, CPP, SCAFFOLDING):
            (self.out / name).write_text("committed", encoding="utf-8")

    def generates(self, *names: str) -> None:
        contents = {HPP: sample.header(), CPP: sample.SOURCE, SCAFFOLDING: "scaffolding\n"}
        for name in names:
            (self.fixture / name).write_text(contents[name], encoding="utf-8")

    def run_script(self) -> tuple[int, str]:
        result = subprocess.run(
            ["bash", str(SCRIPT), str(self.lib), str(self.out)],
            env=self.env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding="utf-8",
        )
        self.assertEqual(list(self.tmp.iterdir()), [], "temporary files left behind")
        return result.returncode, result.stdout

    def assert_refused(self, message: str) -> None:
        code, out = self.run_script()
        self.assertNotEqual(code, 0, out)
        self.assertIn(message, out)
        for name in (HPP, CPP, SCAFFOLDING):
            self.assertEqual((self.out / name).read_text(encoding="utf-8"), "committed")

    def test_replaces_the_files_with_patched_ones(self) -> None:
        self.generates(HPP, CPP, SCAFFOLDING)
        (self.out / "old.hpp").touch()
        code, out = self.run_script()
        self.assertEqual(code, 0, out)
        self.assertEqual(sorted(p.name for p in self.out.iterdir()), sorted([HPP, CPP, SCAFFOLDING]))
        self.assertIn("kDropNewest;", (self.out / HPP).read_text(encoding="utf-8"))
        self.assertIn(sample.pcb.SET_WHAT, (self.out / CPP).read_text(encoding="utf-8"))
        self.assertEqual((self.out / SCAFFOLDING).read_text(encoding="utf-8"), "scaffolding\n")

    def test_generator_that_writes_nothing_is_refused(self) -> None:
        # It exits 0 all the same when the library has no .symtab.
        self.assert_refused(f"did not write {HPP}")

    def test_missing_file_is_refused(self) -> None:
        self.generates(HPP, CPP)
        self.assert_refused(f"did not write {SCAFFOLDING}")

    def test_output_that_cannot_be_patched_is_refused(self) -> None:
        self.generates(HPP, SCAFFOLDING)
        (self.fixture / CPP).write_text("changed\n", encoding="utf-8")
        self.assert_refused("expected to read each of")

    def test_missing_library_is_refused(self) -> None:
        self.lib.unlink()
        self.assert_refused("no such library")


if __name__ == "__main__":
    unittest.main()
