// Fugle Market Data for C++: the hand-written API over the generated bindings.
// Experimental. Header-only; compile marketdata_uniffi.cpp into your program
// and link the SDK library as before.
//
// REST methods return the server's JSON as a string. All errors are thrown as
// fugle::marketdata::Error or one of its subclasses in `errors`.
#pragma once

// Before anything else, so that an older standard fails with one clear error.
// MSVC leaves __cplusplus at C++98 unless /Zc:__cplusplus is given.
#if defined(_MSVC_LANG)
#if _MSVC_LANG < 202002L
#error "fugle_marketdata.hpp needs C++20: compile with /std:c++20 or later"
#endif
#elif __cplusplus < 202002L
#error "fugle_marketdata.hpp needs C++20: compile with -std=c++20 or later"
#endif

#include "marketdata_uniffi.hpp"

#include <algorithm>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstddef>
#include <cstdint>
#include <exception>
#include <functional>
#include <iostream>
#include <memory>
#include <mutex>
#include <optional>
#include <string>
#include <thread>
#include <type_traits>
#include <utility>
#include <vector>
#if defined(__GLIBCXX__)
#include <cxxabi.h>
#endif

namespace fugle::marketdata {

// ---- Types shared with the generated bindings --------------------------------
using Error = ::marketdata_uniffi::MarketDataError;
namespace errors = ::marketdata_uniffi::market_data_error;
using ::marketdata_uniffi::DisconnectInfo;
using ::marketdata_uniffi::DisconnectIntent;
using ::marketdata_uniffi::ErrorInfo;
using ::marketdata_uniffi::ErrorSourceKind;
using ::marketdata_uniffi::StreamMessage;
using ::marketdata_uniffi::SubscribeOptions;

using Credentials = ::marketdata_uniffi::CredentialsRecord;
using Endpoint = ::marketdata_uniffi::WebSocketEndpoint;
using TlsOptions = ::marketdata_uniffi::TlsConfigRecord;
using RestOptions = ::marketdata_uniffi::RestClientOptionsRecord;
using ReconnectOptions = ::marketdata_uniffi::ReconnectConfigRecord;
using HealthCheckOptions = ::marketdata_uniffi::HealthCheckConfigRecord;
using MessageQueueOptions = ::marketdata_uniffi::MessageQueueConfigRecord;
using MessageOverflow = ::marketdata_uniffi::MessageOverflowRecord;
using ConnectionOptions = ::marketdata_uniffi::ConnectionConfigRecord;
using StreamingVersions = ::marketdata_uniffi::StreamingVersionRecord;

using ::marketdata_uniffi::AfterHoursParams;
using ::marketdata_uniffi::CorporateActionsParams;
using ::marketdata_uniffi::FutOptCandlesParams;
using ::marketdata_uniffi::FutOptDailyParams;
using ::marketdata_uniffi::FutOptHistoricalCandlesParams;
using ::marketdata_uniffi::FutOptProductsParams;
using ::marketdata_uniffi::FutOptTickersParams;
using ::marketdata_uniffi::FutOptTradesParams;
using ::marketdata_uniffi::MoversParams;
using ::marketdata_uniffi::OddLotParams;
using ::marketdata_uniffi::OwnershipParams;
using ::marketdata_uniffi::SnapshotParams;
using ::marketdata_uniffi::StockCandlesParams;
using ::marketdata_uniffi::StockHistoricalCandlesParams;
using ::marketdata_uniffi::StockTickersParams;
using ::marketdata_uniffi::StockTradesParams;
using ::marketdata_uniffi::TechnicalParams;

// ---- REST ---------------------------------------------------------------------
class RestClient;

class StockIntraday {
public:
    StockIntraday(const StockIntraday &) = default; // And no move: it would leave an empty object.
    StockIntraday &operator=(const StockIntraday &) = default;

    std::string tickers(const std::string &type, const StockTickersParams &params = {}) const { return c_->tickers_sync(type, params); }
    std::string ticker(const std::string &symbol, const OddLotParams &params = {}) const { return c_->ticker_sync(symbol, params); }
    std::string quote(const std::string &symbol, const OddLotParams &params = {}) const { return c_->quote_sync(symbol, params); }
    std::string candles(const std::string &symbol, const StockCandlesParams &params = {}) const { return c_->candles_sync(symbol, params); }
    std::string trades(const std::string &symbol, const StockTradesParams &params = {}) const { return c_->trades_sync(symbol, params); }
    std::string volumes(const std::string &symbol, const OddLotParams &params = {}) const { return c_->volumes_sync(symbol, params); }

private:
    friend class Stock;
    explicit StockIntraday(std::shared_ptr<::marketdata_uniffi::StockIntradayClient> c) : c_(std::move(c)) {}
    std::shared_ptr<::marketdata_uniffi::StockIntradayClient> c_;
};

class StockHistorical {
public:
    StockHistorical(const StockHistorical &) = default; // And no move: it would leave an empty object.
    StockHistorical &operator=(const StockHistorical &) = default;

    std::string candles(const std::string &symbol, const StockHistoricalCandlesParams &params = {}) const { return c_->candles_sync(symbol, params); }
    std::string stats(const std::string &symbol) const { return c_->stats_sync(symbol); }

private:
    friend class Stock;
    explicit StockHistorical(std::shared_ptr<::marketdata_uniffi::StockHistoricalClient> c) : c_(std::move(c)) {}
    std::shared_ptr<::marketdata_uniffi::StockHistoricalClient> c_;
};

class StockSnapshot {
public:
    StockSnapshot(const StockSnapshot &) = default; // And no move: it would leave an empty object.
    StockSnapshot &operator=(const StockSnapshot &) = default;

    std::string quotes(const std::string &market, const SnapshotParams &params = {}) const { return c_->quotes_sync(market, params); }
    std::string movers(const std::string &market, const std::string &direction, const std::string &change, const MoversParams &params = {}) const { return c_->movers_sync(market, direction, change, params); }
    std::string actives(const std::string &market, const std::string &trade, const SnapshotParams &params = {}) const { return c_->actives_sync(market, trade, params); }

private:
    friend class Stock;
    explicit StockSnapshot(std::shared_ptr<::marketdata_uniffi::StockSnapshotClient> c) : c_(std::move(c)) {}
    std::shared_ptr<::marketdata_uniffi::StockSnapshotClient> c_;
};

class StockTechnical {
public:
    StockTechnical(const StockTechnical &) = default; // And no move: it would leave an empty object.
    StockTechnical &operator=(const StockTechnical &) = default;

    std::string sma(const std::string &symbol, uint32_t period, const TechnicalParams &params = {}) const { return c_->sma_sync(symbol, period, params); }
    std::string rsi(const std::string &symbol, uint32_t period, const TechnicalParams &params = {}) const { return c_->rsi_sync(symbol, period, params); }
    std::string kdj(const std::string &symbol, uint32_t r_period, uint32_t k_period, uint32_t d_period, const TechnicalParams &params = {}) const { return c_->kdj_sync(symbol, r_period, k_period, d_period, params); }
    std::string macd(const std::string &symbol, uint32_t fast, uint32_t slow, uint32_t signal, const TechnicalParams &params = {}) const { return c_->macd_sync(symbol, fast, slow, signal, params); }
    std::string bb(const std::string &symbol, uint32_t period, const TechnicalParams &params = {}) const { return c_->bb_sync(symbol, period, params); }

private:
    friend class Stock;
    explicit StockTechnical(std::shared_ptr<::marketdata_uniffi::StockTechnicalClient> c) : c_(std::move(c)) {}
    std::shared_ptr<::marketdata_uniffi::StockTechnicalClient> c_;
};

class StockCorporateActions {
public:
    StockCorporateActions(const StockCorporateActions &) = default; // And no move: it would leave an empty object.
    StockCorporateActions &operator=(const StockCorporateActions &) = default;

    std::string capital_changes(const CorporateActionsParams &params = {}) const { return c_->capital_changes_sync(params); }
    std::string dividends(const CorporateActionsParams &params = {}) const { return c_->dividends_sync(params); }
    std::string listing_applicants(const CorporateActionsParams &params = {}) const { return c_->listing_applicants_sync(params); }

private:
    friend class Stock;
    explicit StockCorporateActions(std::shared_ptr<::marketdata_uniffi::StockCorporateActionsClient> c) : c_(std::move(c)) {}
    std::shared_ptr<::marketdata_uniffi::StockCorporateActionsClient> c_;
};

class StockOwnership {
public:
    StockOwnership(const StockOwnership &) = default; // And no move: it would leave an empty object.
    StockOwnership &operator=(const StockOwnership &) = default;

    std::string director_holdings(const std::string &symbol, const OwnershipParams &params = {}) const { return c_->director_holdings_sync(symbol, params); }
    std::string etf_holdings(const std::string &symbol, const OwnershipParams &params = {}) const { return c_->etf_holdings_sync(symbol, params); }
    std::string institutional_trades(const std::string &symbol, const OwnershipParams &params = {}) const { return c_->institutional_trades_sync(symbol, params); }
    std::string tdcc_distribution(const std::string &symbol, const OwnershipParams &params = {}) const { return c_->tdcc_distribution_sync(symbol, params); }

private:
    friend class Stock;
    explicit StockOwnership(std::shared_ptr<::marketdata_uniffi::StockOwnershipClient> c) : c_(std::move(c)) {}
    std::shared_ptr<::marketdata_uniffi::StockOwnershipClient> c_;
};

class Stock {
public:
    Stock(const Stock &) = default; // And no move: it would leave an empty object.
    Stock &operator=(const Stock &) = default;

    StockIntraday intraday;
    StockHistorical historical;
    StockSnapshot snapshot;
    StockTechnical technical;
    StockCorporateActions corporate_actions;
    StockOwnership ownership;

private:
    friend class RestClient;
    explicit Stock(const std::shared_ptr<::marketdata_uniffi::StockClient> &c)
        : intraday(c->intraday()), historical(c->historical()), snapshot(c->snapshot()), technical(c->technical()),
          corporate_actions(c->corporate_actions()), ownership(c->ownership()) {}
};

class FutOptIntraday {
public:
    FutOptIntraday(const FutOptIntraday &) = default; // And no move: it would leave an empty object.
    FutOptIntraday &operator=(const FutOptIntraday &) = default;

    std::string products(const std::string &type, const FutOptProductsParams &params = {}) const { return c_->products_sync(type, params); }
    std::string tickers(const std::string &type, const FutOptTickersParams &params = {}) const { return c_->tickers_sync(type, params); }
    std::string ticker(const std::string &symbol, const AfterHoursParams &params = {}) const { return c_->ticker_sync(symbol, params); }
    std::string quote(const std::string &symbol, const AfterHoursParams &params = {}) const { return c_->quote_sync(symbol, params); }
    std::string candles(const std::string &symbol, const FutOptCandlesParams &params = {}) const { return c_->candles_sync(symbol, params); }
    std::string trades(const std::string &symbol, const FutOptTradesParams &params = {}) const { return c_->trades_sync(symbol, params); }
    std::string volumes(const std::string &symbol, const AfterHoursParams &params = {}) const { return c_->volumes_sync(symbol, params); }

private:
    friend class FutOpt;
    explicit FutOptIntraday(std::shared_ptr<::marketdata_uniffi::FutOptIntradayClient> c) : c_(std::move(c)) {}
    std::shared_ptr<::marketdata_uniffi::FutOptIntradayClient> c_;
};

class FutOptHistorical {
public:
    FutOptHistorical(const FutOptHistorical &) = default; // And no move: it would leave an empty object.
    FutOptHistorical &operator=(const FutOptHistorical &) = default;

    std::string candles(const std::string &symbol, const FutOptHistoricalCandlesParams &params = {}) const { return c_->candles_sync(symbol, params); }
    std::string daily(const std::string &product, const FutOptDailyParams &params = {}) const { return c_->daily_sync(product, params); }

private:
    friend class FutOpt;
    explicit FutOptHistorical(std::shared_ptr<::marketdata_uniffi::FutOptHistoricalClient> c) : c_(std::move(c)) {}
    std::shared_ptr<::marketdata_uniffi::FutOptHistoricalClient> c_;
};

class FutOpt {
public:
    FutOpt(const FutOpt &) = default; // And no move: it would leave an empty object.
    FutOpt &operator=(const FutOpt &) = default;

    FutOptIntraday intraday;
    FutOptHistorical historical;

private:
    friend class RestClient;
    explicit FutOpt(const std::shared_ptr<::marketdata_uniffi::FutOptClient> &c)
        : intraday(c->intraday()), historical(c->historical()) {}
};

// Copies share one underlying client, including its credentials.
class RestClient {
private:
    std::shared_ptr<::marketdata_uniffi::RestClient> inner_; // Before the members built from it.

public:
    explicit RestClient(const Credentials &credentials, const RestOptions &options = {})
        : inner_(::marketdata_uniffi::new_rest_client_with_options(credentials, options)), stock(inner_->stock()),
          futopt(inner_->futopt()) {}

    Stock stock;
    FutOpt futopt;

    // Declared so that there is no move: a moved-from client would be empty.
    RestClient(const RestClient &) = default;
    RestClient &operator=(const RestClient &) = default;

    // Used from the next request.
    void set_credentials(const Credentials &credentials) { inner_->set_credentials(credentials); }
    std::string base_url() const { return inner_->base_url(); }
};

// ---- WebSocket ----------------------------------------------------------------
// Every field has a default, so that `{.endpoint = ...}` compiles without warnings.
struct WebSocketOptions {
    Endpoint endpoint = Endpoint::kStock;
    std::optional<std::string> base_url = std::nullopt;
    std::optional<ReconnectOptions> reconnect = std::nullopt;
    std::optional<HealthCheckOptions> health_check = std::nullopt;
    std::optional<MessageQueueOptions> message_queue = std::nullopt;
    std::optional<ConnectionOptions> connection = std::nullopt;
    std::optional<StreamingVersions> version = std::nullopt;
    std::optional<TlsOptions> tls = std::nullopt;
};

namespace detail {

// Not a type that converts to a list as well, as some JSON values do.
template <typename T>
inline constexpr bool is_only_a_string =
    std::is_convertible_v<T, std::string> && !std::is_convertible_v<T, std::vector<std::string>>;

template <typename... Args> class Handler {
public:
    using Fn = std::function<void(Args...)>;

    void set(Fn fn) {
        std::shared_ptr<const Fn> next = fn ? std::make_shared<const Fn>(std::move(fn)) : nullptr;
        {
            std::lock_guard<std::mutex> lock(mutex_);
            next.swap(fn_);
        }
        // The previous one is destroyed here, outside the lock, unless a call of it is still running.
    }
    std::shared_ptr<const Fn> get() const {
        std::lock_guard<std::mutex> lock(mutex_);
        return fn_;
    }

private:
    mutable std::mutex mutex_;
    std::shared_ptr<const Fn> fn_;
};

struct State {
    Handler<> connected;
    Handler<const std::optional<std::string> &> authenticated;
    Handler<const std::optional<std::string> &> unauthenticated;
    Handler<const DisconnectInfo &> disconnected;
    Handler<const StreamMessage &> message;
    Handler<const ErrorInfo &> error;
    Handler<uint32_t> reconnecting;
    Handler<uint32_t> reconnect_failed;
    Handler<uint64_t> messages_dropped;

    std::weak_ptr<::marketdata_uniffi::WebSocketClient> client;
    std::atomic<bool> muted{false};

    // The thread of each handler call in progress. Kept here rather than in a
    // thread_local, of which every DLL, and every shared library with hidden
    // visibility, has its own copy.
    std::mutex mutex; // Guards `running`.
    std::condition_variable idle;
    std::vector<std::thread::id> running;

    void enter() {
        std::lock_guard<std::mutex> lock(mutex);
        running.push_back(std::this_thread::get_id());
    }
    void leave() {
        std::lock_guard<std::mutex> lock(mutex);
        running.erase(std::find(running.begin(), running.end(), std::this_thread::get_id()));
        idle.notify_all();
    }
    // Returns once no other thread is running a handler. Calls of this thread
    // are not waited for: it is in one of them.
    void wait_for_other_threads() {
        const auto self = std::this_thread::get_id();
        std::unique_lock<std::mutex> lock(mutex);
        idle.wait(lock, [&] {
            return std::all_of(running.begin(), running.end(), [&](std::thread::id id) { return id == self; });
        });
    }

    // Failed handler calls: the first is reported at once, later ones at most once a second.
    std::mutex failures_mutex;
    uint64_t failures_pending = 0;
    std::optional<std::chrono::steady_clock::time_point> failures_reported;

    // The number of failures to report now, or 0 to leave them for a later report.
    uint64_t record_failure() {
        std::lock_guard<std::mutex> lock(failures_mutex);
        const auto now = std::chrono::steady_clock::now();
        ++failures_pending;
        if (failures_reported && now - *failures_reported < std::chrono::seconds(1)) {
            return 0;
        }
        failures_reported = now;
        return std::exchange(failures_pending, 0);
    }

    void clear() {
        connected.set(nullptr);
        authenticated.set(nullptr);
        unauthenticated.set(nullptr);
        disconnected.set(nullptr);
        message.set(nullptr);
        error.set(nullptr);
        reconnecting.set(nullptr);
        reconnect_failed.set(nullptr);
        messages_dropped.set(nullptr);
    }
};

// Counts as a running handler while it lives.
class Call {
public:
    explicit Call(State &state) : state_(state) { state_.enter(); }
    ~Call() { state_.leave(); }
    Call(const Call &) = delete;
    Call &operator=(const Call &) = delete;
    bool muted() const { return state_.muted.load(); }

private:
    State &state_;
};

class Listener final : public ::marketdata_uniffi::WebSocketListener {
public:
    explicit Listener(std::shared_ptr<State> state) : state_(std::move(state)) {}

    void on_connected() override { call("on_connected", state_->connected); }
    void on_authenticated(std::optional<std::string> data_json) override { call("on_authenticated", state_->authenticated, data_json); }
    void on_unauthenticated(std::optional<std::string> data_json) override { call("on_unauthenticated", state_->unauthenticated, data_json); }
    void on_disconnected(bool will_reconnect) override {
        Call guard(*state_);
        if (guard.muted()) {
            return;
        }
        auto handler = state_->disconnected.get();
        if (!handler) {
            return;
        }
        DisconnectInfo info;
        info.intent = DisconnectIntent::kNetwork; // Zero is not a value of the enum.
        info.will_reconnect = will_reconnect;
        guarded("on_disconnected", [&] {
            if (auto client = state_->client.lock()) {
                info = client->last_disconnect().value_or(info);
            }
        });
        guarded("on_disconnected", [&] { (*handler)(info); });
    }
    void on_message(const StreamMessage &message) override { call("on_message", state_->message, message); }
    void on_error(const ErrorInfo &error) override {
        Call guard(*state_);
        if (!guard.muted()) {
            report(error);
        }
    }
    void on_reconnecting(uint32_t attempt) override { call("on_reconnecting", state_->reconnecting, attempt); }
    void on_reconnect_failed(uint32_t attempts) override {
        call_or("on_reconnect_failed", state_->reconnect_failed,
                [&] { std::cerr << "[fugle-marketdata] reconnect gave up after " << attempts << " attempts" << std::endl; },
                attempts);
    }
    void on_messages_dropped(uint64_t count) override {
        call_or("on_messages_dropped", state_->messages_dropped,
                [&] { std::cerr << "[fugle-marketdata] dropped " << count << " messages: the message handler is too slow" << std::endl; },
                count);
    }

private:
    template <typename... Args>
    void call(const char *method, const Handler<Args...> &slot, const std::decay_t<Args> &...args) {
        call_or(method, slot, [] {}, args...);
    }

    // `fallback` runs when no handler is set. It runs under the guard too, so
    // that the destructor waits for what it prints.
    template <typename F, typename... Args>
    void call_or(const char *method, const Handler<Args...> &slot, F fallback, const std::decay_t<Args> &...args) {
        Call guard(*state_);
        if (guard.muted()) {
            return;
        }
        if (auto handler = slot.get()) {
            guarded(method, [&] { (*handler)(args...); });
        } else {
            fallback();
        }
    }

    // Runs a handler. What it throws is reported to on_error as 3004 and goes no further.
    template <typename F> void guarded(const char *method, F run) {
        std::string reason;
        try {
            run();
            return;
        } catch (const std::exception &e) {
            reason = e.what();
#if defined(__GLIBCXX__)
        } catch (abi::__forced_unwind &) {
            throw; // The thread is being cancelled: glibc aborts if this is swallowed.
#endif
        } catch (...) {
            reason = "exception not derived from std::exception";
        }
        const uint64_t count = state_->record_failure();
        if (count == 0) {
            return;
        }
        ErrorInfo info;
        info.code = 3004;
        info.source_kind = ErrorSourceKind::kClient;
        info.message = std::string("Listener ") + method + " failed: " + reason + " (" + std::to_string(count) + " in the last 1s)";
        report(info);
    }

    // Once the client is being destroyed no handler is started, so a failure in
    // a handler that was still running can only be printed.
    void report(const ErrorInfo &error) {
        try {
            if (auto handler = state_->muted.load() ? nullptr : state_->error.get()) {
                (*handler)(error);
            } else {
                std::cerr << "[fugle-marketdata] error " << error.code << ": " << error.message << std::endl;
            }
        } catch (const std::exception &e) {
            on_error_failed(e.what(), error);
#if defined(__GLIBCXX__)
        } catch (abi::__forced_unwind &) {
            throw;
#endif
        } catch (...) {
            on_error_failed("exception not derived from std::exception", error);
        }
    }

    static void on_error_failed(const char *reason, const ErrorInfo &error) {
        std::cerr << "[fugle-marketdata] on_error failed: " << reason << " (while reporting: " << error.message << ")"
                  << std::endl;
    }

    std::shared_ptr<State> state_;
};

} // namespace detail

class WebSocketClient {
public:
    explicit WebSocketClient(const Credentials &credentials, const WebSocketOptions &options = {})
        : state_(std::make_shared<detail::State>()),
          inner_(::marketdata_uniffi::WebSocketClient::new_with_credentials(
              credentials, std::make_shared<detail::Listener>(state_), options.endpoint, options.base_url,
              options.reconnect, options.health_check, options.tls, options.version, options.message_queue,
              options.connection)) {
        state_->client = inner_;
    }

    // Disconnects, then waits for the handlers running on other threads to
    // return. No handler is called afterwards, on_disconnected for this
    // disconnect included. The wait has no timeout: do not destroy the client
    // while holding a lock a handler takes. Destroying it from its own handler
    // does not wait for that one. Two clients must not destroy each other from
    // their handlers: both would wait forever.
    ~WebSocketClient() {
        state_->muted.store(true);
        close_quietly();
        state_->wait_for_other_threads();
        close_quietly(); // A handler we waited for may have connected again.
        state_->clear();
    }

    WebSocketClient(const WebSocketClient &) = delete;
    WebSocketClient &operator=(const WebSocketClient &) = delete;
    WebSocketClient(WebSocketClient &&) = delete;
    WebSocketClient &operator=(WebSocketClient &&) = delete;

    // Handlers run on a thread of the SDK: protect what they share, and keep
    // them short or messages are dropped. Set or replace them at any time, the
    // next event uses the new one; nullptr restores the default, which prints
    // errors, dropped messages and a failed reconnect to stderr. What a handler
    // throws is reported to on_error as 3004, at most once a second. Replacing a
    // handler does not wait for a running call of the old one.
    WebSocketClient &on_connected(std::function<void()> handler) { state_->connected.set(std::move(handler)); return *this; }
    WebSocketClient &on_authenticated(std::function<void(const std::optional<std::string> &)> handler) { state_->authenticated.set(std::move(handler)); return *this; }
    WebSocketClient &on_unauthenticated(std::function<void(const std::optional<std::string> &)> handler) { state_->unauthenticated.set(std::move(handler)); return *this; }
    WebSocketClient &on_disconnected(std::function<void(const DisconnectInfo &)> handler) { state_->disconnected.set(std::move(handler)); return *this; }
    WebSocketClient &on_message(std::function<void(const StreamMessage &)> handler) { state_->message.set(std::move(handler)); return *this; }
    WebSocketClient &on_error(std::function<void(const ErrorInfo &)> handler) { state_->error.set(std::move(handler)); return *this; }
    WebSocketClient &on_reconnecting(std::function<void(uint32_t)> handler) { state_->reconnecting.set(std::move(handler)); return *this; }
    WebSocketClient &on_reconnect_failed(std::function<void(uint32_t)> handler) { state_->reconnect_failed.set(std::move(handler)); return *this; }
    WebSocketClient &on_messages_dropped(std::function<void(uint64_t)> handler) { state_->messages_dropped.set(std::move(handler)); return *this; }

    // Returns once authenticated. An automatic reconnect restores the
    // subscriptions; after calling connect() again yourself, subscribe again.
    void connect() { inner_->connect_sync(); }
    void disconnect() { inner_->disconnect_sync(); }
    void subscribe(const std::string &channel, const std::vector<std::string> &symbols, const SubscribeOptions &options = {}) { inner_->subscribe_sync(channel, symbols, options); }
    void unsubscribe(const std::string &channel, const std::vector<std::string> &symbols, const SubscribeOptions &options = {}) { inner_->unsubscribe_sync(channel, symbols, options); }
    // One symbol is a list too: subscribe("trades", {"2330"}).
    template <typename PassSymbolsAsAList, std::enable_if_t<detail::is_only_a_string<PassSymbolsAsAList>, int> = 0>
    void subscribe(const std::string &, PassSymbolsAsAList &&, const SubscribeOptions & = {}) = delete;
    template <typename PassSymbolsAsAList, std::enable_if_t<detail::is_only_a_string<PassSymbolsAsAList>, int> = 0>
    void unsubscribe(const std::string &, PassSymbolsAsAList &&, const SubscribeOptions & = {}) = delete;
    void unsubscribe_ids(const std::vector<std::string> &ids) { inner_->unsubscribe_ids_sync(ids); }
    void query_subscriptions() { inner_->query_subscriptions_sync(); }
    void ping(const std::optional<std::string> &state = std::nullopt) { inner_->ping_sync(state); }
    // A null string would crash: leave `state` out instead.
    template <typename T, std::enable_if_t<std::is_same_v<T, std::nullptr_t>, int> = 0> void ping(T) = delete;
    double measure_latency_ms(std::optional<uint64_t> timeout_ms = std::nullopt) { return inner_->measure_latency_sync(timeout_ms); }
    // Used from the next connect or reconnect.
    void set_credentials(const Credentials &credentials) { inner_->set_credentials(credentials); }

    bool is_connected() const { return inner_->is_connected(); }
    bool is_closed() const { return inner_->is_closed(); }
    std::string url() const { return inner_->url(); }
    uint64_t messages_dropped_total() const { return inner_->messages_dropped_total(); }
    std::optional<DisconnectInfo> last_disconnect() const { return inner_->last_disconnect(); }

private:
    void close_quietly() noexcept {
        try {
            inner_->disconnect_sync();
        } catch (...) {
        }
    }

    std::shared_ptr<detail::State> state_;
    std::shared_ptr<::marketdata_uniffi::WebSocketClient> inner_;
};

} // namespace fugle::marketdata
