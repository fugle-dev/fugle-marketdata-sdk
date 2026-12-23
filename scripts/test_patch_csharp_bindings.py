#!/usr/bin/env python3
"""Tests for scripts/patch-csharp-bindings.py.

Run with either of:

    python3 scripts/test_patch_csharp_bindings.py
    python3 -m pytest scripts/test_patch_csharp_bindings.py

Every test writes a cut-down copy of the generated marketdata_uniffi.cs to a
temp directory, so nothing here touches the real tree.
"""
from __future__ import annotations

import contextlib
import importlib.util
import io
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().with_name("patch-csharp-bindings.py")
spec = importlib.util.spec_from_file_location("patch_csharp_bindings", SCRIPT)
pcb = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = pcb
spec.loader.exec_module(pcb)

RECORD = """\
/// <summary>
/// Call `subscribe(@dataJson)`; value.@dataJson in prose stays.
/// </summary>
/// <param name="event">
/// Event type.
/// </param>
/// <param name="data_json">
/// Data.
/// </param>
public record StreamMessage(
    /// <summary>
    /// Event type.
    /// </summary>
    string @event,
    /// <summary>
    /// Data.
    /// </summary>
    string? @dataJson = null
) { }

class FfiConverterTypeStreamMessage : FfiConverterRustBuffer<StreamMessage>
{
    public override StreamMessage Read(BigEndianStream stream)
    {
        return new StreamMessage(
            @event: FfiConverterString.INSTANCE.Read(stream),
            @dataJson: FfiConverterOptionalString.INSTANCE.Read(stream)
        );
    }

    public override int AllocationSize(StreamMessage value)
    {
        return 0
            + FfiConverterString.INSTANCE.AllocationSize(value.@event)
            + FfiConverterOptionalString.INSTANCE.AllocationSize(value.@dataJson);
    }

    public override void Write(StreamMessage value, BigEndianStream stream)
    {
        FfiConverterString.INSTANCE.Write(value.@event, stream);
        FfiConverterOptionalString.INSTANCE.Write(value.@dataJson, stream);
    }
}
"""

# Names outside records that must not change.
OTHER = """\

public class MarketDataException : UniffiException
{
    public class ApiException : MarketDataException
    {
        public string @msg;
        public ErrorInfo @info;

        public ApiException(string @msg, ErrorInfo @info)
            : base("@msg" + "=" + @msg + ", " + "@info" + "=" + @info)
        {
            this.@msg = @msg;
        }
    }
}

public class Client
{
    public void Subscribe(string @event, string? @dataJson = null) { }
}
"""

# The three shapes of `await`; the one in a comment must not change.
ASYNC = """\

internal static class _UniFFIAsync
{
    // Callers await PollFuture (see below).
    private static async Task PollFuture(IntPtr rustFuture)
    {
        pollResult = await tcs.Task;
    }

    public static async Task UniffiRustCallAsync(IntPtr rustFuture)
    {
        await PollFuture(rustFuture, pollFunc);
        throw new InternalException($"Unable to poll ( {rustFuture}");
    }
}

public class AsyncClient
{
    public async Task<string> GetQuote(string @symbol)
    {
        return await _UniFFIAsync.UniffiRustCallAsync(
            // Get rust future :)
            CallWithPointer(thisPtr => Lower(thisPtr, ")")),
            FfiConverterTypeMarketDataError.INSTANCE
        );
    }

    public async Task Connect()
    {
        await _UniFFIAsync.UniffiRustCallAsync(Lower(@symbol));
    }
}
"""


class PatchTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        self.path = self.dir / pcb.CS_FILE

    def run_script(self) -> tuple[int, str]:
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            code = pcb.main([str(SCRIPT), str(self.dir)])
        return code, out.getvalue()

    def assert_refused(self, source: str, message: str) -> None:
        self.path.write_text(source, encoding="utf-8")
        code, out = self.run_script()
        self.assertEqual(code, 1, out)
        self.assertIn(message, out)
        self.assertEqual(self.path.read_text(encoding="utf-8"), source)

    def test_renames_records_only(self) -> None:
        self.path.write_text(RECORD + OTHER + ASYNC, encoding="utf-8")
        code, out = self.run_script()
        self.assertEqual(code, 0, out)

        expected = (
            RECORD.replace('name="event"', 'name="Event"')
            .replace('name="data_json"', 'name="DataJson"')
            .replace("string @event,", "string Event,")
            .replace("string? @dataJson = null", "string? DataJson = null")
            .replace("@event: ", "Event: ")
            .replace("@dataJson: ", "DataJson: ")
            .replace("AllocationSize(value.@", "AllocationSize(value.@@")
            .replace("value.@@event", "value.Event")
            .replace("value.@@dataJson", "value.DataJson")
            .replace("Write(value.@event", "Write(value.Event")
            .replace("Write(value.@dataJson", "Write(value.DataJson")
        )
        self.assertTrue(self.path.read_text(encoding="utf-8").startswith(expected + OTHER))
        self.assertEqual([p.name for p in self.dir.iterdir()], [pcb.CS_FILE])

    def test_wrapped_header_and_generic_type(self) -> None:
        source = RECORD.replace(
            "StreamMessage : FfiConverterRustBuffer", "StreamMessage\n    : FfiConverterRustBuffer"
        ).replace("string? @dataJson = null", "Dictionary<string, string> @dataJson")
        self.path.write_text(source + ASYNC, encoding="utf-8")
        code, out = self.run_script()
        self.assertEqual(code, 0, out)
        patched = self.path.read_text(encoding="utf-8")
        self.assertIn("Dictionary<string, string> DataJson\n", patched)
        self.assertIn("value.DataJson", patched)

    def test_second_run_is_refused(self) -> None:
        self.path.write_text(RECORD + ASYNC, encoding="utf-8")
        self.assertEqual(self.run_script()[0], 0)
        self.assert_refused(self.path.read_text(encoding="utf-8"), "already patched?")

    def test_converter_count_mismatch_is_refused(self) -> None:
        source = RECORD.replace("Write(value.@event, stream)", "Write(value.other, stream)")
        self.assert_refused(source, "expected 2 `value.@event`, found 1")

    def test_missing_converter_is_refused(self) -> None:
        source = RECORD.replace("class FfiConverterTypeStreamMessage", "class Renamed")
        self.assert_refused(source, "expected 1 `class FfiConverterTypeStreamMessage")

    def test_unknown_record_shape_is_refused(self) -> None:
        # What an enum with data would generate.
        source = RECORD + "\npublic record Shape\n{\n    public record Dot : Shape { }\n}\n"
        self.assert_refused(source, "read 1 of 3")

    def test_no_records_is_refused(self) -> None:
        self.assert_refused(OTHER, "read 0 of 0")

    def test_unmatched_param_doc_is_refused(self) -> None:
        source = RECORD.replace('name="data_json"', 'name="payload"')
        self.assert_refused(source, "matches no field")

    def test_property_named_like_its_record_is_refused(self) -> None:
        source = RECORD.replace("StreamMessage", "DataJson")
        self.assert_refused(source, "`DataJson` is not a legal property name")

    def test_configures_every_await(self) -> None:
        self.path.write_text(RECORD + ASYNC, encoding="utf-8")
        code, out = self.run_script()
        self.assertEqual(code, 0, out)
        self.assertIn("configured 4 awaits", out)

        expected = (
            ASYNC.replace("pollResult = await tcs.Task;", "pollResult = await tcs.Task.ConfigureAwait(false);")
            .replace("(rustFuture, pollFunc);", "(rustFuture, pollFunc).ConfigureAwait(false);")
            .replace("\n        );", "\n        ).ConfigureAwait(false);")
            .replace("(Lower(@symbol));", "(Lower(@symbol)).ConfigureAwait(false);")
        )
        self.assertTrue(self.path.read_text(encoding="utf-8").endswith(expected))

    def test_unknown_await_is_refused(self) -> None:
        source = RECORD + ASYNC + "\nclass New { async Task X() { await Task.Yield(); } }\n"
        self.assert_refused(source, "`await`: `class New { async Task X() { await Task.Yield(); } }`")

    def test_await_inside_an_expression_is_refused(self) -> None:
        source = RECORD + ASYNC.replace("(rustFuture, pollFunc);", "(rustFuture, pollFunc).Other();")
        self.assert_refused(source, "unknown or already patched `await`")

    def test_configured_await_is_refused(self) -> None:
        source = RECORD + ASYNC.replace("await tcs.Task;\n", "await tcs.Task.ConfigureAwait(false);\n")
        self.assert_refused(source, "unknown or already patched `await`")

    def assert_syntax_refused(self, statement: str, message: str) -> None:
        self.assert_refused(RECORD + ASYNC + f"\nclass New {{ async Task X() {{ {statement} }} }}\n", message)

    def test_verbatim_string_is_refused(self) -> None:
        for prefix in ("@", "$@", "@$"):
            with self.subTest(prefix):
                self.assert_syntax_refused(f'var a = {prefix}"C:\\"; await Foo(); var b = "x";', f'cannot read `{prefix}"`')

    def test_raw_string_is_refused(self) -> None:
        for prefix in ("", "$", "$$"):
            with self.subTest(prefix):
                self.assert_syntax_refused(f'var a = {prefix}"""\nawait tcs.Task;\n""";', f'cannot read `{prefix}"""`')

    def test_block_comment_is_refused(self) -> None:
        for statement in ("/* // */ await Foo();", "/*\nawait tcs.Task;\n*/"):
            with self.subTest(statement):
                self.assert_syntax_refused(statement, "cannot read `/*`")

    def test_double_quote_char_is_refused(self) -> None:
        for char in ("'\"'", "'\\\"'"):
            with self.subTest(char):
                self.assert_syntax_refused(f"var c = {char}; await Foo(); var d = {char};", f"cannot read `{char}`")

    def test_await_in_a_string_is_refused(self) -> None:
        for string in ('$"{await Foo()}"', '$"{F("x", await Foo())}"', '"await tcs.Task;"'):
            with self.subTest(string):
                self.assert_syntax_refused(f"var a = {string};", "`await` inside a string")

    def test_unterminated_string_is_refused(self) -> None:
        self.assert_syntax_refused('var a = "x;', 'cannot read `"`')

    def test_paren_in_a_char_is_skipped(self) -> None:
        source = RECORD + ASYNC.replace("Lower(@symbol));", "Lower(@symbol, ')'));")
        self.path.write_text(source, encoding="utf-8")
        code, out = self.run_script()
        self.assertEqual(code, 0, out)
        self.assertIn("Lower(@symbol, ')')).ConfigureAwait(false);", self.path.read_text(encoding="utf-8"))

    def test_missing_await_shape_is_refused(self) -> None:
        source = RECORD + ASYNC.replace("pollResult = await tcs.Task;", "pollResult = tcs.Task.Result;")
        self.assert_refused(source, "expected at least 1 `await tcs.Task`, found 0")


if __name__ == "__main__":
    unittest.main()
