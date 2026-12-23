#!/usr/bin/env python3
"""Patch the Go bindings: listener handle as an integer (#340), no panic after
release (#440), readable error texts (#492).

    python3 scripts/patch-go-bindings.py [DIR]   # DIR defaults to bindings/go/marketdata

`make gen-go` runs this right after uniffi-bindgen-go. Do not run it by hand
on committed files: it refuses files that are already patched.

Why: the listener handle
------------------------
uniffi-bindgen-go v0.5.0 lowers a `#[uniffi::export(with_foreign)]` trait
object (our `WebSocketListener`) by turning its handle-map key (1, 2, 3, ...)
into an `unsafe.Pointer`:

    pointer := unsafe.Pointer(uintptr(c.handleMap.insert(value)))

While the cgo call's arguments are evaluated, that value sits in a pointer
slot on the Go stack. If the stack moves then (growth, or GC shrinking it),
`adjustpointers` sees a pointer below 4096 and throws "invalid pointer found
on stack"; checkptr (`-race`, `-msan`, `-asan`, `-gcflags=-d=checkptr`)
rejects it on the first client. Neither can be recovered.

This script makes the header take `uintptr_t listener` and `Lower` return
`C.uintptr_t`, so the handle never has a pointer type. The C ABI, the Rust
side, the checksums and the Go public API are unchanged. `Lift` / `Read` and
every object's pointers are real addresses and stay as generated.

Why: calls after Destroy()
--------------------------
Every generated method starts with `incrementPointer`, which panics once the
object is destroyed, so one goroutine still calling a client during shutdown
ends the process. This script makes each method use `tryIncrementPointer`
(bindings/go/marketdata/released.go) and return early once released:

- a method with an error result returns ClientClosed (code 2010);
- a method returning a sub-client returns one that is released too, so
  `client.Stock().Intraday().GetQuote(...)` ends in ClientClosed;
- any other method returns the zero value, except those in RELEASED_VALUES.

Only "already released" changes: other panics are kept, and so is
`incrementPointer` in the converters' `Lower`, which passes an object as an
argument.

Why: error texts
----------------
A generated error's `Error()` prints every field, and the optional ones are
pointers: `MarketDataError: ApiError: Msg=..., Info={2003 4 ... 0x14000...}`.
This script makes it return what `errorText` (bindings/go/marketdata/errors.go)
does: `ErrorInfo.Message`, as in the other languages. `MarketDataError` itself
returns the text of the variant it holds. `Is` and `Unwrap` are not changed.

When to delete
--------------
uniffi-bindgen-go fixed the listener handle upstream in v0.6.0+v0.30.0
(`Lower` returns `C.uint64_t`). That release needs uniffi 0.30+, and the
workspace pins uniffi `=0.29.4` because uniffi-bindgen-cpp supports at most
+v0.29.4. Drop that part when uniffi is upgraded to 0.30 or later; keep the
Destroy() part for as long as generated methods panic on a destroyed object,
and the error texts for as long as the generator prints the fields.

Every replacement is counted. If the generator's output changes shape, a
method returns a type the script has no released value for, or the files are
already patched, the script says what it found and exits 1, writing nothing,
instead of leaving a bug in place silently.
"""
from __future__ import annotations

import contextlib
import os
import re
import sys
import tempfile
from pathlib import Path

DEFAULT_DIR = "bindings/go/marketdata"
GO_FILE = "marketdata_uniffi.go"
H_FILE = "marketdata_uniffi.h"

LOWER_CALL = "FfiConverterWebSocketListenerINSTANCE.Lower("

H_OLD = "void* listener,"
H_NEW = "uintptr_t listener,"

GO_EDITS = [
    (
        "func (c FfiConverterWebSocketListener) Lower(value WebSocketListener) unsafe.Pointer {",
        "func (c FfiConverterWebSocketListener) Lower(value WebSocketListener) C.uintptr_t {",
    ),
    (
        "pointer := unsafe.Pointer(uintptr(c.handleMap.insert(value)))",
        "pointer := C.uintptr_t(c.handleMap.insert(value))",
    ),
]

# Error() of the type that holds a variant. Its zero value holds none.
OUTER_ERROR_OLD = '\treturn fmt.Sprintf("MarketDataError: %s", err.err.Error())\n'
OUTER_ERROR_NEW = """\
	if err.err == nil {
		return "MarketDataError"
	}
	return err.err.Error()
"""
# One sentinel per variant, and the only shape a variant's Error() may have.
# ClientClosed has no Msg.
VARIANT = re.compile(r"^var ErrMarketDataError(\w+) = ", re.M)
VARIANT_ERROR = re.compile(
    r"^(?P<head>func \(err MarketDataError(?P<name>\w+)\) Error\(\) string \{\n)"
    r'\treturn fmt\.Sprint\("(?P=name)",\n\t\t": ",\n\n'
    r'(?P<msg>\t\t"Msg=",\n\t\terr\.Msg,\n\t\t", ",\n)?'
    r'\t\t"Info=",\n\t\terr\.Info,\n\t\)\n\}$',
    re.M,
)
# Left behind by a variant of a shape neither of the two reads.
FIELDS_TEXT = '"Info="'

LEFTOVER = "unsafe.Pointer(uintptr(c.handleMap.insert"

# A call that takes a reference on the object, and the lines that may hold one.
INCREMENT = "ffiObject.incrementPointer("
INCREMENT_LOWER = re.compile(r'^\tpointer := value\.ffiObject\.incrementPointer\("\*\w+"\)$', re.M)
# Any method on a generated object, and the only shape one may have. The name in
# the panic message is `*Type`, or `Trait` for the trait object `TraitImpl`.
METHOD_START = re.compile(r"^func \(_self ", re.M)
METHOD = re.compile(
    r"^func \(_self \*(?P<type>\w+)\) (?P<name>\w+)\([^()]*\)(?P<result> \S.*)? \{\n"
    r'\t_pointer := _self\.ffiObject\.incrementPointer\("(?P<label>\*?\w+)"\)\n'
    r"\tdefer _self\.ffiObject\.decrementPointer\(\)\n",
    re.M,
)
OBJECT_TYPE = re.compile(r"^type (\w+) struct \{\n\tffiObject FfiObject\n\}$", re.M)

# What a released object's method returns, by Go result type.
ZERO_VALUES = {
    "string": '""',
    "bool": "false",
    "uint64": "0",
    "float64": "0",
    "*DisconnectInfo": "nil",
}
# Methods whose zero value would be wrong: a released client is closed, and
# false would keep `for !client.IsClosed()` looping.
RELEASED_VALUES = {("WebSocketClient", "IsClosed"): "true"}


def released_return(type_: str, name: str, result: str, objects: set[str]) -> str | None:
    """The statements to run when the object is released, or None if unknown."""
    if (type_, name) in RELEASED_VALUES:
        return f"return {RELEASED_VALUES[type_, name]}" if result == "bool" else None
    if result == "":
        return "return"
    if result == "error":
        return "return releasedError()"
    if result in ZERO_VALUES:
        return f"return {ZERO_VALUES[result]}"
    if result.startswith("*") and result[1:] in objects:
        return f"_released := &{result[1:]}{{}}\n\t\t_released.ffiObject.markReleased()\n\t\treturn _released"
    pair = re.fullmatch(r"\((\S+), error\)", result)
    if pair and pair[1] in ZERO_VALUES:
        return f"return {ZERO_VALUES[pair[1]]}, releasedError()"
    return None


def patch_released(go: str) -> tuple[str, list[str]]:
    """Make every generated method return instead of panicking once released."""
    errors: list[str] = []
    objects = set(OBJECT_TYPE.findall(go))

    methods = len(METHOD_START.findall(go))
    matched = [m for m in METHOD.finditer(go) if m["label"] in ("*" + m["type"], m["type"].removesuffix("Impl"))]
    if methods == 0:
        errors.append(f"{GO_FILE}: expected at least 1 `func (_self *...)` method, found 0")
    if len(matched) != methods:
        errors.append(f"{GO_FILE}: expected {methods} methods starting with `_self.{INCREMENT}`, found {len(matched)}")

    # Nothing else may take a reference, or it would still panic.
    known = len(matched) + len(INCREMENT_LOWER.findall(go))
    found = go.count(INCREMENT)
    if found != known:
        errors.append(f"{GO_FILE}: expected {known} `{INCREMENT}` (methods and `Lower`), found {found}")

    names = {(m["type"], m["name"]) for m in matched}
    for type_, name in RELEASED_VALUES:
        if (type_, name) not in names:
            errors.append(f"{GO_FILE}: expected method `{type_}.{name}`, found none")

    def replace(m: re.Match[str]) -> str:
        result = (m["result"] or "").strip()
        released = released_return(m["type"], m["name"], result, objects)
        if released is None:
            errors.append(f"{GO_FILE}: `{m['type']}.{m['name']}` returns `{result}`, which has no released value")
            return m[0]
        signature = m[0].split("\n", 1)[0]
        return (
            f"{signature}\n"
            f'\t_pointer, _ok := _self.ffiObject.tryIncrementPointer("{m["label"]}")\n'
            f"\tif !_ok {{\n\t\t{released}\n\t}}\n"
            "\tdefer _self.ffiObject.decrementPointer()\n"
        )

    return METHOD.sub(replace, go), errors


def patch_error_texts(go: str) -> tuple[str, list[str]]:
    """Make Error() return the message instead of every field."""
    errors: list[str] = []
    outer = go.count(OUTER_ERROR_OLD)
    if outer != 1:
        errors.append(f"{GO_FILE}: expected 1 `{OUTER_ERROR_OLD.strip()}`, found {outer}")
    variants = VARIANT.findall(go)
    found = [m["name"] for m in VARIANT_ERROR.finditer(go)]
    if not variants or found != variants:
        errors.append(
            f"{GO_FILE}: expected an `Error()` that prints the fields for each of "
            f"{', '.join(variants) or 'the variants'}, found {', '.join(found) or 'none'}"
        )

    def replace(m: re.Match[str]) -> str:
        msg = "err.Msg" if m["msg"] else '""'
        return f'{m["head"]}\treturn errorText("{m["name"]}", err.Info, {msg})\n}}'

    go = VARIANT_ERROR.sub(replace, go.replace(OUTER_ERROR_OLD, OUTER_ERROR_NEW))
    if left := go.count(FIELDS_TEXT):
        errors.append(f"{GO_FILE}: expected no `{FIELDS_TEXT}` after patching, found {left}")
    return go, errors


def patch(directory: Path) -> list[str]:
    """Patch the two files in `directory`. Returns the errors; empty on success.

    Nothing is written unless every count matches.
    """
    go_path = directory / GO_FILE
    h_path = directory / H_FILE
    go = go_path.read_text(encoding="utf-8")
    h = h_path.read_text(encoding="utf-8")
    errors: list[str] = []

    calls = go.count(LOWER_CALL)
    h_found = h.count(H_OLD)
    if calls == 0:
        errors.append(f"{GO_FILE}: expected at least 1 `{LOWER_CALL}`, found 0")
    if h_found != calls:
        errors.append(f"{H_FILE}: expected {calls} `{H_OLD}` (one per `{LOWER_CALL}` in {GO_FILE}), found {h_found}")

    for old, _ in GO_EDITS:
        found = go.count(old)
        if found != 1:
            errors.append(f"{GO_FILE}: expected 1 `{old}`, found {found}")

    go, released_errors = patch_released(go)
    errors += released_errors
    go, text_errors = patch_error_texts(go)
    errors += text_errors

    if errors:
        return errors

    h = h.replace(H_OLD, H_NEW)
    for old, new in GO_EDITS:
        go = go.replace(old, new)

    for name, text in ((GO_FILE, go), (H_FILE, h)):
        left = text.count(LEFTOVER)
        if left:
            errors.append(f"{name}: expected 0 `{LEFTOVER}` after patching, found {left}")
    if errors:
        return errors

    write_both({go_path: go, h_path: h})
    return []


def write_both(contents: dict[Path, str]) -> None:
    """Write each file to a temp file beside it, then move them all into place.

    os.replace runs only after every temp file is written, so a failure while
    writing (disk full, permissions) replaces nothing and cannot leave a
    patched .go next to an unpatched .h.
    """
    staged: dict[Path, str] = {}
    try:
        for path, text in contents.items():
            fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.", suffix=".tmp")
            staged[path] = tmp
            with os.fdopen(fd, "w", encoding="utf-8", newline="") as f:
                f.write(text)
            os.chmod(tmp, path.stat().st_mode & 0o7777)
    except BaseException:
        for tmp in staged.values():
            with contextlib.suppress(FileNotFoundError):
                os.unlink(tmp)
        raise
    for path, tmp in staged.items():
        os.replace(tmp, path)


def main(argv: list[str]) -> int:
    if len(argv) > 2:
        print(f"usage: {argv[0]} [DIR]", file=sys.stderr)
        return 2
    directory = Path(argv[1] if len(argv) == 2 else DEFAULT_DIR)
    errors = patch(directory)
    if errors:
        print(f"patch-go-bindings: {directory} left unchanged:", file=sys.stderr)
        for e in errors:
            print(f"  {e}", file=sys.stderr)
        return 1
    print(f"patch-go-bindings: patched WebSocketListener handle, released-object calls and error texts in {directory}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
