#!/usr/bin/env python3
"""Fill in `what()` and the missing field defaults of the generated C++ (#442).

    python3 scripts/patch-cpp-bindings.py [DIR]   # DIR defaults to bindings/cpp

Runs right after uniffi-bindgen-cpp, in each place that calls it: the
Makefile's `gen-cpp`, ci.yml and build-uniffi.yml (whose output is what the
release ships). Do not run it by hand on committed files: it refuses files
that are already patched.

Why
---
uniffi-bindgen-cpp v0.9.0+v0.29.4:

- builds every exception with an empty message, so `e.what()` is "". The
  converter now sets it to `info.message`. It is set there rather than by
  overriding `what()`, so it survives a catch by value as `MarketDataError`,
  and an exception the user constructs keeps its own message.
- gives a record field a default only when the Rust side declares one, so
  `ReconnectConfigRecord r;` leaves the other scalar fields uninitialized.
  Each now gets its zero value; enums get the value in ENUM_DEFAULTS.

The C ABI, the Rust side and the checksums are unchanged.

The generator orders independent declarations differently between runs (#90),
so everything is looked up by name, never by position.

When to delete
--------------
When uniffi-bindgen-cpp does both itself. The checks below then fail, since
they find nothing to patch. Delete this script, its test and its three calls.

Everything the script expects is checked. If the generator's output changes
shape, a field has a type or an enum it does not know, or the files are
already patched, it prints what it found and exits 1 without writing.
"""
from __future__ import annotations

import contextlib
import os
import re
import sys
import tempfile
from collections import Counter
from pathlib import Path

DEFAULT_DIR = "bindings/cpp"
HPP_FILE = "marketdata_uniffi.hpp"
CPP_FILE = "marketdata_uniffi.cpp"
ERROR = "MarketDataError"

SCALARS = {
    "bool": "false",
    "float": "0.0",
    "double": "0.0",
    **{f"int{bits}_t": "0" for bits in (8, 16, 32, 64)},
    **{f"uint{bits}_t": "0U" for bits in (8, 16, 32, 64)},
}
# Types that initialize themselves.
CLASSES = re.compile(r"std::(?:string|(?:optional|vector|unordered_map)<.+>)")

# Every enum field, listed by hand: enumerators start at 1, so zero is none of
# them and is refused when the record is passed to the SDK. `{}` (zero) is for
# records the SDK only returns; a config field needs the core's default.
ENUM_DEFAULTS = {
    ("MessageQueueConfigRecord", "overflow"): "MessageOverflowRecord::kDropNewest",
    ("ErrorInfo", "source_kind"): "{}",
    ("DisconnectInfo", "intent"): "{}",
}

# Each record `X` has a `FfiConverterTypeX`; nothing else does.
CONVERTER = re.compile(r"^struct FfiConverterType(\w+) \{$", re.M)
STRUCT = re.compile(r"^struct (\w+) \{\n(.*?)^\};$", re.M | re.S)
ENUM = re.compile(r"^enum class (\w+): int32_t \{\n(.*?)^\};$", re.M | re.S)
FIELD = re.compile(r"    (\S.*?) (\w+)( = [^;]+)?;")
EXCEPTION = re.compile(r"^struct (\w+): std::runtime_error \{$", re.M)
VARIANT = re.compile(rf"^struct (\w+): {ERROR} \{{$", re.M)
READ = re.compile(
    r"^(        market_data_error::(\w+) var;\n"
    r"(?:        var\.\w+ = \w+::read\(stream\);\n)*"
    r"        var\.info = FfiConverterTypeErrorInfo::read\(stream\);\n)"
    r"(?=        return std::make_shared<market_data_error::\2>\(var\);\n)",
    re.M,
)
SET_WHAT = f"        var.{ERROR}::operator=({ERROR}(var.info.message));\n"


def patch_record(
    name: str, body: str, records: set[str], enums: dict[str, str], used: set[tuple[str, str]], errors: list[str]
) -> tuple[str, int]:
    lines = body.split("\n")
    count = 0
    in_comment = False
    for i, line in enumerate(lines):
        text = line.strip()
        if in_comment or text.startswith("/*"):
            in_comment = not text.endswith("*/")
            continue
        if not text:
            continue
        match = FIELD.fullmatch(line)
        if not match:
            errors.append(f"record {name}: expected `TYPE field;`, found `{text}`")
            continue
        kind, field, default = match.groups()
        if kind in enums:
            key = (name, field)
            if default or key not in ENUM_DEFAULTS:
                errors.append(f"record {name}: enum field `{text}` needs an entry in ENUM_DEFAULTS and no default")
                continue
            used.add(key)
            value = ENUM_DEFAULTS[key]
            if value != "{}":
                enum, _, enumerator = value.partition("::")
                if enum != kind or not re.search(rf"^    {enumerator} = ", enums[kind], re.M):
                    errors.append(f"record {name}: `{value}` is not a value of {kind}")
        elif kind in SCALARS:
            value = SCALARS[kind]
        elif CLASSES.fullmatch(kind) or kind in records:
            continue
        else:
            errors.append(f"record {name}: unknown type in `{text}`")
            continue
        if default is None:
            lines[i] = f"    {kind} {field} = {value};"
            count += 1
    return "\n".join(lines), count


def patch_header(text: str) -> tuple[str, int, list[str]]:
    """Returns (patched text, number of defaults added, errors)."""
    errors: list[str] = []
    records = set(CONVERTER.findall(text))
    enums = {m[1]: m[2] for m in ENUM.finditer(text)}
    structs = [m for m in STRUCT.finditer(text) if m[1] in records]
    if not records:
        errors.append("expected records with a `struct FfiConverterTypeX {`, found none")
    declared = Counter(m[1] for m in structs)
    for name in sorted(records):
        if declared[name] != 1:
            errors.append(f"record {name}: expected 1 `struct {name} {{`, found {declared[name]}")

    # Kinds of type the interface does not have yet, which would need patching.
    exceptions = EXCEPTION.findall(text)
    if exceptions != [ERROR]:
        errors.append(f"expected {ERROR} to be the only error type, found {', '.join(exceptions) or 'none'}")
    if "std::variant<" in text:
        errors.append("found a `std::variant<`: the fields of an enum with data are not patched")

    used: set[tuple[str, str]] = set()
    total = 0
    # From the end, so offsets stay valid.
    for match in reversed(structs):
        body, count = patch_record(match[1], match[2], records, enums, used, errors)
        text = text[: match.start(2)] + body + text[match.end(2) :]
        total += count
    for name, field in sorted(ENUM_DEFAULTS.keys() - used):
        errors.append(f"record {name}: no enum field `{field}` without a default (already patched?)")
    return text, total, errors


def patch_source(text: str, variants: list[str]) -> tuple[str, int, list[str]]:
    """Returns (patched text, number of exceptions, errors)."""
    errors: list[str] = []
    if not variants:
        errors.append(f"expected `struct X: {ERROR} {{` declarations, found none")
    text, count = READ.subn(lambda m: m[1] + SET_WHAT, text)
    found = Counter(re.findall(re.escape(SET_WHAT) + r"        return std::make_shared<market_data_error::(\w+)>", text))
    if count != len(variants) or found != Counter(variants):
        errors.append(
            f"expected to read each of {', '.join(sorted(variants))} once, "
            f"found {', '.join(sorted(found.elements())) or 'none'}: patched {count} (already patched?)"
        )
    return text, count, errors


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
    directory = Path(argv[1] if len(argv) == 2 else DEFAULT_DIR)
    hpp, cpp = directory / HPP_FILE, directory / CPP_FILE
    with hpp.open(encoding="utf-8", newline="") as f:
        header = f.read()
    with cpp.open(encoding="utf-8", newline="") as f:
        source = f.read()

    new_header, defaults, errors = patch_header(header)
    new_source, exceptions, source_errors = patch_source(source, VARIANT.findall(header))
    errors += source_errors
    if errors:
        print(f"patch-cpp-bindings: {directory} left unchanged:", file=sys.stderr)
        for e in errors:
            print(f"  {e}", file=sys.stderr)
        return 1
    write_atomically(hpp, new_header)
    write_atomically(cpp, new_source)
    print(f"patch-cpp-bindings: added {defaults} field defaults and set what() of {exceptions} exceptions in {directory}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
