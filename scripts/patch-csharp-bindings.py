#!/usr/bin/env python3
"""Give the generated C# records PascalCase properties (#435).

    python3 scripts/patch-csharp-bindings.py [DIR]   # DIR defaults to bindings/csharp/MarketdataUniffi

`make gen-csharp` runs this right after uniffi-bindgen-cs. Do not run it by
hand on committed files: it refuses files that are already patched.

Why
---
uniffi-bindgen-cs v0.10.0 names record properties like arguments
(`message.@dataJson`). v0.11.0 and later name them `message.DataJson`, the
usual C# style. This script makes that change now, with the same names, so
upgrading the generator later does not rename them again.

Only records change: the declaration, its `<param name>` docs, and the
`Read` / `AllocationSize` / `Write` of its FfiConverter. Method arguments and
the `msg` / `info` fields of the exception classes keep their names, as they
do upstream. The C ABI, the Rust side and the checksums are unchanged.

When to delete
--------------
uniffi-bindgen-cs v0.11.0+v0.31.0 and later generate these names. That needs
uniffi 0.31+, and the workspace pins uniffi `=0.29.4` because
uniffi-bindgen-cpp supports at most +v0.29.4. Delete this script, its test and
its call in the Makefile's `gen-csharp` when the generator is upgraded.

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
    text, count, errors = patch_text(source)
    if errors:
        print(f"patch-csharp-bindings: {path} left unchanged:", file=sys.stderr)
        for e in errors:
            print(f"  {e}", file=sys.stderr)
        return 1
    write_atomically(path, text)
    print(f"patch-csharp-bindings: renamed the properties of {count} records in {path}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
