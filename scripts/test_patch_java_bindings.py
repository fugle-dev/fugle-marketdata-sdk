#!/usr/bin/env python3
"""Tests for scripts/patch-java-bindings.py.

Run with either of:

    python3 scripts/test_patch_java_bindings.py
    python3 -m pytest scripts/test_patch_java_bindings.py

Every test writes a cut-down copy of the generated file to a temp directory,
so nothing here touches the real tree. CI's "Generated Java bindings are up to
date" step runs the script on the generator's real output.
"""
from __future__ import annotations

import contextlib
import importlib.util
import io
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().with_name("patch-java-bindings.py")
spec = importlib.util.spec_from_file_location("patch_java_bindings", SCRIPT)
pjb = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = pjb
spec.loader.exec_module(pjb)

GENERATED = "// start\n" + "// between\n".join(old for _, old, _ in pjb.REPLACEMENTS) + "// end\n"
PATCHED = "// start\n" + "// between\n".join(new for _, _, new in pjb.REPLACEMENTS) + "// end\n"

MSG = '        .append("msg=")\n        .append(msg)\n        \n        .append(", ")\n        \n        \n'


def exception(name: str, msg: bool = True) -> str:
    """As the generator writes it, spaces on blank lines included."""
    return (
        f"    public static class {name} extends MarketDataException {{\n      \n"
        f"      public {name}({'String msg, ' if msg else ''}ErrorInfo info) {{\n"
        f"        super(new StringBuilder()\n{MSG if msg else ''}"
        '        .append("info=")\n        .append(info)\n        \n        \n        .toString());\n'
        "        this.info = info;\n        }\n    }\n"
    )


EXCEPTIONS = (
    "public class MarketDataException extends Exception {\n"
    + pjb.SUPER_OLD
    + exception("ApiException")
    + exception("ClientClosed", msg=False)
    + "}\n"
)


class PatchTest(unittest.TestCase):
    def run_on(self, text: str, exceptions: str = EXCEPTIONS, **others: str) -> tuple[int, str, str]:
        """Returns (exit code, the file afterwards, stderr)."""
        others = {**others, "MarketDataException": exceptions}
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / pjb.JAVA_FILE
            path.write_text(text, encoding="utf-8")
            for name, source in others.items():
                (Path(tmp) / f"{name}.java").write_text(source, encoding="utf-8")
            err = io.StringIO()
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(err):
                code = pjb.main(["patch-java-bindings.py", tmp])
            self.assertEqual(sorted(p.name for p in Path(tmp).iterdir()), sorted([pjb.JAVA_FILE, *(f"{n}.java" for n in others)]))
            self.exceptions = (Path(tmp) / pjb.EXCEPTION_FILE).read_text(encoding="utf-8")
            if code:
                self.assertEqual(self.exceptions, exceptions, "a refused file was written")
            return code, path.read_text(encoding="utf-8"), err.getvalue()

    def assert_refused(self, text: str, message: str, **others: str) -> None:
        code, after, err = self.run_on(text, **others)
        self.assertEqual(code, 1)
        self.assertEqual(after, text, "a refused file was written")
        self.assertIn(message, err)

    def test_replaces_every_part_and_nothing_else(self):
        code, after, err = self.run_on(GENERATED, Other="class Other {}\n")
        self.assertEqual((code, err), (0, ""))
        self.assertEqual(after, PATCHED)

    def test_sets_the_message_of_every_exception(self):
        code, _, err = self.run_on(GENERATED)
        self.assertEqual((code, err), (0, ""))
        self.assertIn(pjb.SUPER_NEW, self.exceptions)
        for constructor in (
            "public ApiException(String msg, ErrorInfo info) {\n"
            '        super(messageText("ApiException", info, msg));\n        this.info = info;\n',
            "public ClientClosed(ErrorInfo info) {\n"
            '        super(messageText("ClientClosed", info, null));\n        this.info = info;\n',
        ):
            self.assertIn(constructor, self.exceptions)
        self.assertNotIn("StringBuilder", self.exceptions)

    def test_refuses_patched_exceptions(self):
        self.run_on(GENERATED)
        self.assert_refused(GENERATED, "already patched?", exceptions=self.exceptions)

    def test_refuses_changed_exceptions(self):
        api = exception("ApiException")
        cases = {
            "a new field": (api, api.replace(".append(info)\n", '.append(info)\n        .append("id=")\n'), "found ClientClosed"),
            "msg not in the text": (api, api.replace(MSG, ""), "found ClientClosed"),
            "other parameters": (api, api.replace("ErrorInfo info)", "Info info)"), "found ClientClosed"),
            "an exception of an unknown shape": (
                api,
                api.replace("static class", "static final class").replace("ErrorInfo info)", "final ErrorInfo info)"),
                'expected no `.append("info=")` after patching, found 1',
            ),
            "constructor changed": (pjb.SUPER_OLD, "", "expected the generator's constructor once, found 0"),
            "no exceptions": (api + exception("ClientClosed", msg=False), "", "each of the exceptions"),
        }
        for name, (old, new, message) in cases.items():
            with self.subTest(name):
                self.assertIn(old, EXCEPTIONS)
                self.assert_refused(GENERATED, message, exceptions=EXCEPTIONS.replace(old, new))

    def test_refuses_a_patched_file(self):
        self.assert_refused(PATCHED, "already patched?")

    def test_refuses_a_missing_part(self):
        for name, old, _ in pjb.REPLACEMENTS:
            with self.subTest(name):
                self.assert_refused(GENERATED.replace(old, ""), f"{name}: expected the generator's text once, found 0")

    def test_refuses_a_repeated_part(self):
        for name, old, _ in pjb.REPLACEMENTS:
            with self.subTest(name):
                self.assert_refused(GENERATED + old, f"{name}: expected the generator's text once, found 2")

    def test_refuses_the_common_pool_elsewhere(self):
        call = "CompletableFuture.supplyAsync(() -> 1);\n"
        self.assert_refused(GENERATED + call, f"{pjb.JAVA_FILE}: `supplyAsync(` runs on the common pool")
        self.assert_refused(GENERATED, "Other.java: `supplyAsync(` runs on the common pool", Other=call)


if __name__ == "__main__":
    unittest.main()
