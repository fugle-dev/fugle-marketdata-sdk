#!/usr/bin/env python3
"""Tests for scripts/patch-cpp-bindings.py.

Run with either of:

    python3 scripts/test_patch_cpp_bindings.py
    python3 -m pytest scripts/test_patch_cpp_bindings.py

Every test writes cut-down copies of the generated files to a temp directory,
so nothing here touches the real tree.
"""
from __future__ import annotations

import contextlib
import importlib.util
import io
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().with_name("patch-cpp-bindings.py")
spec = importlib.util.spec_from_file_location("patch_cpp_bindings", SCRIPT)
pcb = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = pcb
spec.loader.exec_module(pcb)

INCLUDES = """#pragma once

#include <type_traits>
#include <variant>

"""

ENUMS = """enum class ErrorSourceKind: int32_t {
    kNetwork = 1
};
enum class DisconnectIntent: int32_t {
    kClient = 1
};
enum class MessageOverflowRecord: int32_t {
    /**
     * Drop new messages.
     */
    kDropNewest = 1,
    kUnbounded = 2
};
"""

ERROR_INFO = """/**
 * An error.
 */
struct ErrorInfo {
    /**
     * Not a field: uint32_t old;
     */
    int32_t code;
    ErrorSourceKind source_kind;
    std::string message;
    std::unordered_map<std::string, std::string> headers;
};
"""

DISCONNECT_INFO = """struct DisconnectInfo {
    std::optional<uint16_t> code;
    DisconnectIntent intent;
    bool will_reconnect;
};
"""

QUEUE = """struct MessageQueueConfigRecord {
    MessageOverflowRecord overflow;
    uint32_t buffer;
    uint64_t max_age_ms = 0U;
};
"""

# The user fills this one: its optional fields are defaulted.
CREDENTIALS = """struct CredentialsRecord {
    std::optional<std::string> api_key;
    std::optional<std::string> sdk_token = std::nullopt;
};
"""

RECORDS = [ERROR_INFO, DISCONNECT_INFO, QUEUE, CREDENTIALS]

REST = """struct MarketDataError: std::runtime_error {
    friend uniffi::FfiConverterMarketDataError;

    MarketDataError() : std::runtime_error("") {}
};
namespace market_data_error {
struct AuthError: MarketDataError {
    std::string msg;
    ErrorInfo info;
};
struct ClientClosed: MarketDataError {
    ErrorInfo info;
};
} // namespace market_data_error
struct WebSocketListener {
    virtual ~WebSocketListener() {}
private:
    struct UniffiCallbackInterface {
        static inline UniffiVTableCallbackInterfaceWebSocketListener vtable = UniffiVTableCallbackInterfaceWebSocketListener {
        };
    };
};
namespace uniffi {
struct FfiConverterBool {
    static bool lift(uint8_t);
};
struct FfiConverterTypeErrorInfo {
    static ErrorInfo read(RustStream &);
};
struct FfiConverterTypeDisconnectInfo {
};
struct FfiConverterTypeMessageQueueConfigRecord {
};
struct FfiConverterTypeCredentialsRecord {
};
}
"""

SOURCE = """#include <string>

#include "marketdata_uniffi.hpp"

namespace marketdata_uniffi {
namespace uniffi {
void rust_call_trait_interface() {
    try {
        make_call();
    } catch (std::exception &e) {
        status->code = 2;
        status->error_buf = FfiConverterString::lower(e.what());
    }
}
void rust_call_trait_interface_with_error() {
    try {
        make_call();
    } catch (std::exception &e) {
        status->code = 2;
        status->error_buf = FfiConverterString::lower(e.what());
    }
}
std::shared_ptr<WebSocketClient> WebSocketClient::init(const std::shared_ptr<WebSocketListener> &listener) {
    return lift(uniffi::FfiConverterWebSocketListener::lower(listener));
}
std::shared_ptr<WebSocketClient> new_websocket_client(const std::string &key, const std::shared_ptr<WebSocketListener> &listener, bool x) {
    return lift(uniffi::FfiConverterWebSocketListener::lower(listener));
}
    switch (v) {
    case 1:
    {
        market_data_error::AuthError var;
        var.msg = FfiConverterString::read(stream);
        var.info = FfiConverterTypeErrorInfo::read(stream);
        return std::make_shared<market_data_error::AuthError>(var);
    }
    case 2:
    {
        market_data_error::ClientClosed var;
        var.info = FfiConverterTypeErrorInfo::read(stream);
        return std::make_shared<market_data_error::ClientClosed>(var);
    }
    }
"""


def header(records: list[str] = RECORDS) -> str:
    return INCLUDES + ENUMS + "".join(records) + REST


class PatchTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dir = Path(tmp.name)
        self.hpp = self.dir / pcb.HPP_FILE
        self.cpp = self.dir / pcb.CPP_FILE

    def run_script(self, hpp: str, cpp: str = SOURCE) -> tuple[int, str]:
        self.hpp.write_text(hpp, encoding="utf-8")
        self.cpp.write_text(cpp, encoding="utf-8")
        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
            code = pcb.main([str(SCRIPT), str(self.dir)])
        return code, out.getvalue()

    def assert_refused(self, message: str, hpp: str, cpp: str = SOURCE) -> None:
        code, out = self.run_script(hpp, cpp)
        self.assertEqual(code, 1, out)
        self.assertIn(message, out)
        self.assertEqual(self.hpp.read_text(encoding="utf-8"), hpp)
        self.assertEqual(self.cpp.read_text(encoding="utf-8"), cpp)

    def test_adds_defaults_and_nothing_else(self) -> None:
        code, out = self.run_script(header())
        self.assertEqual(code, 0, out)
        expected = (
            header()
            .replace("    int32_t code;", "    int32_t code = 0;")
            .replace("source_kind;", "source_kind = {};")
            .replace("intent;", "intent = {};")
            .replace("bool will_reconnect;", "bool will_reconnect = false;")
            .replace("overflow;", "overflow = MessageOverflowRecord::kDropNewest;")
            .replace("uint32_t buffer;", "uint32_t buffer = 0U;")
            .replace("api_key;", "api_key = std::nullopt;")
            .replace("#include <variant>", "#include <unordered_map>\n#include <variant>")
            .replace(pcb.INFO, "")
            .replace(pcb.BASE_FRIEND, pcb.BASE_FRIEND + pcb.BASE_INFO)
        )
        self.assertEqual(self.hpp.read_text(encoding="utf-8"), expected)
        self.assertIn("added 7 field defaults and patched 2 exceptions", out)
        self.assertEqual(sorted(p.name for p in self.dir.iterdir()), sorted([pcb.HPP_FILE, pcb.CPP_FILE]))

    def test_sets_what_after_info_is_read(self) -> None:
        code, out = self.run_script(header())
        self.assertEqual(code, 0, out)
        read_info = "        var.info = FfiConverterTypeErrorInfo::read(stream);\n"
        self.assertEqual(self.cpp.read_text(encoding="utf-8").count(read_info + pcb.SET_WHAT), 2)

    def test_patches_the_source_and_nothing_else(self) -> None:
        code, out = self.run_script(header())
        self.assertEqual(code, 0, out)
        read_info = "        var.info = FfiConverterTypeErrorInfo::read(stream);\n"
        body = "    return lift(uniffi::FfiConverterWebSocketListener::lower(listener));\n"
        expected = (
            SOURCE.replace(read_info, read_info + pcb.SET_WHAT)
            .replace(pcb.INCLUDE, pcb.PRELUDE)
            .replace(body, pcb.REQUIRE_LISTENER + body)
            .replace(pcb.CATCH, pcb.CATCH_ALL)
        )
        self.assertEqual(self.cpp.read_text(encoding="utf-8"), expected)
        self.assertEqual(expected.count("catch (...)"), 2)
        # A forced unwind is let through before everything else is caught.
        self.assertLess(pcb.CATCH_ALL.index("__forced_unwind"), pcb.CATCH_ALL.index("catch (...)"))

    def test_declaration_order_does_not_matter(self) -> None:
        self.assertEqual(self.run_script(header())[0], 0)
        first = sorted(self.hpp.read_text(encoding="utf-8").splitlines())
        code, out = self.run_script(INCLUDES + REST + "".join(reversed(RECORDS)) + ENUMS)
        self.assertEqual(code, 0, out)
        self.assertEqual(sorted(self.hpp.read_text(encoding="utf-8").splitlines()), first)

    def test_second_run_is_refused(self) -> None:
        self.assertEqual(self.run_script(header())[0], 0)
        hpp, cpp = self.hpp.read_text(encoding="utf-8"), self.cpp.read_text(encoding="utf-8")
        self.assert_refused("already patched?", hpp, cpp)
        # Either file alone is enough.
        self.assert_refused("already patched?", header(), cpp)
        self.assert_refused("ENUM_DEFAULTS", hpp)

    def test_unknown_field_type_is_refused(self) -> None:
        self.assert_refused("unknown type in `char flag;`", header().replace("bool will", "char flag;\n    bool will"))

    def test_unreadable_field_is_refused(self) -> None:
        source = header().replace("uint32_t buffer;", "uint32_t buffer{};")
        self.assert_refused("expected `TYPE field;`, found `uint32_t buffer{};`", source)

    def test_new_enum_field_is_refused(self) -> None:
        source = header().replace("uint32_t buffer;", "uint32_t buffer;\n    DisconnectIntent other;")
        self.assert_refused("`DisconnectIntent other;` needs an entry", source)

    def test_missing_enumerator_is_refused(self) -> None:
        self.assert_refused("is not a value of", header().replace("kDropNewest = 1", "kNewest = 1"))

    def test_renamed_enum_field_is_refused(self) -> None:
        self.assert_refused("no enum field `intent`", header().replace("DisconnectIntent intent;", "bool intent;"))

    def test_unreadable_record_is_refused(self) -> None:
        source = header().replace("struct ErrorInfo {", "struct ErrorInfo final {")
        self.assert_refused("record ErrorInfo: expected 1 `struct ErrorInfo {`, found 0", source)

    def test_second_error_type_is_refused(self) -> None:
        source = header() + "struct OtherError: std::runtime_error {\n};\n"
        self.assert_refused("only error type, found MarketDataError, OtherError", source)

    def test_enum_with_data_is_refused(self) -> None:
        source = header() + "struct Shape {\n    struct kDot {\n        uint32_t n;\n    };\n    std::variant<kDot> variant;\n};\n"
        self.assert_refused("enum with data", source)

    def test_no_records_or_exceptions_is_refused(self) -> None:
        self.assert_refused("found none", ENUMS)

    def test_exception_that_is_not_read_as_expected_is_refused(self) -> None:
        for old, new in (
            ("market_data_error::ClientClosed var;", "auto var = market_data_error::ClientClosed();"),
            ("        var.msg = FfiConverterString::read(stream);", "        read_msg(var);"),
        ):
            with self.subTest(new):
                self.assert_refused("expected to read each of", header(), SOURCE.replace(old, new))

    def test_changed_error_classes_are_refused(self) -> None:
        for old, new, message in (
            ("    friend uniffi::FfiConverterMarketDataError;\n", "", "MarketDataError: expected its struct"),
            ("    std::string msg;\n    ErrorInfo info;", "    std::string msg;\n    ErrorInfo details;", "AuthError: expected 1"),
        ):
            with self.subTest(new):
                self.assert_refused(message, header().replace(old, new))

    def test_changed_calls_are_refused(self) -> None:
        for old, new, message in (
            ("catch (std::exception &e)", "catch (const std::exception &e)", "expected 2 `catch"),
            ("void rust_call_trait_interface() {", "void f() try {\n} catch (std::exception &) {\n}\nvoid g() {", "expected 2 `catch"),
            ("WebSocketClient::init(const std::shared_ptr<WebSocketListener> &listener)", "WebSocketClient::init(Listener listener)", "found 1 functions and 2 uses"),
            ("::lower(listener)", "::convert(listener)", "found 2 functions and 0 uses"),
            ("&listener", "&handler", "found 0 functions"),
            # One function only: it must not go without the check.
            (
                "init(const std::shared_ptr<WebSocketListener> &listener) {\n    return lift(uniffi::FfiConverterWebSocketListener::lower(listener)",
                "init(const std::shared_ptr<WebSocketListener> &handler) {\n    return lift(uniffi::FfiConverterWebSocketListener::lower(handler)",
                "found 1 functions and 2 uses",
            ),
            ("    switch (v)", "    try {\n    } catch (const std::exception &e) {\n    }\n    switch (v)", "expected 2 `catch"),
            ("    switch (v)", "    try {\n    } catch (...) {\n    }\n    switch (v)", "expected 2 `catch"),
            ("namespace marketdata_uniffi {\n", "namespace marketdata_uniffi {\nusing x = int;\n", "open its namespaces"),
        ):
            with self.subTest(new):
                self.assertIn(old, SOURCE)
                self.assert_refused(message, header(), SOURCE.replace(old, new))

    def test_optional_or_nested_listener_is_refused(self) -> None:
        # `Option<Arc<dyn WebSocketListener>>` and the like go through another
        # converter, so no function would be seen to take a listener.
        function = """std::shared_ptr<WebSocketClient> with_optional(%s listener) {
    return lift(uniffi::FfiConverterOptionalInterfaceWebSocketListener::lower(listener));
}
"""
        for kind in (
            "std::optional<std::shared_ptr<WebSocketListener>>",
            "const std::optional<std::shared_ptr<WebSocketListener>> &",
            "const std::vector<std::shared_ptr<WebSocketListener>> &",
            "const std::unordered_map<std::string, std::shared_ptr<WebSocketListener>> &",
        ):
            with self.subTest(kind):
                self.assert_refused("inside another type", header(), SOURCE + function % kind)

    def test_listener_in_a_record_is_refused(self) -> None:
        for kind in ("std::shared_ptr<WebSocketListener>", "std::optional<std::shared_ptr<WebSocketListener>>"):
            with self.subTest(kind):
                source = header().replace("    uint32_t buffer;", f"    uint32_t buffer;\n    {kind} listener;")
                self.assert_refused("listener", source)

    def test_second_callback_interface_is_refused(self) -> None:
        source = header() + "static inline UniffiVTableCallbackInterfaceTokenProvider vtable = UniffiVTableCallbackInterfaceTokenProvider {\n};\n"
        self.assert_refused("only callback interface, found TokenProvider, WebSocketListener", source)

    def test_no_callback_interface_is_refused(self) -> None:
        self.assert_refused("only callback interface, found none", header().replace("UniffiVTableCallbackInterface", "VTable"))

    def test_changed_includes_are_refused(self) -> None:
        for old, new in (
            ("#include <variant>\n", "#include <unordered_map>\n#include <variant>\n"),
            ("#include <variant>\n", ""),
        ):
            with self.subTest(new):
                self.assert_refused("<unordered_map>", header().replace(old, new))

    def test_new_exception_is_refused_until_read(self) -> None:
        source = header().replace("} // namespace market", "struct Extra: MarketDataError {\n};\n} // namespace market")
        self.assert_refused("AuthError, ClientClosed, Extra", source)


if __name__ == "__main__":
    unittest.main()
