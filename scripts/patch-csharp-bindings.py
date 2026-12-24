#!/usr/bin/env python3
"""Give the generated C# records PascalCase properties (#435), make its awaits
`ConfigureAwait(false)` (#438), hide everything but the types users need,
which go to the `FugleMarketData` namespace (#443), make `Message` of the
exceptions readable (#492), and give Rust callback tables that the garbage
collector cannot move (#517).

    python3 scripts/patch-csharp-bindings.py [DIR]   # DIR defaults to bindings/csharp/MarketdataUniffi

`make gen-csharp` runs this right after uniffi-bindgen-cs. Do not run it by
hand on committed files: it refuses files that are already patched.

Why: record properties
----------------------
uniffi-bindgen-cs v0.10.0 names record properties like arguments
(`message.@dataJson`). v0.11.0 and later name them `message.DataJson`, the
usual C# style. This script makes that change now, with the same names, so
upgrading the generator later does not rename them again.

Only records change: the declaration, its `<param name>` docs, and the
`Read` / `AllocationSize` / `Write` of its FfiConverter. Method arguments and
the `msg` / `info` fields of the exception classes keep their names, as they
do upstream. The C ABI, the Rust side and the checksums are unchanged.

Why: awaits
-----------
uniffi-bindgen-cs awaits without `ConfigureAwait(false)`, so the code after an
`await` resumes on the caller's SynchronizationContext. On a UI thread (WPF,
WinForms) blocked in `.Result` or `.Wait()` it never does, and the call hangs.
This script appends `.ConfigureAwait(false)` to every `await`. An `await` of a
shape it does not know, or inside a string, is an error, and so is C# syntax
that could hide one from it (see TOKEN).

Why: namespaces
---------------
uniffi-bindgen-cs writes one namespace and one visibility for the whole file,
so its helpers, such as `UniffiContractChecksumException`, are as public as
`MarketDataException`, and its `RestClient` clashes with the wrapper's. This
script moves PUBLIC_TYPES to `FugleMarketData` and makes every other top-level
type internal. `MarketDataException` then cannot derive from `UniffiException`
(CS0060), so it derives from `System.Exception`. A type added in Rust stays
internal until it is listed here.

Why: exception messages
-----------------------
uniffi-bindgen-cs passes every field to the base constructor, so `Message` is
`@msg=..., @info=ErrorInfo { ... }`. This script passes what
`MarketDataExceptionExtensions.MessageText` returns instead: `ErrorInfo.Message`,
as in the other languages.

Why: callback tables
--------------------
Rust keeps the address of the table of listener methods it is given and reads
it on every callback. uniffi-bindgen-cs passes a static struct by `ref`, which
fixes it only during that call. Where the runtime keeps such statics on the
heap it compacts (.NET 6, .NET in an unloadable AssemblyLoadContext), the next
callback after they moved crashes the process. This script registers a copy in
memory the garbage collector does not manage. The copy is never freed, since
Rust may use it until the process ends. The table holds pointers to delegates,
which static fields keep alive.

When to delete
--------------
uniffi-bindgen-cs v0.11.0+v0.31.0 and later generate these names. That needs
uniffi 0.31+, and the workspace pins uniffi `=0.29.4` because
uniffi-bindgen-cpp supports at most +v0.29.4. Delete the record part when
the generator is upgraded. The await part stays until the generator writes
`ConfigureAwait(false)` itself; the script then fails, since it refuses an
`await` that already has it. The namespace part stays: the generator has no
setting for it. So does the exception part, for as long as the generator writes
the fields into `Message`, and the callback table part, for as long as it
passes `ref _vtable`; the script fails when it no longer does.

Every replacement is counted. If the generator's output changes shape, or
the file is already patched, the script prints what it expected and found and
exits 1 without writing. A record it cannot read (including the nested records
of an enum with data) is an error too, not skipped.
"""
from __future__ import annotations

import contextlib
import os
import re
import sys
import tempfile
from collections import Counter
from pathlib import Path

DEFAULT_DIR = "bindings/csharp/MarketdataUniffi"
CS_FILE = "marketdata_uniffi.cs"

# Any record declaration, at any depth. Comment lines start with `/`.
ANY_RECORD = re.compile(r"^[ \t]*(?:(?:public|internal|sealed|abstract|partial)[ \t]+)*record[ \t]+\w+", re.M)
RECORD = re.compile(r"^public record (\w+)\(\n((?:    .*\n)+?)\) \{ \}$", re.M)
# Type (may hold spaces: `Dictionary<string, string>`), name, default.
FIELD = re.compile(r"^(    [^=@\n]+ )@(\w+)((?: = [^\n]+?)?,?)$")
PARAM = re.compile(r'^(/// <param name=")(\w+)(">)$', re.M)

# Just enough C# to tell code from comments and strings. `unsupported` is what
# this cannot read (verbatim and raw strings, block comments, a double quote as
# a character, an unclosed string); the generator writes none of it.
TOKEN = re.compile(
    r"""//[^\n]*
    |(?P<unsupported>/\*|\$*\"{3}|(?:@\$?|\$@)"|'\\?"')
    |(?P<string>\$?"(?:\\.|[^"\\\n])*")
    |'(?:\\[^\n][^'\n]*|[^'\\\n])'
    |(?P<unclosed>")
    |(?P<await>\bawait\b)
    |(?P<paren>[()])""",
    re.X,
)
# Every operand the generator awaits. One ending in `(` runs to its `)`.
AWAIT_OPERANDS = ("_UniFFIAsync.UniffiRustCallAsync(", "PollFuture(", "tcs.Task")

RAW_NAMESPACE = "uniffi.marketdata_uniffi"
NAMESPACE = "FugleMarketData"
# The generated types the wrapper's public API uses, and those they use.
PUBLIC_TYPES = (
    "DisconnectInfo",
    "DisconnectIntent",
    "ErrorInfo",
    "ErrorSourceKind",
    "MarketDataException",
    "StreamMessage",
)
EXCEPTION = "MarketDataException"
RAW_BASE = "UniffiException"
TYPE_END = re.compile(r"^(?:\) \{ )?\}\n", re.M)

VARIANT = re.compile(rf"^    public class (\w+) : {EXCEPTION}$", re.M)
# A variant's constructor, up to the call of the base one. ClientClosed has no `msg`.
VARIANT_BASE = re.compile(
    r"""^(?P<head>        public (?P<name>\w+)\((?P<msg>string @msg, )?ErrorInfo @info\)
            : base\()(?(msg)"@msg" \+ "=" \+ @msg \+ ", " \+ )"@info" \+ "=" \+ @info\)$""",
    re.M,
)
# Left behind by a variant of a shape neither of the two reads.
FIELDS_TEXT = '"@info" + "="'

INIT_VTABLE = "_fn_init_callback_vtable_"
# The P/Invoke that takes a callback interface's table, and its only caller.
VTABLE_IMPORT = re.compile(
    rf"""^(?P<head>    public static extern void (?P<init>\w+{INIT_VTABLE}\w+)\(
        )ref _UniFFILib\.UniffiVTableCallbackInterface(?P<name>\w+) @vtable$""",
    re.M,
)
VTABLE_REGISTER = re.compile(
    rf"""^    public static void Register\(\)
    \{{
        _UniFFILib\.(?P<init>\w+{INIT_VTABLE}\w+)\(
            ref UniffiCallbackInterface(?P<name>\w+)\._vtable
        \);
    \}}$""",
    re.M,
)
REGISTER = """\
    public static unsafe void Register()
    {{
        // Rust keeps this address, so the table must be where the garbage
        // collector does not move it. Never freed: Rust may use it until the
        // process ends.
        var vtable = ({struct}*)Marshal.AllocHGlobal(sizeof({struct}));
        *vtable = UniffiCallbackInterface{name}._vtable;
        _UniFFILib.{init}((IntPtr)vtable);
    }}"""

# Names a record member cannot take.
RESERVED = {"Clone", "Deconstruct", "EqualityContract", "Equals", "GetHashCode", "PrintMembers", "ToString"}


def pascal(name: str) -> str:
    """`dataJson` -> `DataJson`: the generator's name is already camelCase."""
    return name[0].upper() + name[1:]


def doc_start(text: str, pos: int) -> int:
    """Start of the run of `///` lines that ends right before `pos`."""
    while pos > 0:
        line = text.rfind("\n", 0, pos - 1) + 1
        if not text.startswith("///", line):
            break
        pos = line
    return pos


def patch_declaration(name: str, body: str, errors: list[str]) -> tuple[str, list[str]]:
    lines = body.split("\n")
    fields: list[str] = []
    for i, line in enumerate(lines):
        if not line or line.lstrip().startswith("///"):
            continue
        match = FIELD.match(line)
        if not match:
            errors.append(f"record {name}: expected `TYPE @field`, found `{line.strip()}` (already patched?)")
            continue
        fields.append(match[2])
        lines[i] = f"{match[1]}{pascal(match[2])}{match[3]}"

    for new, count in Counter(map(pascal, fields)).items():
        if count > 1:
            errors.append(f"record {name}: {count} fields would be named `{new}`")
        if new == name or new in RESERVED:
            errors.append(f"record {name}: `{new}` is not a legal property name in this record")
    return "\n".join(lines), fields


def patch_docs(name: str, docs: str, fields: list[str], errors: list[str]) -> str:
    # `<param name>` carries the Rust name (`data_json`), not the C# one.
    by_key = {field.lower(): field for field in fields}

    def rename(match: re.Match[str]) -> str:
        field = by_key.get(match[2].replace("_", "").lower())
        if field is None:
            errors.append(f'record {name}: `<param name="{match[2]}">` matches no field')
            return match[0]
        return f"{match[1]}{pascal(field)}{match[3]}"

    return PARAM.sub(rename, docs)


def patch_converter(name: str, block: str, fields: list[str], errors: list[str]) -> str:
    for field in fields:
        for what, pattern, expected in (
            (f"@{field}:", rf"@{field}:", 1),
            (f"value.@{field}", rf"\bvalue\.@{field}\b", 2),
        ):
            found = len(re.findall(pattern, block))
            if found != expected:
                errors.append(f"FfiConverterType{name}: expected {expected} `{what}`, found {found}")
        block = re.sub(rf"@{field}:", f"{pascal(field)}:", block)
        block = re.sub(rf"\bvalue\.@{field}\b", f"value.{pascal(field)}", block)

    left = re.findall(r"@\w+", block)
    if left:
        errors.append(f"FfiConverterType{name}: expected no other `@` names, found {', '.join(left)}")
    return block


def patch_text(text: str) -> tuple[str, int, list[str]]:
    """Returns (patched text, number of records, errors)."""
    errors: list[str] = []
    records = list(RECORD.finditer(text))
    declared = len(ANY_RECORD.findall(text))
    if not records or len(records) != declared:
        errors.append(f"expected every record to be `public record Name(...) {{ }}`: read {len(records)} of {declared}")
        return text, 0, errors

    # (start, end, replacement), applied from the end so offsets stay valid.
    edits: list[tuple[int, int, str]] = []
    for record in records:
        name = record[1]
        body, fields = patch_declaration(name, record[2], errors)
        edits.append((record.start(2), record.end(2), body))

        start = doc_start(text, record.start())
        edits.append((start, record.start(), patch_docs(name, text[start : record.start()], fields, errors)))

        # CSharpier breaks a long declaration before the `:`.
        header = re.compile(rf"^class FfiConverterType{name}\s*:\s*FfiConverterRustBuffer<{name}>\n\{{$", re.M)
        headers = list(header.finditer(text))
        if len(headers) != 1:
            errors.append(f"expected 1 `class FfiConverterType{name} : FfiConverterRustBuffer<{name}>`, found {len(headers)}")
            continue
        begin = headers[0].start()
        end = text.find("\n}\n", begin)
        if end < 0:
            errors.append(f"FfiConverterType{name}: no closing brace")
            continue
        edits.append((begin, end, patch_converter(name, text[begin:end], fields, errors)))

    if errors:
        return text, 0, errors
    for start, end, new in sorted(edits, reverse=True):
        text = text[:start] + new + text[end:]
    return text, len(records), []


def closing_paren(text: str, pos: int) -> int:
    """Index just after the `)` that closes the `(` right before `pos`, or -1."""
    depth = 1
    for match in TOKEN.finditer(text, pos):
        if match["paren"]:
            depth += 1 if match["paren"] == "(" else -1
            if depth == 0:
                return match.end()
    return -1


def patch_awaits(text: str) -> tuple[str, int, list[str]]:
    """Returns (patched text, number of awaits, errors)."""
    errors: list[str] = []
    seen: Counter[str] = Counter()
    ends: list[int] = []
    for match in TOKEN.finditer(text):
        unreadable = match["unsupported"] or match["unclosed"]
        if unreadable:
            # Everything after it may be misread, so stop here.
            number = text.count("\n", 0, match.start()) + 1
            errors.append(f"line {number}: cannot read `{unreadable}`, so an `await` could be missed")
            return text, 0, errors
        # Also covers a string nested in an interpolated one, which splits it.
        if match["string"] and re.search(r"\bawait\b", match["string"]):
            number = text.count("\n", 0, match.start()) + 1
            errors.append(f"line {number}: `await` inside a string: `{match['string']}`")
        if not match["await"]:
            continue
        start = match.end() + 1
        operand = next((o for o in AWAIT_OPERANDS if text.startswith(o, start)), None)
        end = -1
        if operand:
            end = start + len(operand)
            if operand.endswith("("):
                end = closing_paren(text, end)
        if end < 0 or not text.startswith(";", end):
            number = text.count("\n", 0, match.start()) + 1
            line = text.splitlines()[number - 1].strip()
            errors.append(f"line {number}: unknown or already patched `await`: `{line}`")
            continue
        seen[operand] += 1
        ends.append(end)

    errors += [f"expected at least 1 `await {o}`, found 0" for o in AWAIT_OPERANDS if not seen[o]]
    if errors:
        return text, 0, errors
    for end in reversed(ends):
        text = text[:end] + ".ConfigureAwait(false)" + text[end:]
    return text, len(ends), []


def patch_messages(text: str) -> tuple[str, int, list[str]]:
    """Returns (patched text, number of exceptions, errors)."""
    variants = VARIANT.findall(text)
    found = [match["name"] for match in VARIANT_BASE.finditer(text)]
    if not variants or found != variants:
        return text, 0, [
            f"expected each of {', '.join(variants) or 'the exceptions'} to pass its fields to the base constructor, "
            f"found {', '.join(found) or 'none'} (already patched?)"
        ]

    def replace(match: re.Match[str]) -> str:
        msg = "@msg" if match["msg"] else "null"
        return f'{match["head"]}MarketDataExceptionExtensions.MessageText("{match["name"]}", @info, {msg}))'

    patched = VARIANT_BASE.sub(replace, text)
    if left := patched.count(FIELDS_TEXT):
        return text, 0, [f"expected no `{FIELDS_TEXT}` after patching, found {left}"]
    return patched, len(found), []


def patch_vtables(text: str) -> tuple[str, int, list[str]]:
    """Returns (patched text, number of callback interfaces, errors)."""
    imports = sorted(match.group("name", "init") for match in VTABLE_IMPORT.finditer(text))
    registers = sorted(match.group("name", "init") for match in VTABLE_REGISTER.finditer(text))
    mentions = text.count(INIT_VTABLE)
    if not imports or imports != registers or mentions != len(imports) + len(registers):
        return text, 0, [
            f"expected each callback interface to pass `ref _vtable` to Rust once, found {len(imports)} imports, "
            f"{len(registers)} calls and {mentions} mentions of `{INIT_VTABLE}` (already patched?)"
        ]

    def register(match: re.Match[str]) -> str:
        name = match["name"]
        return REGISTER.format(struct=f"_UniFFILib.UniffiVTableCallbackInterface{name}", name=name, init=match["init"])

    text = VTABLE_IMPORT.sub(r"\g<head>IntPtr @vtable", text)
    return VTABLE_REGISTER.sub(register, text), len(imports), []


def patch_namespaces(text: str) -> tuple[str, int, list[str]]:
    """Returns (patched text, number of types made internal, errors)."""
    errors: list[str] = []

    def expect(what: str, pattern: str) -> list[re.Match[str]]:
        found = list(re.finditer(pattern, text, re.M))
        if len(found) != 1:
            errors.append(f"expected 1 `{what}`, found {len(found)}")
        return found

    expect(f"namespace {RAW_NAMESPACE};", rf"^namespace {re.escape(RAW_NAMESPACE)};$")
    expect(f"class {EXCEPTION} : {RAW_BASE}", rf"^public class {EXCEPTION} : {RAW_BASE}$")
    if f"where E : {RAW_BASE}\n" not in text:
        errors.append(f"expected at least 1 `where E : {RAW_BASE}`, found 0")

    spans: list[tuple[int, int]] = []
    for name in PUBLIC_TYPES:
        found = expect(f"public type {name}", rf"^public (?:class|enum|record) {name}\b")
        if len(found) != 1:
            continue
        # A top-level type ends at the first `}` that is not indented.
        end = TYPE_END.search(text, found[0].start())
        if not end:
            errors.append(f"{name}: no closing brace")
            continue
        start = doc_start(text, found[0].start())
        # Anything else at the margin is another type, or an attribute that
        # would stay behind.
        before = text[text.rfind("\n", 0, start - 1) + 1 : start].strip()
        inside = re.findall(r"^[^\s{})/].*$", text[text.index("\n", found[0].end()) : end.end()], re.M)
        if before or inside:
            errors.append(f"{name}: cannot tell where it starts and ends, found `{(before or inside[0])}`")
            continue
        spans.append((start, end.end()))
    if errors:
        return text, 0, errors

    spans.sort()
    moved = "\n".join(text[start:end] for start, end in spans)
    for start, end in reversed(spans):
        text = text[:start] + text[end:].removeprefix("\n")
    moved = moved.replace(f"class {EXCEPTION} : {RAW_BASE}\n", f"class {EXCEPTION} : System.Exception\n")
    text = text.replace(f"where E : {RAW_BASE}\n", "where E : System.Exception\n")
    text, hidden = re.subn(r"^public ", "internal ", text, flags=re.M)

    # Usings of the file, not of a namespace: `RestClient` in the raw namespace
    # stays the raw one.
    before, after = text.split(f"namespace {RAW_NAMESPACE};\n")
    text = (
        f"{before.rstrip()}\nusing {NAMESPACE};\n\n"
        f"namespace {NAMESPACE}\n{{\n{moved}}}\n\n"
        f"namespace {RAW_NAMESPACE}\n{{\n{after.strip()}\n}}\n"
    )
    return text, hidden, []


def write_atomically(path: Path, text: str) -> None:
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.", suffix=".tmp")
    try:
        with os.fdopen(fd, "w", encoding="utf-8", newline="") as f:
            f.write(text)
        os.chmod(tmp, path.stat().st_mode & 0o7777)
        os.replace(tmp, path)
    finally:
        with contextlib.suppress(FileNotFoundError):
            os.unlink(tmp)


def main(argv: list[str]) -> int:
    if len(argv) > 2:
        print(f"usage: {argv[0]} [DIR]", file=sys.stderr)
        return 2
    path = Path(argv[1] if len(argv) == 2 else DEFAULT_DIR) / CS_FILE
    with path.open(encoding="utf-8", newline="") as f:
        source = f.read()
    text, records, errors = patch_text(source)
    text, awaits, await_errors = patch_awaits(text)
    text, messages, message_errors = patch_messages(text)
    text, vtables, vtable_errors = patch_vtables(text)
    text, hidden, namespace_errors = patch_namespaces(text)
    errors += await_errors + message_errors + vtable_errors + namespace_errors
    if errors:
        print(f"patch-csharp-bindings: {path} left unchanged:", file=sys.stderr)
        for e in errors:
            print(f"  {e}", file=sys.stderr)
        return 1
    write_atomically(path, text)
    print(
        f"patch-csharp-bindings: renamed the properties of {records} records, configured {awaits} awaits, "
        f"set the message of {messages} exceptions, registered a copy of {vtables} callback tables, moved {len(PUBLIC_TYPES)} types to {NAMESPACE} and hid {hidden} in {path}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
