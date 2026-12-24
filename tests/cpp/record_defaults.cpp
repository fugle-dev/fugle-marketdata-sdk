// A zero-initialized config record must be the full default (#158).
//
// `ReconnectConfigRecord{}` is what users write, with the generated API and
// with the hand-written header over it, whose options are these records. When `enabled` was a plain `bool`, `Record{}` meant
// `enabled = false` and silently turned auto-reconnect and health check off.
//
// The checks are split between two tests:
// - Here: `enabled` is `std::optional<bool>` and a zero-initialized record
//   leaves it unset. Against the old generated header this file does not
//   compile, which is the regression guard on the C++ side.
// - Rust, `zero_valued_records_are_the_core_defaults` in
//   uniffi/src/websocket.rs: an unset `enabled` resolves to the core default
//   (on). C++ cannot reach that conversion, so it is not checked here.
//
// The REST params records (#202) follow the same rule: every field is
// `std::optional` and `Record{}` sends nothing, so the method calls below
// only have to compile — `candles_sync("2330", std::nullopt)` is the
// no-timeframe call that used to be impossible. They are not executed: the
// client's base URL points at a closed port and nothing is sent.
//
// Also checked, both added by scripts/patch-cpp-bindings.py (#442):
// - `Record r;`, without the braces, leaves no field uninitialized.
// - `what()` of an SDK exception is `info.message`.
//
// Build and run against the library built with the `cpp` feature:
//   c++ -std=c++20 -Ibindings/cpp tests/cpp/record_defaults.cpp \
//     bindings/cpp/marketdata_uniffi.cpp -L<lib dir> -lmarketdata_uniffi
#include "marketdata_uniffi.hpp"

#include <cstdlib>
#include <cstring>
#include <iostream>
#include <memory>
#include <new>

using namespace marketdata_uniffi;

namespace {

int failures = 0;

void check(bool ok, const char *what) {
    if (!ok) {
        std::cerr << "FAIL: " << what << '\n';
        ++failures;
    }
}

class NoopListener : public WebSocketListener {
public:
    void on_connected() override {}
    void on_authenticated(std::optional<std::string>) override {}
    void on_unauthenticated(std::optional<std::string>) override {}
    void on_disconnected(bool) override {}
    void on_error(const ErrorInfo &) override {}
    void on_reconnecting(uint32_t) override {}
    void on_reconnect_failed(uint32_t) override {}
    void on_messages_dropped(uint64_t) override {}
    void on_message(const StreamMessage &) override {}
};

// Crosses the FFI boundary with the given records; construction only, no
// connection is made.
void construct(std::optional<ReconnectConfigRecord> reconnect,
               std::optional<HealthCheckConfigRecord> health_check) {
    auto client = WebSocketClient::new_with_config(
        "test-key", std::make_shared<NoopListener>(), WebSocketEndpoint::kStock,
        reconnect, health_check);
    check(client != nullptr, "client constructed");
}

// `new const T` only compiles if `T t;` initializes every field, so a field
// without a default fails the build. Reading one at run time would be
// undefined behaviour, and could pass by luck.
template <typename T>
concept FullyInitialized = requires { new const T; };

static_assert(FullyInitialized<ConnectionConfigRecord>);
static_assert(FullyInitialized<CredentialsRecord>);
static_assert(FullyInitialized<DisconnectInfo>);
static_assert(FullyInitialized<ErrorInfo>);
static_assert(FullyInitialized<HealthCheckConfigRecord>);
static_assert(FullyInitialized<MessageQueueConfigRecord>);
static_assert(FullyInitialized<ReconnectConfigRecord>);
static_assert(FullyInitialized<RestClientOptionsRecord>);
static_assert(FullyInitialized<StreamMessage>);
static_assert(FullyInitialized<StreamingVersionRecord>);
static_assert(FullyInitialized<TlsConfigRecord>);

// Runs `inspect` on a `T t;` placed in memory that is not zero.
template <typename T, typename F>
void with_default(F inspect) {
    alignas(T) unsigned char memory[sizeof(T)];
    std::memset(memory, 0xAB, sizeof memory);
    T *record = new (memory) T;
    inspect(*record);
    std::destroy_at(record);
}

void check_defaults_without_braces() {
    with_default<ReconnectConfigRecord>([](const auto &r) {
        check(!r.enabled.has_value() && r.max_attempts == 0 && r.initial_delay_ms == 0 && r.max_delay_ms == 0,
              "`ReconnectConfigRecord r;` is all defaults");
    });
    with_default<HealthCheckConfigRecord>([](const auto &r) {
        check(!r.enabled.has_value() && r.heartbeat_timeout_ms == 0 && !r.probe_enabled &&
                  r.idle_probe_after_ms == 0 && r.probe_timeout_ms == 0,
              "`HealthCheckConfigRecord r;` is all defaults");
    });
    with_default<TlsConfigRecord>([](const auto &r) {
        check(!r.root_cert_pem.has_value() && !r.accept_invalid_certs, "`TlsConfigRecord r;` is all defaults");
    });
    with_default<ConnectionConfigRecord>(
        [](const auto &r) { check(r.auth_timeout_ms == 0, "`ConnectionConfigRecord r;` is all defaults"); });
    // Not 0, which is no enumerator and is refused when the record is used.
    with_default<MessageQueueConfigRecord>([](const auto &r) {
        check(r.overflow == MessageOverflowRecord::kDropNewest && r.buffer == 0 && r.max_age_ms == 0,
              "`MessageQueueConfigRecord r;` is all defaults");
    });
    with_default<ErrorInfo>([](const auto &r) {
        check(r.code == 0 && r.source_kind == ErrorSourceKind{}, "`ErrorInfo r;` is all zero");
    });
    with_default<DisconnectInfo>([](const auto &r) {
        check(r.intent == DisconnectIntent{} && !r.will_reconnect, "`DisconnectInfo r;` is all zero");
    });

    // The queue defaults cross the FFI boundary.
    try {
        auto client = WebSocketClient::new_with_options("test-key", std::make_shared<NoopListener>(),
                                                        WebSocketEndpoint::kStock, std::nullopt, std::nullopt,
                                                        std::nullopt, std::nullopt, std::nullopt,
                                                        MessageQueueConfigRecord{}, std::nullopt);
        check(client != nullptr, "client constructed with MessageQueueConfigRecord{}");
    } catch (const std::exception &e) {
        std::cerr << e.what() << '\n';
        check(false, "MessageQueueConfigRecord{} is accepted");
    }
}

// An empty API key is refused before any connection is made.
void check_what() {
    try {
        (void)new_rest_client_with_api_key("");
        check(false, "an empty API key throws");
    } catch (const market_data_error::ConfigError &e) {
        check(!e.info.message.empty(), "info.message is set");
        check(e.info.message == e.what(), "what() is info.message");
    }
    // Caught by value as the base class, which drops the variant.
    try {
        (void)new_rest_client_with_api_key("");
    } catch (MarketDataError e) {
        check(std::strlen(e.what()) > 0, "what() survives a catch by value");
    }
    // An exception the user constructs keeps its own message.
    check(std::strcmp(market_data_error::Other("mine").what(), "mine") == 0, "what() of a user's exception");
}

} // namespace

int main() {
    check_defaults_without_braces();
    check_what();

    ReconnectConfigRecord reconnect{};
    check(!reconnect.enabled.has_value(), "ReconnectConfigRecord{} leaves enabled unset");

    HealthCheckConfigRecord health_check{};
    check(!health_check.enabled.has_value(), "HealthCheckConfigRecord{} leaves enabled unset");
    check(!health_check.probe_enabled, "HealthCheckConfigRecord{} leaves probing off");

    // Only some fields set: `enabled` stays unset.
    ReconnectConfigRecord partial{.max_attempts = 3};
    check(!partial.enabled.has_value(), "a partial ReconnectConfigRecord leaves enabled unset");

    construct(std::nullopt, std::nullopt);
    construct(reconnect, health_check);
    construct(ReconnectConfigRecord{.enabled = false}, HealthCheckConfigRecord{.enabled = false});
    construct(ReconnectConfigRecord{.enabled = true}, HealthCheckConfigRecord{.enabled = true});

    // REST params records: `Record{}` leaves every field unset (#202).
    StockTradesParams trades{};
    check(!trades.odd_lot.has_value() && !trades.offset.has_value() && !trades.limit.has_value() &&
              !trades.sort.has_value() && !trades.is_trial.has_value(),
          "StockTradesParams{} leaves every field unset");
    StockTradesParams five{.limit = 5};
    check(!five.odd_lot.has_value() && five.limit == 5u, "a partial StockTradesParams leaves the rest unset");
    MoversParams movers{};
    check(!movers.gt.has_value() && !movers.eq.has_value(), "MoversParams{} leaves the price bounds unset");
    SubscribeOptions opts{};
    check(!opts.after_hours.has_value() && !opts.intraday_odd_lot.has_value(),
          "SubscribeOptions{} leaves both sessions unset");

    // The record-taking signatures compile with `std::nullopt` and with an
    // aggregate. Not run: `if (false)` keeps the calls out of the way while
    // the compiler still checks them.
    if (false) {
        auto rest = new_rest_client_with_api_key_and_tls("test-key", std::string("http://127.0.0.1:9"),
                                                        TlsConfigRecord{});
        auto intraday = rest->stock()->intraday();
        (void)intraday->candles_sync("2330", std::nullopt);
        (void)intraday->trades_sync("2330", StockTradesParams{.limit = 5});
        (void)intraday->tickers_sync("EQUITY", StockTickersParams{});
        (void)rest->stock()->snapshot()->movers_sync("TSE", "up", "percent", std::nullopt);
        (void)rest->futopt()->intraday()->quote_sync("TXFE6", AfterHoursParams{.after_hours = true});
        auto ws = WebSocketClient::new_with_config("test-key", std::make_shared<NoopListener>(),
                                                   WebSocketEndpoint::kStock, std::nullopt, std::nullopt);
        ws->subscribe_sync("trades", {"2330", "2317"}, std::nullopt);
        ws->subscribe_sync("trades", {"2330"}, SubscribeOptions{.intraday_odd_lot = true});
    }

    if (failures > 0) {
        return EXIT_FAILURE;
    }
    std::cout << "OK\n";
    return EXIT_SUCCESS;
}
