// What fugle_marketdata.hpp promises about lifetimes and handlers: nothing runs
// after the destructor, handlers may call back into the client or destroy it,
// what they throw reaches on_error, and an automatic reconnect can be
// interrupted. wrapper_api.cpp covers what needs no server.
//
// Talks to servers in this process, on 127.0.0.1 only.
//
// Build and run as wrapper_api.cpp, with -pthread; on Windows link ws2_32.lib.
// Elsewhere, the path of wrapper_plugin.cpp built as a shared library can be
// given as the argument, to check destruction from another module too.
#include "fugle_marketdata.hpp"

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef NOMINMAX // libstdc++ for MinGW defines it too.
#define NOMINMAX
#endif
#include <winsock2.h>
#include <ws2tcpip.h>
#ifdef _MSC_VER
#pragma comment(lib, "ws2_32.lib")
#endif
#else
#include <arpa/inet.h>
#include <dlfcn.h>
#include <netinet/in.h>
#include <poll.h>
#include <sys/socket.h>
#include <unistd.h>
#endif

#include <algorithm>
#include <array>
#include <atomic>
#include <cctype>
#include <chrono>
#include <csignal>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <functional>
#include <iostream>
#include <memory>
#include <mutex>
#include <optional>
#include <streambuf>
#include <stdexcept>
#include <string>
#include <thread>
#include <utility>
#include <vector>

namespace md = fugle::marketdata;
using namespace std::chrono_literals;

namespace {

int failures = 0;

void check(bool ok, const std::string &what) {
    if (!ok) {
        std::cout << "FAIL: " << what << std::endl;
        ++failures;
    }
}

template <typename P> bool eventually(P predicate) {
    const auto deadline = std::chrono::steady_clock::now() + 20s;
    while (!predicate()) {
        if (std::chrono::steady_clock::now() > deadline) {
            return false;
        }
        std::this_thread::sleep_for(1ms);
    }
    return true;
}

// ---- Servers -----------------------------------------------------------------

uint32_t rotate(uint32_t x, int n) { return x << n | x >> (32 - n); }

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
            w[i] = rotate(w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16], 1);
        }
        auto [a, b, c, d, e] = h;
        for (size_t i = 0; i < 80; ++i) {
            uint32_t f = i < 20   ? ((b & c) | (~b & d)) + 0x5A827999
                         : i < 40 ? (b ^ c ^ d) + 0x6ED9EBA1
                         : i < 60 ? ((b & c) | (b & d) | (c & d)) + 0x8F1BBCDC
                                  : (b ^ c ^ d) + 0xCA62C1D6;
            uint32_t next = rotate(a, 5) + f + e + w[i];
            e = d;
            d = c;
            c = rotate(b, 30);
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

// The few socket calls that differ between POSIX and Winsock.
#ifdef _WIN32
using Socket = SOCKET;
const Socket kNoSocket = INVALID_SOCKET;
void close_socket(Socket fd) { closesocket(fd); }
int poll_in(Socket fd, int timeout_ms) {
    WSAPOLLFD p{fd, POLLRDNORM, 0};
    return WSAPoll(&p, 1, timeout_ms);
}
#else
using Socket = int;
const Socket kNoSocket = -1;
void close_socket(Socket fd) { close(fd); }
int poll_in(Socket fd, int timeout_ms) {
    pollfd p{fd, POLLIN, 0};
    return poll(&p, 1, timeout_ms);
}
#endif

// Bytes read, or 0 or less once the connection is over.
int receive(Socket fd, char *data, size_t size) {
    return static_cast<int>(recv(fd, data, static_cast<int>(size), 0));
}

bool send_all(Socket fd, const std::string &data) {
    for (size_t sent = 0; sent < data.size();) {
        const int n = static_cast<int>(send(fd, data.data() + sent, static_cast<int>(data.size() - sent), 0));
        if (n <= 0) {
            return false;
        }
        sent += static_cast<size_t>(n);
    }
    return true;
}

std::string text_frame(const std::string &payload) { // Shorter than 126 bytes.
    return std::string("\x81") + static_cast<char>(payload.size()) + payload;
}

// A listening socket on 127.0.0.1 with a thread that stops when told to.
class LoopbackServer {
public:
    LoopbackServer(const LoopbackServer &) = delete;
    LoopbackServer &operator=(const LoopbackServer &) = delete;

protected:
    LoopbackServer() : listener_(socket(AF_INET, SOCK_STREAM, 0)) {
        sockaddr_in addr{};
        addr.sin_family = AF_INET;
        addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
        socklen_t length = sizeof addr;
        if (listener_ == kNoSocket || bind(listener_, reinterpret_cast<sockaddr *>(&addr), length) != 0 ||
            listen(listener_, 8) != 0 || getsockname(listener_, reinterpret_cast<sockaddr *>(&addr), &length) != 0) {
            std::cout << "FAIL: cannot listen on 127.0.0.1" << std::endl;
            std::exit(EXIT_FAILURE);
        }
        port_ = ntohs(addr.sin_port);
    }

    void stop() {
        stopping_ = true;
        if (thread_.joinable()) {
            thread_.join();
        }
        close_listener();
    }

    void close_listener() {
        if (listener_ != kNoSocket) {
            close_socket(listener_);
            listener_ = kNoSocket;
        }
    }

    // True once `fd` has something to read, false when the server is stopping
    // or after `timeout_ms` if that is not negative.
    bool readable(Socket fd, int timeout_ms = -1) const {
        const auto deadline = std::chrono::steady_clock::now() + std::chrono::milliseconds(timeout_ms);
        while (!stopping_ && (timeout_ms < 0 || std::chrono::steady_clock::now() < deadline)) {
            if (poll_in(fd, 1) > 0) {
                return true;
            }
        }
        return false;
    }

    // The request head, or an empty string.
    std::string read_head(Socket fd) const {
        std::string request;
        char c;
        while (request.find("\r\n\r\n") == std::string::npos) {
            if (!readable(fd) || receive(fd, &c, 1) != 1) {
                return {};
            }
            request += c;
        }
        return request;
    }

    int port_ = 0;
    Socket listener_;
    std::atomic<bool> stopping_{false};
    std::thread thread_;
};

enum class AfterFirst { kServe, kRefuse, kStall };

struct Script {
    int end_after = -1;    // Ends the first connection after this many messages.
    uint16_t close_code = 0; // With this close code, or without a close frame if 0.
    AfterFirst after_first = AfterFirst::kServe;
};

// Authenticates each client, then sends a message every millisecond.
class Server : public LoopbackServer {
public:
    explicit Server(Script script = {}) : script_(script) {
        url = "ws://127.0.0.1:" + std::to_string(port_);
        thread_ = std::thread([this] { serve(); });
    }
    ~Server() { stop(); }

    // How many subscribe requests for `symbol` the connection `index` sent.
    int subscribes(int index, const std::string &symbol) {
        std::lock_guard<std::mutex> lock(mutex_);
        return static_cast<int>(std::count_if(received_.begin(), received_.end(), [&](const auto &frame) {
            return frame.first == index && frame.second.find("\"subscribe\"") != std::string::npos &&
                   frame.second.find(symbol) != std::string::npos;
        }));
    }

    std::string url;
    std::atomic<int> connections{0};
    std::atomic<bool> stalled{false};
    std::atomic<int> closed_cleanly{0}; // Connections the client sent a Close frame on.

private:
    void serve() {
        while (listener_ != kNoSocket && readable(listener_)) {
            const Socket fd = accept(listener_, nullptr, nullptr);
            if (fd == kNoSocket) {
                continue;
            }
            const int index = connections++;
            if (index > 0 && script_.after_first == AfterFirst::kStall) {
                stalled = true;
                while (readable(fd)) { // Never answers the handshake.
                    char buf[1024];
                    if (receive(fd, buf, sizeof buf) <= 0) {
                        break;
                    }
                }
            } else {
                session(fd, index);
            }
            close_socket(fd);
            if (script_.after_first == AfterFirst::kRefuse) {
                close_listener();
            }
        }
    }

    void session(Socket fd, int index) {
        const std::string request = read_head(fd);
        std::string lower = request;
        for (char &ch : lower) {
            ch = static_cast<char>(std::tolower(static_cast<unsigned char>(ch)));
        }
        const std::string name = "sec-websocket-key: ";
        const size_t at = lower.find(name);
        if (at == std::string::npos) {
            return;
        }
        const size_t start = at + name.size();
        const std::string key = request.substr(start, request.find("\r\n", start) - start);
        send_all(fd, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                     "Sec-WebSocket-Accept: " + accept_value(key) + "\r\n\r\n");
        std::string input;
        bool authenticated = false;
        for (int sent = 0; !stopping_;) {
            if (readable(fd, 1)) {
                char buf[4096];
                const int n = receive(fd, buf, sizeof buf);
                if (n <= 0) {
                    return;
                }
                input.append(buf, static_cast<size_t>(n));
                if (!take_frames(fd, index, input)) {
                    return;
                }
                if (!authenticated) {
                    std::lock_guard<std::mutex> lock(mutex_);
                    authenticated = !received_.empty() && received_.back().first == index;
                    if (authenticated) {
                        send_all(fd, text_frame(R"({"event":"authenticated","data":{"message":"ok"}})"));
                    }
                }
            }
            if (!authenticated) {
                continue;
            }
            if (index == 0 && sent == script_.end_after) {
                // Lets a subscribe sent right after connect() arrive first.
                while (readable(fd, 200)) {
                    char buf[4096];
                    const int n = receive(fd, buf, sizeof buf);
                    if (n <= 0) {
                        return;
                    }
                    input.append(buf, static_cast<size_t>(n));
                    take_frames(fd, index, input);
                }
                if (script_.close_code != 0) {
                    send_all(fd, std::string("\x88\x02", 2) + static_cast<char>(script_.close_code >> 8) +
                                     static_cast<char>(script_.close_code & 0xFF));
                    readable(fd, 2000);
                }
                return;
            }
            if (!send_all(fd, text_frame(R"({"event":"data","channel":"trades","data":{"symbol":"2330"}})"))) {
                return;
            }
            ++sent;
        }
    }

    // Takes the complete frames off `input`. False once the client has closed.
    bool take_frames(Socket fd, int index, std::string &input) {
        while (input.size() >= 6) {
            const auto byte = [&](size_t i) { return static_cast<unsigned char>(input[i]); };
            size_t length = byte(1) & 0x7F;
            size_t head = 2;
            if (length == 126) {
                length = static_cast<size_t>(byte(2)) << 8 | byte(3);
                head = 4;
            }
            if (input.size() < head + 4 + length) {
                break;
            }
            std::string payload = input.substr(head + 4, length);
            for (size_t i = 0; i < payload.size(); ++i) {
                payload[i] = static_cast<char>(payload[i] ^ input[head + i % 4]);
            }
            const int opcode = byte(0) & 0x0F;
            input.erase(0, head + 4 + length);
            if (opcode == 8) {
                ++closed_cleanly;
                send_all(fd, std::string("\x88\x00", 2));
                return false;
            }
            if (opcode == 1) {
                std::lock_guard<std::mutex> lock(mutex_);
                received_.emplace_back(index, payload);
            }
        }
        return true;
    }

    Script script_;
    std::mutex mutex_;
    std::vector<std::pair<int, std::string>> received_;
};

// Answers every request with {} and remembers its request line.
class HttpServer : public LoopbackServer {
public:
    HttpServer() {
        url = "http://127.0.0.1:" + std::to_string(port_);
        thread_ = std::thread([this] { serve(); });
    }
    ~HttpServer() { stop(); }

    std::string last() {
        std::lock_guard<std::mutex> lock(mutex_);
        return last_;
    }

    std::string url;

private:
    void serve() {
        while (readable(listener_)) {
            const Socket fd = accept(listener_, nullptr, nullptr);
            if (fd == kNoSocket) {
                continue;
            }
            const std::string request = read_head(fd);
            {
                std::lock_guard<std::mutex> lock(mutex_);
                last_ = request.substr(0, request.find("\r\n"));
            }
            send_all(fd, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n"
                         "Connection: close\r\n\r\n{}");
            close_socket(fd);
        }
    }

    std::mutex mutex_;
    std::string last_;
};

// ---- Helpers -----------------------------------------------------------------

const md::Credentials key{.api_key = "test-key"};

md::WebSocketOptions options(const Server &server) {
    return {.base_url = server.url, .reconnect = md::ReconnectOptions{.enabled = false}};
}

md::WebSocketOptions reconnecting(const Server &server, uint32_t max_attempts = 0) {
    return {.base_url = server.url,
            .reconnect = md::ReconnectOptions{
                .enabled = true, .max_attempts = max_attempts, .initial_delay_ms = 100, .max_delay_ms = 200}};
}

// Counts its own destructions: captured by a handler, it shows when that is gone.
struct Canary {
    std::shared_ptr<std::atomic<int>> alive = std::make_shared<std::atomic<int>>(0);
    std::shared_ptr<int> token = std::make_shared<int>(0);
};

// What std::cerr is given, kept for the checks and passed on to stderr. SDK
// threads write it, some of them after the client they served is gone, so it
// locks, has no put area, and std::cerr keeps it until the process ends.
class CerrLog : public std::streambuf {
public:
    static CerrLog &instance() {
        static CerrLog *log = new CerrLog; // Never destroyed, for the same reason.
        return *log;
    }
    std::string since(size_t start) {
        std::lock_guard<std::mutex> lock(mutex_);
        return text_.substr(start);
    }
    size_t size() {
        std::lock_guard<std::mutex> lock(mutex_);
        return text_.size();
    }

protected:
    std::streamsize xsputn(const char *data, std::streamsize n) override {
        std::lock_guard<std::mutex> lock(mutex_);
        text_.append(data, static_cast<size_t>(n));
        std::fwrite(data, 1, static_cast<size_t>(n), stderr);
        return n;
    }
    int_type overflow(int_type c) override {
        if (c != traits_type::eof()) {
            const char byte = traits_type::to_char_type(c);
            xsputn(&byte, 1);
        }
        return traits_type::not_eof(c);
    }

private:
    std::mutex mutex_;
    std::string text_;
};

// What std::cerr has been given since this was made.
class CerrCapture {
public:
    CerrCapture() : start_(CerrLog::instance().size()) {}
    std::string text() const { return CerrLog::instance().since(start_); }

private:
    size_t start_;
};

int count(const std::string &text, const std::string &part) {
    int n = 0;
    for (size_t at = text.find(part); at != std::string::npos; at = text.find(part, at + 1)) {
        ++n;
    }
    return n;
}

// ---- Destruction -------------------------------------------------------------

void destroy_while_streaming() {
    Server server;
    std::atomic<int> messages{0};
    std::atomic<bool> disconnected{false};
    auto token = std::make_shared<int>(0);
    std::thread destroyer;
    {
        auto ws = std::make_unique<md::WebSocketClient>(key, options(server));
        ws->on_message([&messages, token](const md::StreamMessage &) { ++messages; });
        ws->on_disconnected([&, token](const md::DisconnectInfo &) { disconnected = true; });
        ws->connect();
        ws->subscribe("trades", {"2330", "2317"});
        check(eventually([&] { return messages > 20; }), "messages arrive");
        destroyer = std::thread([ws = std::move(ws)]() mutable { ws.reset(); });
        destroyer.join();
    }
    const int after = messages;
    check(token.use_count() == 1, "what the handlers captured is destroyed by the destructor");
    std::this_thread::sleep_for(100ms);
    check(messages == after, "no handler runs after the destructor");
    check(!disconnected, "the destructor's own disconnect is not reported");
    check(eventually([&] { return server.subscribes(0, "2317") == 1; }), "subscribe reached the server");
}

// The destructor races the start and the end of handlers. The sanitizers see a
// handler that touches `value` after it is freed.
void destroy_at_any_moment() {
    Server server;
    for (int i = 0; i < 40; ++i) {
        auto value = std::make_unique<std::atomic<int>>(0);
        std::atomic<bool> gone{false};
        std::atomic<int> late{0};
        {
            md::WebSocketClient ws(key, options(server));
            ws.on_message([&, v = value.get()](const md::StreamMessage &) {
                if (gone) {
                    ++late;
                }
                ++*v;
            });
            ws.connect();
            std::this_thread::sleep_for(std::chrono::microseconds(137 * i));
        }
        gone = true;
        value.reset();
        check(late == 0, "no handler starts after the destructor");
    }
}

// `disconnect_first`: the handler has already disconnected, so the destructor
// has nothing to close and only its own wait holds it back.
void destructor_waits_for_a_handler(bool disconnect_first) {
    Server server;
    std::atomic<bool> running{false}, finished{false};
    {
        md::WebSocketClient ws(key, options(server));
        ws.on_message([&](const md::StreamMessage &) {
            if (running.exchange(true)) {
                return;
            }
            if (disconnect_first) {
                ws.disconnect();
            }
            std::this_thread::sleep_for(300ms);
            finished = true;
        });
        ws.connect();
        check(eventually([&] { return running.load(); }), "the handler runs");
        std::this_thread::sleep_for(20ms);
    }
    check(finished, std::string("the destructor waits for a running handler") +
                        (disconnect_first ? " that had disconnected" : ""));
}

// A handler that reconnects while the client is being destroyed: that
// connection is closed too.
void destroy_while_a_handler_reconnects() {
    Server server;
    std::atomic<bool> running{false}, reconnected{false};
    {
        md::WebSocketClient ws(key, options(server));
        ws.on_message([&](const md::StreamMessage &) {
            if (running.exchange(true)) {
                return;
            }
            // Until the destructor has closed this connection.
            check(eventually([&] { return !ws.is_connected(); }), "reconnect in a handler: the destructor runs");
            ws.disconnect();
            ws.connect();
            reconnected = true;
        });
        ws.connect();
        check(eventually([&] { return running.load(); }), "reconnect in a handler: it runs");
    }
    check(reconnected, "reconnect in a handler: connect() returns");
    check(eventually([&] { return server.closed_cleanly == 2; }),
          "reconnect in a handler: both connections are closed, " + std::to_string(server.closed_cleanly.load()));
}

enum class Where { kMessage, kAuthenticated, kDisconnected, kError, kReconnecting };

void destroy_in_a_handler(Where where, const std::string &name) {
    Script script;
    if (where == Where::kDisconnected || where == Where::kReconnecting) {
        script.end_after = 3;
    }
    Server server(script);
    std::atomic<int> messages{0}, afterwards{0};
    std::atomic<bool> done{false};
    auto token = std::make_shared<int>(0);
    auto ws = std::make_unique<md::WebSocketClient>(
        key, where == Where::kReconnecting ? reconnecting(server) : options(server));
    auto unused = std::make_shared<int>(0); // Held by a handler that never runs.
    const auto destroy = [&, token] {
        if (!done) {
            ws.reset(); // This handler is running: no deadlock, and it stays alive.
            check(token.use_count() > 1, name + ": the running handler is not destroyed under its own feet");
            check(unused.use_count() == 1, name + ": the other handlers are released by the destructor");
            done = true;
        }
    };
    ws->on_unauthenticated([unused](const std::optional<std::string> &) {});
    ws->on_message([&, destroy](const md::StreamMessage &) {
        if (done) {
            ++afterwards;
        }
        ++messages;
        if (where == Where::kMessage && messages == 5) {
            destroy();
        }
        if (where == Where::kError) {
            throw std::runtime_error("boom");
        }
    });
    ws->on_authenticated([&, destroy](const std::optional<std::string> &) {
        if (where == Where::kAuthenticated) {
            destroy();
        }
    });
    ws->on_disconnected([&, destroy](const md::DisconnectInfo &) {
        if (where == Where::kDisconnected) {
            destroy();
        }
    });
    ws->on_error([&, destroy](const md::ErrorInfo &) {
        if (where == Where::kError) {
            destroy();
        }
    });
    ws->on_reconnecting([&, destroy](uint32_t) {
        if (where == Where::kReconnecting) {
            destroy();
        }
    });
    md::WebSocketClient *client = ws.get(); // connect() may still run when it is destroyed.
    try {
        client->connect();
    } catch (const md::Error &e) {
        check(false, name + ": connect " + e.what());
    }
    check(eventually([&] { return done.load(); }), name + ": returns");
    std::this_thread::sleep_for(300ms);
    check(afterwards == 0, name + ": no handler runs afterwards");
    // The handlers are released by the destructor and by the end of the one that ran.
    check(eventually([&] { return token.use_count() == 2; }), name + ": handlers released"); // `token` and `destroy`.
}

void destroy_another_client_in_a_handler() {
    Server first_server, second_server;
    std::atomic<int> messages{0};
    std::atomic<bool> done{false};
    auto second = std::make_unique<md::WebSocketClient>(key, options(second_server));
    second->on_message([&](const md::StreamMessage &) { ++messages; });
    md::WebSocketClient first(key, options(first_server));
    first.on_message([&](const md::StreamMessage &) {
        if (!done && messages > 5) {
            second.reset();
            done = true;
        }
    });
    second->connect();
    first.connect();
    check(eventually([&] { return done.load(); }), "a handler destroys another client");
    const int after = messages;
    std::this_thread::sleep_for(50ms);
    check(messages == after, "the other client's handlers stopped");
}

// A handler that reconnected is still running when a handler of the new
// connection, on another thread, destroys the client: that one waits for it.
void destroy_in_a_handler_waits_for_the_others() {
    Server server;
    std::atomic<bool> first{false}, destroying{false}, finished{false}, done{false};
    std::atomic<int> authenticated{0};
    auto ws = std::make_unique<md::WebSocketClient>(key, options(server));
    md::WebSocketClient &client = *ws;
    ws->on_message([&](const md::StreamMessage &) {
        if (first.exchange(true)) {
            return;
        }
        client.disconnect();
        client.connect();
        check(eventually([&] { return destroying.load(); }), "two threads: the other handler destroys");
        std::this_thread::sleep_for(300ms);
        finished = true;
    });
    ws->on_authenticated([&](const std::optional<std::string> &) {
        if (++authenticated == 2) {
            destroying = true;
            ws.reset();
            check(finished, "two threads: destruction in a handler waits for the one on another thread");
            done = true;
        }
    });
    client.connect();
    check(eventually([&] { return done.load() && finished.load(); }), "two threads: both return");
}

#ifndef _WIN32
// The client is destroyed by code of another module, which has its own copy of
// every inline variable and thread_local of the header.
void destroy_from_another_module(const char *path) {
    void *plugin = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (plugin == nullptr) {
        check(false, std::string("cannot load the plugin: ") + dlerror());
        return;
    }
    const auto destroy = reinterpret_cast<void (*)(std::unique_ptr<md::WebSocketClient> *)>(
        dlsym(plugin, "wrapper_plugin_destroy"));
    if (destroy == nullptr) {
        check(false, "no wrapper_plugin_destroy in the plugin");
        return;
    }
    Server server;
    std::atomic<bool> done{false};
    auto ws = std::make_unique<md::WebSocketClient>(key, options(server));
    ws->on_message([&](const md::StreamMessage &) {
        if (!done) {
            destroy(&ws);
            done = true;
        }
    });
    ws->connect();
    check(eventually([&] { return done.load(); }), "another module: destroying in a handler returns");
}
#endif

// ---- Calls from handlers -----------------------------------------------------

void calls_in_handlers() {
    Server server;
    std::atomic<int> messages{0};
    std::atomic<bool> subscribed{false}, unsubscribed{false}, disconnected{false};
    std::optional<md::DisconnectInfo> info;
    md::WebSocketClient ws(key, options(server));
    ws.on_authenticated([&](const std::optional<std::string> &) {
        ws.subscribe("trades", {"2330"});
        subscribed = true;
    });
    ws.on_message([&](const md::StreamMessage &) {
        if (++messages == 3) {
            ws.unsubscribe("trades", {"2330"});
            unsubscribed = true;
        }
        if (messages == 5) {
            ws.disconnect();
        }
    });
    ws.on_disconnected([&](const md::DisconnectInfo &d) {
        info = d;
        disconnected = true;
    });
    ws.connect();
    check(eventually([&] { return disconnected.load(); }), "on_disconnected arrives after disconnect() in a handler");
    check(subscribed && unsubscribed, "subscribe() and unsubscribe() in handlers return");
    check(info && info->intent == md::DisconnectIntent::kClient && !info->will_reconnect,
          "DisconnectInfo: client, no reconnect");
    check(messages == 5, "no message after disconnect()");
    check(eventually([&] { return server.subscribes(0, "2330") >= 1; }), "the handler's subscribe arrived");
}

void server_close_code() {
    Server server({.end_after = 3, .close_code = 4001});
    std::optional<md::DisconnectInfo> info;
    std::atomic<bool> disconnected{false};
    md::WebSocketClient ws(key, options(server));
    ws.on_disconnected([&](const md::DisconnectInfo &d) {
        info = d;
        disconnected = true;
    });
    ws.connect();
    check(eventually([&] { return disconnected.load(); }), "on_disconnected arrives");
    check(info && info->code == 4001 && info->intent == md::DisconnectIntent::kServer && !info->will_reconnect,
          "DisconnectInfo: 4001 from the server");
    check(ws.last_disconnect() && ws.last_disconnect()->code == 4001, "last_disconnect");
}

// ---- Failing handlers --------------------------------------------------------

void throwing_handler(const std::string &name, const std::function<void()> &thrower, const std::string &reason) {
    Server server;
    std::mutex mutex;
    std::vector<md::ErrorInfo> errors;
    std::atomic<int> messages{0};
    const auto started = std::chrono::steady_clock::now();
    {
        md::WebSocketClient ws(key, options(server));
        ws.on_message([&](const md::StreamMessage &) {
              ++messages;
              thrower();
          })
            .on_error([&](const md::ErrorInfo &e) {
                std::lock_guard<std::mutex> lock(mutex);
                errors.push_back(e);
            });
        ws.connect();
        check(eventually([&] {
                  std::lock_guard<std::mutex> lock(mutex);
                  return messages > 100 && errors.size() >= 2;
              }),
              name + ": messages and reports keep arriving");
    }
    const auto seconds = std::chrono::duration_cast<std::chrono::seconds>(std::chrono::steady_clock::now() - started);
    check(errors.size() >= 2 && errors.size() <= static_cast<size_t>(seconds.count()) + 2,
          name + ": reported at most once a second, got " + std::to_string(errors.size()));
    if (errors.size() >= 2) {
        check(errors[0].code == 3004 && errors[0].source_kind == md::ErrorSourceKind::kClient, name + ": 3004");
        check(errors[0].message.find("on_message") != std::string::npos &&
                  errors[0].message.find(reason) != std::string::npos &&
                  errors[0].message.find("(1 in the last 1s)") != std::string::npos,
              name + ": " + errors[0].message);
        check(errors[1].message.find("(1 in the last 1s)") == std::string::npos,
              name + ": counts the ones in between, " + errors[1].message);
    }
}

void on_error_throws() {
    Server server;
    std::atomic<int> messages{0}, errors{0};
    CerrCapture stderr_text;
    {
        md::WebSocketClient ws(key, options(server));
        ws.on_message([&](const md::StreamMessage &) {
              ++messages;
              throw std::runtime_error("boom");
          })
            .on_error([&](const md::ErrorInfo &) {
                if (++errors == 1) {
                    throw std::runtime_error("from on_error");
                }
                throw 42;
            });
        ws.connect();
        check(eventually([&] { return messages > 100 && errors >= 2; }), "on_error throws: messages keep arriving");
    }
    check(errors >= 1, "on_error throws: it was called");
    check(count(stderr_text.text(), "on_error failed: from on_error (while reporting: ") == 1,
          "on_error throws: its what() is printed, " + stderr_text.text());
    check(count(stderr_text.text(), "on_error failed: exception not derived from std::exception") >= 1,
          "on_error throws: something else is printed too");
}

// A handler that fails after destroying its client must not reach on_error.
void throw_after_destroy() {
    Server server;
    std::atomic<int> errors{0};
    std::atomic<bool> released{false};
    CerrCapture stderr_text;
    auto ws = std::make_unique<md::WebSocketClient>(key, options(server));
    ws->on_error([&](const md::ErrorInfo &) { ++errors; });
    // Set once the handler is destroyed, which is after it has thrown and the
    // failure has been printed.
    std::shared_ptr<void> at_release(nullptr, [&](void *) { released = true; });
    ws->on_message([&, at_release](const md::StreamMessage &) {
        ws.reset();
        throw std::runtime_error("boom");
    });
    at_release.reset();
    ws->connect();
    check(eventually([&] { return released.load(); }), "throw after destroy: returns");
    check(errors == 0, "throw after destroy: on_error is not called");
}

// Nor one that fails while the destructor is waiting for it.
void throw_during_destruction() {
    Server server;
    std::atomic<int> errors{0};
    std::atomic<bool> running{false};
    CerrCapture stderr_text;
    {
        md::WebSocketClient ws(key, options(server));
        ws.on_error([&](const md::ErrorInfo &) { ++errors; });
        ws.on_message([&](const md::StreamMessage &) {
            if (!running.exchange(true)) {
                // Until the destructor has closed the connection.
                check(eventually([&] { return !ws.is_connected(); }), "throw during destruction: it runs");
                throw std::runtime_error("boom");
            }
        });
        ws.connect();
        check(eventually([&] { return running.load(); }), "throw during destruction: the handler runs");
    }
    check(errors == 0, "throw during destruction: on_error is not called");
    check(count(stderr_text.text(), "[fugle-marketdata] error 3004") == 1,
          "throw during destruction: printed instead, " + stderr_text.text());
}

void default_output() {
    for (const bool silenced : {false, true}) {
        Server server;
        std::atomic<int> messages{0};
        CerrCapture stderr_text;
        {
            md::WebSocketClient ws(key, options(server));
            if (silenced) {
                ws.on_error([](const md::ErrorInfo &) {});
            }
            ws.on_message([&](const md::StreamMessage &) {
                ++messages;
                throw std::runtime_error("boom");
            });
            ws.connect();
            eventually([&] { return messages > 10; });
        }
        const int lines = count(stderr_text.text(), "[fugle-marketdata] error 3004");
        check(silenced ? lines == 0 : lines >= 1,
              std::string(silenced ? "an empty on_error prints nothing" : "no on_error prints to stderr") + ": " +
                  stderr_text.text());
    }
}

void default_output_of_dropped_messages() {
    Server server;
    std::atomic<int> messages{0};
    CerrCapture stderr_text;
    {
        md::WebSocketOptions tiny = options(server);
        tiny.message_queue = md::MessageQueueOptions{.buffer = 1};
        md::WebSocketClient ws(key, tiny);
        ws.on_message([&](const md::StreamMessage &) {
            std::this_thread::sleep_for(50ms);
            ++messages;
        });
        ws.connect();
        check(eventually([&] { return count(stderr_text.text(), "[fugle-marketdata] dropped ") >= 1; }),
              "messages are dropped");
    }
    check(count(stderr_text.text(), "[fugle-marketdata] dropped ") >= 1, "dropped messages are printed: " + stderr_text.text());
}

void replace_handlers_while_streaming() {
    Server server;
    std::atomic<int> a{0}, b{0};
    md::WebSocketClient ws(key, options(server));
    ws.on_message([&](const md::StreamMessage &) { ++a; });
    ws.connect();
    check(eventually([&] { return a > 0; }), "the first handler");
    for (int i = 0; i < 2000; ++i) {
        ws.on_message([&](const md::StreamMessage &) { ++b; });
        ws.on_message([&, big = std::vector<int>(64, i)](const md::StreamMessage &) { a += big[0] >= 0; });
    }
    ws.on_message([&](const md::StreamMessage &) { ++b; });
    const int before = b;
    check(eventually([&] { return b > before + 5; }), "the next event uses the new handler");
    ws.on_message(nullptr);
    try {
        ws.connect();
        check(false, "connect() while connected throws");
    } catch (const md::Error &e) {
        check(e.info.code == 2011, "connect() while connected is 2011");
    }
}

// ---- Automatic reconnect -----------------------------------------------------

void reconnect_restores_subscriptions() {
    Server server({.end_after = 3});
    std::atomic<int> messages{0}, attempts{0}, authenticated{0};
    md::WebSocketClient ws(key, reconnecting(server));
    ws.on_message([&](const md::StreamMessage &) { ++messages; })
        .on_authenticated([&](const std::optional<std::string> &) { ++authenticated; })
        .on_reconnecting([&](uint32_t) { ++attempts; });
    ws.connect();
    ws.subscribe("trades", {"2330"});
    check(eventually([&] { return server.subscribes(1, "2330") >= 1; }), "the subscription is restored");
    check(eventually([&] { return attempts >= 1 && authenticated >= 2; }), "reconnected");
    check(server.subscribes(0, "2330") == 1, "subscribed once on the first connection");
}

// `after_first` decides what the reconnect meets: nothing listening, so it
// waits between attempts, or a server that never answers the handshake.
void destroy_while_reconnecting(AfterFirst after_first, const std::string &name) {
    Server server({.end_after = 3, .after_first = after_first});
    std::atomic<int> attempts{0}, events{0};
    auto token = std::make_shared<int>(0);
    std::chrono::steady_clock::time_point before;
    {
        md::WebSocketClient ws(key, reconnecting(server));
        ws.on_reconnecting([&, token](uint32_t) {
              ++attempts;
              ++events;
          })
            .on_error([&, token](const md::ErrorInfo &) { ++events; })
            .on_disconnected([&, token](const md::DisconnectInfo &) { ++events; })
            .on_message([token](const md::StreamMessage &) {});
        ws.connect();
        check(eventually([&] { return after_first == AfterFirst::kStall ? server.stalled.load() : attempts >= 2; }),
              name + ": reconnecting");
        before = std::chrono::steady_clock::now();
    }
    const auto took = std::chrono::duration_cast<std::chrono::milliseconds>(std::chrono::steady_clock::now() - before);
    check(took < 5s, name + ": the destructor returns, took " + std::to_string(took.count()) + " ms");
    const int after = events;
    const int connections = server.connections;
    check(token.use_count() == 1, name + ": handlers released");
    std::this_thread::sleep_for(600ms);
    check(events == after, name + ": no handler runs afterwards");
    check(server.connections == connections, name + ": no further attempt");
}

void default_output_of_failed_reconnect() {
    Server server({.end_after = 3, .after_first = AfterFirst::kRefuse});
    CerrCapture stderr_text;
    std::atomic<int> disconnects{0};
    {
        md::WebSocketClient ws(key, reconnecting(server, 1));
        ws.on_error([](const md::ErrorInfo &) {}).on_disconnected([&](const md::DisconnectInfo &) { ++disconnects; });
        ws.connect();
        check(eventually([&] { return disconnects >= 1; }), "connection lost");
        check(eventually([&] { return count(stderr_text.text(), "reconnect gave up") >= 1; }), "the reconnect gives up");
    }
    check(count(stderr_text.text(), "[fugle-marketdata] reconnect gave up after 1 attempts") == 1,
          "a failed reconnect is printed: " + stderr_text.text());
}

// ---- REST --------------------------------------------------------------------

// The parts of a RestClient can be taken out of it; it keeps working.
void moving_parts_of_a_rest_client_copies_them() {
    HttpServer server;
    md::RestClient rest(key, {.base_url = server.url});
    const auto taken = [](auto &part) { [[maybe_unused]] const auto other = std::move(part); };
    taken(rest.stock.intraday);
    taken(rest.stock.historical);
    taken(rest.stock.snapshot);
    taken(rest.stock.technical);
    taken(rest.stock.corporate_actions);
    taken(rest.stock.ownership);
    taken(rest.stock);
    taken(rest.futopt.intraday);
    taken(rest.futopt.historical);
    taken(rest.futopt);
    rest.stock.intraday.quote("2330");
    rest.stock.historical.stats("2330");
    rest.stock.snapshot.quotes("TSE");
    rest.stock.technical.sma("2330", 20);
    rest.stock.corporate_actions.dividends();
    rest.stock.ownership.etf_holdings("0050");
    rest.futopt.intraday.quote("TXFA7");
    rest.futopt.historical.daily("TXF");
    check(server.last().find("TXF") != std::string::npos, "moved parts: " + server.last());
}

void params_left_out_and_empty_params_send_the_same_request() {
    HttpServer server;
    md::RestClient rest(key, {.base_url = server.url});
    const auto generated = marketdata_uniffi::new_rest_client_with_options(key, {.base_url = server.url});
    const auto stock = generated->stock();
    const auto futopt = generated->futopt();
    int methods = 0;
    const auto same = [&](const std::string &name, auto left_out, auto empty, auto none) {
        try {
            left_out();
            const std::string first = server.last();
            empty();
            const std::string second = server.last();
            none();
            const std::string third = server.last();
            check(!first.empty() && first == second && first == third,
                  name + ": " + first + " | " + second + " | " + third);
            ++methods;
        } catch (const md::Error &e) {
            check(false, name + ": " + e.what());
        }
    };
// `ARGS` are the required arguments, in parentheses.
#define SAME(wrapper, raw, ...)                                                                          \
    same(#wrapper, [&] { rest.wrapper(__VA_ARGS__); }, [&] { rest.wrapper(__VA_ARGS__, {}); },           \
         [&] { raw(__VA_ARGS__, std::nullopt); })
    SAME(stock.intraday.tickers, stock->intraday()->tickers_sync, "EQUITY");
    SAME(stock.intraday.ticker, stock->intraday()->ticker_sync, "2330");
    SAME(stock.intraday.quote, stock->intraday()->quote_sync, "2330");
    SAME(stock.intraday.candles, stock->intraday()->candles_sync, "2330");
    SAME(stock.intraday.trades, stock->intraday()->trades_sync, "2330");
    SAME(stock.intraday.volumes, stock->intraday()->volumes_sync, "2330");
    SAME(stock.historical.candles, stock->historical()->candles_sync, "2330");
    SAME(stock.snapshot.quotes, stock->snapshot()->quotes_sync, "TSE");
    SAME(stock.snapshot.movers, stock->snapshot()->movers_sync, "TSE", "up", "percent");
    SAME(stock.snapshot.actives, stock->snapshot()->actives_sync, "TSE", "volume");
    SAME(stock.technical.sma, stock->technical()->sma_sync, "2330", 20);
    SAME(stock.technical.rsi, stock->technical()->rsi_sync, "2330", 14);
    SAME(stock.technical.kdj, stock->technical()->kdj_sync, "2330", 9, 4, 5);
    SAME(stock.technical.macd, stock->technical()->macd_sync, "2330", 12, 26, 9);
    SAME(stock.technical.bb, stock->technical()->bb_sync, "2330", 20);
    SAME(stock.ownership.director_holdings, stock->ownership()->director_holdings_sync, "2330");
    SAME(stock.ownership.etf_holdings, stock->ownership()->etf_holdings_sync, "0050");
    SAME(stock.ownership.institutional_trades, stock->ownership()->institutional_trades_sync, "2330");
    SAME(stock.ownership.tdcc_distribution, stock->ownership()->tdcc_distribution_sync, "2330");
    SAME(futopt.intraday.products, futopt->intraday()->products_sync, "FUTURE");
    SAME(futopt.intraday.tickers, futopt->intraday()->tickers_sync, "FUTURE");
    SAME(futopt.intraday.ticker, futopt->intraday()->ticker_sync, "TXFA7");
    SAME(futopt.intraday.quote, futopt->intraday()->quote_sync, "TXFA7");
    SAME(futopt.intraday.candles, futopt->intraday()->candles_sync, "TXFA7");
    SAME(futopt.intraday.trades, futopt->intraday()->trades_sync, "TXFA7");
    SAME(futopt.intraday.volumes, futopt->intraday()->volumes_sync, "TXFA7");
    SAME(futopt.historical.candles, futopt->historical()->candles_sync, "TXFA7");
    SAME(futopt.historical.daily, futopt->historical()->daily_sync, "TXF");
#undef SAME
    const auto corporate = stock->corporate_actions();
    same("capital_changes", [&] { rest.stock.corporate_actions.capital_changes(); },
         [&] { rest.stock.corporate_actions.capital_changes({}); }, [&] { corporate->capital_changes_sync(std::nullopt); });
    same("dividends", [&] { rest.stock.corporate_actions.dividends(); },
         [&] { rest.stock.corporate_actions.dividends({}); }, [&] { corporate->dividends_sync(std::nullopt); });
    same("listing_applicants", [&] { rest.stock.corporate_actions.listing_applicants(); },
         [&] { rest.stock.corporate_actions.listing_applicants({}); },
         [&] { corporate->listing_applicants_sync(std::nullopt); });
    check(methods == 31, "methods with params compared: " + std::to_string(methods));

    // The params reach the query string, and the other two methods are called.
    rest.stock.intraday.trades("2330", {.limit = 5});
    check(server.last().find("limit=5") != std::string::npos, "limit: " + server.last());
    rest.futopt.intraday.tickers("FUTURE", {.after_hours = true, .product = "TXF"});
    check(server.last().find("product=TXF") != std::string::npos, "product: " + server.last());
    rest.stock.historical.stats("2330");
    check(server.last().find("2330") != std::string::npos, "stats: " + server.last());
}

} // namespace

int main(int argc, char **argv) {
    std::thread([] { // Ends a run that hangs.
        std::this_thread::sleep_for(300s);
        std::fputs("FAIL: timed out\n", stderr);
        std::_Exit(EXIT_FAILURE);
    }).detach();
#ifdef _WIN32
    WSADATA winsock;
    if (WSAStartup(MAKEWORD(2, 2), &winsock) != 0) {
        return EXIT_FAILURE;
    }
#else
    std::signal(SIGPIPE, SIG_IGN);
#endif
    std::cerr.rdbuf(&CerrLog::instance()); // Before any client, and for good.
    const auto run = [](const char *name, const auto &test) {
        std::cout << name << std::endl;
        try {
            test();
        } catch (const std::exception &e) {
            check(false, std::string(name) + ": threw " + e.what());
        }
    };
    run("destroy_while_streaming", destroy_while_streaming);
    run("destroy_at_any_moment", destroy_at_any_moment);
    run("destructor_waits_for_a_handler", [] { destructor_waits_for_a_handler(false); });
    run("destructor_waits_after_disconnect", [] { destructor_waits_for_a_handler(true); });
    run("destroy_in_on_message", [] { destroy_in_a_handler(Where::kMessage, "on_message"); });
    run("destroy_in_on_authenticated", [] { destroy_in_a_handler(Where::kAuthenticated, "on_authenticated"); });
    run("destroy_in_on_disconnected", [] { destroy_in_a_handler(Where::kDisconnected, "on_disconnected"); });
    run("destroy_in_on_error", [] { destroy_in_a_handler(Where::kError, "on_error"); });
    run("destroy_in_on_reconnecting", [] { destroy_in_a_handler(Where::kReconnecting, "on_reconnecting"); });
    run("destroy_another_client_in_a_handler", destroy_another_client_in_a_handler);
    run("destroy_while_a_handler_reconnects", destroy_while_a_handler_reconnects);
    run("destroy_in_a_handler_waits_for_the_others", destroy_in_a_handler_waits_for_the_others);
#ifndef _WIN32
    if (argc > 1) {
        run("destroy_from_another_module", [&] { destroy_from_another_module(argv[1]); });
    } else {
        std::cout << "destroy_from_another_module skipped: no plugin given" << std::endl;
    }
#else
    (void)argc;
    (void)argv;
#endif
    run("calls_in_handlers", calls_in_handlers);
    run("server_close_code", server_close_code);
    run("throwing_runtime_error",
        [] { throwing_handler("runtime_error", [] { throw std::runtime_error("boom"); }, "boom"); });
    run("throwing_int",
        [] { throwing_handler("int", [] { throw 42; }, "exception not derived from std::exception"); });
    run("on_error_throws", on_error_throws);
    run("throw_after_destroy", throw_after_destroy);
    run("throw_during_destruction", throw_during_destruction);
    run("default_output", default_output);
    run("default_output_of_dropped_messages", default_output_of_dropped_messages);
    run("replace_handlers_while_streaming", replace_handlers_while_streaming);
    run("reconnect_restores_subscriptions", reconnect_restores_subscriptions);
    run("destroy_between_reconnects", [] { destroy_while_reconnecting(AfterFirst::kRefuse, "between attempts"); });
    run("destroy_during_reconnect_handshake",
        [] { destroy_while_reconnecting(AfterFirst::kStall, "during a handshake"); });
    run("default_output_of_failed_reconnect", default_output_of_failed_reconnect);
    run("moving_parts_of_a_rest_client", moving_parts_of_a_rest_client_copies_them);
    run("params_left_out", params_left_out_and_empty_params_send_the_same_request);
    if (failures > 0) {
        return EXIT_FAILURE;
    }
    std::cout << "OK\n";
    return EXIT_SUCCESS;
}
