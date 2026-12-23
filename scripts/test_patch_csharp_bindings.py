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
import re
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

    public class ClientClosed : MarketDataException
    {
        public ErrorInfo @info;

        public ClientClosed(ErrorInfo @info)
            : base("@info" + "=" + @info)
        {
            this.@info = @info;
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

HEAD = """\
#nullable enable

using System;

namespace uniffi.marketdata_uniffi;

// A helper.
internal static class _UniffiHelpers
{
    public static void RustCallWithError<E>(CallStatusErrorHandler<E> errorHandler)
        where E : UniffiException
    {
        throw new PanicException("Rust panic");
    }
}

public class UniffiException : System.Exception
{
    public UniffiException() { }
}

public class PanicException : UniffiException { }

"""

TYPES = """\

/// <summary>
/// An error.
/// </summary>
public record ErrorInfo(
    int @code
) { }

class FfiConverterTypeErrorInfo : FfiConverterRustBuffer<ErrorInfo>
{
    public override ErrorInfo Read(BigEndianStream stream)
    {
        return new ErrorInfo(@code: 1);
    }

    public override int AllocationSize(ErrorInfo value)
    {
        return Size(value.@code) + Write(value.@code);
    }
}

public record DisconnectInfo(
    int @code
) { }

class FfiConverterTypeDisconnectInfo : FfiConverterRustBuffer<DisconnectInfo>
{
    public override DisconnectInfo Read(BigEndianStream stream)
    {
        return new DisconnectInfo(@code: 1);
    }

    public override int AllocationSize(DisconnectInfo value)
    {
        return Size(value.@code) + Write(value.@code);
    }
}

public enum DisconnectIntent : int
{
    Client,
}

public enum ErrorSourceKind : int
{
    Network,
}

public enum CredentialKind : int
{
    ApiKey,
}

public interface IRestClient
{
    void Get();
}

public static class MarketdataUniffiMethods { }
"""

VTABLE = """\

internal static class _UniFFILib
{
    [DllImport("marketdata_uniffi", CallingConvention = CallingConvention.Cdecl)]
    public static extern void uniffi_marketdata_uniffi_fn_init_callback_vtable_listener(
        ref _UniFFILib.UniffiVTableCallbackInterfaceListener @vtable
    );
}

class UniffiCallbackInterfaceListener
{
    public static _UniFFILib.UniffiVTableCallbackInterfaceListener _vtable =
        new _UniFFILib.UniffiVTableCallbackInterfaceListener { };

    public static void Register()
    {
        _UniFFILib.uniffi_marketdata_uniffi_fn_init_callback_vtable_listener(
            ref UniffiCallbackInterfaceListener._vtable
        );
    }
}
"""

# Every shape the script reads, as in a real file.
FILE = HEAD + RECORD + TYPES + VTABLE + OTHER + ASYNC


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

    def patch(self, source: str) -> str:
        """The whole patched file."""
        self.path.write_text(source, encoding="utf-8")
        code, out = self.run_script()
        self.assertEqual(code, 0, out)
        return self.path.read_text(encoding="utf-8")

    def patch_members(self, source: str) -> str:
        """Records and awaits only: the types stay where they are."""
        text, _, errors = pcb.patch_text(source)
        self.assertEqual(errors, [])
        text, _, errors = pcb.patch_awaits(text)
        self.assertEqual(errors, [])
        return text

    def test_moves_the_public_types_and_hides_the_rest(self) -> None:
        patched = self.patch(FILE)
        head, rest = patched.split("\nnamespace FugleMarketData\n{\n")
        moved, raw = rest.split("}\n\nnamespace uniffi.marketdata_uniffi\n{\n")

        self.assertTrue(head.endswith("using System;\nusing FugleMarketData;\n"), head)
        declared = re.findall(r"^public \w+ (\w+)", moved, re.M)
        self.assertEqual(sorted(declared), sorted(pcb.PUBLIC_TYPES))
        self.assertIn("/// An error.\n/// </summary>\npublic record ErrorInfo(\n    int Code\n) { }\n", moved)
        self.assertIn("public class MarketDataException : System.Exception\n", moved)
        # Members keep their visibility, nested classes included.
        self.assertIn("    public class ApiException : MarketDataException\n", moved)

        self.assertNotRegex(raw, r"(?m)^public ")
        for line in (
            "internal class UniffiException : System.Exception",
            "internal class PanicException : UniffiException { }",
            "internal enum CredentialKind : int",
            "internal interface IRestClient",
            "internal static class MarketdataUniffiMethods { }",
            "internal static class _UniffiHelpers",
            "    public UniffiException() { }",
            "        where E : System.Exception",
        ):
            self.assertIn(line + "\n", raw)
        self.assertNotIn("An error.", raw)
        self.assertTrue(raw.endswith("\n}\n"))
        self.assertEqual([p.name for p in self.dir.iterdir()], [pcb.CS_FILE])

    def test_missing_public_type_is_refused(self) -> None:
        source = FILE.replace("public enum DisconnectIntent", "public enum Renamed")
        self.assert_refused(source, "expected 1 `public type DisconnectIntent`, found 0")

    def test_one_line_public_type_is_refused(self) -> None:
        source = FILE.replace("ErrorSourceKind : int\n{\n    Network,\n}", "ErrorSourceKind : int { Network }")
        self.assert_refused(source, "ErrorSourceKind: cannot tell where it starts and ends, found `public enum CredentialKind")

    def test_attribute_on_a_public_type_is_refused(self) -> None:
        source = FILE.replace("public enum ErrorSourceKind", "[Flags]\npublic enum ErrorSourceKind")
        self.assert_refused(source, "ErrorSourceKind: cannot tell where it starts and ends, found `[Flags]`")

    def test_missing_namespace_is_refused(self) -> None:
        source = FILE.replace("namespace uniffi.marketdata_uniffi;", "namespace other;")
        self.assert_refused(source, "expected 1 `namespace uniffi.marketdata_uniffi;`, found 0")

    def test_changed_exception_base_is_refused(self) -> None:
        source = FILE.replace("class MarketDataException : UniffiException", "class MarketDataException : Base")
        self.assert_refused(source, "expected 1 `class MarketDataException : UniffiException`, found 0")

    def test_missing_exception_constraint_is_refused(self) -> None:
        source = FILE.replace("where E : UniffiException", "where E : Base")
        self.assert_refused(source, "expected at least 1 `where E : UniffiException`, found 0")

    def test_sets_the_message_of_every_exception(self) -> None:
        patched = self.patch(FILE)
        for constructor in (
            "public ApiException(string @msg, ErrorInfo @info)\n"
            '            : base(MarketDataExceptionExtensions.MessageText("ApiException", @info, @msg))\n',
            "public ClientClosed(ErrorInfo @info)\n"
            '            : base(MarketDataExceptionExtensions.MessageText("ClientClosed", @info, null))\n',
        ):
            self.assertIn(constructor, patched)
        self.assertNotIn('"@info"', patched)

    def test_changed_exception_constructor_is_refused(self) -> None:
        message = "expected each of ApiException, ClientClosed to pass its fields to the base constructor, found "
        fields = '"@msg" + "=" + @msg + ", " + "@info" + "=" + @info'
        cases = {
            "other text": (FILE.replace(fields, "@msg"), "ClientClosed (already patched?)"),
            "a new field": (FILE.replace(fields, fields + ' + "@id" + "=" + @id'), "ClientClosed (already patched?)"),
            "msg not in the text": (FILE.replace(fields, '"@info" + "=" + @info'), "ClientClosed (already patched?)"),
            "other parameters": (FILE.replace("ClientClosed(ErrorInfo @info)", "ClientClosed(int @info)"), "ApiException (already"),
        }
        for name, (source, found) in cases.items():
            with self.subTest(name):
                self.assert_refused(source, message + found)

    def test_exception_of_an_unknown_shape_is_refused(self) -> None:
        # Neither its declaration nor its constructor is recognised.
        source = FILE.replace("public class ClientClosed", "public sealed class ClientClosed").replace(
            "public ClientClosed(ErrorInfo @info)", "public ClientClosed(in ErrorInfo @info)"
        )
        self.assert_refused(source, 'expected no `"@info" + "="` after patching, found 1')

    def test_no_exceptions_is_refused(self) -> None:
        self.assert_refused(RECORD + ASYNC, "expected each of the exceptions to pass")

    def test_registers_a_copy_of_every_vtable(self) -> None:
        second = VTABLE.replace("Listener", "Other").replace("_listener", "_other")
        patched = self.patch(FILE + second)
        for name in ("Listener", "Other"):
            init = f"uniffi_marketdata_uniffi_fn_init_callback_vtable_{name.lower()}"
            self.assertIn(f"    public static extern void {init}(\n        IntPtr @vtable\n    );\n", patched)
            struct = f"_UniFFILib.UniffiVTableCallbackInterface{name}"
            self.assertIn(f"var vtable = ({struct}*)Marshal.AllocHGlobal(sizeof({struct}));\n", patched)
            self.assertIn(f"        *vtable = UniffiCallbackInterface{name}._vtable;\n", patched)
            self.assertIn(f"        _UniFFILib.{init}((IntPtr)vtable);\n", patched)
        self.assertNotRegex(patched, r"ref \S*_vtable|ref \S*UniffiVTable")

    def test_changed_vtable_registration_is_refused(self) -> None:
        init = "uniffi_marketdata_uniffi_fn_init_callback_vtable_listener"
        message = "expected each callback interface to pass `ref _vtable` to Rust once"
        cases = {
            "no callback interface": FILE.replace(VTABLE, ""),
            "other parameter": FILE.replace("InterfaceListener @vtable", "InterfaceListener @table"),
            "other argument": FILE.replace("ref UniffiCallbackInterfaceListener._vtable", "ref table"),
            "vtable of another interface": FILE.replace("ref UniffiCallbackInterfaceListener.", "ref UniffiCallbackInterfaceX."),
            "registered twice": FILE + f"class New {{ void X() {{ _UniFFILib.{init}(ref table); }} }}\n",
        }
        for name, source in cases.items():
            with self.subTest(name):
                self.assertNotEqual(source, FILE)
                self.assert_refused(source, message)

    def test_renames_records_only(self) -> None:
        patched = self.patch_members(RECORD + OTHER + ASYNC)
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
        self.assertTrue(patched.startswith(expected + OTHER))

    def test_wrapped_header_and_generic_type(self) -> None:
        source = RECORD.replace(
            "StreamMessage : FfiConverterRustBuffer", "StreamMessage\n    : FfiConverterRustBuffer"
        ).replace("string? @dataJson = null", "Dictionary<string, string> @dataJson")
        patched = self.patch_members(source + ASYNC)
        self.assertIn("Dictionary<string, string> DataJson\n", patched)
        self.assertIn("value.DataJson", patched)

    def test_second_run_is_refused(self) -> None:
        self.assert_refused(self.patch(FILE), "already patched?")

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
        _, awaits, _ = pcb.patch_awaits(ASYNC)
        self.assertEqual(awaits, 4)
        # Through the whole script: the namespace step keeps them.
        patched = self.patch(FILE)

        expected = (
            ASYNC.replace("pollResult = await tcs.Task;", "pollResult = await tcs.Task.ConfigureAwait(false);")
            .replace("(rustFuture, pollFunc);", "(rustFuture, pollFunc).ConfigureAwait(false);")
            .replace("\n        );", "\n        ).ConfigureAwait(false);")
            .replace("(Lower(@symbol));", "(Lower(@symbol)).ConfigureAwait(false);")
        )
        self.assertTrue(patched.endswith(re.sub(r"(?m)^public ", "internal ", expected) + "}\n"))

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
        self.assertIn("Lower(@symbol, ')')).ConfigureAwait(false);", self.patch_members(source))

    def test_missing_await_shape_is_refused(self) -> None:
        source = RECORD + ASYNC.replace("pollResult = await tcs.Task;", "pollResult = tcs.Task.Result;")
        self.assert_refused(source, "expected at least 1 `await tcs.Task`, found 0")


if __name__ == "__main__":
    unittest.main()
