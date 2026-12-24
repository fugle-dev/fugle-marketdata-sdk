// The public API of fugle_marketdata.hpp, without opening a socket: what has to
// compile, and what fails before any connection is made. wrapper_lifecycle.cpp
// covers what needs a server.
//
// Build with warnings as errors, so that `{.api_key = "..."}` staying free of
// missing-field-initializers is checked too. Build as record_defaults.cpp, with
// -Wall -Wextra -Wpedantic -Werror, -Ibindings/cpp/wrapper and bindings/cpp as
// -isystem.
#include "fugle_marketdata.hpp"

#include <chrono>
#include <cstdlib>
#include <iostream>
#include <memory>
#include <optional>
#include <string>
#include <thread>
#include <type_traits>
#include <utility>

namespace md = fugle::marketdata;

static_assert(std::is_copy_constructible_v<md::RestClient>);
static_assert(std::is_copy_assignable_v<md::RestClient>);
static_assert(!std::is_copy_constructible_v<md::WebSocketClient>);
static_assert(!std::is_copy_assignable_v<md::WebSocketClient>);
static_assert(!std::is_move_constructible_v<md::WebSocketClient>);
static_assert(!std::is_move_assignable_v<md::WebSocketClient>);
static_assert(std::is_base_of_v<md::Error, md::errors::RateLimitError>);

namespace {

int failures = 0;

void check(bool ok, const std::string &what) {
    if (!ok) {
        std::cerr << "FAIL: " << what << '\n';
        ++failures;
    }
}

template <typename F> void throws(const std::string &what, int32_t code, F run) {
    try {
        run();
        check(false, what + ": throws");
    } catch (const md::Error &e) {
        check(code == 0 ? e.info.code != 0 : e.info.code == code,
              what + ": got " + std::to_string(e.info.code) + " " + e.what());
        check(*e.what() != '\0', what + ": has a message");
    }
}

// Never run: it would send requests. Every REST method, with and without params.
[[maybe_unused]] void every_rest_method(md::RestClient &rest) {
    const std::string s = "2330";
    const auto &stock = rest.stock;
    stock.intraday.tickers("EQUITY");
    stock.intraday.tickers("EQUITY", {.exchange = "TWSE"});
    stock.intraday.ticker(s);
    stock.intraday.ticker(s, {.odd_lot = true});
    stock.intraday.quote(s);
    stock.intraday.quote(s, {.odd_lot = true});
    stock.intraday.candles(s);
    stock.intraday.candles(s, {.timeframe = "5"});
    stock.intraday.trades(s);
    stock.intraday.trades(s, {.limit = 5});
    stock.intraday.volumes(s);
    stock.intraday.volumes(s, {});
    stock.historical.candles(s);
    stock.historical.candles(s, {.from = "2026-01-02", .to = "2026-03-31"});
    stock.historical.stats(s);
    stock.snapshot.quotes("TSE");
    stock.snapshot.quotes("TSE", {.type_filter = "COMMONSTOCK"});
    stock.snapshot.movers("TSE", "up", "percent");
    stock.snapshot.movers("TSE", "up", "percent", {.gt = 1});
    stock.snapshot.actives("TSE", "volume");
    stock.snapshot.actives("TSE", "volume", {});
    stock.technical.sma(s, 20);
    stock.technical.sma(s, 20, {.from = "2026-01-02", .to = "2026-03-31"});
    stock.technical.rsi(s, 14);
    stock.technical.rsi(s, 14, {});
    stock.technical.kdj(s, 9, 3, 3);
    stock.technical.kdj(s, 9, 3, 3, {});
    stock.technical.macd(s, 12, 26, 9);
    stock.technical.macd(s, 12, 26, 9, {});
    stock.technical.bb(s, 20);
    stock.technical.bb(s, 20, {});
    stock.corporate_actions.capital_changes();
    stock.corporate_actions.capital_changes({.start_date = "2026-01-02"});
    stock.corporate_actions.dividends();
    stock.corporate_actions.dividends({});
    stock.corporate_actions.listing_applicants();
    stock.corporate_actions.listing_applicants({});
    stock.ownership.director_holdings(s);
    stock.ownership.director_holdings(s, {});
    stock.ownership.etf_holdings(s);
    stock.ownership.etf_holdings(s, {});
    stock.ownership.institutional_trades(s);
    stock.ownership.institutional_trades(s, {.from = "2026-01-02"});
    stock.ownership.tdcc_distribution(s);
    stock.ownership.tdcc_distribution(s, {});

    const auto &futopt = rest.futopt;
    futopt.intraday.products("FUTURE");
    futopt.intraday.products("FUTURE", {.after_hours = true});
    futopt.intraday.tickers("FUTURE");
    futopt.intraday.tickers("FUTURE", {.after_hours = true, .product = "TXF"});
    futopt.intraday.ticker(s);
    futopt.intraday.ticker(s, {.after_hours = true});
    futopt.intraday.quote(s);
    futopt.intraday.quote(s, {.after_hours = true});
    futopt.intraday.candles(s);
    futopt.intraday.candles(s, {.timeframe = "5"});
    futopt.intraday.trades(s);
    futopt.intraday.trades(s, {.limit = 5});
    futopt.intraday.volumes(s);
    futopt.intraday.volumes(s, {});
    futopt.historical.candles(s);
    futopt.historical.candles(s, {.from = "2026-01-02"});
    futopt.historical.daily("TXF");
    futopt.historical.daily("TXF", {.date = "2026-01-02"});

    // Field by field, in any order.
    md::StockHistoricalCandlesParams params;
    params.timeframe = "D";
    params.from = "2026-01-02";
    stock.historical.candles(s, params);
}

// Never run: every WebSocket method and handler, as a user writes them.
[[maybe_unused]] void every_websocket_method(md::WebSocketClient &ws) {
    ws.on_connected([] {})
        .on_authenticated([](const std::optional<std::string> &) {})
        .on_unauthenticated([](const std::optional<std::string> &) {})
        .on_disconnected([](const md::DisconnectInfo &) {})
        .on_message([](const md::StreamMessage &m) {
            if (m.event == "data" || m.event == "snapshot") {
                std::cout << m.symbol.value_or("") << ' ' << m.data_json.value_or("") << '\n';
            }
        })
        .on_error([](const md::ErrorInfo &e) { std::cerr << e.code << ' ' << e.message << '\n'; })
        .on_reconnecting([](uint32_t) {})
        .on_reconnect_failed([](uint32_t) {})
        .on_messages_dropped([](uint64_t) {});
    ws.on_message(nullptr).on_error(nullptr);
    ws.connect();
    ws.subscribe("trades", {"2330", "2317"});
    ws.subscribe("books", {"2330"}, {.intraday_odd_lot = true});
    ws.subscribe("trades", {"TXFA7"}, {.after_hours = true});
    ws.unsubscribe("trades", {"2330"});
    ws.unsubscribe_ids({"id"});
    ws.query_subscriptions();
    ws.ping();
    ws.ping("state");
    std::cout << ws.measure_latency_ms() << ws.measure_latency_ms(1000);
    ws.set_credentials({.api_key = "other"});
    std::cout << ws.is_connected() << ws.is_closed() << ws.url() << ws.messages_dropped_total();
    const std::optional<md::DisconnectInfo> last = ws.last_disconnect();
    std::cout << last.has_value();
    ws.disconnect();
}

// The embedding example of the issue: another SDK issues the token.
struct MarketData {
    md::RestClient rest;
    md::WebSocketClient stock;
    md::WebSocketClient futopt;

    MarketData(const std::string &token, const std::string &rest_url, const std::string &ws_url)
        : rest({.sdk_token = token}, {.base_url = rest_url}),
          stock({.sdk_token = token}, {.endpoint = md::Endpoint::kStock, .base_url = ws_url}),
          futopt({.sdk_token = token}, {.endpoint = md::Endpoint::kFutOpt, .base_url = ws_url}) {}

    void set_token(const std::string &token) {
        rest.set_credentials({.sdk_token = token});
        stock.set_credentials({.sdk_token = token});
        futopt.set_credentials({.sdk_token = token});
    }
};

void check_credentials() {
    throws("RestClient without a credential", 1004, [] { md::RestClient rest(md::Credentials{}); });
    throws("RestClient with an empty key", 1004, [] { md::RestClient rest({.api_key = ""}); });
    throws("WebSocketClient without a credential", 1004, [] { md::WebSocketClient ws(md::Credentials{}); });
    throws("two credentials", 1004, [] { md::RestClient rest({.api_key = "a", .sdk_token = "b"}); });
    md::RestClient rest({.api_key = "test-key"});
    throws("set_credentials without one", 1004, [&] { rest.set_credentials({}); });
}

void check_rest_copies() {
    md::RestClient rest({.api_key = "test-key"}, {.base_url = "http://127.0.0.1:9", .request_timeout_ms = 1000});
    md::RestClient copy = rest;
    md::RestClient other({.bearer_token = "t"});
    const std::string base = rest.base_url();
    check(base.find("127.0.0.1:9") != std::string::npos, "base_url: " + base);
    other = rest;
    md::RestClient moved = std::move(rest); // Copies: there is no move.
    check(copy.base_url() == base && other.base_url() == base && moved.base_url() == base, "copies");
    check(rest.base_url() == base, "a client moved from still works");
}

void check_not_connected() {
    md::WebSocketClient ws({.api_key = "test-key"});
    check(!ws.is_connected() && !ws.is_closed(), "state before connect");
    check(ws.url().find("/stock/streaming") != std::string::npos, "url: " + ws.url());
    check(!ws.last_disconnect(), "no last_disconnect");
    check(ws.messages_dropped_total() == 0, "nothing dropped");
    throws("subscribe before connect", 0, [&] { ws.subscribe("trades", {"2330"}); });
    throws("unsubscribe before connect", 0, [&] { ws.unsubscribe("trades", {"2330"}); });
    throws("unsubscribe_ids before connect", 0, [&] { ws.unsubscribe_ids({"id"}); });
    throws("query_subscriptions before connect", 0, [&] { ws.query_subscriptions(); });
    throws("ping before connect", 0, [&] { ws.ping(); });
    throws("measure_latency_ms before connect", 0, [&] { ws.measure_latency_ms(); });
    ws.disconnect(); // Nothing to close.

    md::WebSocketClient night({.api_key = "test-key"}, {.endpoint = md::Endpoint::kFutOpt});
    check(night.url().find("/futopt/streaming") != std::string::npos, "url: " + night.url());

    auto owned = std::make_unique<MarketData>("token", "http://127.0.0.1:9", "ws://127.0.0.1:9");
    owned->stock.on_message([](const md::StreamMessage &) {});
    owned->set_token("next");
    check(owned->futopt.url().find("127.0.0.1:9") != std::string::npos, "url: " + owned->futopt.url());
}

} // namespace

int main() {
    check_credentials();
    check_rest_copies();
    check_not_connected();
    if (failures > 0) {
        return EXIT_FAILURE;
    }
    std::cout << "OK\n";
    return EXIT_SUCCESS;
}
