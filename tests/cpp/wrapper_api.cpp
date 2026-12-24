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
#include <vector>

namespace md = fugle::marketdata;

static_assert(std::is_copy_constructible_v<md::RestClient>);
static_assert(std::is_copy_assignable_v<md::RestClient>);
static_assert(!std::is_copy_constructible_v<md::WebSocketClient>);
static_assert(!std::is_copy_assignable_v<md::WebSocketClient>);
static_assert(!std::is_move_constructible_v<md::WebSocketClient>);
static_assert(!std::is_move_assignable_v<md::WebSocketClient>);
static_assert(std::is_base_of_v<md::Error, md::errors::RateLimitError>);

// A null string would crash, so ping(nullptr) does not compile; the rest do.
template <typename T> concept Pings = requires(T &ws) { ws.ping(nullptr); };
static_assert(!Pings<md::WebSocketClient>);

// One symbol goes in a list, {symbol}: the overload that takes a bare string is
// deleted, to say so.
template <typename S> concept SubscribesTo = requires(md::WebSocketClient &ws, S symbol) {
    ws.subscribe("trades", symbol);
    ws.unsubscribe("trades", symbol);
};
static_assert(!SubscribesTo<const char *>);
static_assert(!SubscribesTo<std::string>);
static_assert(SubscribesTo<std::vector<std::string>>);
// As JSON libraries have: a value that converts to a string and to a list.
struct JsonLike {
    operator std::string() const;
    operator std::vector<std::string>() const;
};
static_assert(SubscribesTo<JsonLike>);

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
    const std::string one = "2330";
    ws.subscribe("trades", {one});
    ws.subscribe("trades", {"2330"});
    ws.unsubscribe("trades", {one});
    ws.subscribe("books", {"2330"}, {.intraday_odd_lot = true});
    ws.subscribe("trades", {"TXFA7"}, {.after_hours = true});
    ws.unsubscribe("trades", {"2330"});
    ws.unsubscribe_ids({"id"});
    ws.query_subscriptions();
    ws.ping();
    ws.ping("state");
    ws.ping({});
    ws.ping(std::nullopt);
    std::cout << ws.measure_latency_ms() << ws.measure_latency_ms(1000);
    ws.set_credentials({.api_key = "other"});
    std::cout << ws.is_connected() << ws.is_closed() << ws.url() << ws.messages_dropped_total();
    const std::optional<md::DisconnectInfo> last = ws.last_disconnect();
    std::cout << last.has_value();
    ws.disconnect();
}

// Users initialize these by field name, which C++ only allows in the declared
// order: moving a field would break their code. Every field, in order; a new one
// goes at the end, here too.
[[maybe_unused]] void every_field_in_order() {
    const md::Credentials credentials{.api_key = "a", .bearer_token = "b", .sdk_token = "c"};
    const md::TlsOptions tls{.root_cert_pem = std::nullopt, .accept_invalid_certs = false};
    const md::RestOptions rest{.base_url = "u", .tls = tls, .request_timeout_ms = 1};
    const md::ReconnectOptions reconnect{.enabled = true, .max_attempts = 1, .initial_delay_ms = 1, .max_delay_ms = 1};
    const md::HealthCheckOptions health_check{.enabled = true,
                                              .heartbeat_timeout_ms = 1,
                                              .probe_enabled = true,
                                              .idle_probe_after_ms = 1,
                                              .probe_timeout_ms = 1};
    const md::MessageQueueOptions message_queue{
        .overflow = md::MessageOverflow::kDropOldest, .buffer = 1, .max_age_ms = 1};
    const md::ConnectionOptions connection{.auth_timeout_ms = 1};
    const md::StreamingVersions version{.stock = "v1.0", .futopt = "v1.1"};
    const md::WebSocketOptions websocket{.endpoint = md::Endpoint::kStock,
                                         .base_url = "u",
                                         .reconnect = reconnect,
                                         .health_check = health_check,
                                         .message_queue = message_queue,
                                         .connection = connection,
                                         .version = version,
                                         .tls = tls};
    const md::SubscribeOptions subscribe{.after_hours = true, .intraday_odd_lot = true};

    const md::AfterHoursParams after_hours{.after_hours = true};
    const md::CorporateActionsParams corporate{.start_date = "a", .end_date = "b", .exchange = "c", .sort = "d"};
    const md::FutOptCandlesParams candles{.after_hours = true, .timeframe = "5"};
    const md::FutOptDailyParams daily{.date = "a", .after_hours = true, .contract_month = "b"};
    const md::FutOptHistoricalCandlesParams historical{.from = "a",
                                                       .to = "b",
                                                       .contract_month = "c",
                                                       .fields = "d",
                                                       .timeframe = "e",
                                                       .sort = "f",
                                                       .strike_price = 1,
                                                       .call_put = "g",
                                                       .after_hours = true};
    const md::FutOptProductsParams products{.exchange = "a", .after_hours = true, .contract_type = "b", .status = "c"};
    const md::FutOptTickersParams tickers{
        .exchange = "a", .after_hours = true, .product = "b", .contract_type = "c", .is_spread = true};
    const md::FutOptTradesParams trades{.after_hours = true, .offset = 1, .limit = 1, .is_trial = true};
    const md::MoversParams movers{.type_filter = "a", .gt = 1, .gte = 1, .lt = 1, .lte = 1, .eq = 1};
    const md::OddLotParams odd_lot{.odd_lot = true};
    const md::OwnershipParams ownership{.from = "a", .to = "b", .sort = "c"};
    const md::SnapshotParams snapshot{.type_filter = "a"};
    const md::StockCandlesParams stock_candles{.timeframe = "5", .odd_lot = true, .sort = "a"};
    const md::StockHistoricalCandlesParams stock_historical{
        .from = "a", .to = "b", .timeframe = "c", .fields = "d", .sort = "e", .adjusted = true};
    const md::StockTickersParams stock_tickers{.exchange = "a",
                                               .market = "b",
                                               .industry = "c",
                                               .is_normal = true,
                                               .is_attention = true,
                                               .is_disposition = true,
                                               .is_halted = true};
    const md::StockTradesParams stock_trades{.odd_lot = true, .offset = 1, .limit = 1, .sort = "a", .is_trial = true};
    const md::TechnicalParams technical{.from = "a", .to = "b", .timeframe = "c"};

    const auto used = [](const auto &...) {};
    used(credentials, rest, websocket, subscribe, after_hours, corporate, candles, daily, historical, products,
         tickers, trades, movers, odd_lot, ownership, snapshot, stock_candles, stock_historical, stock_tickers,
         stock_trades, technical);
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
