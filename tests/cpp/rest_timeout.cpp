// `request_timeout_ms` of a REST client (#444): the whole request fails with
// a TimeoutError (code 3001) once it has passed, also while a proxy has not
// answered, and 0 is a ConfigError (code 1004).
//
// POSIX only. Build and run as record_defaults.cpp.
#include "marketdata_uniffi.hpp"

#include <arpa/inet.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <sys/wait.h>
#include <unistd.h>

#include <chrono>
#include <cstdlib>
#include <iostream>
#include <optional>
#include <string>

using namespace marketdata_uniffi;

namespace {

int failures = 0;

void check(bool ok, const std::string &what) {
    if (!ok) {
        std::cerr << "FAIL: " << what << '\n';
        ++failures;
    }
}

CredentialsRecord api_key() {
    return CredentialsRecord{.api_key = "test-key"};
}

// A listening socket nobody accepts from: a client connects and sends its
// request, and no answer comes.
int silent_server(std::string &address) {
    int fd = socket(AF_INET, SOCK_STREAM, 0);
    sockaddr_in addr{};
    addr.sin_family = AF_INET;
    addr.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    socklen_t length = sizeof addr;
    if (fd < 0 || bind(fd, reinterpret_cast<sockaddr *>(&addr), length) != 0 || listen(fd, 8) != 0 ||
        getsockname(fd, reinterpret_cast<sockaddr *>(&addr), &length) != 0) {
        std::cerr << "FAIL: cannot listen on 127.0.0.1\n";
        std::exit(EXIT_FAILURE);
    }
    address = "127.0.0.1:" + std::to_string(ntohs(addr.sin_port));
    return fd;
}

// What the first client sent; call it after that client gave up.
std::string received(int listener) {
    int client = accept(listener, nullptr, nullptr);
    std::string head;
    char buffer[256];
    ssize_t n;
    // The client has gone, so this ends.
    while (client >= 0 && (n = read(client, buffer, sizeof buffer)) > 0) {
        head.append(buffer, static_cast<size_t>(n));
    }
    if (client >= 0) {
        close(client);
    }
    return head;
}

void check_times_out(const std::string &base_url, const std::string &what) {
    auto client = new_rest_client_with_options(
        api_key(), RestClientOptionsRecord{.base_url = base_url, .request_timeout_ms = 1000});
    auto start = std::chrono::steady_clock::now();
    try {
        (void)client->stock()->intraday()->quote_sync("2330", std::nullopt);
        check(false, what + ": throws");
    } catch (const market_data_error::TimeoutError &e) {
        check(e.info.code == 3001, what + ": code 3001");
    } catch (const std::exception &e) {
        check(false, what + ": is a TimeoutError, not " + e.what());
    }
    auto took = std::chrono::steady_clock::now() - start;
    check(took >= std::chrono::milliseconds(900) && took < std::chrono::seconds(10), what + ": takes about 1 s");
}

} // namespace

int main() {
    alarm(60); // Ends a run that hangs; a child sets its own.
    for (const char *name : {"HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy",
                             "NO_PROXY", "no_proxy"}) {
        unsetenv(name);
    }

    // The proxy variables are read once per process, so this one has its own.
    pid_t child = fork();
    if (child == 0) {
        alarm(60);
        std::string proxy;
        int listener = silent_server(proxy);
        setenv("HTTP_PROXY", ("http://" + proxy).c_str(), 1);
        check_times_out("http://proxied.test:8080", "through a proxy");
        check(received(listener).rfind("CONNECT proxied.test:8080 ", 0) == 0, "the proxy got the request");
        _exit(failures);
    }
    int status = -1;
    check(child > 0 && waitpid(child, &status, 0) == child && WIFEXITED(status) && WEXITSTATUS(status) == 0,
          "the proxy checks pass");

    std::string address;
    int listener = silent_server(address);
    check_times_out("http://" + address, "directly");
    check(received(listener).rfind("GET /v1.0/stock/intraday/quote/2330 ", 0) == 0, "the server got the request");

    try {
        (void)new_rest_client_with_options(api_key(), RestClientOptionsRecord{.request_timeout_ms = 0});
        check(false, "0 throws");
    } catch (const market_data_error::ConfigError &e) {
        check(e.info.code == 1004, "0 is code 1004");
    }

    // Leaving every option unset is accepted.
    check(new_rest_client_with_options(api_key(), RestClientOptionsRecord{}) != nullptr,
          "RestClientOptionsRecord{} is accepted");

    if (failures > 0) {
        return EXIT_FAILURE;
    }
    std::cout << "OK\n";
    return EXIT_SUCCESS;
}
