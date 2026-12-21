#!/usr/bin/env python3
"""Pass the Go WebSocketListener handle as an integer, not a pointer (#340).

    python3 scripts/patch-go-bindings.py [DIR]   # DIR defaults to bindings/go/marketdata

`make gen-go` runs this right after uniffi-bindgen-go. Do not run it by hand
on committed files: it refuses files that are already patched.

Why
---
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

When to delete
--------------
uniffi-bindgen-go fixed this upstream in v0.6.0+v0.30.0 (`Lower` returns
`C.uint64_t`). That release needs uniffi 0.30+, and the workspace pins uniffi
`=0.29.4` because uniffi-bindgen-cpp supports at most +v0.29.4. Delete this
script and its call in the Makefile's `gen-go` when uniffi is upgraded to
0.30 or later.

Every replacement is counted. If the generator's output changes shape, or
the files are already patched, the script prints the expected and actual
counts and exits 1 instead of leaving the bug in place silently.
"""
from __future__ import annotations

import contextlib
import os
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

LEFTOVER = "unsafe.Pointer(uintptr(c.handleMap.insert"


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
    print(f"patch-go-bindings: patched WebSocketListener handle in {directory}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
