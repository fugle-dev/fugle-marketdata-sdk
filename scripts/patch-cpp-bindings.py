#!/usr/bin/env python3
"""Fix up the generated C++: exceptions, listener calls, field defaults, includes (#442, #490, #491).

    python3 scripts/patch-cpp-bindings.py [DIR]   # DIR defaults to bindings/cpp

gen-cpp-bindings.sh runs this right after uniffi-bindgen-cpp. Do not run it by
hand on committed files: it refuses files that are already patched.

Why
---
uniffi-bindgen-cpp v0.9.0+v0.29.4:

- builds every exception with an empty message, so `e.what()` is "". The
  converter now sets it to `info.message`. It is set there rather than by
  overriding `what()`, so it survives a catch by value as `MarketDataError`,
  and an exception the user constructs keeps its own message.
- gives a record field a default only when the Rust side declares one, so
  `ReconnectConfigRecord r;` leaves the other scalar fields uninitialized.
  Each now gets its zero value; enums get the value in ENUM_DEFAULTS. An
  optional field of a record the user fills gets `std::nullopt`: without it,
  `{.api_key = "..."}` is a `-Wmissing-field-initializers` warning in gcc 11
  and 14. The records in SDK_ONLY are left as generated.
- gives each variant of MarketDataError its own `info`, so a handler that
  catches the base class cannot read it. The field moves to the base class:
  `e.info` works for both, and survives a catch by value.
- takes a null listener, and dereferences it when the first event arrives.
  Every function with a listener parameter now throws ConfigError (1004)
  first, before any argument is converted: a converted argument is owned by
  the call into Rust, and would leak if that call were not made.
- catches only `std::exception` around a listener method. Anything else
  reached Rust, which aborts the process. It is now reported the same way.
  glibc ends a cancelled thread, or one that calls pthread_exit(), with a
  `abi::__forced_unwind` that must not be swallowed, so that one is rethrown.
  libc++ has no type for it; built with libc++ on Linux, it is caught too.
- uses `std::unordered_map` in the header without including it, which does not
  compile with clang 14 and libc++ on Linux.

An optional listener, one inside a list, map or record, and a second callback
interface go through converters this script does not patch, so it refuses them:
a null one would otherwise get past the check unnoticed.

The C ABI, the Rust side and the checksums are unchanged.

The generator orders independent declarations differently between runs (#90),
so everything is looked up by name, never by position.

When to delete
--------------
When uniffi-bindgen-cpp does both itself. The checks below then fail, since
they find nothing to patch. Delete this script, its test and its call.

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

# Records only the SDK fills: their optional fields need no default.
SDK_ONLY = {"DisconnectInfo", "ErrorInfo", "StreamMessage"}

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
STRUCT_VARIANT = re.compile(rf"^struct (\w+): {ERROR} \{{\n(.*?)^\}};$", re.M | re.S)
READ = re.compile(
    r"^(        market_data_error::(\w+) var;\n"
    r"(?:        var\.\w+ = \w+::read\(stream\);\n)*"
    r"        var\.info = FfiConverterTypeErrorInfo::read\(stream\);\n)"
    r"(?=        return std::make_shared<market_data_error::\2>\(var\);\n)",
    re.M,
)
# Assigns only the std::runtime_error part: `info` is in the base class too.
SET_WHAT = "        static_cast<std::runtime_error &>(var) = std::runtime_error(var.info.message);\n"

# <unordered_map> goes between these, as the generator sorts its includes.
INCLUDE_BEFORE_MAP = "#include <type_traits>\n"
INCLUDE_AFTER_MAP = "#include <variant>\n"
INCLUDE_MAP = "#include <unordered_map>\n"

LISTENER = "WebSocketListener"
CALLBACK_INTERFACE = re.compile(r"\bUniffiVTableCallbackInterface(\w+) vtable\b")
NESTED_LISTENER = re.compile(rf"[<,]\s*std::shared_ptr<{LISTENER}>")

INFO = "    ErrorInfo info;\n"
BASE_FRIEND = f"struct {ERROR}: std::runtime_error {{\n    friend uniffi::FfiConverter{ERROR};\n"
BASE_INFO = """
    /**
     * Code, category, message and HTTP details of the error. All zero in an
     * exception the SDK did not throw.
     */
""" + INFO

INCLUDE = '#include "marketdata_uniffi.hpp"\n\nnamespace marketdata_uniffi {\nnamespace uniffi {\n'
# <exception> defines __GLIBCXX__; only libstdc++ declares the forced unwind.
PRELUDE = """#include "marketdata_uniffi.hpp"

#include <exception>
#if defined(__GLIBCXX__)
#include <cxxabi.h>
#endif

namespace marketdata_uniffi {
namespace {
void require_listener(const std::shared_ptr<WebSocketListener> &listener) {
    if (listener) {
        return;
    }
    market_data_error::ConfigError error("Configuration error: listener must not be null");
    error.msg = "listener must not be null";
    error.info.code = 1004;
    error.info.source_kind = ErrorSourceKind::kClient;
    error.info.message = error.what();
    throw error;
}
} // namespace

namespace uniffi {
"""
LISTENER_FUNCTION = re.compile(r"^std::shared_ptr<WebSocketClient> .*<WebSocketListener> &listener\b.*\) \{\n", re.M)
# With any parameter name. The converter's own code has no `uniffi::` there.
LISTENER_LOWERED = "uniffi::FfiConverterWebSocketListener::lower("
REQUIRE_LISTENER = "    require_listener(listener);\n"

# The end of rust_call_trait_interface and rust_call_trait_interface_with_error.
CATCH = """    } catch (std::exception &e) {
        status->code = 2;
        status->error_buf = FfiConverterString::lower(e.what());
    }
"""
CATCH_ALL = CATCH.removesuffix("    }\n") + """#if defined(__GLIBCXX__)
    } catch (abi::__forced_unwind &) {
        throw;
#endif
    } catch (...) {
        status->code = 2;
        status->error_buf = FfiConverterString::lower("exception not derived from std::exception");
    }
"""
CATCHES = 2
ANY_CATCH = re.compile(r"\bcatch \((?:[^)]*\bstd::exception\b|\.\.\.)")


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
        elif kind.startswith("std::optional<") and name not in SDK_ONLY:
            value = "std::nullopt"
        elif CLASSES.fullmatch(kind) or kind in records:
            continue
        else:
            errors.append(f"record {name}: unknown type in `{text}`")
            continue
        if default is None:
            lines[i] = f"    {kind} {field} = {value};"
            count += 1
    return "\n".join(lines), count


def move_info(text: str, errors: list[str]) -> str:
    """Moves `info` from the variants of MarketDataError to the class itself."""
    if text.count(BASE_FRIEND) != 1 or BASE_INFO in text:
        errors.append(f"{ERROR}: expected its struct to start with a friend and to have no `info` (already patched?)")
        return text
    for match in reversed([m for m in STRUCT_VARIANT.finditer(text)]):
        if match[2].count(INFO) != 1:
            errors.append(f"{match[1]}: expected 1 `{INFO.strip()}`, found {match[2].count(INFO)}")
        text = text[: match.start(2)] + match[2].replace(INFO, "") + text[match.end(2) :]
    return text.replace(BASE_FRIEND, BASE_FRIEND + BASE_INFO)


def check_nested_listener(text: str, errors: list[str]) -> None:
    """Refuses a listener inside another type, which `require_listener` does not see."""
    for line in text.splitlines():
        if NESTED_LISTENER.search(line):
            errors.append(f"found a {LISTENER} inside another type, where null is not refused: `{line.strip()}`")


def patch_header(text: str) -> tuple[str, int, list[str]]:
    """Returns (patched text, number of defaults added, errors)."""
    errors: list[str] = []
    records = set(CONVERTER.findall(text))
    enums = {m[1]: m[2] for m in ENUM.finditer(text)}
    if not records:
        errors.append("expected records with a `struct FfiConverterTypeX {`, found none")
    declared = Counter(m[1] for m in STRUCT.finditer(text))
    for name in sorted(records):
        if declared[name] != 1:
            errors.append(f"record {name}: expected 1 `struct {name} {{`, found {declared[name]}")

    # Kinds of type the interface does not have yet, which would need patching.
    exceptions = EXCEPTION.findall(text)
    if exceptions != [ERROR]:
        errors.append(f"expected {ERROR} to be the only error type, found {', '.join(exceptions) or 'none'}")
    if "std::variant<" in text:
        errors.append("found a `std::variant<`: the fields of an enum with data are not patched")

    interfaces = sorted(set(CALLBACK_INTERFACE.findall(text)))
    if interfaces != [LISTENER]:
        errors.append(f"expected {LISTENER} to be the only callback interface, found {', '.join(interfaces) or 'none'}")
    check_nested_listener(text, errors)

    includes = INCLUDE_BEFORE_MAP + INCLUDE_AFTER_MAP
    if text.count(includes) != 1 or INCLUDE_MAP in text:
        errors.append("expected <variant> right after <type_traits> and no <unordered_map> (already patched?)")
    text = text.replace(includes, INCLUDE_BEFORE_MAP + INCLUDE_MAP + INCLUDE_AFTER_MAP)

    text = move_info(text, errors)

    used: set[tuple[str, str]] = set()
    total = 0
    # From the end, so offsets stay valid.
    for match in reversed([m for m in STRUCT.finditer(text) if m[1] in records]):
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
    return patch_calls(text, errors), count, errors


def patch_calls(text: str, errors: list[str]) -> str:
    """Refuses a null listener, and catches everything a listener throws."""
    if text.count(INCLUDE) != 1:
        errors.append("expected the source to open its namespaces right after including its header (already patched?)")
    text = text.replace(INCLUDE, PRELUDE)
    check_nested_listener(text, errors)
    lowered = text.count(LISTENER_LOWERED)
    text, functions = LISTENER_FUNCTION.subn(lambda m: m[0] + REQUIRE_LISTENER, text)
    if not functions or functions != lowered:
        errors.append(f"expected each function to pass on its listener once, found {functions} functions and {lowered} uses")
    catches = text.count(CATCH)
    if catches != CATCHES or len(ANY_CATCH.findall(text)) != CATCHES:
        errors.append(f"expected {CATCHES} `catch (std::exception &e)` that report to Rust and no other, found {catches}")
    return text.replace(CATCH, CATCH_ALL)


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
    print(f"patch-cpp-bindings: added {defaults} field defaults and patched {exceptions} exceptions in {directory}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
