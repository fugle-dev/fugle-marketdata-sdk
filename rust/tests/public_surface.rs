//! Compile-time pin of what `fugle-marketdata` promises to keep compatible.
//!
//! Every public path is named once and the main signatures are spelled out, so
//! removing a re-export or changing a signature fails to compile. Nothing here
//! connects anywhere. What must *not* be reachable is checked by the
//! `compile_fail` doctests at the end of `src/lib.rs`.

// The configuration test assigns fields only to pin their types.
#![allow(unused_imports, dead_code, unused_assignments, unused_variables)]
#![allow(clippy::type_complexity)]

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

/// Name each path on its own, so that two paths to one item do not collide.
macro_rules! paths {
    ($($path:path),+ $(,)?) => {
        $(const _: () = {
            use $path;
        };)+
    };
}

paths!(
    fugle_marketdata::error_code,
    fugle_marketdata::ErrorInfo,
    fugle_marketdata::ErrorKind,
    fugle_marketdata::HttpErrorContext,
    fugle_marketdata::MarketDataError,
    fugle_marketdata::WebSocketErrorKind,
    fugle_marketdata::Auth,
    fugle_marketdata::RestClient,
    fugle_marketdata::RetryPolicy,
    fugle_marketdata::WebSocketClient,
    fugle_marketdata::WebSocketFactory,
    fugle_marketdata::ConnectionConfig,
    fugle_marketdata::HealthCheckConfig,
    fugle_marketdata::MessageOverflow,
    fugle_marketdata::ReconnectionConfig,
    fugle_marketdata::TlsConfig,
    fugle_marketdata::ConnectionEvent,
    fugle_marketdata::ConnectionState,
    fugle_marketdata::ConnectionStream,
    fugle_marketdata::DisconnectIntent,
    fugle_marketdata::StreamItem,
    fugle_marketdata::StreamReceiver,
    fugle_marketdata::ConnectionStateHandle,
    fugle_marketdata::CredentialsHandle,
    fugle_marketdata::MessagesDroppedHandle,
    fugle_marketdata::AuthRequest,
    fugle_marketdata::SubscribeRequest,
    fugle_marketdata::UnsubscribeRequest,
    fugle_marketdata::WebSocketMessage,
    fugle_marketdata::WebSocketRequest,
    fugle_marketdata::Channel,
    fugle_marketdata::FutOptChannel,
    fugle_marketdata::FutOptSubscription,
    fugle_marketdata::StockSubscription,
    fugle_marketdata::Symbols,
    fugle_marketdata::ContractType,
    fugle_marketdata::FutOptType,
    fugle_marketdata::DEFAULT_HEALTH_CHECK_ENABLED,
    fugle_marketdata::DEFAULT_HEARTBEAT_TIMEOUT_MS,
    fugle_marketdata::MIN_HEARTBEAT_TIMEOUT_MS,
    fugle_marketdata::DEFAULT_IDLE_PROBE_AFTER_MS,
    fugle_marketdata::MIN_IDLE_PROBE_AFTER_MS,
    fugle_marketdata::DEFAULT_PROBE_TIMEOUT_MS,
    fugle_marketdata::MIN_PROBE_TIMEOUT_MS,
    fugle_marketdata::DEFAULT_LATENCY_TIMEOUT_MS,
    fugle_marketdata::DEFAULT_MAX_ATTEMPTS,
    fugle_marketdata::DEFAULT_INITIAL_DELAY_MS,
    fugle_marketdata::DEFAULT_MAX_DELAY_MS,
    fugle_marketdata::MIN_INITIAL_DELAY_MS,
);

paths!(
    fugle_marketdata::rest::RestClient,
    fugle_marketdata::rest::Auth,
    fugle_marketdata::rest::RetryPolicy,
    fugle_marketdata::rest::StockClient,
    fugle_marketdata::rest::IntradayClient,
    fugle_marketdata::rest::HistoricalClient,
    fugle_marketdata::rest::TechnicalClient,
    fugle_marketdata::rest::SnapshotClient,
    fugle_marketdata::rest::CorporateActionsClient,
    fugle_marketdata::rest::OwnershipClient,
    fugle_marketdata::rest::FutOptClient,
    fugle_marketdata::rest::FutOptIntradayClient,
    fugle_marketdata::rest::FutOptHistoricalClient,
    fugle_marketdata::rest::stock::intraday::CandlesRequestBuilder,
    fugle_marketdata::rest::stock::intraday::QuoteRequestBuilder,
    fugle_marketdata::rest::stock::intraday::TickerRequestBuilder,
    fugle_marketdata::rest::stock::intraday::TickersRequestBuilder,
    fugle_marketdata::rest::stock::intraday::TradesRequestBuilder,
    fugle_marketdata::rest::stock::intraday::VolumesRequestBuilder,
    fugle_marketdata::rest::stock::historical::HistoricalCandlesRequestBuilder,
    fugle_marketdata::rest::stock::historical::StatsRequestBuilder,
    fugle_marketdata::rest::stock::technical::BbRequestBuilder,
    fugle_marketdata::rest::stock::technical::KdjRequestBuilder,
    fugle_marketdata::rest::stock::technical::MacdRequestBuilder,
    fugle_marketdata::rest::stock::technical::RsiRequestBuilder,
    fugle_marketdata::rest::stock::technical::SmaRequestBuilder,
    fugle_marketdata::rest::stock::snapshot::ActivesRequestBuilder,
    fugle_marketdata::rest::stock::snapshot::MoversRequestBuilder,
    fugle_marketdata::rest::stock::snapshot::SnapshotQuotesRequestBuilder,
    fugle_marketdata::rest::stock::corporate_actions::CapitalChangesRequestBuilder,
    fugle_marketdata::rest::stock::corporate_actions::DividendsRequestBuilder,
    fugle_marketdata::rest::stock::corporate_actions::ListingApplicantsRequestBuilder,
    fugle_marketdata::rest::stock::ownership::DirectorHoldingsRequestBuilder,
    fugle_marketdata::rest::stock::ownership::EtfHoldingsRequestBuilder,
    fugle_marketdata::rest::stock::ownership::InstitutionalTradesRequestBuilder,
    fugle_marketdata::rest::stock::ownership::TdccDistributionRequestBuilder,
    fugle_marketdata::rest::futopt::intraday::CandlesRequestBuilder,
    fugle_marketdata::rest::futopt::intraday::ProductsRequestBuilder,
    fugle_marketdata::rest::futopt::intraday::QuoteRequestBuilder,
    fugle_marketdata::rest::futopt::intraday::TickerRequestBuilder,
    fugle_marketdata::rest::futopt::intraday::TickersRequestBuilder,
    fugle_marketdata::rest::futopt::intraday::TradesRequestBuilder,
    fugle_marketdata::rest::futopt::intraday::VolumesRequestBuilder,
    fugle_marketdata::rest::futopt::historical::FutOptDailyRequestBuilder,
    fugle_marketdata::rest::futopt::historical::FutOptHistoricalCandlesRequestBuilder,
);

paths!(
    fugle_marketdata::websocket::WebSocketClient,
    fugle_marketdata::websocket::WebSocketFactory,
    fugle_marketdata::websocket::ConnectionConfig,
    fugle_marketdata::websocket::ConnectionConfigBuilder,
    fugle_marketdata::websocket::ReconnectionConfig,
    fugle_marketdata::websocket::HealthCheckConfig,
    fugle_marketdata::websocket::MessageOverflow,
    fugle_marketdata::websocket::ConnectionEvent,
    fugle_marketdata::websocket::ConnectionState,
    fugle_marketdata::websocket::ConnectionStateHandle,
    fugle_marketdata::websocket::DisconnectIntent,
    fugle_marketdata::websocket::StreamItem,
    fugle_marketdata::websocket::StreamReceiver,
    fugle_marketdata::websocket::ConnectionStream,
    fugle_marketdata::websocket::MessagesDroppedHandle,
    fugle_marketdata::websocket::CredentialsHandle,
    fugle_marketdata::websocket::StockSubscription,
    fugle_marketdata::websocket::FutOptSubscription,
    fugle_marketdata::websocket::StockVersion,
    fugle_marketdata::websocket::FutOptVersion,
    fugle_marketdata::websocket::DEFAULT_MESSAGE_BUFFER,
    fugle_marketdata::websocket::DEFAULT_EVENT_BUFFER,
    fugle_marketdata::websocket::DEFAULT_AUTH_TIMEOUT,
    fugle_marketdata::websocket::factory::Unset,
    fugle_marketdata::websocket::factory::WithAuth,
    fugle_marketdata::models::AuthRequest,
    fugle_marketdata::models::Channel,
    fugle_marketdata::models::Symbols,
    fugle_marketdata::models::SubscribeRequest,
    fugle_marketdata::models::UnsubscribeRequest,
    fugle_marketdata::models::WebSocketMessage,
    fugle_marketdata::models::WebSocketRequest,
    fugle_marketdata::models::futopt::FutOptChannel,
    fugle_marketdata::models::futopt::FutOptType,
    fugle_marketdata::models::futopt::ContractType,
    fugle_marketdata::urls::STOCK_WS,
    fugle_marketdata::urls::FUTOPT_WS,
    fugle_marketdata::urls::REST_BASE,
    fugle_marketdata::urls::REST_BASE_ROOT,
    fugle_marketdata::urls::WS_BASE_ROOT,
    fugle_marketdata::urls::API_VERSION,
);

#[cfg(feature = "tokio-comp")]
paths!(fugle_marketdata::aio::WebSocketClient);

/// Every request chain, from the client to `send()`.
fn rest_chains(client: &fugle_marketdata::RestClient) {
    let stock = client.stock();
    let _: [Result<Value, fugle_marketdata::MarketDataError>; 6] = [
        stock.intraday().quote().symbol("2330").send(),
        stock.intraday().ticker().symbol("2330").send(),
        stock.intraday().tickers().send(),
        stock.intraday().candles().symbol("2330").send(),
        stock.intraday().trades().symbol("2330").send(),
        stock.intraday().volumes().symbol("2330").send(),
    ];
    let _: [Result<Value, fugle_marketdata::MarketDataError>; 2] = [
        stock.historical().candles().symbol("2330").send(),
        stock.historical().stats().symbol("2330").send(),
    ];
    let _: [Result<Value, fugle_marketdata::MarketDataError>; 5] = [
        stock.technical().bb().symbol("2330").send(),
        stock.technical().kdj().symbol("2330").send(),
        stock.technical().macd().symbol("2330").send(),
        stock.technical().rsi().symbol("2330").send(),
        stock.technical().sma().symbol("2330").send(),
    ];
    let _: [Result<Value, fugle_marketdata::MarketDataError>; 3] = [
        stock.snapshot().actives().market("TSE").send(),
        stock.snapshot().movers().market("TSE").send(),
        stock.snapshot().quotes().market("TSE").send(),
    ];
    let _: [Result<Value, fugle_marketdata::MarketDataError>; 3] = [
        stock.corporate_actions().capital_changes().send(),
        stock.corporate_actions().dividends().send(),
        stock.corporate_actions().listing_applicants().send(),
    ];
    let _: [Result<Value, fugle_marketdata::MarketDataError>; 4] = [
        stock.ownership().etf_holdings().symbol("0050").send(),
        stock
            .ownership()
            .institutional_trades()
            .symbol("2330")
            .send(),
        stock.ownership().director_holdings().symbol("2330").send(),
        stock.ownership().tdcc_distribution().symbol("2330").send(),
    ];
    let futopt = client.futopt();
    let _: [Result<Value, fugle_marketdata::MarketDataError>; 7] = [
        futopt.intraday().quote().symbol("TXFC4").send(),
        futopt.intraday().ticker().symbol("TXFC4").send(),
        futopt.intraday().tickers().send(),
        futopt.intraday().candles().symbol("TXFC4").send(),
        futopt.intraday().trades().symbol("TXFC4").send(),
        futopt.intraday().volumes().symbol("TXFC4").send(),
        futopt.intraday().products().send(),
    ];
    let _: [Result<Value, fugle_marketdata::MarketDataError>; 2] = [
        futopt.historical().candles().symbol("TXF").send(),
        futopt.historical().daily().product("TXF").send(),
    ];
}

fn rest_client() {
    use fugle_marketdata::{Auth, MarketDataError, RestClient, RetryPolicy, TlsConfig};

    let _: fn(Auth) -> RestClient = RestClient::new;
    let _: fn(Auth, TlsConfig) -> Result<RestClient, MarketDataError> = RestClient::with_tls;
    let _: fn(RestClient, RetryPolicy) -> RestClient = RestClient::with_retry;
    let _: fn(RestClient, &str) -> RestClient = RestClient::base_url;
    let _: fn(RestClient, &str) -> Result<RestClient, MarketDataError> = RestClient::try_base_url;
    let _: fn(&RestClient) -> &str = RestClient::resolved_base_url;
    let _: fn(&RestClient, Auth) -> Result<(), MarketDataError> = RestClient::set_credentials;
}

fn sync_client() {
    use fugle_marketdata::{
        Auth, Channel, ConnectionConfig, ConnectionState, CredentialsHandle, FutOptSubscription,
        HealthCheckConfig, MarketDataError, MessagesDroppedHandle, ReconnectionConfig,
        StockSubscription, StreamReceiver, WebSocketClient, WebSocketRequest,
    };
    type Unit = Result<(), MarketDataError>;

    let _: fn(ConnectionConfig) -> WebSocketClient = WebSocketClient::new;
    let _: fn(ConnectionConfig, ReconnectionConfig, HealthCheckConfig) -> WebSocketClient =
        WebSocketClient::with_full_config;
    let _: fn(ConnectionConfig, ReconnectionConfig) -> WebSocketClient =
        WebSocketClient::with_reconnection_config;
    let _: fn(ConnectionConfig, HealthCheckConfig) -> WebSocketClient =
        WebSocketClient::with_health_check_config;
    let _: fn(&WebSocketClient) -> Unit = WebSocketClient::connect;
    let _: fn(&WebSocketClient) -> Unit = WebSocketClient::reconnect;
    let _: fn(&WebSocketClient) -> Unit = WebSocketClient::disconnect;
    let _: fn(&WebSocketClient) -> Unit = WebSocketClient::force_close;
    let _: fn(&WebSocketClient, Duration) -> Unit = WebSocketClient::shutdown_with_timeout;
    let _: fn(&WebSocketClient, StockSubscription) -> Unit = WebSocketClient::subscribe;
    let _: fn(&WebSocketClient, FutOptSubscription) -> Unit = WebSocketClient::subscribe_futopt;
    let _ = |client: &WebSocketClient| -> Unit { client.unsubscribe(["id"]) };
    let _: fn(&WebSocketClient, WebSocketRequest) -> Unit = WebSocketClient::send;
    let _: fn(&WebSocketClient, Option<Duration>) -> Result<Duration, MarketDataError> =
        WebSocketClient::measure_latency;
    let _: fn(&WebSocketClient, Auth) -> Unit = WebSocketClient::set_credentials;
    let _: fn(&WebSocketClient) -> Arc<StreamReceiver> = WebSocketClient::stream_receiver;
    let _: fn(&WebSocketClient) -> ConnectionState = WebSocketClient::state;
    let _: fn(&WebSocketClient) -> CredentialsHandle = WebSocketClient::credentials_handle;
    let _: fn(&WebSocketClient, &CredentialsHandle) = WebSocketClient::use_credentials_handle;
    let _: fn(&WebSocketClient) -> MessagesDroppedHandle = WebSocketClient::messages_dropped_handle;
    let _: fn(&WebSocketClient) -> bool = WebSocketClient::is_connected;
    let _: fn(&WebSocketClient) -> bool = WebSocketClient::is_closed;
    let _: fn(&WebSocketClient, &Channel, &str) -> bool = WebSocketClient::is_subscribed;
    let _: fn(&WebSocketClient) -> u64 = WebSocketClient::messages_dropped_total;
    let _: fn(&WebSocketClient) -> u64 = WebSocketClient::events_dropped_total;
    let _: fn(&WebSocketClient) -> usize = WebSocketClient::subscription_count;
    let _: fn(&WebSocketClient) -> Vec<String> = WebSocketClient::subscription_keys;
    let _: fn(&WebSocketClient) -> Vec<fugle_marketdata::SubscribeRequest> =
        WebSocketClient::subscriptions;
}

#[cfg(feature = "tokio-comp")]
async fn async_client(client: fugle_marketdata::aio::WebSocketClient) {
    use fugle_marketdata::aio::WebSocketClient;
    use fugle_marketdata::{
        Auth, ConnectionConfig, ConnectionState, ConnectionStateHandle, ConnectionStream,
        FutOptSubscription, HealthCheckConfig, MarketDataError, ReconnectionConfig,
        StockSubscription, StreamReceiver, WebSocketRequest,
    };
    type Unit = Result<(), MarketDataError>;

    let _: fn(ConnectionConfig) -> WebSocketClient = WebSocketClient::new;
    let _: fn(ConnectionConfig, ReconnectionConfig, HealthCheckConfig) -> WebSocketClient =
        WebSocketClient::with_full_config;
    let _: fn(&WebSocketClient) -> ConnectionStream = WebSocketClient::stream;
    let _: fn(&WebSocketClient) -> Arc<StreamReceiver> = WebSocketClient::stream_receiver;
    let _: fn(&WebSocketClient) -> ConnectionState = WebSocketClient::state;
    let _: fn(&WebSocketClient, Auth) -> Unit = WebSocketClient::set_credentials;
    let _: fn(&WebSocketClient) -> ConnectionStateHandle = WebSocketClient::state_handle;

    let _: Unit = client.connect().await;
    let _: Unit = client.wait_connected().await;
    let _: Unit = client
        .subscribe(StockSubscription::new(
            fugle_marketdata::Channel::Trades,
            "2330",
        ))
        .await;
    let _: Unit = client
        .subscribe_futopt(FutOptSubscription::new(
            fugle_marketdata::FutOptChannel::Trades,
            "TXFC4",
        ))
        .await;
    let _: Unit = client.unsubscribe(["id"]).await;
    let _: Unit = client.send(WebSocketRequest::ping(None)).await;
    let _: Result<Duration, MarketDataError> = client.measure_latency(None).await;
    let _: bool = client.is_connected().await;
    let _: bool = client.is_closed().await;
    let _: Unit = client.reconnect().await;
    let _: Unit = client.disconnect().await;
    let _: Unit = client.force_close().await;
    let _: Unit = client.shutdown_with_timeout(Duration::ZERO).await;
}

/// The configuration and request types a caller builds, then edits field by
/// field (they are `#[non_exhaustive]`).
#[test]
fn configuration_types_are_constructible() {
    use fugle_marketdata::{
        AuthRequest, Channel, ConnectionConfig, FutOptChannel, FutOptSubscription,
        HealthCheckConfig, MessageOverflow, ReconnectionConfig, RetryPolicy, StockSubscription,
        SubscribeRequest, Symbols, TlsConfig, UnsubscribeRequest, WebSocketFactory,
        WebSocketRequest,
    };

    let second = Duration::from_secs(1);
    let auth = AuthRequest::with_api_key("k");
    let _ = AuthRequest::with_token("t");
    let _ = AuthRequest::with_sdk_token("s");

    let mut tls = TlsConfig::default();
    tls.accept_invalid_certs = false;
    tls.root_cert_pem = None::<Vec<u8>>;

    let mut connection = ConnectionConfig::new(fugle_marketdata::urls::STOCK_WS, auth.clone());
    connection.url = String::new();
    connection.auth = auth.clone();
    connection.tls = tls;
    connection.client_id = None::<String>;
    connection.connect_timeout = second;
    connection.auth_timeout = second;
    connection.message_buffer = 1usize;
    connection.event_buffer = 1usize;
    connection.message_max_age = None::<Duration>;
    connection.message_overflow = MessageOverflow::DropOldest;
    let _ = ConnectionConfig::fugle_stock(auth.clone());
    let _ = ConnectionConfig::fugle_futopt(auth.clone());
    let _: ConnectionConfig = ConnectionConfig::builder("wss://example.invalid", auth.clone())
        .message_buffer(1)
        .build();
    let _ = WebSocketFactory::new().auth(auth);

    let mut reconnection = ReconnectionConfig::default();
    reconnection.enabled = true;
    reconnection.max_attempts = 1u32;
    reconnection.initial_delay = second;
    reconnection.max_delay = second;
    let _ = ReconnectionConfig::new(1, second, second);
    let _ = ReconnectionConfig::disabled();

    let mut health = HealthCheckConfig::default();
    health.enabled = true;
    health.heartbeat_timeout = second;
    health.probe_enabled = false;
    health.idle_probe_after = None::<Duration>;
    health.probe_timeout = None::<Duration>;
    let _ = HealthCheckConfig::with_timeout(second);
    let _ = HealthCheckConfig::with_probe(second, second);
    let _ = HealthCheckConfig::disabled();

    let mut retry = RetryPolicy::new(1, second, second);
    retry.max_attempts = 1u32;
    retry.initial_backoff = second;
    retry.max_backoff = second;

    let mut stock = StockSubscription::new(Channel::Trades, "2330").with_odd_lot(true);
    stock.channel = Channel::Books;
    stock.symbols = Symbols::from("2330");
    stock.intraday_odd_lot = false;
    let mut futopt = FutOptSubscription::new(FutOptChannel::Trades, "TXFC4").with_after_hours(true);
    futopt.after_hours = false;

    let _ = SubscribeRequest::new(Channel::Trades, "2330");
    let _ = UnsubscribeRequest::by_id("id");
    let _ = WebSocketRequest::new("event", None);
}

/// The numeric codes never change once released (docs/support-policy.md).
#[test]
fn error_code_values_are_fixed() {
    use fugle_marketdata::error_code as code;

    assert_eq!(code::INVALID_SYMBOL, 1001);
    assert_eq!(code::DESERIALIZATION, 1002);
    assert_eq!(code::RUNTIME, 1003);
    assert_eq!(code::CONFIG, 1004);
    assert_eq!(code::INVALID_PARAMETER, 1005);
    assert_eq!(code::CONNECTION, 2001);
    assert_eq!(code::AUTH, 2002);
    assert_eq!(code::API, 2003);
    assert_eq!(code::CLIENT_CLOSED, 2010);
    assert_eq!(code::ALREADY_CONNECTED, 2011);
    assert_eq!(code::CONNECTION_LIMIT, 2012);
    assert_eq!(code::TLS_CERTIFICATE, 2013);
    assert_eq!(code::TIMEOUT, 3001);
    assert_eq!(code::WEBSOCKET, 3002);
    assert_eq!(code::HEARTBEAT_TIMEOUT, 3003);
    assert_eq!(code::CALLBACK_FAILED, 3004);
    assert_eq!(code::RECONNECT_FAILED, 3005);
    assert_eq!(code::RECONNECT_CONFLICT, 3006);
    assert_eq!(code::OTHER, 9999);
    assert_eq!(code::THREAD_PANIC, -1);
}
