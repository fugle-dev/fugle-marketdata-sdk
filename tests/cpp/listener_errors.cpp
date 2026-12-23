// A null listener, a listener that throws something else than a
// std::exception, and `info` of a caught MarketDataError (#490). All three
// are added by scripts/patch-cpp-bindings.py. Before it did:
// - every client was constructed with a null listener, and the first event
//   crashed the process;
// - `throw 42;` in a listener aborted the process;
// - `e.info` did not compile for a `const MarketDataError &e`.
//
// Talks to a WebSocket server in this process, on 127.0.0.1 only.
//
// POSIX only. Build and run as record_defaults.cpp.
#include "marketdata_uniffi.hpp"

#include <arpa/inet.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <unistd.h>

#include <array>
#include <bit>
#include <cctype>
#include <chrono>
#include <condition_variable>
#include <csignal>
#include <cstdint>
#include <cstdlib>
#include <functional>
#include <iostream>
#include <memory>
#include <mutex>
#include <optional>
#include <stdexcept>
#include <string>
#include <thread>
#include <utility>
#include <vector>

using namespace marketdata_uniffi;

namespace {

int failures = 0;

void check(bool ok, const std::string &what) {
    if (!ok) {
        std::cerr << "FAIL: " << what << '\n';
        ++failures;
    }
}

// The Sec-WebSocket-Accept value for a Sec-WebSocket-Key (RFC 6455).
std::string accept_value(const std::string &key) {
    std::string text = key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
    const uint64_t bits = text.size() * 8;
    text += '\x80';
    while (text.size() % 64 != 56) {
        text += '\0';
    }
    for (int shift = 56; shift >= 0; shift -= 8) {
        text += static_cast<char>(bits >> shift);
    }
    std::array<uint32_t, 5> h{0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0};
    for (size_t block = 0; block < text.size(); block += 64) {
        std::array<uint32_t, 80> w{};
        for (size_t i = 0; i < 64; ++i) {
            w[i / 4] = w[i / 4] << 8 | static_cast<unsigned char>(text[block + i]);
        }
        for (size_t i = 16; i < 80; ++i) {
            w[i] = std::rotl(w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16], 1);
        }
        auto [a, b, c, d, e] = h;
        for (size_t i = 0; i < 80; ++i) {
            uint32_t f = i < 20   ? ((b & c) | (~b & d)) + 0x5A827999
                         : i < 40 ? (b ^ c ^ d) + 0x6ED9EBA1
                         : i < 60 ? ((b & c) | (b & d) | (c & d)) + 0x8F1BBCDC
                                  : (b ^ c ^ d) + 0xCA62C1D6;
            uint32_t next = std::rotl(a, 5) + f + e + w[i];
            e = d;
            d = c;
            c = std::rotl(b, 30);
            b = a;
            a = next;
        }
        h[0] += a;
        h[1] += b;
        h[2] += c;
        h[3] += d;
        h[4] += e;
    }
    std::string digest;
    for (uint32_t word : h) {
        for (int shift = 24; shift >= 0; shift -= 8) {
            digest += static_cast<char>(word >> shift);
        }
    }
    const char *alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    std::string out;
    digest += '\0'; // 21 bytes, so 28 characters; the last one is padding.
    for (size_t i = 0; i < digest.size(); i += 3) {
        uint32_t group = 0;
        for (size_t j = 0; j < 3; ++j) {
            group = group << 8 | static_cast<unsigned char>(digest[i + j]);
        }
        for (int shift = 18; shift >= 0; shift -= 6) {
            out += alphabet[group >> shift & 63];
        }
    }
    out.back() = '=';
    return out;
}

void send_all(int fd, const std::string &data) {
    for (size_t sent = 0; sent < data.size();) {
        ssize_t n = write(fd, data.data() + sent, data.size() - sent);
        if (n <= 0) {
            return;
        }
        sent += static_cast<size_t>(n);
    }
}

std::string text_frame(const std::string &payload) { // Shorter than 126 bytes.
    return std::string("\x81") + static_cast<char>(payload.size()) + payload;
}

// Accepts one client, lets it authenticate, sends it a message and closes.
class Server {
public:
    Server() : listener_(socket(AF_INET, SOCK_STREAM, 0)) {
        sockaddr_in addr{};
        addr.sin_family = AF_INET;
        addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
        socklen_t length = sizeof addr;
        if (listener_ < 0 || bind(listener_, reinterpret_cast<sockaddr *>(&addr), length) != 0 ||
            listen(listener_, 1) != 0 || getsockname(listener_, reinterpret_cast<sockaddr *>(&addr), &length) != 0) {
            std::cerr << "FAIL: cannot listen on 127.0.0.1\n";
            std::exit(EXIT_FAILURE);
        }
        url = "ws://127.0.0.1:" + std::to_string(ntohs(addr.sin_port));
        thread_ = std::thread([this] { serve(); });
    }
    ~Server() {
        thread_.join();
        close(listener_);
    }

    std::string url;

private:
    void serve() {
        int fd = accept(listener_, nullptr, nullptr);
        std::string request;
        char c;
        while (request.find("\r\n\r\n") == std::string::npos && read(fd, &c, 1) == 1) {
            request += c;
        }
        std::string lower = request;
        for (char &ch : lower) {
            ch = static_cast<char>(std::tolower(static_cast<unsigned char>(ch)));
        }
        const std::string name = "sec-websocket-key: ";
        size_t start = lower.find(name) + name.size();
        std::string key = request.substr(start, request.find("\r\n", start) - start);
        send_all(fd, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                     "Sec-WebSocket-Accept: " + accept_value(key) + "\r\n\r\n");
        char auth[1024];
        if (read(fd, auth, sizeof auth) > 0) {
            send_all(fd, text_frame(R"({"event":"authenticated","data":{"message":"ok"}})"));
            send_all(fd, text_frame(R"({"event":"data","channel":"trades","data":{"symbol":"2330"}})"));
            send_all(fd, std::string("\x88\x02\x03\xE8", 4)); // Close, 1000.
            while (read(fd, auth, sizeof auth) > 0) {
            }
        }
        close(fd);
    }

    int listener_;
    std::thread thread_;
};

// Calls `thrower` in on_connected, or in on_error if `in_on_error`.
class ThrowingListener : public WebSocketListener {
public:
    ThrowingListener(std::function<void()> thrower, bool in_on_error)
        : thrower_(std::move(thrower)), in_on_error_(in_on_error) {}

    void on_connected() override { thrower_(); }
    void on_authenticated(std::optional<std::string>) override {}
    void on_unauthenticated(std::optional<std::string>) override {}
    void on_disconnected(bool) override {
        std::lock_guard lock(mutex_);
        disconnected_ = true;
        changed_.notify_all();
    }
    void on_error(const ErrorInfo &error) override {
        {
            std::lock_guard lock(mutex_);
            errors_.push_back(error);
        }
        if (in_on_error_) {
            thrower_();
        }
    }
    void on_reconnecting(uint32_t) override {}
    void on_reconnect_failed(uint32_t) override {}
    void on_messages_dropped(uint64_t) override {}
    void on_message(const StreamMessage &) override {
        std::lock_guard lock(mutex_);
        ++messages_;
    }

    bool wait_disconnected() {
        std::unique_lock lock(mutex_);
        return changed_.wait_for(lock, std::chrono::seconds(10), [this] { return disconnected_; });
    }
    std::vector<ErrorInfo> errors() {
        std::lock_guard lock(mutex_);
        return errors_;
    }
    int messages() {
        std::lock_guard lock(mutex_);
        return messages_;
    }

private:
    std::function<void()> thrower_;
    bool in_on_error_;
    std::mutex mutex_;
    std::condition_variable changed_;
    bool disconnected_ = false;
    int messages_ = 0;
    std::vector<ErrorInfo> errors_;
};

void check_reported(const std::string &what, std::function<void()> thrower, const std::string &reason,
                    bool in_on_error = false) {
    Server server;
    auto listener = std::make_shared<ThrowingListener>(std::move(thrower), in_on_error);
    auto client = WebSocketClient::new_with_url("test-key", listener, WebSocketEndpoint::kStock, server.url,
                                                ReconnectConfigRecord{.enabled = false}, std::nullopt);
    try {
        client->connect_sync();
    } catch (const MarketDataError &e) {
        check(false, what + ": connects, not " + e.what());
    }
    check(listener->wait_disconnected(), what + ": on_disconnected still arrives");
    check(listener->messages() > 0, what + ": on_message still arrives");
    int reports = 0;
    for (const ErrorInfo &error : listener->errors()) {
        if (error.code == 3004) {
            ++reports;
            check(error.source_kind == ErrorSourceKind::kClient, what + ": source_kind is kClient");
            check(error.message.find("on_connected") != std::string::npos &&
                      error.message.find(reason) != std::string::npos,
                  what + ": names the method and the reason, got " + error.message);
        }
    }
    check(reports == 1, what + ": reported once to on_error");
}

void check_throwing_listener() {
    const std::string unknown = "exception not derived from std::exception";
    check_reported("std::runtime_error", [] { throw std::runtime_error("boom"); }, "boom");
    check_reported("an int", [] { throw 42; }, unknown);
    check_reported("a string", [] { throw std::string("boom"); }, unknown);
    // Not reported again, only printed.
    check_reported("an int, on_error too", [] { throw 42; }, unknown, true);
}

template <typename F>
void refuses_null(const std::string &name, F construct) {
    try {
        (void)construct();
        check(false, name + ": a null listener throws");
    } catch (const market_data_error::ConfigError &e) {
        check(e.info.code == 1004 && e.info.source_kind == ErrorSourceKind::kClient, name + ": code 1004");
        check(e.msg == "listener must not be null", name + ": msg");
        check(e.info.message == "Configuration error: listener must not be null" && e.info.message == e.what(),
              name + ": message");
    }
}

// Every function that takes a listener.
void check_null_listener() {
    const std::shared_ptr<WebSocketListener> none;
    const auto stock = WebSocketEndpoint::kStock;
    const auto unset = std::nullopt;
    const CredentialsRecord key{.api_key = "test-key"};
    refuses_null("init", [&] { return WebSocketClient::init("k", none); });
    refuses_null("new_with_config", [&] { return WebSocketClient::new_with_config("k", none, stock, unset, unset); });
    refuses_null("new_with_credentials", [&] {
        return WebSocketClient::new_with_credentials(key, none, stock, unset, unset, unset, unset, unset, unset, unset);
    });
    refuses_null("new_with_endpoint", [&] { return WebSocketClient::new_with_endpoint("k", none, stock); });
    refuses_null("new_with_full_config", [&] {
        return WebSocketClient::new_with_full_config("k", none, stock, unset, unset, unset, unset, unset);
    });
    refuses_null("new_with_options", [&] {
        return WebSocketClient::new_with_options("k", none, stock, unset, unset, unset, unset, unset, unset, unset);
    });
    refuses_null("new_with_url", [&] {
        return WebSocketClient::new_with_url("k", none, stock, "ws://127.0.0.1:1", unset, unset);
    });
    refuses_null("new_websocket_client", [&] { return new_websocket_client("k", none); });
    refuses_null("new_websocket_client_with_config",
                 [&] { return new_websocket_client_with_config("k", none, stock, unset, unset); });
    refuses_null("new_websocket_client_with_endpoint",
                 [&] { return new_websocket_client_with_endpoint("k", none, stock); });
    refuses_null("nullptr", [] { return new_websocket_client("k", nullptr); });
}

// An empty API key is refused before any connection is made.
template <typename F>
void with_config_error(F handle) {
    try {
        (void)new_rest_client_with_api_key("");
        check(false, "an empty API key throws");
    } catch (...) {
        handle();
    }
}

void check_base_info() {
    with_config_error([] {
        try {
            throw;
        } catch (const MarketDataError &e) {
            check(e.info.code == 1004, "info of the base class");
            check(e.info.message == e.what(), "what() is info.message");
            // The variant and its base class share one `info`.
            auto variant = dynamic_cast<const market_data_error::ConfigError *>(&e);
            check(variant && variant->info.code == 1004 && !variant->msg.empty(), "info of the variant");
        }
    });
    with_config_error([] {
        try {
            throw;
        } catch (MarketDataError e) { // By value, which drops the variant.
            check(e.info.code == 1004 && e.info.message == e.what(), "info survives a catch by value");
        }
    });
    with_config_error([] {
        try {
            throw;
        } catch (const std::exception &e) {
            check(*e.what() != '\0', "still a std::exception");
        }
    });
    check(MarketDataError("mine").info.code == 0, "info of a user's exception is zero");
    market_data_error::Other mine("mine");
    mine.info.code = 7;
    check(static_cast<const MarketDataError &>(mine).info.code == 7, "info set through a variant");
}

} // namespace

int main() {
    alarm(60); // Ends a run that hangs.
    std::signal(SIGPIPE, SIG_IGN);
    check_null_listener();
    check_base_info();
    check_throwing_listener();
    if (failures > 0) {
        return EXIT_FAILURE;
    }
    std::cout << "OK\n";
    return EXIT_SUCCESS;
}
