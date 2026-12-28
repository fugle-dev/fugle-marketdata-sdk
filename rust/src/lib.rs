#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc = include_str!("../README.md")]
#![deny(missing_docs, rustdoc::broken_intra_doc_links)]

// Every public item of this crate is one of the re-exports below, named one by
// one: this list is what 3.x promises to keep compatible. Do not add a glob.
// `scripts/rust-public-api.py` reads this file to build `PUBLIC-API.txt`, so
// only `pub use` and `pub mod` may appear here (with comments and attributes).

#[doc(inline)]
pub use marketdata_core::error_code;
#[doc(inline)]
pub use marketdata_core::{
    ErrorInfo, ErrorKind, HttpErrorContext, MarketDataError, WebSocketErrorKind,
};

#[doc(inline)]
pub use marketdata_core::{Auth, RestClient};

#[doc(inline)]
pub use marketdata_core::{WebSocketClient, WebSocketFactory};

#[doc(inline)]
pub use marketdata_core::{
    ConnectionConfig, HealthCheckConfig, MessageOverflow, ReconnectionConfig, TlsConfig,
};

#[doc(inline)]
pub use marketdata_core::{
    ConnectionEvent, ConnectionState, ConnectionStream, DisconnectIntent, StreamItem,
    StreamReceiver,
};

#[doc(inline)]
pub use marketdata_core::{ConnectionStateHandle, CredentialsHandle, MessagesDroppedHandle};

#[doc(inline)]
pub use marketdata_core::models::SubscribeRequest;
#[doc(inline)]
pub use marketdata_core::{AuthRequest, UnsubscribeRequest, WebSocketMessage, WebSocketRequest};

#[doc(inline)]
pub use marketdata_core::{Channel, FutOptChannel, FutOptSubscription, StockSubscription, Symbols};

#[doc(inline)]
pub use marketdata_core::{ContractType, FutOptType};

#[doc(inline)]
pub use marketdata_core::{
    DEFAULT_HEALTH_CHECK_ENABLED, DEFAULT_HEARTBEAT_TIMEOUT_MS, DEFAULT_IDLE_PROBE_AFTER_MS,
    DEFAULT_INITIAL_DELAY_MS, DEFAULT_LATENCY_TIMEOUT_MS, DEFAULT_MAX_ATTEMPTS,
    DEFAULT_MAX_DELAY_MS, DEFAULT_PROBE_TIMEOUT_MS, MIN_HEARTBEAT_TIMEOUT_MS,
    MIN_IDLE_PROBE_AFTER_MS, MIN_INITIAL_DELAY_MS, MIN_PROBE_TIMEOUT_MS,
};

/// REST client, its per-product sub-clients and the request builders.
pub mod rest {
    #[doc(inline)]
    pub use marketdata_core::rest::{Auth, RestClient};

    #[doc(inline)]
    pub use marketdata_core::rest::stock::technical::TechnicalClient;
    #[doc(inline)]
    pub use marketdata_core::rest::{
        CorporateActionsClient, HistoricalClient, IntradayClient, OwnershipClient, SnapshotClient,
        StockClient,
    };

    #[doc(inline)]
    pub use marketdata_core::rest::futopt::FutOptHistoricalClient;
    #[doc(inline)]
    pub use marketdata_core::rest::{FutOptClient, FutOptIntradayClient};

    /// Request builders of the stock endpoints.
    pub mod stock {
        /// Intraday (same-day) requests.
        pub mod intraday {
            #[doc(inline)]
            pub use marketdata_core::rest::stock::intraday::{
                CandlesRequestBuilder, QuoteRequestBuilder, TickerRequestBuilder,
                TickersRequestBuilder, TradesRequestBuilder, VolumesRequestBuilder,
            };
        }

        /// Historical requests.
        pub mod historical {
            #[doc(inline)]
            pub use marketdata_core::rest::stock::historical::{
                HistoricalCandlesRequestBuilder, StatsRequestBuilder,
            };
        }

        /// Technical indicator requests.
        pub mod technical {
            #[doc(inline)]
            pub use marketdata_core::rest::stock::technical::{
                BbRequestBuilder, KdjRequestBuilder, MacdRequestBuilder, RsiRequestBuilder,
                SmaRequestBuilder,
            };
        }

        /// Market snapshot requests.
        pub mod snapshot {
            #[doc(inline)]
            pub use marketdata_core::rest::stock::snapshot::{
                ActivesRequestBuilder, MoversRequestBuilder, SnapshotQuotesRequestBuilder,
            };
        }

        /// Corporate action requests.
        pub mod corporate_actions {
            #[doc(inline)]
            pub use marketdata_core::rest::stock::corporate_actions::{
                CapitalChangesRequestBuilder, DividendsRequestBuilder,
                ListingApplicantsRequestBuilder,
            };
        }

        /// Ownership (shareholding and institutional) requests.
        pub mod ownership {
            #[doc(inline)]
            pub use marketdata_core::rest::stock::ownership::{
                DirectorHoldingsRequestBuilder, EtfHoldingsRequestBuilder,
                InstitutionalTradesRequestBuilder, TdccDistributionRequestBuilder,
            };
        }
    }

    /// Request builders of the futures and options endpoints.
    pub mod futopt {
        /// Intraday (same-day) requests.
        pub mod intraday {
            #[doc(inline)]
            pub use marketdata_core::rest::futopt::intraday::{
                CandlesRequestBuilder, ProductsRequestBuilder, QuoteRequestBuilder,
                TickerRequestBuilder, TickersRequestBuilder, TradesRequestBuilder,
                VolumesRequestBuilder,
            };
        }

        /// Historical requests.
        pub mod historical {
            #[doc(inline)]
            pub use marketdata_core::rest::futopt::historical::{
                FutOptDailyRequestBuilder, FutOptHistoricalCandlesRequestBuilder,
            };
        }
    }
}

/// Synchronous WebSocket client, its configuration and what it delivers.
pub mod websocket {
    #[doc(inline)]
    pub use marketdata_core::websocket::{WebSocketClient, WebSocketFactory};

    #[doc(inline)]
    pub use marketdata_core::websocket::{
        ConnectionConfig, ConnectionConfigBuilder, HealthCheckConfig, MessageOverflow,
        ReconnectionConfig,
    };

    #[doc(inline)]
    pub use marketdata_core::websocket::{
        ConnectionEvent, ConnectionState, ConnectionStateHandle, ConnectionStream,
        DisconnectIntent, StreamItem, StreamReceiver,
    };

    #[doc(inline)]
    pub use marketdata_core::websocket::{CredentialsHandle, MessagesDroppedHandle};

    #[doc(inline)]
    pub use marketdata_core::websocket::channels::FutOptSubscription;
    #[doc(inline)]
    pub use marketdata_core::websocket::StockSubscription;

    #[doc(inline)]
    pub use marketdata_core::websocket::{FutOptVersion, StockVersion};

    #[doc(inline)]
    pub use marketdata_core::websocket::{
        DEFAULT_AUTH_TIMEOUT, DEFAULT_EVENT_BUFFER, DEFAULT_MESSAGE_BUFFER,
    };

    /// Type states of [`WebSocketFactory`].
    pub mod factory {
        #[doc(inline)]
        pub use marketdata_core::websocket::factory::{Unset, WithAuth};
    }
}

/// Async (tokio) WebSocket client.
#[cfg(feature = "tokio-comp")]
#[cfg_attr(docsrs, doc(cfg(feature = "tokio-comp")))]
pub mod aio {
    #[doc(inline)]
    pub use marketdata_core::aio::WebSocketClient;
}

/// WebSocket request and message types.
pub mod models {
    #[doc(inline)]
    pub use marketdata_core::models::{
        AuthRequest, Channel, SubscribeRequest, Symbols, UnsubscribeRequest, WebSocketMessage,
        WebSocketRequest,
    };

    /// Futures and options enums.
    pub mod futopt {
        #[doc(inline)]
        pub use marketdata_core::models::futopt::{ContractType, FutOptChannel, FutOptType};
    }
}

/// Production endpoint URLs.
pub mod urls {
    #[doc(inline)]
    pub use marketdata_core::urls::{
        API_VERSION, FUTOPT_WS, REST_BASE, REST_BASE_ROOT, STOCK_WS, WS_BASE_ROOT,
    };
}

// Items that must stay out of reach. Each block has to fail to compile.
/// ```compile_fail,E0432
/// use fugle_marketdata::models::Quote;
/// ```
/// ```compile_fail,E0432
/// use fugle_marketdata::Quote;
/// ```
/// ```compile_fail,E0432
/// use fugle_marketdata::testing::MockWsServer;
/// ```
/// ```compile_fail,E0432
/// use fugle_marketdata::AsyncRuntime;
/// ```
/// ```compile_fail,E0432
/// use fugle_marketdata::aio::AsyncRuntime;
/// ```
/// ```compile_fail,E0432
/// use fugle_marketdata::websocket::ReconnectionManager;
/// ```
/// ```compile_fail,E0432
/// use fugle_marketdata::websocket::SubscriptionManager;
/// ```
/// ```compile_fail,E0432
/// use fugle_marketdata::ReconnectConflictHandle;
/// ```
/// ```compile_fail,E0432
/// use fugle_marketdata::models::streaming::StreamMessage;
/// ```
/// ```compile_fail,E0432
/// use fugle_marketdata::parse_stream_message;
/// ```
/// ```compile_fail,E0432
/// use fugle_marketdata::tls::build_rustls_config;
/// ```
/// ```compile_fail,E0432
/// use fugle_marketdata::errors::MarketDataError;
/// ```
/// ```compile_fail,E0432
/// use fugle_marketdata::rest::params;
/// ```
/// ```compile_fail,E0432
/// use fugle_marketdata::rest::request;
/// ```
#[cfg(doctest)]
struct NotExported;
