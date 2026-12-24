// A second module for wrapper_lifecycle.cpp: a shared library with hidden
// visibility, which destroys a client that the test program made. Such a module,
// like any DLL, has its own copy of the header's inline variables.
//
// Build it without marketdata_uniffi.cpp: one module of a program compiles that,
// here the test program, which exports it (-rdynamic).
//   c++ -std=c++20 -shared -fPIC -fvisibility=hidden -Ibindings/cpp/wrapper
//     -isystem bindings/cpp tests/cpp/wrapper_plugin.cpp
//     (on macOS add -undefined dynamic_lookup)
#include "fugle_marketdata.hpp"

#include <memory>

extern "C" __attribute__((visibility("default"))) void
wrapper_plugin_destroy(std::unique_ptr<fugle::marketdata::WebSocketClient> *client) {
    client->reset();
}
