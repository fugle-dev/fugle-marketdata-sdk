#!/usr/bin/env python3
"""Tests for scripts/patch-go-bindings.py.

Run with either of:

    python3 scripts/test_patch_go_bindings.py
    python3 -m pytest scripts/test_patch_go_bindings.py

Every test writes a cut-down copy of the generated marketdata_uniffi.go / .h
to a temp directory, so nothing here touches the real tree.
"""
from __future__ import annotations

import contextlib
import importlib.util
import io
import sys
import tempfile
import unittest
import unittest.mock
from pathlib import Path

SCRIPT = Path(__file__).resolve().with_name("patch-go-bindings.py")
spec = importlib.util.spec_from_file_location("patch_go_bindings", SCRIPT)
pgb = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = pgb
spec.loader.exec_module(pgb)

LOWER_DEF = """\
func (c FfiConverterWebSocketListener) Lower(value WebSocketListener) unsafe.Pointer {
	pointer := unsafe.Pointer(uintptr(c.handleMap.insert(value)))
	return pointer
}

func (c FfiConverterWebSocketListener) Read(reader io.Reader) WebSocketListener {
	return c.Lift(unsafe.Pointer(uintptr(readUint64(reader))))
}
"""


def method(type_: str, signature: str, label: str | None = None) -> str:
    return (
        f"func (_self *{type_}) {signature} {{\n"
        f'\t_pointer := _self.ffiObject.incrementPointer("{label or "*" + type_}")\n'
        "\tdefer _self.ffiObject.decrementPointer()\n"
        "\tcall(_pointer)\n}\n"
    )


def object_type(name: str) -> str:
    return f"type {name} struct {{\n\tffiObject FfiObject\n}}\n"


OBJECT_LOWER = """\
func (c FfiConverterStockClient) Lower(value *StockClient) unsafe.Pointer {
	pointer := value.ffiObject.incrementPointer("*StockClient")
	defer value.ffiObject.decrementPointer()
	return pointer
}
"""

# One method per result type the generator emits, and one `Lower`.
METHODS = (
    "".join(object_type(n) for n in ("StockClient", "WebSocketClient", "WebSocketListenerImpl"))
    + method("StockClient", "BaseUrl() string")
    + method("StockClient", "Intraday() *StockClient")
    + method("StockClient", "Quote(symbol string, params *OddLotParams) (string, error)")
    + method("WebSocketClient", "Connect() error")
    + method("WebSocketClient", "Disconnect()")
    + method("WebSocketClient", "IsClosed() bool")
    + method("WebSocketClient", "IsConnected() bool")
    + method("WebSocketClient", "LastDisconnect() *DisconnectInfo")
    + method("WebSocketClient", "MeasureLatency(timeoutMs *uint64) (float64, error)")
    + method("WebSocketClient", "MessagesDroppedTotal() uint64")
    + method("WebSocketListenerImpl", "OnMessage(message StreamMessage)", "WebSocketListener")
    + OBJECT_LOWER
)




def variant_error(name: str, msg: bool = True) -> str:
    fields = '\t\t"Msg=",\n\t\terr.Msg,\n\t\t", ",\n' if msg else ""
    return (
        f"func (err MarketDataError{name}) Error() string {{\n"
        f'\treturn fmt.Sprint("{name}",\n\t\t": ",\n\n{fields}\t\t"Info=",\n\t\terr.Info,\n\t)\n}}\n\n'
    )


ERRORS = (
    "func (err MarketDataError) Error() string {\n"
    '\treturn fmt.Sprintf("MarketDataError: %s", err.err.Error())\n}\n\n'
    'var ErrMarketDataErrorApiError = fmt.Errorf("MarketDataErrorApiError")\n'
    'var ErrMarketDataErrorClientClosed = fmt.Errorf("MarketDataErrorClientClosed")\n\n'
    + variant_error("ApiError")
    + variant_error("ClientClosed", msg=False)
)


def go_source(calls: int) -> str:
    call = "\treturn C.uniffi_fn_new_%d(FfiConverterWebSocketListenerINSTANCE.Lower(listener), _uniffiStatus)\n"
    return "package marketdata_uniffi\n\n" + "".join(call % i for i in range(calls)) + "\n" + LOWER_DEF + ERRORS + METHODS


def h_source(sites: int) -> str:
    decl = "void* uniffi_fn_new_%d(RustBuffer api_key, void* listener, RustCallStatus *out_status);\n"
    # A `void* ptr` that is not the listener must survive.
    return "void* uniffi_fn_clone(void* ptr, RustCallStatus *out_status);\n" + "".join(decl % i for i in range(sites))


class PatchTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)

    def write(self, go: str, h: str) -> None:
        (self.dir / pgb.GO_FILE).write_text(go, encoding="utf-8")
        (self.dir / pgb.H_FILE).write_text(h, encoding="utf-8")

    def read(self) -> tuple[str, str]:
        return (
            (self.dir / pgb.GO_FILE).read_text(encoding="utf-8"),
            (self.dir / pgb.H_FILE).read_text(encoding="utf-8"),
        )

    def run_main(self) -> tuple[int, str]:
        err = io.StringIO()
        with contextlib.redirect_stderr(err), contextlib.redirect_stdout(io.StringIO()):
            code = pgb.main(["patch-go-bindings.py", str(self.dir)])
        return code, err.getvalue()

    def test_patches_header_and_lower(self) -> None:
        self.write(go_source(3), h_source(3))
        code, err = self.run_main()
        self.assertEqual(code, 0, err)
        go, h = self.read()

        self.assertEqual(h.count("uintptr_t listener,"), 3)
        self.assertNotIn("void* listener", h)
        self.assertIn("void* uniffi_fn_clone(void* ptr,", h)

        self.assertIn("Lower(value WebSocketListener) C.uintptr_t {", go)
        self.assertIn("pointer := C.uintptr_t(c.handleMap.insert(value))", go)
        self.assertNotIn(pgb.LEFTOVER, go)
        # Read lifts a real Arc address and stays as generated.
        self.assertIn("c.Lift(unsafe.Pointer(uintptr(readUint64(reader))))", go)

    def test_count_mismatch_fails_and_writes_nothing(self) -> None:
        cases = {
            "header has fewer listener params": (go_source(3), h_source(2), "expected 3 `void* listener,`"),
            "header has more listener params": (go_source(2), h_source(3), "expected 2 `void* listener,`"),
            "no Lower call": (go_source(0), h_source(0), "expected at least 1"),
            "Lower body changed": (
                go_source(1).replace("unsafe.Pointer(uintptr(c.handleMap.insert(value)))", "c.handleMap.insert(value)"),
                h_source(1),
                "expected 1 `pointer := unsafe.Pointer",
            ),
            "Lower defined twice": (go_source(1) + LOWER_DEF, h_source(1), "expected 1 `func (c FfiConverterWebSocketListener) Lower"),
        }
        for name, (go, h, message) in cases.items():
            with self.subTest(name):
                self.write(go, h)
                code, err = self.run_main()
                self.assertEqual(code, 1)
                self.assertIn(message, err)
                self.assertEqual(self.read(), (go, h))

    def test_methods_return_once_released(self) -> None:
        self.write(go_source(1), h_source(1))
        code, err = self.run_main()
        self.assertEqual(code, 0, err)
        go, _ = self.read()

        cases = {
            "BaseUrl() string": 'return ""',
            "Intraday() *StockClient": (
                "_released := &StockClient{}\n\t\t_released.ffiObject.markReleased()\n\t\treturn _released"
            ),
            "Quote(symbol string, params *OddLotParams) (string, error)": 'return "", releasedError()',
            "Connect() error": "return releasedError()",
            "Disconnect()": "return",
            # A released client is closed: not the zero value.
            "IsClosed() bool": "return true",
            "IsConnected() bool": "return false",
            "LastDisconnect() *DisconnectInfo": "return nil",
            "MeasureLatency(timeoutMs *uint64) (float64, error)": "return 0, releasedError()",
            "MessagesDroppedTotal() uint64": "return 0",
            "OnMessage(message StreamMessage)": "return",
        }
        for signature, released in cases.items():
            with self.subTest(signature):
                body = go.split(f") {signature} {{\n", 1)[1]
                self.assertRegex(body, r'\A\t_pointer, _ok := _self\.ffiObject\.tryIncrementPointer\("\*?\w+"\)\n')
                self.assertEqual(
                    body.split("\n", 1)[1].split("\tcall(_pointer)")[0],
                    f"\tif !_ok {{\n\t\t{released}\n\t}}\n\tdefer _self.ffiObject.decrementPointer()\n",
                )
        self.assertNotIn("_self.ffiObject.incrementPointer(", go)
        self.assertIn(OBJECT_LOWER, go)

    def test_unknown_method_shape_fails_and_writes_nothing(self) -> None:
        stock = "func (_self *StockClient) "
        cases = {
            "unknown result type": (method("StockClient", "Count() int32"), "`StockClient.Count` returns `int32`"),
            "unknown type in a pair": (method("StockClient", "Count() (int32, error)"), "returns `(int32, error)`"),
            "pointer to a type that is not an object": (method("StockClient", "Info() *Info"), "returns `*Info`"),
            "function parameter": (method("StockClient", "Each(f func(int)) error"), "expected 12 methods"),
            "first line changed": (stock + "New() {\n\tlock()\n}\n", "expected 12 methods"),
            "label names another type": (method("StockClient", "New()", "*Other"), "expected 12 methods"),
            "incrementPointer elsewhere": ('\tp := x.ffiObject.incrementPointer("*X")\n', "expected 12 `ffiObject"),
        }
        for name, (extra, message) in cases.items():
            with self.subTest(name):
                go, h = go_source(1) + extra, h_source(1)
                self.write(go, h)
                code, err = self.run_main()
                self.assertEqual(code, 1)
                self.assertIn(message, err)
                self.assertEqual(self.read(), (go, h))

        with self.subTest("IsClosed renamed"):
            go, h = go_source(1).replace("IsClosed()", "Closed()"), h_source(1)
            self.write(go, h)
            code, err = self.run_main()
            self.assertEqual(code, 1)
            self.assertIn("expected method `WebSocketClient.IsClosed`, found none", err)
            self.assertEqual(self.read(), (go, h))

    def test_error_returns_the_message(self) -> None:
        self.write(go_source(1), h_source(1))
        code, err = self.run_main()
        self.assertEqual(code, 0, err)
        go, _ = self.read()
        for method_ in (
            "func (err MarketDataError) Error() string {\n"
            '\tif err.err == nil {\n\t\treturn "MarketDataError"\n\t}\n\treturn err.err.Error()\n}\n',
            "func (err MarketDataErrorApiError) Error() string {\n"
            '\treturn errorText("ApiError", err.Info, err.Msg)\n}\n',
            "func (err MarketDataErrorClientClosed) Error() string {\n"
            '\treturn errorText("ClientClosed", err.Info, "")\n}\n',
        ):
            self.assertIn(method_, go)
        self.assertNotIn("Info=", go)

    def test_unknown_error_text_fails_and_writes_nothing(self) -> None:
        go, h = go_source(1), h_source(1)
        api = variant_error("ApiError")
        cases = {
            "a new field": (go.replace(api, api.replace("err.Info,\n", "err.Info,\n\t\terr.Id,\n")), "found ClientClosed"),
            "prints another name": (go.replace(api, api.replace('"ApiError"', '"Api"')), "found ClientClosed"),
            "a variant without Error()": (go.replace(api, ""), "found ClientClosed"),
            "a variant without a sentinel": (go + variant_error("New"), "found ApiError, ClientClosed, New"),
            "a sentinel and Error() of an unknown shape": (
                go.replace("var ErrMarketDataErrorApiError =", "var ErrMarketDataErrorApiError error =").replace(
                    api, api.replace("func (err ", "func (e ")
                ),
                'expected no `"Info="` after patching, found 1',
            ),
            "no variants": (go.replace(ERRORS, ""), "for each of the variants, found none"),
            "the outer Error() changed": (go.replace("MarketDataError: %s", "%s"), "expected 1 `return fmt.Sprintf"),
        }
        for name, (source, message) in cases.items():
            with self.subTest(name):
                self.write(source, h)
                code, err = self.run_main()
                self.assertEqual(code, 1)
                self.assertIn(message, err)
                self.assertEqual(self.read(), (source, h))

    def test_write_failure_replaces_nothing(self) -> None:
        go, h = go_source(2), h_source(2)
        self.write(go, h)
        real_mkstemp = pgb.tempfile.mkstemp
        calls = 0

        def mkstemp(*args, **kwargs):
            nonlocal calls
            calls += 1
            if calls == 2:
                raise OSError("disk full")
            return real_mkstemp(*args, **kwargs)

        with unittest.mock.patch.object(pgb.tempfile, "mkstemp", mkstemp):
            with self.assertRaises(OSError):
                pgb.patch(self.dir)
        self.assertEqual(self.read(), (go, h))
        self.assertEqual(sorted(p.name for p in self.dir.iterdir()), sorted([pgb.GO_FILE, pgb.H_FILE]))

    def test_already_patched_fails(self) -> None:
        self.write(go_source(2), h_source(2))
        self.assertEqual(self.run_main()[0], 0)
        patched = self.read()

        code, err = self.run_main()
        self.assertEqual(code, 1)
        self.assertIn("found 0", err)
        self.assertEqual(self.read(), patched)


if __name__ == "__main__":
    unittest.main()
