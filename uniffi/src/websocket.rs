//! WebSocket client with foreign trait callbacks for UniFFI bindings
//!
//! This module provides a WebSocket client that delivers typed StreamMessage events
//! to foreign language consumers (C#, Go) via the WebSocketListener trait.
//!
//! # Architecture
//!
//! ```text
//! Foreign Code (C#/Go)                 Rust (UniFFI)
//! ┌─────────────────────┐              ┌─────────────────────┐
//! │ class MyListener    │              │ WebSocketClient     │
//! │   implements        │──callback────│   spawns message    │
//! │   IWebSocketListener│              │   forwarding task   │
//! │                     │              │                     │
//! │ OnMessage(msg) ◄────│──────────────│ stream reader       │
//! │ OnConnected()  ◄────│              │                     │
//! │ OnDisconnected()◄───│              │ CoreWebSocketClient │
//! │ OnError(err)   ◄────│              │  .stream_receiver() │
//! └─────────────────────┘              └─────────────────────┘
//! ```
//!
//! Lifecycle callbacks (`on_connected`, `on_authenticated`,
//! `on_unauthenticated`, `on_disconnected`, `on_reconnecting`,
//! `on_reconnect_failed`, `on_error`) are forwarded one-to-one from core's
//! `ConnectionEvent`s, so they inherit core's delivery guarantees; this
//! module never synthesizes them.
//!
//! # Thread Safety
//!
//! The `WebSocketListener` trait requires `Send + Sync` for thread-safe
//! callback invocation. Foreign implementations must be thread-safe.

use crate::errors::{ErrorInfo, MarketDataError};
use crate::models::StreamMessage;
use marketdata_core::aio::admission::{Admission, Delivered};
use marketdata_core::aio::connect_slot::{Attempt, ConnectSlot, GivenUp, Opening, Settled, SlotOwner, Stored};
use marketdata_core::aio::WebSocketClient as CoreWebSocketClient;
use marketdata_core::websocket::delivery::{Delivery, DeliveryReader};
use marketdata_core::websocket::{ConnectionEvent, StreamReceiver};
use marketdata_core::AuthRequest;
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Callback interface for WebSocket events
///
/// Foreign code (C#, Go) implements this trait to receive WebSocket events.
/// The implementation must be thread-safe (Send + Sync) as callbacks may be
/// invoked from background tokio tasks.
///
/// # Example (C#)
///
/// ```csharp
/// class MyListener : IWebSocketListener {
///     public void OnConnected() {
///         Console.WriteLine("Connected!");
///     }
///     public void OnAuthenticated(string? dataJson) {
///         Console.WriteLine("Authenticated");
///     }
///     public void OnUnauthenticated(string? dataJson) {
///         Console.WriteLine($"Rejected: {dataJson}");
///     }
///     public void OnDisconnected(bool willReconnect) {
///         Console.WriteLine($"Disconnected (will reconnect: {willReconnect})");
///     }
///     public void OnMessage(StreamMessage message) {
///         Console.WriteLine($"Got {message.Event} for {message.Symbol}");
///     }
///     public void OnError(ErrorInfo error) {
///         Console.WriteLine($"Error: {error.Message}");
///     }
/// }
/// ```
#[uniffi::export(with_foreign)]
pub trait WebSocketListener: Send + Sync {
    /// Called when the transport is established, before the server has
    /// answered the auth frame. Fires again on every successful reconnect.
    /// Wait for `on_authenticated` before treating the connection as usable.
    fn on_connected(&self);

    /// Called when the server accepts the credentials.
    ///
    /// `data_json` is the `data` member of the server's `authenticated`
    /// frame, still encoded as JSON, or `None` when the frame has none.
    fn on_authenticated(&self, data_json: Option<String>);

    /// Called when the server rejects the credentials: it answered the auth
    /// frame with an `error` of code 1000. On `connect()` the call also
    /// fails with an auth error; no `on_error` is emitted for the rejection.
    /// During an auto-reconnect, `on_reconnect_failed` follows at once: the
    /// same credentials would be rejected again, so the client stops and
    /// stays closed (#201). An auth-phase `error` with any other code (1011
    /// auth service unavailable, 1004 no auth request received) is not a
    /// rejection: it is reported to `on_error` (code 2001, or 2012 for the
    /// connection limit: 1003 with the message `Maximum number of
    /// connections reached`) and a reconnect goes on.
    ///
    /// `data_json` is the `data` member of the server's rejection frame
    /// (the server's message is under `message`), still encoded as JSON, or
    /// `None` when the frame has none.
    fn on_unauthenticated(&self, data_json: Option<String>);

    /// Called when the connection is closed, at most once per connection.
    ///
    /// `will_reconnect` is `true` when the client will try to reconnect
    /// (`on_reconnecting` follows unless `disconnect()` is called first) and
    /// `false` when this connection's lifecycle has ended.
    fn on_disconnected(&self, will_reconnect: bool);

    /// Called when a message is received
    fn on_message(&self, message: StreamMessage);

    /// Called when an error occurs
    ///
    /// Also carries one warning, code 3006 (`RECONNECT_CONFLICT`), at most
    /// once per client: `connect()` was called less than 30 seconds after
    /// `disconnect()` closed a connection that automatic reconnect had
    /// restored less than 30 seconds before, which is what code that also
    /// reconnects on its own does (#226, #242). It comes from that
    /// `connect()`, which goes ahead; the message says how to resolve it.
    fn on_error(&self, error: ErrorInfo);

    /// Called when a reconnection attempt starts
    fn on_reconnecting(&self, attempt: u32);

    /// Called when the reconnect gives up: all attempts are exhausted, or an
    /// attempt's credentials were rejected (`on_unauthenticated` precedes
    /// it, #201). Terminal: no further lifecycle callbacks follow for this
    /// connection.
    fn on_reconnect_failed(&self, attempts: u32);

    /// Called when messages were dropped because `on_message` fell behind:
    /// the client's message queue held `buffer` unread messages
    /// (`MessageOverflowRecord::DropNewest` drops new ones,
    /// `MessageOverflowRecord::DropOldest` the oldest unread ones), or unread
    /// messages waited longer than `max_age_ms`.
    ///
    /// `count` is the number dropped since the previous call. The first drop
    /// on a connection is reported at once, later ones at most once per
    /// second, and the rest before `on_disconnected`. Under `DropNewest` the
    /// call comes after the messages that were queued before the drop; when
    /// unread messages are dropped (`DropOldest`, `max_age_ms`) it comes in
    /// their place, so it is the next callback, and drops on the same
    /// connection made while it is still unread are added to its `count`.
    /// The connection's total is `WebSocketClient::messages_dropped_total()`.
    fn on_messages_dropped(&self, count: u64);
}

/// The credentials a WebSocket client authenticates with.
///
/// Exactly one must be non-empty; an empty or whitespace-only value counts
/// as not provided.
///
/// Its fields are secrets: do not log this record. `Debug` here redacts
/// them, but the generated types may not — a C# record's `ToString()` and
/// Go's `fmt` `%v` print every field.
// C++ users initialize the fields by name, in this order: add new ones at the end.
#[derive(Clone, uniffi::Record)]
pub struct CredentialsRecord {
    /// Fugle API key, sent as `apikey`
    pub api_key: Option<String>,
    /// OAuth bearer token, sent as `token`
    pub bearer_token: Option<String>,
    /// Fugle SDK token, sent as `sdkToken`
    pub sdk_token: Option<String>,
}

impl CredentialsRecord {
    /// Core's credential: `ConfigError` (1004) unless exactly one is set.
    pub(crate) fn into_auth(self) -> Result<marketdata_core::Auth, marketdata_core::MarketDataError> {
        marketdata_core::Auth::from_credentials(self.api_key, self.bearer_token, self.sdk_token)
    }
}

impl std::fmt::Debug for CredentialsRecord {
    /// Prints `Some(***)` for a set credential, like `AuthRequest`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        /// Prints `***` in place of a secret.
        struct Redacted;
        impl std::fmt::Debug for Redacted {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("***")
            }
        }
        let redact = |value: &Option<String>| value.as_ref().map(|_| Redacted);

        f.debug_struct("CredentialsRecord")
            .field("api_key", &redact(&self.api_key))
            .field("bearer_token", &redact(&self.bearer_token))
            .field("sdk_token", &redact(&self.sdk_token))
            .finish()
    }
}

/// Reconnection configuration record for FFI
///
/// Every field's zero value means "use default", so a zero-initialized
/// record (C++ `ReconnectConfigRecord{}`, a Go `ReconnectConfigRecord{}`
/// literal) is the full default: auto-reconnect on with the core delays
/// (#158, #161). Omitting the record gives the same result.
// C++ users initialize the fields by name, in this order: add new ones at the end.
#[derive(Debug, Clone, Default, uniffi::Record)]
pub struct ReconnectConfigRecord {
    /// Whether auto-reconnect is active; `false` turns it off. Unset (the
    /// zero value) takes the core default, which is on.
    #[uniffi(default = None)]
    pub enabled: Option<bool>,
    /// Maximum reconnection attempts; 0 means unlimited (the default)
    pub max_attempts: u32,
    /// Initial reconnection delay in milliseconds (default: 1000, min: 100)
    pub initial_delay_ms: u64,
    /// Maximum reconnection delay in milliseconds (default: 60000)
    pub max_delay_ms: u64,
}

impl ReconnectConfigRecord {
    /// Core's config, validated by core (#153): an `initial_delay_ms` below
    /// `MIN_INITIAL_DELAY_MS` or a `max_delay_ms` below `initial_delay_ms`
    /// is a `ConfigError` (1004), as in Node and Python.
    fn to_core(&self) -> Result<marketdata_core::ReconnectionConfig, marketdata_core::MarketDataError> {
        let default = marketdata_core::ReconnectionConfig::default();
        // 0 means "unset" across the FFI boundary, so it takes the default
        // *before* validation: a zero record must stay the full default
        // (#158, #161), not fail the delay floor.
        let ms_or = |ms: u64, fallback| {
            if ms > 0 { std::time::Duration::from_millis(ms) } else { fallback }
        };
        let mut config = marketdata_core::ReconnectionConfig::new(
            // 0 is both "unset" and "unlimited": the core default is unlimited.
            self.max_attempts,
            ms_or(self.initial_delay_ms, default.initial_delay),
            ms_or(self.max_delay_ms, default.max_delay),
        )?;
        // Validated even when disabled, like the other bindings, so a bad
        // value surfaces before auto-reconnect is switched on.
        config.enabled = self.enabled.unwrap_or(default.enabled);
        Ok(config)
    }
}

/// A reconnect record converted for a constructor that cannot fail: a
/// config error is kept and returned by `connect()`.
fn reconnect_or_deferred(
    record: Option<ReconnectConfigRecord>,
) -> Result<Option<marketdata_core::ReconnectionConfig>, String> {
    record.map(|r| r.to_core()).transpose().map_err(config_error_message)
}

/// Health check configuration record for FFI
///
/// Every field's zero value means "use default", so a zero-initialized
/// record (C++ `HealthCheckConfigRecord{}`, a Go `HealthCheckConfigRecord{}`
/// literal) is the full default: detection on, no probe, 35 s timeout
/// (#158, #161).
// C++ users initialize the fields by name, in this order: add new ones at the end.
#[derive(Debug, Clone, Default, uniffi::Record)]
pub struct HealthCheckConfigRecord {
    /// Whether liveness detection is active; `false` turns it off. Unset
    /// (the zero value) takes the core default, which is on.
    #[uniffi(default = None)]
    pub enabled: Option<bool>,
    /// Maximum allowed gap between inbound frames before declaring the
    /// connection dead, in milliseconds. Default 35000; floor 5000.
    /// Pass 0 to use the default. Does not apply when `probe_enabled` is
    /// true.
    pub heartbeat_timeout_ms: u64,
    /// Confirm a silent connection with a ping before declaring it dead
    /// (default: false). After `idle_probe_after_ms` of silence one ping is
    /// sent; if nothing arrives within `probe_timeout_ms` the connection is
    /// declared dead.
    #[uniffi(default = false)]
    pub probe_enabled: bool,
    /// Silence before the probe, in milliseconds. Default 30000 (the
    /// server's heartbeat period); floor 5000. Pass 0 to use the default.
    #[uniffi(default = 0)]
    pub idle_probe_after_ms: u64,
    /// Wait for any inbound frame after the probe, in milliseconds.
    /// Default 5000; floor 1000. Pass 0 to use the default.
    #[uniffi(default = 0)]
    pub probe_timeout_ms: u64,
}

impl HealthCheckConfigRecord {
    /// Core's config, validated by core: a value below its floor is a
    /// `ConfigError` (1004).
    fn to_core(&self) -> Result<marketdata_core::HealthCheckConfig, marketdata_core::MarketDataError> {
        // 0 means "unset" across the FFI boundary — there is no Option<u64>
        // that reads naturally in C#/Go/Java, so fall back to the default.
        // A bool has no spare value to mean "unset", so `enabled` is an
        // Option instead.
        let ms = |ms: u64| (ms > 0).then(|| std::time::Duration::from_millis(ms));
        let enabled = self
            .enabled
            .unwrap_or_else(|| marketdata_core::HealthCheckConfig::default().enabled);
        marketdata_core::HealthCheckConfig::from_parts(
            enabled,
            ms(self.heartbeat_timeout_ms),
            self.probe_enabled,
            ms(self.idle_probe_after_ms),
            ms(self.probe_timeout_ms),
        )
    }
}

/// A health check record converted for a constructor that cannot fail: a
/// config error is kept and returned by `connect()`.
fn health_check_or_deferred(
    record: Option<HealthCheckConfigRecord>,
) -> Result<Option<marketdata_core::HealthCheckConfig>, String> {
    record.map(|r| r.to_core()).transpose().map_err(config_error_message)
}

/// The message a deferred config error is re-raised with by `connect()`,
/// without a doubled "Configuration error:" prefix.
fn config_error_message(e: marketdata_core::MarketDataError) -> String {
    match e {
        marketdata_core::MarketDataError::ConfigError(message) => message,
        other => other.to_string(),
    }
}

/// What the client does with an inbound message while its queue already
/// holds `buffer` unread messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum MessageOverflowRecord {
    /// Drop new messages and report them through `on_messages_dropped`.
    DropNewest,
    /// Never drop: the queue grows while `on_message` lags.
    Unbounded,
    /// Drop the oldest unread message to make room for each new one, and
    /// report them through `on_messages_dropped`. Events are never dropped
    /// this way.
    DropOldest,
}

/// Message queue configuration record for FFI
///
/// `buffer` is 0 for the default (4096); `max_age_ms` is 0 for no age limit.
// C++ users initialize the fields by name, in this order: add new ones at the end.
#[derive(Debug, Clone, uniffi::Record)]
pub struct MessageQueueConfigRecord {
    /// What happens while `buffer` messages are unread
    pub overflow: MessageOverflowRecord,
    /// Unread messages held (default 4096; 0 means default)
    pub buffer: u32,
    /// Unread messages that have waited longer than this many milliseconds
    /// are dropped when the next message arrives, whatever `overflow` is
    /// (0: no limit). Bindings validate their own setting and pass 0 only
    /// when it is unset.
    pub max_age_ms: u64,
}

impl MessageQueueConfigRecord {
    fn apply(&self, config: &mut marketdata_core::ConnectionConfig) {
        config.message_overflow = match self.overflow {
            MessageOverflowRecord::DropNewest => marketdata_core::MessageOverflow::DropNewest,
            MessageOverflowRecord::Unbounded => marketdata_core::MessageOverflow::Unbounded,
            MessageOverflowRecord::DropOldest => marketdata_core::MessageOverflow::DropOldest,
        };
        config.message_max_age =
            (self.max_age_ms > 0).then(|| std::time::Duration::from_millis(self.max_age_ms));
        config.message_buffer = if self.buffer > 0 {
            self.buffer as usize
        } else {
            marketdata_core::websocket::DEFAULT_MESSAGE_BUFFER
        };
    }
}

/// Connection configuration record for FFI: the timeouts of the connection
/// itself (#199).
///
/// Every field's zero value means "use default", so a zero-initialized
/// record (C++ `ConnectionConfigRecord{}`, a Go `ConnectionConfigRecord{}`
/// literal) is the full default. Omitting the record gives the same result.
// C++ users initialize the fields by name, in this order: add new ones at the end.
#[derive(Debug, Clone, Default, uniffi::Record)]
pub struct ConnectionConfigRecord {
    /// How long the auth handshake may take once the WebSocket is open, in
    /// milliseconds: from the auth frame being sent until the server's
    /// verdict. Default 10000. Pass 0 to use the default. Applies to the
    /// first `connect()` and to every reconnect; elapsing it fails the
    /// attempt with a `TimeoutError` (3001). The server itself allows 60 s.
    #[uniffi(default = 0)]
    pub auth_timeout_ms: u64,
}

impl ConnectionConfigRecord {
    fn apply(&self, config: &mut marketdata_core::ConnectionConfig) {
        // 0 means "unset" across the FFI boundary, so it keeps the core
        // default; any other value is valid (there is no floor).
        if self.auth_timeout_ms > 0 {
            config.auth_timeout = std::time::Duration::from_millis(self.auth_timeout_ms);
        }
    }
}

/// Who closed the connection, in a [`DisconnectInfo`] (#293).
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum DisconnectIntent {
    /// Your `disconnect()`.
    Client,
    /// The server's Close frame, whatever its code.
    Server,
    /// Transport error, EOF without a Close frame, or heartbeat timeout.
    Network,
}

impl From<marketdata_core::websocket::DisconnectIntent> for DisconnectIntent {
    fn from(intent: marketdata_core::websocket::DisconnectIntent) -> Self {
        match intent {
            marketdata_core::websocket::DisconnectIntent::Client => Self::Client,
            marketdata_core::websocket::DisconnectIntent::Server => Self::Server,
            marketdata_core::websocket::DisconnectIntent::Network => Self::Network,
            // An intent added later: claim neither side closed it on purpose.
            _ => Self::Network,
        }
    }
}

/// The last disconnect of a client: who closed the connection and whether a
/// reconnect follows. Read it with `WebSocketClient::last_disconnect()`
/// (#293).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DisconnectInfo {
    /// WebSocket close code, or none when the connection ended without one
    /// (transport error, EOF, heartbeat timeout, or a server Close frame
    /// without a code).
    pub code: Option<u16>,
    /// Close reason (may be empty).
    pub reason: String,
    /// Who closed the connection.
    pub intent: DisconnectIntent,
    /// The `will_reconnect` of the matching `on_disconnected`: true if a
    /// reconnect follows (unless `disconnect()` is called first), false if
    /// this connection is over.
    pub will_reconnect: bool,
}

/// The last [`DisconnectInfo`], written by the stream reader before
/// `on_disconnected` and read by `last_disconnect()` from any thread.
type LastDisconnect = Arc<std::sync::Mutex<Option<DisconnectInfo>>>;

/// Endpoint type for WebSocket connection
#[derive(Debug, Clone, Copy, uniffi::Enum)]
pub enum WebSocketEndpoint {
    /// Stock market data endpoint
    Stock,
    /// Futures and options market data endpoint
    FutOpt,
}

/// Per-product streaming version selection.
///
/// UniFFI has no way to express core's one-enum-per-product typing across
/// C#/Go/Java/C++ at once, so this carries optional strings and validates
/// them — the same shape the official SDK's version map has.
// C++ users initialize the fields by name, in this order: add new ones at the end.
#[derive(uniffi::Record, Clone, Debug, Default)]
pub struct StreamingVersionRecord {
    /// Stock streaming version. Only "v1.0" is served. None means latest.
    pub stock: Option<String>,
    /// FutOpt streaming version: "v1.0" or "v1.1". None means latest (v1.1).
    ///
    /// v1.1 adds trial-matching (試撮) frames on trades / books — check the
    /// frame's `isTrial` before acting on a price.
    pub futopt: Option<String>,
}

/// Words a `base_url` rejection. C#, Go, Java and C++ share this message and
/// each spell the options differently (`BaseUrl`, `WithBaseUrl`, `baseUrl`),
/// so it keeps the record's field name and names the version option's
/// fields rather than one language's syntax or the Rust builder call (#316).
/// REST ignores `version_hint`.
pub(crate) const BASE_URL_WORDING: marketdata_core::urls::BaseUrlWording<'static> =
    marketdata_core::urls::BaseUrlWording {
        option: "base_url",
        version_hint: "The version comes from the streaming version option (its stock / futopt fields).",
    };

impl StreamingVersionRecord {
    fn resolve(
        &self,
    ) -> Result<
        (
            marketdata_core::websocket::StockVersion,
            marketdata_core::websocket::FutOptVersion,
        ),
        MarketDataError,
    > {
        use marketdata_core::websocket::{FutOptVersion, StockVersion};

        let stock = match self.stock.as_deref() {
            None => StockVersion::default(),
            Some("v1.0") => StockVersion::V1_0,
            Some(other) => {
                return Err(crate::errors::config_error(format!(
                    "stock streaming does not support {other} (supported: v1.0). \
                     Leave it unset to use v1.0."
                )))
            }
        };
        let futopt = match self.futopt.as_deref() {
            None => FutOptVersion::default(),
            Some("v1.0") => FutOptVersion::V1_0,
            Some("v1.1") => FutOptVersion::V1_1,
            Some(other) => {
                return Err(crate::errors::config_error(format!(
                    "futopt streaming does not support {other} (supported: v1.0, v1.1). \
                     Leave it unset to use v1.1."
                )))
            }
        };
        Ok((stock, futopt))
    }
}

/// WebSocket client for real-time market data streaming
///
/// Wraps the core WebSocketClient and forwards messages to the provided
/// WebSocketListener implementation via a background task.
#[derive(uniffi::Object)]
pub struct WebSocketClient {
    /// Never reused, unlike the client's address: what [`READER_OF`] holds on
    /// its stream reader threads.
    id: u64,
    /// The connection, and what `connect()` / `disconnect()` hand over to
    /// each other (#126, #121).
    slot: ConnectSlot<Readers>,
    listener: Arc<dyn WebSocketListener>,
    /// The constructor's credential, which builds the endpoint config. The
    /// one sent in the auth frame, in the field of its kind (#91), is the
    /// `credentials` handle's once it holds one.
    auth: AuthRequest,
    /// What each core client this one builds authenticates with, for
    /// `set_credentials()` to change between and during connections (#322).
    /// `None` while the constructor's credential is invalid: `connect()` then
    /// fails with `ConfigError`, so no connection can miss a later handle.
    credentials: std::sync::Mutex<Option<marketdata_core::CredentialsHandle>>,
    base_url: Option<String>,
    version: StreamingVersionRecord,
    endpoint: WebSocketEndpoint,
    /// Core's connection state of the current or last connection, read by
    /// `is_connected()` and `is_closed()`; outlives the core client, which
    /// `disconnect()` drops.
    state: std::sync::Mutex<Option<marketdata_core::ConnectionStateHandle>>,
    /// Reconnect config, or the message of the `ConfigError` its record
    /// raised in a constructor that cannot fail; `connect()` returns it.
    reconnect_config: Result<Option<marketdata_core::ReconnectionConfig>, String>,
    /// Health check config, likewise.
    health_check_config: Result<Option<marketdata_core::HealthCheckConfig>, String>,
    tls_config: Option<marketdata_core::TlsConfig>,
    message_queue: Option<MessageQueueConfigRecord>,
    connection_config: Option<ConnectionConfigRecord>,
    /// Dropped-message count of the current or last connection; outlives the
    /// core client, which `disconnect()` drops.
    messages_dropped: std::sync::Mutex<Option<marketdata_core::MessagesDroppedHandle>>,
    /// The last disconnect of any of this client's connections; never
    /// cleared, so it outlives `disconnect()` and a reconnect (#293).
    last_disconnect: LastDisconnect,
    /// Throttles the reports of failed listener calls (#83) across the
    /// client's connections, like the Node, Python, C# and Java bindings.
    callback_failures: CallbackFailures,
    /// Carries a close made soon after an automatic reconnect to the next
    /// `connect()`, whose core client is a new one, for the 3006 warning;
    /// core gives it once per handle (#226, #242).
    reconnect_conflict: marketdata_core::ReconnectConflictHandle,
    /// Tokio runtime for sync wrappers (C++ feature). Kept alive for background tasks.
    ///
    /// A call clones it out rather than hold the lock while it waits (#465).
    /// Whoever drops the last clone shuts the runtime down, which must not
    /// happen on one of its own workers: give no task a clone, or this client.
    #[cfg(feature = "cpp")]
    sync_runtime: std::sync::Mutex<Option<Arc<tokio::runtime::Runtime>>>,
}

/// The [`WebSocketClient::id`] of the next client. 0 is no client.
static NEXT_CLIENT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

thread_local! {
    /// On a stream reader thread, the id of the client it serves: every
    /// listener method runs on one.
    static READER_OF: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Sets [`READER_OF`] until dropped.
struct Serving;

impl Serving {
    fn new(client_id: u64) -> Self {
        READER_OF.set(client_id);
        Self
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        READER_OF.set(0);
    }
}

impl WebSocketClient {
    /// Create a new WebSocket client (internal constructor)
    fn new_internal(
        auth: AuthRequest,
        listener: Arc<dyn WebSocketListener>,
        endpoint: WebSocketEndpoint,
        reconnect_config: Result<Option<marketdata_core::ReconnectionConfig>, String>,
        health_check_config: Result<Option<marketdata_core::HealthCheckConfig>, String>,
        base_url: Option<String>,
        tls_config: Option<marketdata_core::TlsConfig>,
        version: StreamingVersionRecord,
        message_queue: Option<MessageQueueConfigRecord>,
        connection_config: Option<ConnectionConfigRecord>,
    ) -> Arc<Self> {
        Arc::new(Self {
            id: NEXT_CLIENT_ID.fetch_add(1, Ordering::Relaxed),
            slot: ConnectSlot::new(Readers::default()),
            listener,
            credentials: std::sync::Mutex::new(marketdata_core::CredentialsHandle::new(auth.clone()).ok()),
            auth,
            base_url,
            version,
            endpoint,
            state: std::sync::Mutex::new(None),
            reconnect_config,
            health_check_config,
            tls_config,
            message_queue,
            connection_config,
            messages_dropped: std::sync::Mutex::new(None),
            last_disconnect: LastDisconnect::default(),
            callback_failures: CallbackFailures::default(),
            reconnect_conflict: marketdata_core::ReconnectConflictHandle::default(),
            #[cfg(feature = "cpp")]
            sync_runtime: std::sync::Mutex::new(None),
        })
    }
}

#[uniffi::export]
impl WebSocketClient {
    /// Create a new WebSocket client for stock market data
    ///
    /// # Arguments
    /// * `api_key` - Fugle API key for authentication
    /// * `listener` - Callback interface for receiving WebSocket events
    #[uniffi::constructor]
    pub fn new(api_key: String, listener: Arc<dyn WebSocketListener>) -> Arc<Self> {
        Self::new_internal(AuthRequest::with_api_key(api_key), listener, WebSocketEndpoint::Stock, Ok(None), Ok(None), None, None, Default::default(), None, None)
    }

    /// Create a new WebSocket client for a specific endpoint
    ///
    /// # Arguments
    /// * `api_key` - Fugle API key for authentication
    /// * `listener` - Callback interface for receiving WebSocket events
    /// * `endpoint` - The market data endpoint (Stock or FutOpt)
    #[uniffi::constructor]
    pub fn new_with_endpoint(
        api_key: String,
        listener: Arc<dyn WebSocketListener>,
        endpoint: WebSocketEndpoint,
    ) -> Arc<Self> {
        Self::new_internal(AuthRequest::with_api_key(api_key), listener, endpoint, Ok(None), Ok(None), None, None, Default::default(), None, None)
    }

    /// Create a new WebSocket client with full configuration
    ///
    /// # Arguments
    /// * `api_key` - Fugle API key for authentication
    /// * `listener` - Callback interface for receiving WebSocket events
    /// * `endpoint` - The market data endpoint (Stock or FutOpt)
    /// * `reconnect_config` - Optional reconnection configuration
    /// * `health_check_config` - Optional health check configuration
    #[uniffi::constructor]
    pub fn new_with_config(
        api_key: String,
        listener: Arc<dyn WebSocketListener>,
        endpoint: WebSocketEndpoint,
        reconnect_config: Option<ReconnectConfigRecord>,
        health_check_config: Option<HealthCheckConfigRecord>,
    ) -> Arc<Self> {
        Self::new_internal(
            AuthRequest::with_api_key(api_key),
            listener,
            endpoint,
            reconnect_or_deferred(reconnect_config),
            health_check_or_deferred(health_check_config),
            None,
            None,
            Default::default(),
            None,
            None,
        )
    }

    /// Create a new WebSocket client with full configuration including custom base URL
    #[uniffi::constructor]
    pub fn new_with_url(
        api_key: String,
        listener: Arc<dyn WebSocketListener>,
        endpoint: WebSocketEndpoint,
        base_url: String,
        reconnect_config: Option<ReconnectConfigRecord>,
        health_check_config: Option<HealthCheckConfigRecord>,
    ) -> Arc<Self> {
        Self::new_internal(
            AuthRequest::with_api_key(api_key),
            listener,
            endpoint,
            reconnect_or_deferred(reconnect_config),
            health_check_or_deferred(health_check_config),
            Some(base_url),
            None,
            Default::default(),
            None,
            None,
        )
    }

    /// Create a new WebSocket client with full configuration including TLS.
    ///
    /// All optional parameters can be None to use defaults. This is the
    /// TLS-aware variant of `new_with_url` — use this when you need to
    /// pin a custom CA or disable cert verification.
    ///
    /// # Arguments
    /// * `api_key` - Fugle API key for authentication
    /// * `listener` - Callback interface for receiving WebSocket events
    /// * `endpoint` - The market data endpoint (Stock or FutOpt)
    /// * `base_url` - Optional base URL override
    /// * `reconnect_config` - Optional reconnection configuration
    /// * `health_check_config` - Optional health check configuration
    /// * `tls` - Optional TLS customization (custom CA or accept_invalid_certs)
    #[uniffi::constructor]
    pub fn new_with_full_config(
        api_key: String,
        listener: Arc<dyn WebSocketListener>,
        endpoint: WebSocketEndpoint,
        base_url: Option<String>,
        reconnect_config: Option<ReconnectConfigRecord>,
        health_check_config: Option<HealthCheckConfigRecord>,
        tls: Option<crate::tls::TlsConfigRecord>,
        version: Option<StreamingVersionRecord>,
    ) -> Arc<Self> {
        Self::new_internal(
            AuthRequest::with_api_key(api_key),
            listener,
            endpoint,
            reconnect_or_deferred(reconnect_config),
            health_check_or_deferred(health_check_config),
            base_url,
            tls.map(|t| t.to_core()),
            version.unwrap_or_default(),
            None,
            None,
        )
    }

    /// Create a new WebSocket client with full configuration plus the
    /// message queue and connection settings.
    ///
    /// Same as `new_with_full_config`, with `message_queue` choosing what
    /// happens while `on_message` falls behind (None for the defaults:
    /// `DropNewest`, 4096 messages) and `connection` setting the
    /// connection's own timeouts (None for the defaults: 10 s auth
    /// timeout).
    ///
    /// # Arguments
    /// * `api_key` - Fugle API key for authentication
    /// * `listener` - Callback interface for receiving WebSocket events
    /// * `endpoint` - The market data endpoint (Stock or FutOpt)
    /// * `base_url` - Optional base URL override
    /// * `reconnect_config` - Optional reconnection configuration
    /// * `health_check_config` - Optional health check configuration
    /// * `tls` - Optional TLS customization (custom CA or accept_invalid_certs)
    /// * `version` - Optional per-product streaming version
    /// * `message_queue` - Optional message queue configuration
    /// * `connection` - Optional connection configuration (auth timeout)
    #[uniffi::constructor]
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_options(
        api_key: String,
        listener: Arc<dyn WebSocketListener>,
        endpoint: WebSocketEndpoint,
        base_url: Option<String>,
        reconnect_config: Option<ReconnectConfigRecord>,
        health_check_config: Option<HealthCheckConfigRecord>,
        tls: Option<crate::tls::TlsConfigRecord>,
        version: Option<StreamingVersionRecord>,
        message_queue: Option<MessageQueueConfigRecord>,
        connection: Option<ConnectionConfigRecord>,
    ) -> Arc<Self> {
        Self::new_internal(
            AuthRequest::with_api_key(api_key),
            listener,
            endpoint,
            reconnect_or_deferred(reconnect_config),
            health_check_or_deferred(health_check_config),
            base_url,
            tls.map(|t| t.to_core()),
            version.unwrap_or_default(),
            message_queue,
            connection,
        )
    }

    /// Create a new WebSocket client from whichever credential was given.
    ///
    /// Takes the same three credentials as the REST client: exactly one must
    /// be non-empty (an empty or whitespace-only value counts as not
    /// provided), otherwise this returns a `ConfigError` (code 1004). The
    /// auth frame then carries it as `apikey`, `token` or `sdkToken`.
    /// The other arguments are those of `new_with_options`.
    ///
    /// The credentials are one record rather than three arguments: with three
    /// more buffers than `new_with_options` the Java binding (JNA) passed
    /// garbage to Rust on macOS arm64.
    #[uniffi::constructor]
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_credentials(
        credentials: CredentialsRecord,
        listener: Arc<dyn WebSocketListener>,
        endpoint: WebSocketEndpoint,
        base_url: Option<String>,
        reconnect_config: Option<ReconnectConfigRecord>,
        health_check_config: Option<HealthCheckConfigRecord>,
        tls: Option<crate::tls::TlsConfigRecord>,
        version: Option<StreamingVersionRecord>,
        message_queue: Option<MessageQueueConfigRecord>,
        connection: Option<ConnectionConfigRecord>,
    ) -> Result<Arc<Self>, MarketDataError> {
        let auth = credentials.into_auth()?;
        let reconnect_config = reconnect_config.map(|c| c.to_core()).transpose()?;
        let health_check_config = health_check_config.map(|c| c.to_core()).transpose()?;
        Ok(Self::new_internal(
            AuthRequest::from(auth),
            listener,
            endpoint,
            Ok(reconnect_config),
            Ok(health_check_config),
            base_url,
            tls.map(|t| t.to_core()),
            version.unwrap_or_default(),
            message_queue,
            connection,
        ))
    }

    /// Replace the credential this client authenticates with from its next
    /// connection attempt on: the next `connect()` or automatic reconnect
    /// (#322). Any of the three kinds may replace any other. A connection
    /// already authenticated is not authenticated again: the server takes
    /// one auth frame per connection, so call it before a token expires.
    /// Rejected credentials still end automatic reconnection; set a new
    /// credential, then call `connect()` again.
    ///
    /// Exactly one credential must be non-empty, as in
    /// `new_with_credentials`; otherwise this returns a `ConfigError` (code
    /// 1004) and the current credential is kept.
    pub fn set_credentials(&self, credentials: CredentialsRecord) -> Result<(), MarketDataError> {
        let auth = credentials.into_auth()?;
        let mut slot = lock_credentials(&self.credentials);
        match slot.as_ref() {
            Some(handle) => handle.set(auth)?,
            None => *slot = Some(marketdata_core::CredentialsHandle::new(AuthRequest::from(auth))?),
        }
        Ok(())
    }

    /// Messages dropped because `on_message` fell behind: the message queue
    /// held `buffer` unread messages (`MessageOverflowRecord::DropNewest`
    /// drops new ones, `MessageOverflowRecord::DropOldest` the oldest unread
    /// ones), or unread messages waited longer than `max_age_ms`.
    ///
    /// Counted from the start of the current connection (every `connect()` or
    /// reconnect restarts it); after `disconnect()` it still reads the last
    /// connection's count. 0 before the first `connect()`.
    pub fn messages_dropped_total(&self) -> u64 {
        self.messages_dropped
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .map_or(0, |handle| handle.total())
    }

    /// The last disconnect: who closed the connection and whether a
    /// reconnect follows. None before the first one (#293).
    ///
    /// Set before `on_disconnected` is called, so a listener reads the
    /// disconnect it is handling. Never cleared: `connect()`, a reconnect and
    /// `disconnect()` returning keep it, so it is a record of the last
    /// disconnect, not the connection state — ask `is_connected()` for that.
    /// A reconnect given up (`on_reconnect_failed`) leaves it at the drop
    /// that started the reconnect. Should two connections overlap (a
    /// `disconnect()` from a listener, then `connect()` from another thread
    /// before that listener returns), it is the disconnect handed to
    /// `on_disconnected` last.
    pub fn last_disconnect(&self) -> Option<DisconnectInfo> {
        self.last_disconnect
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// The endpoint this client connects to, e.g.
    /// `wss://api.fugle.tw/marketdata/v1.0/stock/streaming`: `base_url` (host
    /// and path prefix), the version segment picked by `version`, then the
    /// product path. Readable before `connect()`.
    ///
    /// Returns the `ConfigError` (code 1004) `connect()` would, when
    /// `base_url` or `version` is invalid.
    pub fn url(&self) -> Result<String, MarketDataError> {
        Ok(self.endpoint_config()?.url)
    }

    /// Check if the client is currently connected
    ///
    /// Reads core's connection state, so it is false while reconnecting and
    /// right after the connection drops, without waiting for the event thread.
    pub fn is_connected(&self) -> bool {
        self.state_handle().is_some_and(|state| state.is_connected())
    }

    /// Check if the connection has ended
    ///
    /// Reads core's connection state: true after `disconnect()`, and after
    /// the server closes the connection when no reconnect follows (disabled
    /// or attempts exhausted). False while reconnecting and before the first
    /// `connect()`.
    pub fn is_closed(&self) -> bool {
        match self.state_handle() {
            Some(state) => state.is_closed(),
            // Never connected, or a `disconnect()` ended the last `connect()`
            // before it made a connection.
            None => self.slot.closed(),
        }
    }
}

#[cfg(not(feature = "cpp"))]
#[uniffi::export(async_runtime = "tokio")]
impl WebSocketClient {
    /// Connect to the WebSocket server and authenticate.
    ///
    /// Refused with code 2011 (`ALREADY_CONNECTED`) while connected or while
    /// another `connect()` is in progress.
    ///
    /// During an automatic reconnect it opens no connection of its own: it
    /// waits for that reconnect and returns once the connection is back and
    /// the subscriptions are re-sent, so a `subscribe()` afterwards follows
    /// them. The wait fails with 2010 (`ClientClosed`) if `disconnect()` is
    /// called, 3005 (`RECONNECT_FAILED`) if the reconnect runs out of
    /// attempts, and `AuthError` (2002) if its credentials are rejected.
    /// Called from a listener method, it holds up the listener until the
    /// reconnect ends.
    pub async fn connect(&self) -> Result<(), MarketDataError> {
        self.connect_impl().await
    }

    /// Subscribe to a channel for one or more symbols.
    ///
    /// One symbol is sent as `symbol`, several as `symbols` in one frame;
    /// each symbol is its own subscription afterwards. An empty list is
    /// 1005 `INVALID_PARAMETER`.
    ///
    /// `opts` selects the session: `intraday_odd_lot` is Stock only and
    /// `after_hours` is FutOpt only; setting either on the other endpoint,
    /// to any value, is 1005 `INVALID_PARAMETER`.
    #[uniffi::method(default(opts = None))]
    pub async fn subscribe(
        &self,
        channel: String,
        symbols: Vec<String>,
        opts: Option<SubscribeOptions>,
    ) -> Result<(), MarketDataError> {
        let sub = self.subscription(&channel, symbols, opts)?;
        self.subscribe_impl(sub).await
    }

    /// Unsubscribe from a channel for one or more symbols.
    ///
    /// Pass the same options as the `subscribe` call: an odd-lot or
    /// after-hours subscription is a separate subscription from the regular
    /// one.
    #[uniffi::method(default(opts = None))]
    pub async fn unsubscribe(
        &self,
        channel: String,
        symbols: Vec<String>,
        opts: Option<SubscribeOptions>,
    ) -> Result<(), MarketDataError> {
        let sub = self.subscription(&channel, symbols, opts)?;
        self.unsubscribe_impl(sub).await
    }

    /// Unsubscribe by the ids the server issued in its `subscribed` messages.
    ///
    /// Removes the subscriptions those ids name, so a reconnect does not
    /// restore them. An empty list is 1005 `INVALID_PARAMETER`.
    pub async fn unsubscribe_ids(&self, ids: Vec<String>) -> Result<(), MarketDataError> {
        let ids = non_empty_ids(ids)?;
        self.unsubscribe_ids_impl(ids).await
    }

    pub async fn ping(&self, state: Option<String>) -> Result<(), MarketDataError> {
        self.ping_impl(state).await
    }

    /// Measure the round trip to the server: send a ping, wait for its pong,
    /// and return the time between the two in milliseconds.
    ///
    /// Unlike `ping()` (fire and forget, pong delivered to `on_message`),
    /// this waits for the answer, and its pong is not delivered. Works
    /// whether or not `probe_enabled` is set, and sends nothing in the
    /// background. `timeout_ms` defaults to 5000 when `None`.
    ///
    /// Errors: `ClientClosed` (2010) when not connected, `ConnectionError`
    /// (2001) when the connection closes before the pong, `TimeoutError`
    /// (3001) when no pong arrives within `timeout_ms`, and
    /// `InvalidParameter` (1005) for a `timeout_ms` of 0.
    pub async fn measure_latency(&self, timeout_ms: Option<u64>) -> Result<f64, MarketDataError> {
        self.measure_latency_impl(timeout_ms).await
    }

    pub async fn query_subscriptions(&self) -> Result<(), MarketDataError> {
        self.query_subscriptions_impl().await
    }

    /// Disconnect, returning once the listener has handled the connection's
    /// remaining events, `on_disconnected` included.
    ///
    /// There is no timeout on that wait: a listener method that blocks keeps
    /// `disconnect()` waiting for as long as it does.
    ///
    /// Called from a listener method, it returns without that wait: those
    /// events are delivered on the thread running the method, after it
    /// returns.
    pub async fn disconnect(&self) {
        self.disconnect_impl().await
    }
}

impl WebSocketClient {
    /// Connect to the WebSocket server (implementation); see `connect`.
    /// `connect_sync` needs the path, so the C++ build has no other caller.
    #[cfg(any(not(feature = "cpp"), test))]
    async fn connect_impl(&self) -> Result<(), MarketDataError> {
        // Before the first await: a `disconnect()` from here on ends this
        // connect (#451).
        self.connect_with_path(self.slot.begin()).await.1.map(drop)
    }

    /// [`connect_impl`](Self::connect_impl), and whether it opened a
    /// connection of its own.
    ///
    /// Decided by core's `Attempt::admit()` before anything of the stored connection
    /// is replaced (#119, #230): none stored, or a closed one, opens a new
    /// connection; one the listener was last handed as up is refused with
    /// 2011; any other is reconnecting, and this waits on core's
    /// `wait_connected()` without keeping others out (#268), so any
    /// number of calls wait together, as on core's client. Not core's
    /// `is_active()`: between reconnect attempts the state is `Disconnected`,
    /// and a connect let through there would leave the old reconnect loop
    /// running beside a new connection.
    ///
    /// A wait that ends with nothing left to wait for — the client closed
    /// without the reconnect giving up, or core has no reconnect under way
    /// (`ConnectionError`) — is followed by a new connection in
    /// place of that one. Unless a `disconnect()` has run since this was
    /// called: then it is 2010, as for a connect under way (#451).
    ///
    /// The `Ok` of an opened connection carries what holds its
    /// `on_authenticated` back, for the caller to drop once the listener may
    /// use the connection (#405).
    async fn connect_with_path(
        &self,
        attempt: Attempt<Readers>,
    ) -> (ConnectPath, Result<Option<Opened>, MarketDataError>) {
        use marketdata_core::MarketDataError as CoreError;
        // Read before the first await, as in `disconnect_impl`.
        let in_listener = self.in_listener_method();
        match attempt.admit().await {
            Ok(Admission::Open(opening)) => {
                let result = self.open_connection(opening, in_listener).await;
                (ConnectPath::Opened, result.map(Some))
            }
            Ok(Admission::Joined) => (ConnectPath::Joined, Ok(None)),
            Err(e @ CoreError::AlreadyConnected) => (ConnectPath::Refused, Err(e.into())),
            // What the wait on the reconnect ended in, or a `disconnect()`.
            Err(e) => {
                // The state of a connect that failed before this one would
                // hide that the client was disconnected.
                self.slot.if_closed(|| *lock_state(&self.state) = None);
                (ConnectPath::Joined, Err(e.into()))
            }
        }
    }

    /// Core's connection config for this client's endpoint, before the
    /// client's own settings are applied; `connect()` and `url()` share it.
    fn endpoint_config(&self) -> Result<marketdata_core::ConnectionConfig, MarketDataError> {
        // Resolve the endpoint through core's factory so `base_url` semantics
        // and the per-product version live in one place. Before 0.8.0 this
        // hand-rolled `format!("{base}/stock/streaming")`, which is how the
        // version segment ended up being the caller's problem.
        let (stock_version, futopt_version) = self.version.resolve()?;
        let product = match self.endpoint {
            WebSocketEndpoint::Stock => marketdata_core::websocket::StreamProduct::Stock,
            WebSocketEndpoint::FutOpt => marketdata_core::websocket::StreamProduct::FutOpt,
        };
        Ok(marketdata_core::websocket::stream_config_worded(
            &self.auth,
            self.base_url.as_deref(),
            product,
            stock_version,
            futopt_version,
            BASE_URL_WORDING,
        )?)
    }

    /// Open, authenticate and store a new connection, for a `connect()` that
    /// was let in; `in_listener` is
    /// [`in_listener_method`](Self::in_listener_method) as it was called.
    async fn open_connection(
        &self,
        opening: Opening<Readers>,
        in_listener: bool,
    ) -> Result<Opened, MarketDataError> {
        let mut config = self.endpoint_config()?;
        // Apply TLS customization if provided (custom CA / accept_invalid_certs).
        if let Some(ref tls) = self.tls_config {
            config.tls = tls.clone();
        }
        if let Some(ref message_queue) = self.message_queue {
            message_queue.apply(&mut config);
        }
        if let Some(ref connection) = self.connection_config {
            connection.apply(&mut config);
        }

        let reconnect_config = self
            .reconnect_config
            .clone()
            .map_err(marketdata_core::MarketDataError::ConfigError)?;
        let health_check_config = self
            .health_check_config
            .clone()
            .map_err(marketdata_core::MarketDataError::ConfigError)?;
        // Create core WebSocket client with optional reconnection/health-check config
        let core_ws = if let (Some(rc), Some(hc)) = (&reconnect_config, &health_check_config) {
            CoreWebSocketClient::with_full_config(config, rc.clone(), hc.clone())
        } else if let Some(rc) = &reconnect_config {
            CoreWebSocketClient::with_full_config(
                config,
                rc.clone(),
                marketdata_core::HealthCheckConfig::default(),
            )
        } else if let Some(hc) = &health_check_config {
            CoreWebSocketClient::with_full_config(
                config,
                marketdata_core::ReconnectionConfig::default(),
                hc.clone(),
            )
        } else {
            CoreWebSocketClient::new(config)
        };

        #[cfg(test)]
        run_before_handshake();
        opening.publish(|| {
            *self
                .messages_dropped
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(core_ws.messages_dropped_handle());
            *lock_state(&self.state) = Some(core_ws.state_handle());
        });
        let core_ws = Arc::new(core_ws);
        // Before connect(): it warns about the previous connection's close.
        core_ws.use_reconnect_conflict_handle(&self.reconnect_conflict);
        if let Some(credentials) = lock_credentials(&self.credentials).as_ref() {
            core_ws.use_credentials_handle(credentials);
        }

        // Forward core's stream: messages and lifecycle events in the order
        // core produced them (#68). The thread starts before `connect()` so
        // events of a failed attempt (`Unauthenticated`, `Error`) are still
        // delivered.
        // Its own `stopping` per connection, so a reader still draining a
        // previous connection never sees a later connection's flag.
        let stopping = Arc::new(AtomicBool::new(false));
        let (release_authenticated, released) = std::sync::mpsc::channel();
        let kept = KeptClient::default();
        let reader = spawn_stream_reader(
            self.id,
            core_ws.stream_receiver(),
            Arc::clone(&self.listener),
            Arc::clone(&stopping),
            opening.delivered(),
            Arc::clone(&self.callback_failures),
            Arc::clone(&self.last_disconnect),
            released,
            kept.clone(),
        );
        // From here a `disconnect()` gets the client to abort (#411). One
        // since the `connect()` was called found none (#451).
        let Ok(handshake) = opening.handshake(Arc::clone(&core_ws), reader.clone()) else {
            // It never began to connect, so the listener is told nothing: a
            // `disconnected` would pass for the end of a connection made since.
            // Dropped rather than disconnected, the client ends its stream,
            // and with it the reader, without one.
            drop(core_ws);
            // Its state is not `Closed` then; see `is_closed()`.
            self.slot.if_closed(|| *lock_state(&self.state) = None);
            return Err(marketdata_core::MarketDataError::ConnectionAborted.into());
        };

        // Connect to server
        let connected = core_ws.connect().await;
        #[cfg(test)]
        run_after_connected();
        #[cfg(feature = "cpp")]
        let (connection_ws, connection_reader) = (Arc::downgrade(&core_ws), reader.clone());
        drop(core_ws);
        let connection = Connection { stopping, reader, kept };

        // Stored in one step, or given up in one step: a `disconnect()` that
        // ran during the handshake has taken this connect out, for it to
        // close the connection instead (#121). Another `connect()` may have
        // made its own since (#474).
        let settled = handshake.settle(
            connected,
            |_ws, _reader, _lost| {
                #[cfg(not(feature = "cpp"))]
                connection.kept.set(_ws);
                connection.clone()
            },
            |_| (),
        );
        match settled {
            Settled::Stored { replaced } => drop(replaced),
            // `hold` goes with it: this returns without waiting for the
            // listener, and lets the next connect in.
            Settled::Failed { error, .. } => return Err(error.into()),
            Settled::Aborted { error, client, connected } => {
                if connected {
                    // The same close as `disconnect()`, so `on_disconnected`
                    // is delivered and the reader ends. `close` waits for that
                    // reader, so it is released first (#405).
                    drop(release_authenticated);
                    self.close(client, connection, in_listener).await;
                }
                return Err(error.into());
            }
        }

        Ok(Opened {
            release: release_authenticated,
            #[cfg(feature = "cpp")]
            ws: connection_ws,
            #[cfg(feature = "cpp")]
            reader: connection_reader,
        })
    }

    /// Whether this thread is running one of this client's listener methods.
    /// Another client's does not count.
    ///
    /// An `async` method reads it before its first await: a listener method
    /// polls the future first on its own thread, later polls may run
    /// elsewhere.
    fn in_listener_method(&self) -> bool {
        READER_OF.get() == self.id
    }

    /// Close the `connection` of `ws` and wait for its listener calls (#126);
    /// see [`wait_for`](Self::wait_for).
    async fn close(&self, ws: Arc<CoreWebSocketClient>, connection: Connection, in_listener: bool) {
        let Connection { stopping, reader, kept } = connection;
        // Also if this is cancelled below: without the final event the
        // reader would keep the client, and the client the reader.
        let _release = ReleaseKept(kept);
        // No messages are delivered once `disconnect()` has been called; the
        // connection's remaining events still are.
        stopping.store(true, Ordering::SeqCst);

        // `on_disconnected` comes from core's `Disconnected` event, which
        // `ws.disconnect()` emits.
        let _ = ws.disconnect().await;
        // Mid-reconnect too, core emits a final `Disconnected { intent:
        // Client, will_reconnect: false }` (#98), which ends the stream and
        // the reader.
        drop(ws);

        Self::wait_for(reader, in_listener).await;
    }

    /// Wait until `reader` has ended, unless this is called from one of this
    /// client's listener methods.
    ///
    /// Such a call waits for no reader, its own or another connection's: that
    /// one's listener method may be in `disconnect()` too, or in a
    /// `connect()` this call ends, and two readers waiting on each other
    /// never end. This holds for the close of a `connect()` called there and
    /// given up as well. A caller outside the listener still waits for the
    /// connection it closes, or the one last given up (#126, #278).
    async fn wait_for(reader: Option<StreamReader>, in_listener: bool) {
        if let Some(reader) = reader.filter(|_| !in_listener) {
            reader.finished().await;
        }
    }

    /// The subscription for this client's endpoint: FutOpt channels and
    /// `after_hours` on FutOpt, stock channels and `intraday_odd_lot` on
    /// Stock.
    ///
    /// Callers build it before checking the connection, so an unknown
    /// channel, an empty symbol list, or the other endpoint's session option
    /// is 1005 `INVALID_PARAMETER` whether or not the client is connected.
    /// The checks run in that order.
    ///
    /// Core normalises the symbols: a one-element list is sent as `symbol`,
    /// as before, and a longer one as `symbols` in a single frame.
    fn subscription(
        &self,
        channel: &str,
        symbols: Vec<String>,
        opts: Option<SubscribeOptions>,
    ) -> Result<Subscription, MarketDataError> {
        let opts = opts.unwrap_or_default();
        let invalid = |name: &str, reason: &str| {
            Err(marketdata_core::MarketDataError::invalid_parameter(name, reason).into())
        };
        match self.endpoint {
            WebSocketEndpoint::Stock => {
                // The channel first, as on the FutOpt endpoint.
                let channel: marketdata_core::Channel = channel.parse()?;
                let symbols = non_empty_symbols(symbols)?;
                if opts.after_hours.is_some() {
                    return invalid("afterHours", "only supported on the FutOpt endpoint");
                }
                Ok(Subscription::Stock(
                    marketdata_core::StockSubscription::new(channel, symbols)
                        .with_odd_lot(opts.intraday_odd_lot.unwrap_or(false)),
                ))
            }
            WebSocketEndpoint::FutOpt => {
                let channel: marketdata_core::FutOptChannel = channel.parse()?;
                let symbols = non_empty_symbols(symbols)?;
                if opts.intraday_odd_lot.is_some() {
                    return invalid("intradayOddLot", "only supported on the Stock endpoint");
                }
                Ok(Subscription::FutOpt(
                    marketdata_core::FutOptSubscription::new(channel, symbols)
                        .with_after_hours(opts.after_hours.unwrap_or(false)),
                ))
            }
        }
    }

    /// Subscribe to a channel for a symbol
    ///
    /// # Errors
    ///
    /// Returns error if not connected or subscription fails.
    async fn subscribe_impl(&self, sub: Subscription) -> Result<(), MarketDataError> {
        if let Some(ws) = self.client() {
            match sub {
                Subscription::Stock(sub) => ws.subscribe(sub).await?,
                Subscription::FutOpt(sub) => ws.subscribe_futopt(sub).await?,
            }
            Ok(())
        } else {
            Err(crate::errors::not_connected_error("Not connected"))
        }
    }

    /// Unsubscribe the subscription `sub` names
    ///
    /// # Errors
    ///
    /// Returns error if not connected.
    async fn unsubscribe_impl(&self, sub: Subscription) -> Result<(), MarketDataError> {
        if let Some(ws) = self.client() {
            ws.unsubscribe(sub.keys()).await?;
            Ok(())
        } else {
            Err(crate::errors::not_connected_error("Not connected"))
        }
    }

    /// Unsubscribe by server ids
    ///
    /// # Errors
    ///
    /// Returns error if not connected.
    async fn unsubscribe_ids_impl(&self, ids: Vec<String>) -> Result<(), MarketDataError> {
        if let Some(ws) = self.client() {
            ws.unsubscribe(ids).await?;
            Ok(())
        } else {
            Err(crate::errors::not_connected_error("Not connected"))
        }
    }

    /// Send a ping message to the server
    ///
    /// # Arguments
    /// * `state` - Optional state string echoed back in the pong response
    async fn measure_latency_impl(&self, timeout_ms: Option<u64>) -> Result<f64, MarketDataError> {
        let ws = self.client().ok_or(marketdata_core::MarketDataError::ClientClosed)?;
        let rtt = ws
            .measure_latency(timeout_ms.map(std::time::Duration::from_millis))
            .await?;
        Ok(rtt.as_secs_f64() * 1000.0)
    }

    async fn ping_impl(&self, state: Option<String>) -> Result<(), MarketDataError> {
        if let Some(ws) = self.client() {
            let request = marketdata_core::WebSocketRequest::ping(state);
            ws.send(request).await?;
            Ok(())
        } else {
            Err(crate::errors::not_connected_error("Not connected"))
        }
    }

    async fn query_subscriptions_impl(&self) -> Result<(), MarketDataError> {
        if let Some(ws) = self.client() {
            let request = marketdata_core::WebSocketRequest::subscriptions();
            ws.send(request).await?;
            Ok(())
        } else {
            Err(crate::errors::not_connected_error("Not connected"))
        }
    }

    /// See `disconnect` (#126).
    #[cfg(any(not(feature = "cpp"), test))]
    async fn disconnect_impl(&self) {
        let in_listener = self.in_listener_method();
        let disconnect = self.begin_disconnect();
        self.finish_disconnect(disconnect, in_listener).await;
    }

    /// What a `disconnect()` does at once, in one step: take what there is to
    /// close, a `connect()` still running included (#121, #411), and let the
    /// next connect in, one in `on_disconnected` too (#474).
    ///
    /// The connection to close is handed over with the reader the other
    /// callers are to wait for; or, with none to close, the reader this call
    /// waits for is read in the same step, so a `connect()` begun afterwards
    /// is not taken for one it has to wait on (#278).
    fn begin_disconnect(&self) -> Disconnect {
        let (found, readers) = self.slot.disconnect(|owner, found| {
            let handshake = found.aborted.as_ref().and_then(|connect| connect.handshake.as_ref());
            if found.stored.is_some() || handshake.is_some() {
                let aborted = handshake.cloned().flatten();
                owner.closing = Closing {
                    stored: found.stored.as_ref().and_then(|stored| stored.own.reader.clone()),
                    aborted: aborted.clone(),
                };
                Closing { stored: None, aborted }
            } else {
                // Those last given up. Not older ones: a listener method still
                // running there may be waiting for something the caller holds.
                owner.closing.clone()
            }
        });
        Disconnect {
            taken: found.stored,
            readers,
            handshaking: found.aborted.and_then(|connect| connect.client),
        }
    }

    /// Close and wait for what [`begin_disconnect`](Self::begin_disconnect)
    /// found.
    async fn finish_disconnect(&self, disconnect: Disconnect, in_listener: bool) {
        // A flag alone is only read once the handshake ends: core's
        // `disconnect()` makes the `connect()` return `ConnectionAborted` at
        // once (#411). The clone is dropped before the waits below, as the
        // reader ends once the client is gone.
        if let Some(ws) = disconnect.handshaking {
            let _ = ws.disconnect().await;
        }
        if let Some(Stored { client, own, .. }) = disconnect.taken {
            self.close(client, own, in_listener).await;
        } else {
            #[cfg(test)]
            run_after_nothing_to_close();
        }
        Self::wait_for(disconnect.readers.stored, in_listener).await;
        Self::wait_for(disconnect.readers.aborted, in_listener).await;
    }

    /// Core's connection state of the current or last connection.
    fn state_handle(&self) -> Option<marketdata_core::ConnectionStateHandle> {
        lock_state(&self.state).clone()
    }

    /// The current core client, cloned out so no lock is held across awaits.
    fn client(&self) -> Option<Arc<CoreWebSocketClient>> {
        self.slot.client()
    }
}

/// Session options for `subscribe` / `unsubscribe` (#202).
///
/// Unset is the regular session, so an omitted or default record subscribes
/// as before. Each option belongs to one endpoint — `intraday_odd_lot`
/// (盤中零股) to Stock, `after_hours` (盤後) to FutOpt — and setting it on
/// the other, to any value, is 1005 `INVALID_PARAMETER`.
// C++ users initialize the fields by name, in this order: add new ones at the end.
#[derive(Debug, Clone, Default, uniffi::Record)]
pub struct SubscribeOptions {
    /// FutOpt only: `true` subscribes to the after-hours session.
    #[uniffi(default = None)]
    pub after_hours: Option<bool>,
    /// Stock only: `true` subscribes to the intraday odd-lot session.
    #[uniffi(default = None)]
    pub intraday_odd_lot: Option<bool>,
}

/// A subscription built for the client's endpoint.
enum Subscription {
    Stock(marketdata_core::StockSubscription),
    FutOpt(marketdata_core::FutOptSubscription),
}

impl Subscription {
    /// Core's subscription keys, which `unsubscribe` looks up.
    fn keys(&self) -> Vec<String> {
        match self {
            Subscription::Stock(sub) => sub.keys(),
            Subscription::FutOpt(sub) => sub.keys(),
        }
    }
}

/// `symbols` for `subscribe` / `unsubscribe`: a list with no symbol left
/// after trimming names no subscription and is 1005 `INVALID_PARAMETER`,
/// checked before the connection. Core trims and de-duplicates the rest.
fn non_empty_symbols(symbols: Vec<String>) -> Result<Vec<String>, MarketDataError> {
    if symbols.iter().all(|s| s.trim().is_empty()) {
        return Err(marketdata_core::MarketDataError::invalid_parameter(
            "symbols",
            "at least one symbol is required",
        )
        .into());
    }
    Ok(symbols)
}

/// `ids` for `unsubscribe_ids`: an empty list names no subscription and is
/// 1005 `INVALID_PARAMETER`, checked before the connection.
fn non_empty_ids(ids: Vec<String>) -> Result<Vec<String>, MarketDataError> {
    if ids.is_empty() {
        return Err(marketdata_core::MarketDataError::invalid_parameter(
            "ids",
            "must not be empty",
        )
        .into());
    }
    Ok(ids)
}

/// Sync (blocking) wrappers for C++ compatibility.
/// Uses a persistent tokio runtime stored in the client to keep background tasks alive.
#[cfg(feature = "cpp")]
#[uniffi::export]
impl WebSocketClient {
    /// Connect to the WebSocket server (blocking).
    ///
    /// Refused with code 2011 (`ALREADY_CONNECTED`) while connected or while
    /// another `connect()` is in progress.
    ///
    /// During an automatic reconnect it opens no connection of its own: it
    /// waits for that reconnect and returns once the connection is back and
    /// the subscriptions are re-sent, so a `subscribe()` afterwards follows
    /// them. The wait fails with 2010 (`ClientClosed`) if `disconnect()` is
    /// called, 3005 (`RECONNECT_FAILED`) if the reconnect runs out of
    /// attempts, and `AuthError` (2002) if its credentials are rejected.
    /// Called from a listener method, it holds up the listener until the
    /// reconnect ends.
    pub fn connect_sync(&self) -> Result<(), MarketDataError> {
        // Before anything else, as starting a runtime takes a while: a
        // `disconnect_sync()` from here on ends this connect (#568).
        let attempt = self.slot.begin();
        #[cfg(test)]
        run_before_runtime();
        let rt = tokio::runtime::Runtime::new()
            .map_err(|e| crate::errors::other_error(e.to_string()))?;
        let (path, result) = rt.block_on(self.connect_with_path(attempt));
        // A connect that opened nothing — refused, or joined the reconnect of
        // the live connection — leaves that connection's runtime in place;
        // replacing it would abort that connection's tasks (#119, #230).
        if path != ConnectPath::Opened {
            return result.map(drop);
        }
        #[cfg(test)]
        run_after_connected();
        let opened = match result {
            Ok(Some(opened)) => opened,
            // Failed or aborted: the stored runtime, if any, is another
            // connection's. Nothing is left to run on this one, and dropping
            // it would wait for a DNS lookup still under way.
            result => {
                rt.shutdown_background();
                return result.map(drop);
            }
        };
        // Store runtime to keep background tasks alive, if the connection is
        // still the stored one: a `disconnect_sync()` may have taken it, and
        // another `connect_sync()` stored its own since. Read under the
        // runtime's lock, as `disconnect_sync()` takes both under it (#411).
        {
            let mut guard = self
                .sync_runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let ours = self
                .client()
                .is_some_and(|current| std::ptr::eq(Arc::as_ptr(&current), opened.ws.as_ptr()));
            if ours {
                *guard = Some(Arc::new(rt));
                // Only now, so `on_authenticated` can call the `*_sync`
                // methods (#405).
                drop(opened.release);
                return Ok(());
            }
        }
        // It may still be closing on this runtime: keep it until that is
        // done. The reader is released first, as it may be holding
        // `on_authenticated`.
        drop(opened.release);
        let in_listener = self.in_listener_method();
        let closed = move || rt.block_on(Self::wait_for(opened.reader, false));
        if in_listener {
            // Not waited for here, so the runtime is kept by a thread of its
            // own. Should that fail to start, the runtime is dropped now.
            let _ = std::thread::Builder::new().name("ws_close".to_string()).spawn(closed);
        } else {
            closed();
        }
        Ok(())
    }

    /// Subscribe to a channel for one or more symbols (blocking).
    ///
    /// Same arguments and checks as `subscribe`.
    #[uniffi::method(default(opts = None))]
    pub fn subscribe_sync(
        &self,
        channel: String,
        symbols: Vec<String>,
        opts: Option<SubscribeOptions>,
    ) -> Result<(), MarketDataError> {
        // Before the runtime check, as in `subscribe`.
        let sub = self.subscription(&channel, symbols, opts)?;
        if let Some(rt) = self.sync_runtime() {
            rt.block_on(self.subscribe_impl(sub))
        } else {
            Err(crate::errors::not_connected_error("Not connected (call connect_sync first)"))
        }
    }

    /// Unsubscribe from a channel for one or more symbols (blocking).
    ///
    /// Same arguments and checks as `unsubscribe`.
    #[uniffi::method(default(opts = None))]
    pub fn unsubscribe_sync(
        &self,
        channel: String,
        symbols: Vec<String>,
        opts: Option<SubscribeOptions>,
    ) -> Result<(), MarketDataError> {
        let sub = self.subscription(&channel, symbols, opts)?;
        if let Some(rt) = self.sync_runtime() {
            rt.block_on(self.unsubscribe_impl(sub))
        } else {
            Err(crate::errors::not_connected_error("Not connected"))
        }
    }

    /// Unsubscribe by the ids the server issued (blocking).
    ///
    /// An empty list is 1005 `INVALID_PARAMETER`.
    pub fn unsubscribe_ids_sync(&self, ids: Vec<String>) -> Result<(), MarketDataError> {
        let ids = non_empty_ids(ids)?;
        if let Some(rt) = self.sync_runtime() {
            rt.block_on(self.unsubscribe_ids_impl(ids))
        } else {
            Err(crate::errors::not_connected_error("Not connected"))
        }
    }

    /// Send a ping message (blocking).
    pub fn ping_sync(&self, state: Option<String>) -> Result<(), MarketDataError> {
        if let Some(rt) = self.sync_runtime() {
            rt.block_on(self.ping_impl(state))
        } else {
            Err(crate::errors::not_connected_error("Not connected"))
        }
    }

    /// Measure the round trip to the server in milliseconds (blocking).
    pub fn measure_latency_sync(&self, timeout_ms: Option<u64>) -> Result<f64, MarketDataError> {
        if let Some(rt) = self.sync_runtime() {
            rt.block_on(self.measure_latency_impl(timeout_ms))
        } else {
            Err(marketdata_core::MarketDataError::ClientClosed.into())
        }
    }

    /// Query server subscriptions (blocking).
    pub fn query_subscriptions_sync(&self) -> Result<(), MarketDataError> {
        if let Some(rt) = self.sync_runtime() {
            rt.block_on(self.query_subscriptions_impl())
        } else {
            Err(crate::errors::not_connected_error("Not connected"))
        }
    }

    /// Disconnect from the WebSocket server (blocking), returning once the
    /// listener has handled the connection's remaining events,
    /// `on_disconnected` included. There is no timeout on that wait: a
    /// listener method that blocks keeps it waiting for as long as it does.
    /// Called from a listener method, it returns without that wait.
    pub fn disconnect_sync(&self) {
        let in_listener = self.in_listener_method();
        // Taken out rather than held: while this waits for the listener
        // (#126), a callback calling a `*_sync` method must not block on
        // the lock. Lock order: `sync_runtime`, then the slot.
        let (disconnect, rt) = {
            let mut guard = self
                .sync_runtime
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // Whatever there is to close: a `connect_sync()` that has yet to
            // open its connection is ended by it (#568).
            let disconnect = self.begin_disconnect();
            // No runtime, no connection, none on the way and none aborted
            // that is still ending.
            if guard.is_none() {
                let aborting = disconnect.readers.aborted.as_ref().is_some_and(|r| !r.has_finished());
                if disconnect.taken.is_none() && disconnect.handshaking.is_none() && !aborting {
                    return;
                }
            }
            (disconnect, guard.take())
        };
        // While `connect_sync()` runs, its runtime is not stored yet (#411).
        let rt = rt.map_or_else(
            || tokio::runtime::Builder::new_current_thread().enable_all().build().map(Arc::new),
            Ok,
        );
        // Without one, `connect_sync()` still gives its connection up.
        if let Ok(rt) = rt {
            rt.block_on(self.finish_disconnect(disconnect, in_listener));
            // Dropped to clean up, once no other call is using it.
        }
    }
}

#[cfg(feature = "cpp")]
impl WebSocketClient {
    /// The connection's runtime, cloned out so no lock is held while a
    /// `*_sync` method waits: `disconnect_sync()` takes that lock (#465).
    fn sync_runtime(&self) -> Option<Arc<tokio::runtime::Runtime>> {
        self.sync_runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// Held by a `connect()` until it has stored its connection (and
/// `connect_sync` its runtime) or given it up; dropping it lets the stream
/// reader call `on_authenticated`, so the listener finds the connection there
/// (#405). Nothing is ever sent: however the connect is left, a cancellation
/// or a panic included, the drop releases. Drop it before anything that waits
/// for the reader.
type ReleaseAuthenticated = std::sync::mpsc::Sender<Infallible>;

/// The stream reader's end of a [`ReleaseAuthenticated`].
type AuthenticatedReleased = std::sync::mpsc::Receiver<Infallible>;

/// The core client a stream reader keeps while its connection lasts, set
/// once `connect()` has stored that connection; empty until then, so a
/// `connect()` given up releases its client.
///
/// Dropping a core client closes its connection (#441). A C#, Go or Java
/// client object the garbage collector took must not: its listener goes on
/// receiving, as before. The reader ends, and lets go of the client, with
/// the connection's final event: after `disconnect()`, a reconnect given up,
/// or a close no reconnect follows. A `disconnect()` cancelled before that
/// event lets go of it too. Freeing the object explicitly looks the same
/// from here, so it does not close the connection either.
///
/// Never set in the C++ build: there the client object owns the runtime, and
/// destroying it has always ended the connection.
#[derive(Clone, Default)]
struct KeptClient(Arc<std::sync::Mutex<Option<Arc<CoreWebSocketClient>>>>);

impl KeptClient {
    #[cfg(not(feature = "cpp"))]
    fn set(&self, client: &Arc<CoreWebSocketClient>) {
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(client));
    }
}

/// Empties a [`KeptClient`] when dropped.
struct ReleaseKept(KeptClient);

impl Drop for ReleaseKept {
    fn drop(&mut self) {
        let client = self.0 .0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        // Unlocked first: this may drop the client.
        drop(client);
    }
}

/// Spawn the thread that forwards core's stream to the listener.
///
/// Messages are forwarded only while the connection that produced them is
/// authenticated as far as this reader has reported, which is
/// [`DeliveryReader`]'s part, so frames of a rejected attempt never reach
/// `on_message`, and none are forwarded once `stopping` is set by
/// `disconnect()`.
///
/// Exits after a terminal event (`Disconnected { will_reconnect: false }` or
/// `ReconnectFailed`) — core emits nothing after those — or once the stream
/// closes, which covers a failed `connect()` (it drops every sender without
/// a terminal event). A `disconnect()` issued mid-reconnect ends with core's
/// final `Disconnected { intent: Client, will_reconnect: false }` (#98).
///
/// The first `Authenticated` waits for `released` (#405); later ones, of
/// reconnects, do not.
fn spawn_stream_reader(
    client_id: u64,
    stream: Arc<StreamReceiver>,
    listener: Arc<dyn WebSocketListener>,
    stopping: Arc<AtomicBool>,
    delivered: Delivered,
    callback_failures: CallbackFailures,
    last_disconnect: LastDisconnect,
    released: AuthenticatedReleased,
    kept: KeptClient,
) -> Option<StreamReader> {
    let (running, finished) = tokio::sync::watch::channel(());
    std::thread::Builder::new()
        .name("ws_stream_reader".to_string())
        .spawn(move || {
            // Dropped when the thread ends, however it ends.
            let _running = running;
            // Dropped before it: a `disconnect()` that waited for this thread
            // leaves it holding neither (#463).
            let (listener, mut deliveries) = (listener, DeliveryReader::new(stream));
            // Dropped before it, so a `disconnect()` that waited for this
            // thread leaves no client behind.
            let _kept = ReleaseKept(kept);
            // Dropped before it: what that wakes may run on this thread and
            // is no listener method.
            let _serving = Serving::new(client_id);
            let mut released = Some(released);
            let mut calls = ListenerCalls::new(listener.as_ref(), callback_failures);
            for delivery in deliveries.by_ref() {
                match delivery {
                    Delivery::Message { message, .. } => {
                        if !stopping.load(Ordering::SeqCst) {
                            calls.call("on_message", |l| l.on_message(StreamMessage::from(message)));
                        }
                    }
                    Delivery::Event(event) => {
                        delivered.observe(&event);
                        if matches!(event, ConnectionEvent::Authenticated { .. }) {
                            if let Some(released) = released.take() {
                                // Only ever the sender's drop.
                                let _ = released.recv();
                            }
                        }
                        if !forward_event(event, &mut calls, &last_disconnect) {
                            break;
                        }
                    }
                    // No `connect()` waits for that frame here.
                    Delivery::AuthFrameDropped => {}
                }
            }
        })
        .ok()?;
    Some(StreamReader { finished })
}

/// The owner's part in a client's [`ConnectSlot`].
#[derive(Default)]
struct Readers {
    /// Readers of what was last given up, which is closed or closing, so
    /// waiting for them always ends. A connection still in use never lands
    /// here.
    closing: Closing,
}

impl SlotOwner for Readers {
    type Stored = Connection;
    /// The stream reader, for `disconnect()` to wait for; `None` if the
    /// thread could not be started.
    type Handshake = Option<StreamReader>;

    fn given_up(&mut self, reader: Option<StreamReader>, why: GivenUp) {
        match why {
            // It ends now that the core client is gone.
            GivenUp::Dropped => self.closing = Closing { stored: None, aborted: reader },
            // A `connect()` that failed waits for no listener method, and
            // neither does the next `disconnect()`.
            GivenUp::Superseded => {}
        }
    }
}

/// See [`Readers::closing`].
#[derive(Clone, Default)]
struct Closing {
    /// Of the stored connection.
    stored: Option<StreamReader>,
    /// Of a `connect()` aborted.
    aborted: Option<StreamReader>,
}

/// What a `disconnect()` found to do.
struct Disconnect {
    /// The stored connection, to close.
    taken: Option<Stored<Connection>>,
    /// The readers to wait for besides that of `taken`.
    readers: Closing,
    /// The core client of a handshake to abort.
    handshaking: Option<Arc<CoreWebSocketClient>>,
}

/// What a `connect()` opened.
struct Opened {
    /// Holds `on_authenticated` back until dropped (#405).
    #[cfg_attr(not(feature = "cpp"), allow(dead_code))]
    release: ReleaseAuthenticated,
    /// Its core client, to tell it from a later `connect()`'s (#411).
    #[cfg(feature = "cpp")]
    ws: std::sync::Weak<CoreWebSocketClient>,
    /// Its stream reader.
    #[cfg(feature = "cpp")]
    reader: Option<StreamReader>,
}

/// What is kept with the core client of a connection.
#[derive(Clone)]
struct Connection {
    /// Tells this connection's stream reader that `disconnect()` was called.
    stopping: Arc<AtomicBool>,
    /// `None` if the thread could not be started.
    reader: Option<StreamReader>,
    /// The core client its stream reader keeps.
    kept: KeptClient,
}

/// What a `connect()` did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnectPath {
    /// Refused with 2011: nothing opened or waited on.
    Refused,
    /// Waited on the stored connection's automatic reconnect (#230).
    Joined,
    /// Built a new core client, whatever the outcome.
    Opened,
}

/// A connection's stream reader thread, as `disconnect()` waits for it.
#[derive(Clone)]
struct StreamReader {
    /// Closed when the thread ends.
    finished: tokio::sync::watch::Receiver<()>,
}

impl StreamReader {
    #[cfg(feature = "cpp")]
    fn has_finished(&self) -> bool {
        self.finished.has_changed().is_err()
    }

    /// Wait until the thread has ended: every event it forwards has been
    /// handled by the listener.
    async fn finished(mut self) {
        // No value is ever sent, so this returns once the sender is dropped.
        let _ = self.finished.changed().await;
    }
}

/// Forward one core event to the listener, recording a disconnect in
/// `last_disconnect` first. Returns `false` after a terminal event.
fn forward_event(
    event: ConnectionEvent,
    calls: &mut ListenerCalls<'_>,
    last_disconnect: &std::sync::Mutex<Option<DisconnectInfo>>,
) -> bool {
    match event {
        ConnectionEvent::Connected => calls.call("on_connected", |l| l.on_connected()),
        ConnectionEvent::Authenticated { data, .. } => {
            calls.call("on_authenticated", |l| l.on_authenticated(json_or_none(data)))
        }
        ConnectionEvent::Unauthenticated { data, .. } => {
            calls.call("on_unauthenticated", |l| l.on_unauthenticated(json_or_none(data)))
        }
        ConnectionEvent::Disconnected { code, reason, intent, will_reconnect, .. } => {
            // Released before the listener runs, so it can read
            // `last_disconnect()` from inside `on_disconnected`.
            *last_disconnect.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(DisconnectInfo { code, reason, intent: intent.into(), will_reconnect });
            calls.call("on_disconnected", |l| l.on_disconnected(will_reconnect));
            return will_reconnect;
        }
        ConnectionEvent::Reconnecting { attempt, .. } => {
            calls.call("on_reconnecting", |l| l.on_reconnecting(attempt))
        }
        ConnectionEvent::ReconnectFailed { attempts, .. } => {
            calls.call("on_reconnect_failed", |l| l.on_reconnect_failed(attempts));
            return false;
        }
        ConnectionEvent::Error(info) => calls.call("on_error", |l| l.on_error(ErrorInfo::from(&info))),
        ConnectionEvent::MessagesDropped { dropped, .. } => {
            calls.call("on_messages_dropped", |l| l.on_messages_dropped(dropped))
        }
        _ => {}
    }
    true
}

/// The stream reader's calls into the listener (#83).
///
/// A foreign listener method that throws makes UniFFI panic on this thread,
/// which would end the reader and silence every later event. Each call is
/// caught instead and reported through `on_error` (code
/// [`CALLBACK_FAILED`](marketdata_core::error_code::CALLBACK_FAILED)),
/// throttled: the first at once, later ones at most once per second with the
/// number of failures since the previous report. A failing `on_error` is only
/// printed to stderr.
///
/// The C# and Java wrappers catch their listener's exceptions before they
/// reach here; this covers listeners implemented on the generated bindings
/// directly (C++, or the generated C# / Java interfaces).
struct ListenerCalls<'a> {
    listener: &'a dyn WebSocketListener,
    failures: CallbackFailures,
}

/// The client's [`ReportThrottle`](marketdata_core::websocket::ReportThrottle)
/// for failed listener calls, shared by its connections' stream readers.
type CallbackFailures = Arc<std::sync::Mutex<marketdata_core::websocket::ReportThrottle>>;

impl<'a> ListenerCalls<'a> {
    fn new(listener: &'a dyn WebSocketListener, failures: CallbackFailures) -> Self {
        Self { listener, failures }
    }

    /// Run `call` on the listener; `method` names it in a failure report.
    fn call(&mut self, method: &'static str, call: impl FnOnce(&dyn WebSocketListener)) {
        let listener = self.listener;
        let Err(payload) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| call(listener))) else {
            return;
        };
        let detail = panic_detail(&*payload);
        if method == "on_error" {
            eprintln!("[fugle-marketdata] listener on_error failed: {detail}");
            return;
        }
        let count = self
            .failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .record(std::time::Instant::now());
        let Some(count) = count else {
            return;
        };
        let info = marketdata_core::ErrorInfo::new(
            marketdata_core::error_code::CALLBACK_FAILED,
            marketdata_core::ErrorKind::Client,
            format!("Listener {method} failed: {detail} ({count} in the last 1s)"),
        );
        let report = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            listener.on_error(ErrorInfo::from(&info))
        }));
        if let Err(payload) = report {
            eprintln!(
                "[fugle-marketdata] listener on_error failed: {} (while reporting: {})",
                panic_detail(&*payload),
                info.message
            );
        }
    }
}

/// The message of a panic, without the prefix UniFFI adds when a foreign
/// callback throws.
fn panic_detail(payload: &(dyn std::any::Any + Send)) -> String {
    let detail = payload
        .downcast_ref::<&str>()
        .map(|message| message.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_string());
    match detail.strip_prefix("Callback interface failure: ") {
        Some(foreign) => foreign.to_string(),
        None => detail,
    }
}

/// The credentials slot; a panic while holding it leaves a usable value.
fn lock_credentials(
    slot: &std::sync::Mutex<Option<marketdata_core::CredentialsHandle>>,
) -> std::sync::MutexGuard<'_, Option<marketdata_core::CredentialsHandle>> {
    slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Lock `state`, recovering from poison: it only holds a handle.
fn lock_state(
    state: &std::sync::Mutex<Option<marketdata_core::ConnectionStateHandle>>,
) -> std::sync::MutexGuard<'_, Option<marketdata_core::ConnectionStateHandle>> {
    state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
thread_local! {
    /// Run once by a `disconnect()` polled on this thread that found no
    /// connection to close, after it released the lock, so a test can start
    /// a `connect()` there (#278).
    static AFTER_NOTHING_TO_CLOSE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
fn run_after_nothing_to_close() {
    if let Some(hook) = AFTER_NOTHING_TO_CLOSE.with(|hook| hook.borrow_mut().take()) {
        hook();
    }
}

#[cfg(test)]
thread_local! {
    /// Run once by a `connect()` polled on this thread, once it was let in
    /// and before a `disconnect()` can find its connection.
    static BEFORE_HANDSHAKE: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(all(test, feature = "cpp"))]
thread_local! {
    /// Run once by a `connect_sync()` on this thread, before it starts its
    /// runtime.
    static BEFORE_RUNTIME: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(all(test, feature = "cpp"))]
fn run_before_runtime() {
    if let Some(hook) = BEFORE_RUNTIME.with(|hook| hook.borrow_mut().take()) {
        hook();
    }
}

#[cfg(test)]
fn run_before_handshake() {
    if let Some(hook) = BEFORE_HANDSHAKE.with(|hook| hook.borrow_mut().take()) {
        hook();
    }
}

#[cfg(test)]
thread_local! {
    /// Run by a `connect()` polled on this thread once core's `connect()` has
    /// returned, and by `connect_sync()` before it stores its runtime, so a
    /// test can widen what `on_authenticated` must not fall into (#405).
    static AFTER_CONNECTED: std::cell::RefCell<Option<std::rc::Rc<dyn Fn()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
fn run_after_connected() {
    if let Some(hook) = AFTER_CONNECTED.with(|hook| hook.borrow().clone()) {
        hook();
    }
}

/// `Null` means the frame carried no `data`.
fn json_or_none(data: serde_json::Value) -> Option<String> {
    (!data.is_null()).then(|| data.to_string())
}

/// Create a new WebSocket client for stock market data
///
/// # Arguments
/// * `api_key` - Fugle API key for authentication
/// * `listener` - Callback interface for receiving WebSocket events
///
/// # Returns
/// A WebSocketClient instance wrapped in Arc for thread-safe access
#[uniffi::export]
pub fn new_websocket_client(
    api_key: String,
    listener: Arc<dyn WebSocketListener>,
) -> Arc<WebSocketClient> {
    WebSocketClient::new(api_key, listener)
}

/// Create a new WebSocket client for a specific endpoint
///
/// # Arguments
/// * `api_key` - Fugle API key for authentication
/// * `listener` - Callback interface for receiving WebSocket events
/// * `endpoint` - The market data endpoint (Stock or FutOpt)
///
/// # Returns
/// A WebSocketClient instance wrapped in Arc for thread-safe access
#[uniffi::export]
pub fn new_websocket_client_with_endpoint(
    api_key: String,
    listener: Arc<dyn WebSocketListener>,
    endpoint: WebSocketEndpoint,
) -> Arc<WebSocketClient> {
    WebSocketClient::new_with_endpoint(api_key, listener, endpoint)
}

/// Create a new WebSocket client with full configuration
///
/// # Arguments
/// * `api_key` - Fugle API key for authentication
/// * `listener` - Callback interface for receiving WebSocket events
/// * `endpoint` - The market data endpoint (Stock or FutOpt)
/// * `reconnect_config` - Optional reconnection configuration
/// * `health_check_config` - Optional health check configuration
///
/// # Returns
/// A WebSocketClient instance wrapped in Arc for thread-safe access
#[uniffi::export]
pub fn new_websocket_client_with_config(
    api_key: String,
    listener: Arc<dyn WebSocketListener>,
    endpoint: WebSocketEndpoint,
    reconnect_config: Option<ReconnectConfigRecord>,
    health_check_config: Option<HealthCheckConfigRecord>,
) -> Arc<WebSocketClient> {
    WebSocketClient::new_with_config(api_key, listener, endpoint, reconnect_config, health_check_config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use marketdata_core::aio::connect_slot::Phase;
    use marketdata_core::testing::{FakeStream, MockWsServer};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Test listener that tracks callback invocations
    struct TestListener {
        connected_count: AtomicUsize,
        disconnected_count: AtomicUsize,
        message_count: AtomicUsize,
        error_count: AtomicUsize,
        reconnecting_count: AtomicUsize,
        reconnect_failed_count: AtomicUsize,
        messages_dropped: AtomicUsize,
        /// `raw` of the last `on_message`.
        last_message: Mutex<Option<String>>,
        last_error: Mutex<Option<ErrorInfo>>,
        /// Lifecycle callbacks in delivery order.
        events: Mutex<Vec<String>>,
        /// Also record `on_message` in `events`, as `message(<event>)`.
        record_messages: std::sync::atomic::AtomicBool,
        /// Milliseconds `on_message` blocks, to fall behind on purpose.
        message_delay_ms: std::sync::atomic::AtomicU64,
        /// The client `on_disconnected` reads `is_connected()` of, if set.
        client: std::sync::OnceLock<std::sync::Weak<WebSocketClient>>,
        /// `is_connected()` as `on_disconnected` read it, per call.
        connected_on_disconnect: Mutex<Vec<bool>>,
        /// `last_disconnect()` as `on_disconnected` read it, per call.
        last_disconnect_on_disconnect: Mutex<Vec<Option<DisconnectInfo>>>,
        /// Milliseconds `on_disconnected` blocks before recording.
        disconnected_delay_ms: std::sync::atomic::AtomicU64,
        /// Set when `on_disconnected` starts, before that delay.
        disconnected_entered: std::sync::atomic::AtomicBool,
        /// `on_message` disconnects `client`, blocking until that returns.
        disconnect_on_message: std::sync::atomic::AtomicBool,
        /// `on_authenticated` does the same, during the handshake.
        disconnect_on_authenticated: std::sync::atomic::AtomicBool,
        /// `on_authenticated` subscribes on `client` and records the result.
        subscribe_on_authenticated: std::sync::atomic::AtomicBool,
        /// The same with `subscribe_sync` (C++ sync API only).
        #[cfg(feature = "cpp")]
        subscribe_sync_on_authenticated: std::sync::atomic::AtomicBool,
        /// The next `on_disconnected` calls `connect()` on `client`, blocking
        /// until it returns, and records `connect(ok)` or `connect(<code>)`.
        connect_on_disconnect: std::sync::atomic::AtomicBool,
        /// `on_connected` calls `disconnect` on `client`, blocking until it
        /// returns.
        disconnect_on_connected: std::sync::atomic::AtomicBool,
        /// Before `on_disconnected` connects, hold that connect between core
        /// authenticating and storing until a `disconnect()` has asked it to
        /// give the connection up.
        hold_connect_on_disconnect: std::sync::atomic::AtomicBool,
        /// `on_disconnected` calls `connect_sync` on `client` (C++ sync API
        /// only).
        #[cfg(feature = "cpp")]
        connect_sync_on_disconnect: std::sync::atomic::AtomicBool,
        /// Milliseconds `on_connected` blocks, to hold up the reader.
        connected_delay_ms: std::sync::atomic::AtomicU64,
        /// `on_disconnected` calls `ping_sync` on `client` and records the
        /// result (C++ sync API only).
        #[cfg(feature = "cpp")]
        ping_sync_on_disconnect: std::sync::atomic::AtomicBool,
        /// `on_connected` calls `disconnect_sync` on `client`, during the
        /// handshake (C++ sync API only).
        #[cfg(feature = "cpp")]
        disconnect_sync_on_connected: std::sync::atomic::AtomicBool,
    }

    impl TestListener {
        fn new() -> Self {
            Self {
                connected_count: AtomicUsize::new(0),
                disconnected_count: AtomicUsize::new(0),
                message_count: AtomicUsize::new(0),
                error_count: AtomicUsize::new(0),
                reconnecting_count: AtomicUsize::new(0),
                reconnect_failed_count: AtomicUsize::new(0),
                messages_dropped: AtomicUsize::new(0),
                last_message: Mutex::new(None),
                last_error: Mutex::new(None),
                events: Mutex::new(Vec::new()),
                record_messages: std::sync::atomic::AtomicBool::new(false),
                message_delay_ms: std::sync::atomic::AtomicU64::new(0),
                client: std::sync::OnceLock::new(),
                connected_on_disconnect: Mutex::new(Vec::new()),
                last_disconnect_on_disconnect: Mutex::new(Vec::new()),
                disconnected_delay_ms: std::sync::atomic::AtomicU64::new(0),
                disconnected_entered: std::sync::atomic::AtomicBool::new(false),
                disconnect_on_message: std::sync::atomic::AtomicBool::new(false),
                disconnect_on_authenticated: std::sync::atomic::AtomicBool::new(false),
                subscribe_on_authenticated: std::sync::atomic::AtomicBool::new(false),
                #[cfg(feature = "cpp")]
                subscribe_sync_on_authenticated: std::sync::atomic::AtomicBool::new(false),
                connect_on_disconnect: std::sync::atomic::AtomicBool::new(false),
                disconnect_on_connected: std::sync::atomic::AtomicBool::new(false),
                hold_connect_on_disconnect: std::sync::atomic::AtomicBool::new(false),
                #[cfg(feature = "cpp")]
                connect_sync_on_disconnect: std::sync::atomic::AtomicBool::new(false),
                connected_delay_ms: std::sync::atomic::AtomicU64::new(0),
                #[cfg(feature = "cpp")]
                ping_sync_on_disconnect: std::sync::atomic::AtomicBool::new(false),
                #[cfg(feature = "cpp")]
                disconnect_sync_on_connected: std::sync::atomic::AtomicBool::new(false),
            }
        }

        fn recording_messages() -> Self {
            let listener = Self::new();
            listener.record_messages.store(true, Ordering::SeqCst);
            listener
        }

        fn record(&self, event: String) {
            self.events.lock().unwrap().push(event);
        }

        /// Disconnect `client` from the callback this runs in, the way a
        /// foreign listener blocks on the returned future.
        fn disconnect_here(&self) {
            let client = self.client.get().and_then(std::sync::Weak::upgrade).expect("client");
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            rt.block_on(client.disconnect_impl());
            self.record("disconnect returned".to_string());
        }

        /// Subscribe on `client` from the callback this runs in.
        fn subscribe_here(&self) {
            let client = self.client.get().and_then(std::sync::Weak::upgrade).expect("client");
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let sub = client.subscription("trades", vec!["2330".to_string()], None).expect("subscription");
            let result = rt.block_on(client.subscribe_impl(sub));
            self.record_subscribe(result);
        }

        fn record_subscribe(&self, result: Result<(), MarketDataError>) {
            self.record(match result {
                Ok(()) => "subscribe(ok)".to_string(),
                Err(e) => format!("subscribe({e})"),
            });
        }

        /// `connect()` on `client` from the callback this runs in, the way a
        /// foreign listener blocks on the returned future.
        fn connect_here(&self) {
            let client = self.client.get().and_then(std::sync::Weak::upgrade).expect("client");
            let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
            let result = rt.block_on(client.connect_impl());
            self.record(match result {
                Ok(()) => "connect(ok)".to_string(),
                Err(e) => format!("connect({})", error_code(&e)),
            });
        }

        fn hold_connect_until_disconnect(&self) {
            let client = self.client.get().cloned().expect("client");
            AFTER_CONNECTED.with(|slot| {
                *slot.borrow_mut() = Some(std::rc::Rc::new(move || {
                    // Once only: `connect_sync()` runs the hook twice.
                    AFTER_CONNECTED.with(|slot| *slot.borrow_mut() = None);
                    let Some(client) = client.upgrade() else { return };
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    while client.slot.phase() == Phase::Handshaking
                        && std::time::Instant::now() < deadline
                    {
                        std::thread::yield_now();
                    }
                }));
            });
        }

        fn events(&self) -> Vec<String> {
            self.events.lock().unwrap().clone()
        }

        /// Wait until `event` has been recorded (the forwarder runs on its
        /// own thread), then give stray duplicates a moment to show up.
        async fn wait_for(&self, event: &str) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !self.events().iter().any(|e| e == event) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for {event}; got {:?}",
                    self.events()
                );
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }

        /// Wait until exactly `n` `authenticated` events have been recorded.
        ///
        /// Core writes `Connected` before it emits the event (#86), and the
        /// forwarder runs on its own thread, so `is_connected()` is true
        /// well before the handshake's event reaches the listener: reading
        /// the count off the state alone is a race (#116).
        async fn wait_authenticated(&self, n: usize) {
            let count = || self.events().iter().filter(|e| e.starts_with("authenticated")).count();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while count() < n {
                assert!(
                    std::time::Instant::now() < deadline,
                    "timed out waiting for {n} authenticated events; got {:?}",
                    self.events()
                );
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            // Like `wait_for`, let a stray extra one show up before asserting.
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            assert_eq!(count(), n, "{:?}", self.events());
        }
    }

    impl WebSocketListener for TestListener {
        fn on_connected(&self) {
            let delay = self.connected_delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            self.connected_count.fetch_add(1, Ordering::SeqCst);
            self.record("connected".to_string());
            if self.disconnect_on_connected.swap(false, Ordering::SeqCst) {
                self.disconnect_here();
            }
            #[cfg(feature = "cpp")]
            if self.disconnect_sync_on_connected.swap(false, Ordering::SeqCst) {
                let client = self.client.get().and_then(std::sync::Weak::upgrade).expect("client");
                client.disconnect_sync();
                self.record("disconnect_sync returned".to_string());
            }
        }

        fn on_authenticated(&self, data_json: Option<String>) {
            self.record(format!("authenticated({data_json:?})"));
            if self.subscribe_on_authenticated.swap(false, Ordering::SeqCst) {
                self.subscribe_here();
            }
            #[cfg(feature = "cpp")]
            if self.subscribe_sync_on_authenticated.swap(false, Ordering::SeqCst) {
                let client = self.client.get().and_then(std::sync::Weak::upgrade).expect("client");
                let result = client.subscribe_sync("trades".to_string(), vec!["2330".to_string()], None);
                self.record_subscribe(result);
            }
            if self.disconnect_on_authenticated.swap(false, Ordering::SeqCst) {
                self.disconnect_here();
            }
        }

        fn on_unauthenticated(&self, data_json: Option<String>) {
            self.record(format!("unauthenticated({data_json:?})"));
        }

        fn on_disconnected(&self, will_reconnect: bool) {
            if let Some(client) = self.client.get().and_then(std::sync::Weak::upgrade) {
                self.connected_on_disconnect.lock().unwrap().push(client.is_connected());
                self.last_disconnect_on_disconnect.lock().unwrap().push(client.last_disconnect());
            }
            self.disconnected_entered.store(true, Ordering::SeqCst);
            let delay = self.disconnected_delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            #[cfg(feature = "cpp")]
            if self.ping_sync_on_disconnect.load(Ordering::SeqCst) {
                if let Some(client) = self.client.get().and_then(std::sync::Weak::upgrade) {
                    let result = match client.ping_sync(None) {
                        Ok(()) => "ok".to_string(),
                        Err(e) => e.to_string(),
                    };
                    self.record(format!("ping_sync({result})"));
                }
            }
            self.disconnected_count.fetch_add(1, Ordering::SeqCst);
            self.record(format!("disconnected({will_reconnect})"));
            if self.hold_connect_on_disconnect.swap(false, Ordering::SeqCst) {
                self.hold_connect_until_disconnect();
            }
            #[cfg(feature = "cpp")]
            if self.connect_sync_on_disconnect.swap(false, Ordering::SeqCst) {
                let client = self.client.get().and_then(std::sync::Weak::upgrade).expect("client");
                self.record(match client.connect_sync() {
                    Ok(()) => "connect(ok)".to_string(),
                    Err(e) => format!("connect({})", error_code(&e)),
                });
            }
            if self.connect_on_disconnect.swap(false, Ordering::SeqCst) {
                self.connect_here();
            }
        }

        fn on_message(&self, message: StreamMessage) {
            let delay = self.message_delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            self.message_count.fetch_add(1, Ordering::SeqCst);
            *self.last_message.lock().unwrap() = Some(message.raw.clone());
            if self.record_messages.load(Ordering::SeqCst) {
                self.record(format!("message({})", message.event));
            }
            if self.disconnect_on_message.swap(false, Ordering::SeqCst) {
                self.disconnect_here();
            }
        }

        fn on_error(&self, error: ErrorInfo) {
            self.error_count.fetch_add(1, Ordering::SeqCst);
            self.record(format!("error({})", error.message));
            if let Ok(mut guard) = self.last_error.lock() {
                *guard = Some(error);
            }
        }

        fn on_reconnecting(&self, attempt: u32) {
            self.reconnecting_count.fetch_add(1, Ordering::SeqCst);
            self.record(format!("reconnecting({attempt})"));
        }

        fn on_reconnect_failed(&self, attempts: u32) {
            self.reconnect_failed_count.fetch_add(1, Ordering::SeqCst);
            self.record(format!("reconnect_failed({attempts})"));
        }

        fn on_messages_dropped(&self, count: u64) {
            self.messages_dropped.fetch_add(count as usize, Ordering::SeqCst);
            self.record(format!("messages_dropped({count})"));
        }
    }

    // Use std::sync::Mutex for tests instead of tokio::sync::Mutex
    use std::sync::Mutex;

    #[test]
    fn test_websocket_client_creation() {
        let listener = Arc::new(TestListener::new());
        let client = WebSocketClient::new("test-key".to_string(), listener);
        assert!(!client.is_connected());
    }

    #[test]
    fn test_websocket_client_with_endpoint() {
        let listener = Arc::new(TestListener::new());
        let client = WebSocketClient::new_with_endpoint(
            "test-key".to_string(),
            listener,
            WebSocketEndpoint::FutOpt,
        );
        assert!(!client.is_connected());
    }

    #[test]
    fn test_websocket_listener_receives_message() {
        // This test verifies the callback wiring works
        let listener = Arc::new(TestListener::new());

        // Simulate calling on_message
        let test_msg = StreamMessage {
            raw: r#"{"event":"data","channel":"trades","symbol":"2330"}"#.to_string(),
            event: "data".to_string(),
            channel: Some("trades".to_string()),
            symbol: Some("2330".to_string()),
            id: None,
            data_json: Some("{}".to_string()),
            error_code: None,
            error_message: None,
        };
        listener.on_message(test_msg);

        assert_eq!(
            listener.message_count.load(Ordering::SeqCst),
            1,
            "on_message callback should have been invoked"
        );
    }

    #[test]
    fn test_websocket_listener_lifecycle_callbacks() {
        let listener = Arc::new(TestListener::new());

        // Simulate connection lifecycle
        listener.on_connected();
        assert_eq!(listener.connected_count.load(Ordering::SeqCst), 1);

        listener.on_disconnected(false);
        assert_eq!(listener.disconnected_count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn test_websocket_listener_error_callback() {
        let listener = Arc::new(TestListener::new());

        listener.on_error(ErrorInfo {
            code: 0,
            source_kind: crate::errors::ErrorSourceKind::Client,
            message: "Test error".to_string(),
            status: None,
            body: None,
            request_id: None,
            headers: std::collections::HashMap::new(),
        });
        assert_eq!(listener.error_count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn test_factory_functions() {
        let listener: Arc<dyn WebSocketListener> = Arc::new(TestListener::new());
        let _client = new_websocket_client("test-key".to_string(), Arc::clone(&listener));

        let listener2: Arc<dyn WebSocketListener> = Arc::new(TestListener::new());
        let _client2 = new_websocket_client_with_endpoint(
            "test-key".to_string(),
            listener2,
            WebSocketEndpoint::Stock,
        );
    }

    fn mock_client(
        server: &MockWsServer,
        listener: Arc<TestListener>,
        reconnect: Option<ReconnectConfigRecord>,
    ) -> Arc<WebSocketClient> {
        mock_client_for(server, listener, WebSocketEndpoint::Stock, reconnect)
    }

    fn mock_client_for(
        server: &MockWsServer,
        listener: Arc<TestListener>,
        endpoint: WebSocketEndpoint,
        reconnect: Option<ReconnectConfigRecord>,
    ) -> Arc<WebSocketClient> {
        WebSocketClient::new_with_full_config(
            "test-key".to_string(),
            listener,
            endpoint,
            Some(format!("ws://{}/marketdata", server.address())),
            reconnect,
            None,
            None,
            None,
        )
    }

    /// A client with `message_queue`, whose listener takes 5 ms per message.
    fn slow_queue_client(
        server: &MockWsServer,
        listener: &Arc<TestListener>,
        message_queue: MessageQueueConfigRecord,
    ) -> Arc<WebSocketClient> {
        listener.message_delay_ms.store(5, Ordering::SeqCst);
        WebSocketClient::new_with_options(
            "test-key".to_string(),
            Arc::clone(listener) as Arc<dyn WebSocketListener>,
            WebSocketEndpoint::Stock,
            Some(format!("ws://{}/marketdata", server.address())),
            None,
            None,
            None,
            None,
            Some(message_queue),
            None,
        )
    }

    /// Inject `n` frames, wait until each was delivered or dropped (none
    /// reach `on_message` once `disconnect()` is called), disconnect, and
    /// wait for the final `disconnected`.
    async fn burst_then_disconnect(
        server: &MockWsServer,
        client: &WebSocketClient,
        listener: &TestListener,
        n: usize,
    ) {
        client.connect_impl().await.expect("connect");
        for _ in 0..n {
            server
                .inject_frame(marketdata_core::models::streaming::StreamMessage::Pong { state: None })
                .await;
        }
        // Plus the `authenticated` frame.
        let settled = || {
            listener.message_count.load(Ordering::SeqCst) as u64 + client.messages_dropped_total()
                == n as u64 + 1
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !settled() {
            assert!(std::time::Instant::now() < deadline, "burst did not settle");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        client.disconnect_impl().await;
        // Already handled when disconnect() returns (#126).
        assert_eq!(listener.events().last().map(String::as_str), Some("disconnected(false)"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn slow_listener_with_drop_newest_reports_every_drop() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = slow_queue_client(
            &server,
            &listener,
            MessageQueueConfigRecord { overflow: MessageOverflowRecord::DropNewest, buffer: 8, max_age_ms: 0 },
        );
        assert_eq!(client.messages_dropped_total(), 0);

        burst_then_disconnect(&server, &client, &listener, 200).await;

        let total = client.messages_dropped_total();
        assert!(total > 0, "nothing dropped: {:?}", listener.events());
        // Reported before `disconnected`, adding up to the total that stays
        // readable after disconnect().
        assert_eq!(listener.messages_dropped.load(Ordering::SeqCst) as u64, total);
        let events = listener.events();
        let last_report = events.iter().rposition(|e| e.starts_with("messages_dropped("));
        let disconnected = events.iter().position(|e| e == "disconnected(false)");
        assert!(last_report < disconnected, "{events:?}");
        // The authenticated frame plus the 200 injected ones.
        assert_eq!(listener.message_count.load(Ordering::SeqCst) as u64 + total, 201);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn slow_listener_with_drop_oldest_gets_the_last_message_sent() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = slow_queue_client(
            &server,
            &listener,
            MessageQueueConfigRecord { overflow: MessageOverflowRecord::DropOldest, buffer: 8, max_age_ms: 0 },
        );
        client.connect_impl().await.expect("connect");
        for i in 0..200 {
            server
                .inject_frame(marketdata_core::models::streaming::StreamMessage::Pong {
                    state: Some(format!("p{i}")),
                })
                .await;
        }
        let last_sent = || {
            listener.last_message.lock().unwrap().as_deref().is_some_and(|raw| raw.contains("\"p199\""))
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !last_sent() {
            assert!(std::time::Instant::now() < deadline, "the last frame never arrived: {:?}", listener.events());
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        client.disconnect_impl().await;

        let total = client.messages_dropped_total();
        assert!(total > 0, "nothing dropped: {:?}", listener.events());
        assert_eq!(listener.messages_dropped.load(Ordering::SeqCst) as u64, total);
        assert_eq!(listener.message_count.load(Ordering::SeqCst) as u64 + total, 201);
    }

    #[test]
    fn message_queue_record_maps_drop_oldest_and_max_age() {
        let mut config = marketdata_core::ConnectionConfig::new("ws://localhost", marketdata_core::AuthRequest::with_api_key("k"));
        MessageQueueConfigRecord { overflow: MessageOverflowRecord::DropOldest, buffer: 0, max_age_ms: 250 }
            .apply(&mut config);
        assert_eq!(config.message_overflow, marketdata_core::MessageOverflow::DropOldest);
        assert_eq!(config.message_max_age, Some(std::time::Duration::from_millis(250)));
        MessageQueueConfigRecord { overflow: MessageOverflowRecord::Unbounded, buffer: 0, max_age_ms: 0 }
            .apply(&mut config);
        assert_eq!(config.message_max_age, None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn slow_listener_with_unbounded_gets_every_message() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = slow_queue_client(
            &server,
            &listener,
            MessageQueueConfigRecord { overflow: MessageOverflowRecord::Unbounded, buffer: 8, max_age_ms: 0 },
        );

        burst_then_disconnect(&server, &client, &listener, 200).await;

        assert_eq!(client.messages_dropped_total(), 0);
        assert_eq!(listener.messages_dropped.load(Ordering::SeqCst), 0);
        assert_eq!(listener.message_count.load(Ordering::SeqCst), 201);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lifecycle_events_fire_exactly_once_on_client_disconnect() {
        let server = MockWsServer::start().await;
        server.set_auth_response(serde_json::json!({
            "event": "authenticated",
            "data": {"message": "Authenticated successfully"}
        }));
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        client.connect_impl().await.expect("connect");
        client.disconnect_impl().await;
        listener.wait_for("disconnected(false)").await;
        // A second disconnect must not report the same close again.
        client.disconnect_impl().await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        assert_eq!(
            listener.events(),
            vec![
                "connected".to_string(),
                r#"authenticated(Some("{\"message\":\"Authenticated successfully\"}"))"#.to_string(),
                "disconnected(false)".to_string(),
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn messages_arrive_between_authenticated_and_disconnected() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::recording_messages());
        let client = mock_client(&server, Arc::clone(&listener), None);

        client.connect_impl().await.expect("connect");
        for _ in 0..3 {
            server
                .inject_frame(marketdata_core::models::streaming::StreamMessage::Pong { state: None })
                .await;
        }
        server.close(1000, "bye").await;
        listener.wait_for("disconnected(false)").await;
        client.disconnect_impl().await;

        assert_eq!(
            listener.events(),
            vec![
                "connected".to_string(),
                "authenticated(None)".to_string(),
                "message(authenticated)".to_string(),
                "message(pong)".to_string(),
                "message(pong)".to_string(),
                "message(pong)".to_string(),
                "disconnected(false)".to_string(),
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rejected_credentials_never_reach_on_message() {
        let server = MockWsServer::start().await;
        // The server's rejection: `error` code 1000 (#201).
        server.set_auth_response(serde_json::json!({
            "event": "error",
            "code": 1000,
            "data": {"message": "Invalid token"}
        }));
        let listener = Arc::new(TestListener::recording_messages());
        let client = mock_client(&server, Arc::clone(&listener), None);

        assert!(client.connect_impl().await.is_err());
        listener
            .wait_for(r#"unauthenticated(Some("{\"message\":\"Invalid token\"}"))"#)
            .await;
        assert_eq!(listener.message_count.load(Ordering::SeqCst), 0, "{:?}", listener.events());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn authenticated_without_data_passes_none() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        client.connect_impl().await.expect("connect");
        listener.wait_for("authenticated(None)").await;
        client.disconnect_impl().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rejected_credentials_fire_unauthenticated_without_error() {
        let server = MockWsServer::start().await;
        // The server's rejection: `error` code 1000 (#201).
        server.set_auth_response(serde_json::json!({
            "event": "error",
            "code": 1000,
            "data": {"message": "Invalid token"}
        }));
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        assert!(client.connect_impl().await.is_err());
        listener
            .wait_for(r#"unauthenticated(Some("{\"message\":\"Invalid token\"}"))"#)
            .await;

        assert_eq!(
            listener.events(),
            vec![
                "connected".to_string(),
                r#"unauthenticated(Some("{\"message\":\"Invalid token\"}"))"#.to_string(),
            ]
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn server_close_without_reconnect_reports_final_disconnect() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        client.connect_impl().await.expect("connect");
        server.close(1000, "bye").await;
        listener.wait_for("disconnected(false)").await;
        client.disconnect_impl().await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        assert_eq!(
            listener.events(),
            vec![
                "connected".to_string(),
                "authenticated(None)".to_string(),
                "disconnected(false)".to_string(),
            ]
        );
        assert!(!client.is_connected());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dropped_transport_with_reconnect_reports_will_reconnect() {
        let server = MockWsServer::start_with_capacity(2).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(
            &server,
            Arc::clone(&listener),
            Some(ReconnectConfigRecord {
                enabled: Some(true),
                max_attempts: 3,
                initial_delay_ms: 100,
                max_delay_ms: 200,
            }),
        );

        client.connect_impl().await.expect("connect");
        server.drop_transport_for(0).await;
        listener.wait_for("reconnecting(1)").await;
        listener.wait_authenticated(2).await;
        client.disconnect_impl().await;
        listener.wait_for("disconnected(false)").await;

        // A transport error reports `Error` before `Disconnected` (core's
        // delivery guarantee); its text is platform-dependent. The
        // disconnect() right after the reconnect, with no connect() after it,
        // is not warned about (#242).
        let (errors, lifecycle): (Vec<_>, Vec<_>) =
            listener.events().into_iter().partition(|e| e.starts_with("error("));
        let (warnings, errors): (Vec<_>, Vec<_>) =
            errors.into_iter().partition(|e| e.contains("automatic reconnect"));
        assert_eq!(errors.len(), 1, "{errors:?}");
        // A lost connection, not a protocol error (#580).
        let lost = listener.last_error.lock().unwrap().clone().expect("an error");
        assert_eq!(lost.code, marketdata_core::error_code::WEBSOCKET, "{lost:?}");
        assert!(matches!(lost.source_kind, crate::errors::ErrorSourceKind::Network), "{lost:?}");
        assert_eq!(warnings, Vec::<String>::new());
        assert_eq!(
            lifecycle,
            vec![
                "connected".to_string(),
                "authenticated(None)".to_string(),
                "disconnected(true)".to_string(),
                "reconnecting(1)".to_string(),
                "connected".to_string(),
                "authenticated(None)".to_string(),
                "disconnected(false)".to_string(),
            ]
        );
    }

    /// There is no connection to send on while an automatic reconnect waits:
    /// `ping()` and the `subscriptions()` query fail (#573).
    #[tokio::test(flavor = "multi_thread")]
    async fn ping_while_reconnecting_is_a_connection_error() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(
            &server,
            Arc::clone(&listener),
            Some(ReconnectConfigRecord {
                enabled: Some(true),
                max_attempts: 1,
                // Does not come during the test.
                initial_delay_ms: 60_000,
                max_delay_ms: 60_000,
            }),
        );
        client.connect_impl().await.expect("connect");
        client.ping_impl(None).await.expect("connected");

        server.drop_transport().await;
        listener.wait_for("reconnecting(1)").await;

        for result in [client.ping_impl(None).await, client.query_subscriptions_impl().await] {
            match result {
                Err(MarketDataError::ConnectionError { info, .. }) => {
                    assert_eq!(info.code, marketdata_core::error_code::CONNECTION, "{info:?}");
                }
                other => panic!("expected ConnectionError, got {other:?}"),
            }
        }
        client.disconnect_impl().await;
    }

    fn credentials(api_key: Option<&str>, bearer_token: Option<&str>, sdk_token: Option<&str>) -> CredentialsRecord {
        CredentialsRecord {
            api_key: api_key.map(str::to_string),
            bearer_token: bearer_token.map(str::to_string),
            sdk_token: sdk_token.map(str::to_string),
        }
    }

    fn assert_config_error(result: Result<(), MarketDataError>) {
        match result {
            Err(MarketDataError::ConfigError { info, .. }) => {
                assert_eq!(info.code, marketdata_core::error_code::CONFIG, "{info:?}");
            }
            other => panic!("expected ConfigError, got {other:?}"),
        }
    }

    /// The automatic reconnect after a drop sends the credential set before
    /// it, in the field of its kind (#322).
    #[tokio::test(flavor = "multi_thread")]
    async fn reconnect_sends_the_credential_set_before_it() {
        let server = MockWsServer::start_with_capacity(2).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(
            &server,
            Arc::clone(&listener),
            Some(ReconnectConfigRecord {
                enabled: Some(true),
                max_attempts: 3,
                initial_delay_ms: 100,
                max_delay_ms: 200,
            }),
        );

        client.connect_impl().await.expect("connect");
        client.set_credentials(credentials(None, None, Some("new-token"))).expect("set");
        // The live connection is not authenticated again.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(server.auth_received().len(), 1);

        server.drop_transport_for(0).await;
        listener.wait_authenticated(2).await;
        client.disconnect_impl().await;

        assert_eq!(
            server.auth_received(),
            vec![serde_json::json!({"apikey": "test-key"}), serde_json::json!({"sdkToken": "new-token"})]
        );
    }

    /// A rejected automatic reconnect ends the reconnect; once a new
    /// credential is set, `connect()` builds a new connection that sends it
    /// (#322).
    #[tokio::test(flavor = "multi_thread")]
    async fn connect_after_a_rejected_reconnect_sends_the_new_credential() {
        let server = MockWsServer::start_with_capacity(3).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(
            &server,
            Arc::clone(&listener),
            Some(ReconnectConfigRecord {
                enabled: Some(true),
                max_attempts: 3,
                initial_delay_ms: 100,
                max_delay_ms: 200,
            }),
        );
        client.connect_impl().await.expect("connect");

        server.set_auth_response(serde_json::json!({
            "event": "error", "code": 1000, "data": {"message": "Invalid token"}
        }));
        server.drop_transport_for(0).await;
        listener.wait_for("reconnect_failed(1)").await;

        server.set_auth_response(serde_json::json!({ "event": "authenticated" }));
        client.set_credentials(credentials(None, None, Some("new-token"))).expect("set");
        client.connect_impl().await.expect("connect with the new credential");
        client.disconnect_impl().await;

        assert_eq!(
            server.auth_received().last(),
            Some(&serde_json::json!({"sdkToken": "new-token"})),
            "{:?}",
            server.auth_received()
        );
    }

    /// Anything but exactly one non-blank credential is 1004, and the next
    /// connection still sends the current one (#322).
    #[tokio::test(flavor = "multi_thread")]
    async fn invalid_credentials_are_a_config_error_and_keep_the_current_one() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        for bad in [
            credentials(None, None, None),
            credentials(Some("a"), None, Some("b")),
            credentials(None, Some("   "), None),
        ] {
            assert_config_error(client.set_credentials(bad));
        }
        client.connect_impl().await.expect("connect");
        client.disconnect_impl().await;

        assert_eq!(server.auth_received(), vec![serde_json::json!({"apikey": "test-key"})]);
    }

    /// A client built with a blank key cannot connect (1004); once a valid
    /// credential is set it connects with it (#322).
    #[tokio::test(flavor = "multi_thread")]
    async fn set_credentials_repairs_a_client_built_with_a_blank_key() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = WebSocketClient::new_with_full_config(
            "  ".to_string(),
            Arc::clone(&listener) as Arc<dyn WebSocketListener>,
            WebSocketEndpoint::Stock,
            Some(format!("ws://{}/marketdata", server.address())),
            None,
            None,
            None,
            None,
        );
        assert_config_error(client.connect_impl().await);

        client.set_credentials(credentials(None, Some("token"), None)).expect("set");
        client.connect_impl().await.expect("connect");
        client.disconnect_impl().await;

        assert_eq!(server.auth_received(), vec![serde_json::json!({"token": "token"})]);
    }

    fn probe_record(idle_probe_after_ms: u64, probe_timeout_ms: u64) -> HealthCheckConfigRecord {
        HealthCheckConfigRecord {
            enabled: Some(true),
            heartbeat_timeout_ms: 0,
            probe_enabled: true,
            idle_probe_after_ms,
            probe_timeout_ms,
        }
    }

    /// A zero-valued record is the full default: every field's zero means
    /// "use default", so C++ `Record{}` and a Go `Record{}` literal keep
    /// auto-reconnect and health check on (#158, #161).
    #[test]
    fn zero_valued_records_are_the_core_defaults() {
        let reconnect = ReconnectConfigRecord::default()
            .to_core()
            .expect("defaults are valid");
        let default = marketdata_core::ReconnectionConfig::default();
        assert!(
            reconnect.enabled,
            "zero ReconnectConfigRecord must keep auto-reconnect on"
        );
        assert_eq!(reconnect.max_attempts, default.max_attempts);
        assert_eq!(reconnect.initial_delay, default.initial_delay);
        assert_eq!(reconnect.max_delay, default.max_delay);

        let health = HealthCheckConfigRecord::default()
            .to_core()
            .expect("defaults are valid");
        assert!(
            health.enabled,
            "zero HealthCheckConfigRecord must keep health check on"
        );
        assert!(
            !health.probe_enabled,
            "zero HealthCheckConfigRecord must leave probing off"
        );
        assert_eq!(health.heartbeat_timeout, std::time::Duration::from_secs(35));
    }

    /// `auth_timeout_ms` reaches core's `ConnectionConfig`; its zero keeps
    /// the core default (10 s), so a zero record is the full default (#199).
    #[test]
    fn connection_record_sets_auth_timeout_and_zero_keeps_the_default() {
        let mut config = marketdata_core::ConnectionConfig::builder(
            "ws://127.0.0.1:1/x",
            AuthRequest::with_api_key("k"),
        )
        .build();

        ConnectionConfigRecord::default().apply(&mut config);
        assert_eq!(config.auth_timeout, marketdata_core::websocket::DEFAULT_AUTH_TIMEOUT);
        assert_eq!(config.auth_timeout, std::time::Duration::from_secs(10));

        ConnectionConfigRecord { auth_timeout_ms: 15_000 }.apply(&mut config);
        assert_eq!(config.auth_timeout, std::time::Duration::from_secs(15));

        // A later zero record leaves an earlier value alone: 0 is "unset".
        ConnectionConfigRecord { auth_timeout_ms: 0 }.apply(&mut config);
        assert_eq!(config.auth_timeout, std::time::Duration::from_secs(15));
    }

    fn client_for_url(
        endpoint: WebSocketEndpoint,
        base_url: Option<&str>,
        version: Option<StreamingVersionRecord>,
    ) -> Arc<WebSocketClient> {
        WebSocketClient::new_with_options(
            "test-key".to_string(),
            Arc::new(TestListener::new()) as Arc<dyn WebSocketListener>,
            endpoint,
            base_url.map(str::to_string),
            None,
            None,
            None,
            version,
            None,
            None,
        )
    }

    /// `url()` is core's resolved endpoint, readable before `connect()` (#245).
    #[test]
    fn url_is_the_resolved_endpoint() {
        let stock = client_for_url(WebSocketEndpoint::Stock, None, None);
        assert_eq!(stock.url().unwrap(), marketdata_core::urls::STOCK_WS);
        let futopt = client_for_url(WebSocketEndpoint::FutOpt, None, None);
        assert_eq!(futopt.url().unwrap(), marketdata_core::urls::FUTOPT_WS);
        assert!(futopt.url().unwrap().ends_with("/v1.1/futopt/streaming"));

        let custom = client_for_url(
            WebSocketEndpoint::FutOpt,
            Some("wss://staging.example.com/marketdata"),
            Some(StreamingVersionRecord { stock: None, futopt: Some("v1.0".to_string()) }),
        );
        assert_eq!(
            custom.url().unwrap(),
            "wss://staging.example.com/marketdata/v1.0/futopt/streaming"
        );
    }

    /// An invalid `version` or `base_url` fails `url()` with the
    /// `ConfigError` `connect()` returns (#245).
    #[test]
    fn url_reports_invalid_config_as_config_error() {
        let bad_version = client_for_url(
            WebSocketEndpoint::FutOpt,
            None,
            Some(StreamingVersionRecord { stock: None, futopt: Some("v9.9".to_string()) }),
        );
        let bad_base =
            client_for_url(WebSocketEndpoint::Stock, Some("wss://staging.example.com/marketdata/v1.0"), None);
        for client in [bad_version, bad_base] {
            match client.url() {
                Err(MarketDataError::ConfigError { info, .. }) => {
                    assert_eq!(info.code, marketdata_core::error_code::CONFIG, "{info:?}");
                }
                other => panic!("expected ConfigError, got {other:?}"),
            }
        }
    }

    /// The `base_url` rejection names the version option, not the Rust
    /// builder call (#316).
    #[test]
    fn versioned_base_url_hint_names_the_version_option() {
        let client =
            client_for_url(WebSocketEndpoint::FutOpt, Some("wss://staging.example.com/marketdata/v1.0"), None);
        match client.url() {
            Err(MarketDataError::ConfigError { info, .. }) => {
                assert!(info.message.contains("base_url must not include"), "{info:?}");
                assert!(info.message.ends_with(BASE_URL_WORDING.version_hint), "{info:?}");
                assert!(!info.message.contains("futopt_version"), "{info:?}");
            }
            other => panic!("expected ConfigError, got {other:?}"),
        }
    }

    /// A server that never answers the auth frame: `connect()` fails with
    /// `TimeoutError` (3001) after `auth_timeout_ms`, not the old 10 s (#199).
    #[tokio::test(flavor = "multi_thread")]
    async fn unanswered_auth_times_out_after_auth_timeout_ms() {
        let server = MockWsServer::start().await;
        server.set_answer_auth(false);
        let listener = Arc::new(TestListener::new());
        let client = WebSocketClient::new_with_credentials(
            CredentialsRecord {
                api_key: Some("test-key".to_string()),
                bearer_token: None,
                sdk_token: None,
            },
            Arc::clone(&listener) as Arc<dyn WebSocketListener>,
            WebSocketEndpoint::Stock,
            Some(format!("ws://{}/marketdata", server.address())),
            Some(ReconnectConfigRecord { enabled: Some(false), ..Default::default() }),
            None,
            None,
            None,
            None,
            Some(ConnectionConfigRecord { auth_timeout_ms: 300 }),
        )
        .expect("valid config");

        let started = std::time::Instant::now();
        let result = client.connect_impl().await;
        let elapsed = started.elapsed();

        match result {
            Err(MarketDataError::TimeoutError { msg, info }) => {
                assert_eq!(info.code, marketdata_core::error_code::TIMEOUT, "{info:?}");
                assert_eq!(msg, "WebSocket authentication");
            }
            other => panic!("expected TimeoutError, got {other:?}"),
        }
        assert!(elapsed >= std::time::Duration::from_millis(300), "{elapsed:?}");
        assert!(elapsed < std::time::Duration::from_secs(3), "took the old 10 s: {elapsed:?}");
        // `on_error` arrives from the event thread, after connect() returned.
        listener.wait_for("error(Timeout error: WebSocket authentication)").await;
        let last_error = listener.last_error.lock().unwrap().clone();
        assert_eq!(
            last_error.as_ref().map(|e| e.code),
            Some(marketdata_core::error_code::TIMEOUT),
            "{last_error:?}"
        );
    }

    /// Validation runs after the zero fields take their defaults (#153):
    /// `initial_delay_ms: 0` is "use 1000", never "below the 100 ms floor",
    /// so a zero record stays legal (#158, #161). Each field is checked on
    /// its own, since either one zeroed could trip the floor or the
    /// `max >= initial` check if it were validated before defaulting.
    #[test]
    fn reconnect_record_zeroes_are_defaulted_before_validation() {
        let default = marketdata_core::ReconnectionConfig::default();
        let cases = [
            ("all zero", ReconnectConfigRecord::default()),
            ("disabled", ReconnectConfigRecord { enabled: Some(false), ..Default::default() }),
            ("initial only", ReconnectConfigRecord { initial_delay_ms: 1_000, ..Default::default() }),
            ("max only", ReconnectConfigRecord { max_delay_ms: 60_000, ..Default::default() }),
        ];
        for (name, record) in cases {
            let config = record.to_core().unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(config.enabled, record.enabled.unwrap_or(default.enabled), "{name}");
            assert_eq!(config.max_attempts, default.max_attempts, "{name}");
            assert_eq!(config.initial_delay, default.initial_delay, "{name}");
            assert_eq!(config.max_delay, default.max_delay, "{name}");
        }
    }

    /// Core validates the record (#153): a delay below `MIN_INITIAL_DELAY_MS`
    /// or a `max_delay_ms` below `initial_delay_ms` is 1004, raised by the
    /// fallible constructor, as Node and Python raise it.
    #[test]
    fn reconnect_record_invalid_delays_are_a_config_error() {
        let cases = [
            (
                "initial below floor",
                ReconnectConfigRecord { initial_delay_ms: 1, ..Default::default() },
                "initial_delay must be >= 100ms",
            ),
            (
                "max below initial",
                ReconnectConfigRecord { initial_delay_ms: 5_000, max_delay_ms: 2_000, ..Default::default() },
                "max_delay (2000ms) must be >= initial_delay (5000ms)",
            ),
            (
                "invalid while disabled",
                ReconnectConfigRecord { enabled: Some(false), initial_delay_ms: 1, ..Default::default() },
                "initial_delay must be >= 100ms",
            ),
        ];
        for (name, record, expected) in cases {
            let result = WebSocketClient::new_with_credentials(
                CredentialsRecord {
                    api_key: Some("test-key".to_string()),
                    bearer_token: None,
                    sdk_token: None,
                },
                Arc::new(TestListener::new()),
                WebSocketEndpoint::Stock,
                None,
                Some(record),
                None,
                None,
                None,
                None,
                None,
            );
            match result {
                Err(MarketDataError::ConfigError { info, .. }) => {
                    assert_eq!(info.code, marketdata_core::error_code::CONFIG, "{name}: {info:?}");
                    assert!(info.message.contains(expected), "{name}: {info:?}");
                }
                Err(other) => panic!("{name}: expected CONFIG, got {other:?}"),
                Ok(_) => panic!("{name}: expected CONFIG, got a client"),
            }
        }
    }

    /// A constructor that cannot fail returns the reconnect error from
    /// `connect()`, as it does the health check error (#153).
    #[tokio::test(flavor = "multi_thread")]
    async fn deferred_reconnect_error_is_returned_by_connect() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(
            &server,
            Arc::clone(&listener),
            Some(ReconnectConfigRecord { initial_delay_ms: 1, ..Default::default() }),
        );
        match client.connect_impl().await {
            Err(MarketDataError::ConfigError { info, .. }) => {
                assert_eq!(info.code, marketdata_core::error_code::CONFIG, "{info:?}");
                assert!(info.message.contains("initial_delay must be >= 100ms (got 1ms)"), "{info:?}");
                assert!(!info.message.contains("Configuration error: Configuration error"), "{info:?}");
            }
            other => panic!("expected CONFIG, got {other:?}"),
        }
        assert_eq!(listener.connected_count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn health_check_record_zeroes_take_the_core_defaults() {
        let config = probe_record(0, 0).to_core().expect("defaults are valid");
        assert!(config.probe_enabled);
        assert_eq!(config.heartbeat_timeout, std::time::Duration::from_secs(35));
        assert_eq!(config.idle_probe_after_or_default(), std::time::Duration::from_secs(30));
        assert_eq!(config.probe_timeout_or_default(), std::time::Duration::from_secs(5));
    }

    /// Core validates the record: a value below its floor is 1004, raised
    /// by the fallible constructor (#150).
    #[test]
    fn health_check_below_its_floor_is_a_config_error() {
        let listener = Arc::new(TestListener::new());
        let result = WebSocketClient::new_with_credentials(
            CredentialsRecord {
                api_key: Some("test-key".to_string()),
                bearer_token: None,
                sdk_token: None,
            },
            listener,
            WebSocketEndpoint::Stock,
            None,
            None,
            Some(probe_record(1_000, 0)),
            None,
            None,
            None,
            None,
        );
        match result {
            Err(MarketDataError::ConfigError { info, .. }) => {
                assert_eq!(info.code, marketdata_core::error_code::CONFIG, "{info:?}");
            }
            Err(other) => panic!("expected CONFIG, got {other:?}"),
            Ok(_) => panic!("expected CONFIG, got a client"),
        }
    }

    /// A constructor that cannot fail returns the error from `connect()`.
    #[tokio::test(flavor = "multi_thread")]
    async fn deferred_health_check_error_is_returned_by_connect() {
        let server = MockWsServer::start().await;
        let client = WebSocketClient::new_with_full_config(
            "test-key".to_string(),
            Arc::new(TestListener::new()),
            WebSocketEndpoint::Stock,
            Some(format!("ws://{}/marketdata", server.address())),
            None,
            Some(HealthCheckConfigRecord {
                enabled: Some(true),
                heartbeat_timeout_ms: 1_000,
                probe_enabled: false,
                idle_probe_after_ms: 0,
                probe_timeout_ms: 0,
            }),
            None,
            None,
        );
        match client.connect_impl().await {
            Err(MarketDataError::ConfigError { info, .. }) => {
                assert_eq!(info.code, marketdata_core::error_code::CONFIG, "{info:?}");
                assert!(!info.message.contains("Configuration error: Configuration error"), "{info:?}");
            }
            other => panic!("expected CONFIG, got {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn measure_latency_returns_milliseconds_and_keeps_its_pong() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::recording_messages());
        let client = mock_client(&server, Arc::clone(&listener), None);

        client.connect_impl().await.expect("connect");
        let latency = client.measure_latency_impl(None).await.expect("latency");
        client.disconnect_impl().await;
        listener.wait_for("disconnected(false)").await;

        assert!((0.0..5_000.0).contains(&latency), "{latency}");
        assert!(!listener.events().iter().any(|e| e == "message(pong)"), "{:?}", listener.events());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn measure_latency_needs_a_connection() {
        let server = MockWsServer::start().await;
        let client = mock_client(&server, Arc::new(TestListener::new()), None);
        match client.measure_latency_impl(None).await {
            Err(MarketDataError::ClientClosed { info }) => {
                assert_eq!(info.code, marketdata_core::error_code::CLIENT_CLOSED, "{info:?}");
            }
            other => panic!("expected CLIENT_CLOSED, got {other:?}"),
        }
    }

    /// Assert `error` is the 2010 `connect()` gave up on a `disconnect()`
    /// (#121).
    fn assert_client_closed(error: MarketDataError) {
        match error {
            MarketDataError::ClientClosed { info } => {
                assert_eq!(info.code, marketdata_core::error_code::CLIENT_CLOSED, "{info:?}");
                assert!(info.message.starts_with("Connection aborted"), "{info:?}");
            }
            other => panic!("expected CLIENT_CLOSED, got {other:?}"),
        }
    }

    /// Assert `result` is the 2011 refusal of a second `connect()` (#119).
    fn assert_already_connected(result: Result<(), MarketDataError>) {
        match result {
            Err(MarketDataError::WebSocketError { info, .. }) => {
                assert_eq!(info.code, marketdata_core::error_code::ALREADY_CONNECTED, "{info:?}");
            }
            other => panic!("expected ALREADY_CONNECTED, got {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn connect_while_connected_is_refused_and_keeps_the_connection() {
        // Room for a second connection, so opening one would show.
        let server = MockWsServer::start_with_capacity(2).await;
        let listener = Arc::new(TestListener::recording_messages());
        let client = mock_client(&server, Arc::clone(&listener), None);

        client.connect_impl().await.expect("connect");
        assert_already_connected(client.connect_impl().await);
        assert!(client.is_connected());

        // The first connection's messages are still forwarded.
        server
            .inject_frame_for(0, marketdata_core::models::streaming::StreamMessage::Pong { state: None })
            .await;
        listener.wait_for("message(pong)").await;
        client.disconnect_impl().await;
        listener.wait_for("disconnected(false)").await;
        assert_eq!(
            listener.events(),
            vec![
                "connected".to_string(),
                "authenticated(None)".to_string(),
                "message(authenticated)".to_string(),
                "message(pong)".to_string(),
                "disconnected(false)".to_string(),
            ]
        );

        // After disconnect() a new connection is allowed.
        client.connect_impl().await.expect("connect after disconnect");
        assert!(client.is_connected());
        client.disconnect_impl().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_connect_is_refused() {
        let server = MockWsServer::start_with_capacity(2).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        let (first, second) = tokio::join!(client.connect_impl(), client.connect_impl());

        first.expect("first connect");
        assert_already_connected(second);
        assert!(client.is_connected());
        client.disconnect_impl().await;
        assert_eq!(listener.connected_count.load(Ordering::SeqCst), 1);
    }

    /// `info.code` of any error.
    fn error_code(error: &MarketDataError) -> i32 {
        match error {
            MarketDataError::ConnectionError { info, .. }
            | MarketDataError::AuthError { info, .. }
            | MarketDataError::RateLimitError { info, .. }
            | MarketDataError::InvalidSymbol { info, .. }
            | MarketDataError::ParseError { info, .. }
            | MarketDataError::TimeoutError { info, .. }
            | MarketDataError::WebSocketError { info, .. }
            | MarketDataError::ClientClosed { info }
            | MarketDataError::ConfigError { info, .. }
            | MarketDataError::ApiError { info, .. }
            | MarketDataError::Other { info, .. } => info.code,
        }
    }

    fn reconnect_every(max_attempts: u32, delay_ms: u64) -> Option<ReconnectConfigRecord> {
        Some(ReconnectConfigRecord {
            enabled: Some(true),
            max_attempts,
            initial_delay_ms: delay_ms,
            max_delay_ms: delay_ms,
        })
    }

    /// A connected client whose connection the server then drops, once
    /// `on_disconnected(true)` has been handled. Beyond `capacity` the server
    /// accepts no connection, so reconnect attempts fail.
    async fn lost_connection(
        capacity: usize,
        reconnect: Option<ReconnectConfigRecord>,
    ) -> (MockWsServer, Arc<TestListener>, Arc<WebSocketClient>) {
        let server = MockWsServer::start_with_capacity(capacity).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), reconnect);
        let _ = listener.client.set(Arc::downgrade(&client));
        client.connect_impl().await.expect("connect");
        server.drop_transport_for(0).await;
        listener.wait_for("disconnected(true)").await;
        (server, listener, client)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn connect_in_on_disconnected_joins_the_reconnect() {
        let server = MockWsServer::start_with_capacity(3).await;
        let listener = Arc::new(TestListener::new());
        listener.connect_on_disconnect.store(true, Ordering::SeqCst);
        let client = mock_client(&server, Arc::clone(&listener), reconnect_every(0, 100));
        let _ = listener.client.set(Arc::downgrade(&client));

        client.connect_impl().await.expect("connect");
        server.drop_transport_for(0).await;
        listener.wait_for("connect(ok)").await;
        listener.wait_authenticated(2).await;
        // The reconnect's connection only: no third one.
        assert_eq!(listener.connected_count.load(Ordering::SeqCst), 2, "{:?}", listener.events());
        assert!(client.is_connected());

        // Joining the reconnect is not warned about (#242).
        assert_eq!(conflict_warnings(&listener), Vec::<String>::new());

        // Once its `on_authenticated` is delivered, it is refused again.
        assert_already_connected(client.connect_impl().await);
        client.disconnect_impl().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn connect_during_backoff_waits_and_disconnect_ends_it_with_2010() {
        let (_server, _listener, client) = lost_connection(1, reconnect_every(0, 5000)).await;

        let join = tokio::spawn({
            let client = Arc::clone(&client);
            async move { client.connect_impl().await }
        });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(!join.is_finished(), "connect() did not wait on the reconnect");

        let started = std::time::Instant::now();
        client.disconnect_impl().await;
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), join)
            .await
            .expect("connect() returned")
            .unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "disconnect() waited out the backoff");
        assert_client_closed(result.expect_err("connect() during the backoff"));
    }

    /// Like core's client, every caller waits on the one reconnect and gets
    /// its outcome.
    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_connects_during_reconnect_all_join_it() {
        let (_server, listener, client) = lost_connection(2, reconnect_every(0, 1000)).await;

        let (first, second) = tokio::join!(client.connect_impl(), client.connect_impl());
        first.expect("first join");
        second.expect("second join");
        assert!(client.is_connected());
        listener.wait_authenticated(2).await;
        assert_eq!(listener.connected_count.load(Ordering::SeqCst), 2);
        client.disconnect_impl().await;
    }

    /// Calls that start at the same moment on different threads all wait:
    /// none is refused because another keeps others out while it
    /// decides (#268).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn parallel_connects_during_backoff_all_wait() {
        const CALLERS: usize = 32;
        const ROUNDS: usize = 20;
        let (_server, _listener, client) = lost_connection(1, reconnect_every(0, 30_000)).await;

        let mut returned = Vec::new();
        for _ in 0..ROUNDS {
            let start = Arc::new(tokio::sync::Barrier::new(CALLERS));
            let connects: Vec<_> = (0..CALLERS)
                .map(|_| {
                    let (client, start) = (Arc::clone(&client), Arc::clone(&start));
                    tokio::spawn(async move {
                        start.wait().await;
                        client.connect_impl().await
                    })
                })
                .collect();
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            for connect in connects {
                if connect.is_finished() {
                    returned.push(connect.await.expect("join"));
                } else {
                    connect.abort();
                }
            }
        }
        assert!(returned.is_empty(), "{} returned during the backoff: {:?}", returned.len(), returned.first());
        client.disconnect_impl().await;
    }

    fn conflict_warnings(listener: &TestListener) -> Vec<String> {
        listener.events().into_iter().filter(|e| e.contains("automatic reconnect")).collect()
    }

    /// `disconnect()` soon after an automatic reconnect and then
    /// `connect()`, as code that also reconnects on its own does, reaches
    /// `on_error` as code 3006 from that `connect()`, once per client,
    /// though each connection has its own core client (#226, #242).
    #[tokio::test(flavor = "multi_thread")]
    async fn connect_after_a_disconnect_soon_after_a_reconnect_is_reported_once_per_client() {
        let (server, listener, client) = lost_connection(5, reconnect_every(0, 100)).await;
        for round in 0..2 {
            listener.wait_authenticated(2 * round + 2).await;
            client.disconnect_impl().await;
            listener.wait_for("disconnected(false)").await;
            if round == 0 {
                assert_eq!(conflict_warnings(&listener), Vec::<String>::new());
            }
            client.connect_impl().await.expect("connect");
            if round == 0 {
                // `connect()` does not wait for the listener, which may be
                // told after it has returned (#611). The warning comes before
                // this connection's `authenticated`.
                listener.wait_authenticated(3).await;
                let last = listener.last_error.lock().unwrap().clone().expect("an error");
                assert_eq!(last.code, marketdata_core::error_code::RECONNECT_CONFLICT);
                server.drop_transport_for(2).await;
            }
        }
        // Returns once the listener has been told everything.
        client.disconnect_impl().await;
        assert_eq!(conflict_warnings(&listener).len(), 1, "{:?}", listener.events());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_connects_during_reconnect_all_get_3005() {
        let (_server, _listener, client) = lost_connection(1, reconnect_every(1, 1000)).await;

        let (first, second) = tokio::join!(client.connect_impl(), client.connect_impl());
        for result in [first, second] {
            let error = result.expect_err("the only attempt fails");
            assert_eq!(error_code(&error), marketdata_core::error_code::RECONNECT_FAILED, "{error:?}");
        }
        client.disconnect_impl().await;
    }

    /// #474: the client connects again while the aborted `connect()` has yet
    /// to settle; settling after, that one leaves the new connection alone.
    /// `authenticate` is whether core had connected it by then.
    async fn connect_before_the_aborted_one_settles(authenticate: bool) {
        let server = MockWsServer::start_with_capacity(2).await;
        if !authenticate {
            server.set_auth_response(serde_json::json!({"event": "pong"}));
        }
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), no_reconnect());

        let (at_tx, mut at_rx) = tokio::sync::mpsc::unbounded_channel();
        let (resume, paused) = std::sync::mpsc::channel::<()>();
        let first = tokio::task::spawn_blocking({
            let client = Arc::clone(&client);
            move || {
                // Once core is done, before the entry is looked at.
                AFTER_CONNECTED.with(|slot| {
                    *slot.borrow_mut() = Some(std::rc::Rc::new(move || {
                        let _ = at_tx.send(());
                        let _ = paused.recv_timeout(std::time::Duration::from_secs(20));
                    }));
                });
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                let result = rt.block_on(client.connect_impl());
                AFTER_CONNECTED.with(|slot| *slot.borrow_mut() = None);
                result
            }
        });
        if authenticate {
            at_rx.recv().await.expect("core connected");
        } else {
            listener.wait_for("connected").await;
        }
        let disconnecting = tokio::spawn({
            let client = Arc::clone(&client);
            async move { client.disconnect_impl().await }
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while client.slot.phase() != Phase::Idle {
            assert!(std::time::Instant::now() < deadline, "the claim was not released");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert!(!first.is_finished());

        server.set_auth_response(serde_json::json!({"event": "authenticated"}));
        client.connect_impl().await.expect("connect right after the abort");
        resume.send(()).unwrap();
        disconnecting.await.unwrap();
        assert_client_closed(first.await.unwrap().expect_err("the first connect() was aborted"));
        assert!(client.is_connected(), "the new connection is gone");
        client.disconnect_impl().await;
        assert!(!client.is_connected());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn connect_right_after_aborting_a_connect() {
        connect_before_the_aborted_one_settles(false).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn connect_right_after_aborting_a_connect_core_had_connected() {
        connect_before_the_aborted_one_settles(true).await;
    }

    /// #474: `disconnect()` then `connect()` in a listener method of the
    /// connection being opened, or `connect()` alone in the `on_disconnected`
    /// of one aborted elsewhere.
    fn connect_again_in_the_listener(in_disconnected: bool) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let server = Arc::new(rt.block_on(MockWsServer::start_with_capacity(2)));
        server.set_auth_response(serde_json::json!({"event": "pong"}));
        let listener = Arc::new(HookListener::default());
        let client = hook_client(&server, &listener);
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let handle = rt.handle().clone();
        let hook: Hook = Box::new({
            let server = Arc::clone(&server);
            move |n, client: &Arc<WebSocketClient>| {
                if n != 1 {
                    return;
                }
                if !in_disconnected {
                    handle.block_on(client.disconnect_impl());
                }
                // Only now: the first connect is not to succeed.
                server.set_auth_response(serde_json::json!({"event": "authenticated"}));
                let _ = tx.lock().unwrap().send(handle.block_on(client.connect_impl()));
            }
        });
        let slot = if in_disconnected { &listener.disconnected_hook } else { &listener.connected_hook };
        assert!(slot.set(hook).is_ok());

        let first = rt.spawn({
            let client = Arc::clone(&client);
            async move { client.connect_impl().await }
        });
        if in_disconnected {
            until("not connected", || listener.connected.load(Ordering::SeqCst) == 1);
            rt.block_on(client.disconnect_impl());
        }
        rx.recv_timeout(HOOK_LIMIT).expect("the hook returned").expect("connect in the listener");
        assert_client_closed(rt.block_on(first).unwrap().expect_err("the first connect() was aborted"));
        assert!(client.is_connected(), "the new connection is gone");
        rt.block_on(client.disconnect_impl());
    }

    #[test]
    fn abort_and_connect_in_on_connected() {
        connect_again_in_the_listener(false);
    }

    #[test]
    fn connect_in_on_disconnected_of_an_aborted_connect() {
        connect_again_in_the_listener(true);
    }

    /// #474: the same for the `*_sync` methods, with no wait for the aborted
    /// `connect_sync()` to return.
    #[cfg(feature = "cpp")]
    #[test]
    fn connect_sync_right_after_aborting_a_connect_sync() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start_with_capacity(2));
        server.set_auth_response(serde_json::json!({"event": "pong"}));
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        let connecting = spawn_connect_sync(&client);
        wait_for_blocking(&listener, "connected");
        client.disconnect_sync();
        server.set_auth_response(serde_json::json!({"event": "authenticated"}));
        client.connect_sync().expect("connect_sync right after the abort");
        let first = connecting.recv_timeout(ABORT_LIMIT).expect("connect_sync() returned");
        assert_client_closed(first.expect_err("the first connect_sync() was aborted"));
        client.measure_latency_sync(Some(2000)).expect("the new connection is working");
        client.disconnect_sync();
    }

    /// #451: a `connect()` waiting on the reconnect, which came up and was
    /// closed by the server before a `disconnect()`. The wait ends with
    /// nothing left to wait for, and must not open a new connection.
    #[tokio::test]
    async fn disconnect_ends_a_connect_whose_reconnect_the_server_closed() {
        let server = MockWsServer::start_with_capacity(3).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), reconnect_every(0, 1000));
        client.connect_impl().await.expect("connect");
        server.drop_transport_for(0).await;
        listener.wait_for("disconnected(true)").await;

        // Its first poll starts the wait; the next one is after the disconnect.
        let mut joining = Box::pin(client.connect_impl());
        let polled = poll_once(&mut joining).await;
        assert!(polled.is_none(), "did not wait: {polled:?}");
        wait_connected(&client, true).await;
        server.close_for(1, 1000, "bye").await;
        wait_closed(&client, true).await;
        let disconnect = client.begin_disconnect();

        assert_client_closed(joining.await.expect_err("the client was disconnected"));
        client.finish_disconnect(disconnect, false).await;
        assert!(!client.is_connected(), "connected after disconnect()");
        assert!(client.is_closed());
        assert_eq!(listener.connected_count.load(Ordering::SeqCst), 2);

        client.connect_impl().await.expect("connect after disconnect()");
        client.disconnect_impl().await;
    }

    /// #568: disconnected once let in, before its connection can be aborted.
    /// The next connect is let in at once, and the late one leaves it alone.
    #[tokio::test(flavor = "multi_thread")]
    async fn connect_right_after_a_disconnect_that_found_no_connection_to_abort() {
        let server = MockWsServer::start_with_capacity(2).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), no_reconnect());

        let (at_tx, mut at_rx) = tokio::sync::mpsc::unbounded_channel();
        let (resume, paused) = std::sync::mpsc::channel::<()>();
        let first = tokio::task::spawn_blocking({
            let client = Arc::clone(&client);
            move || {
                BEFORE_HANDSHAKE.with(|slot| {
                    *slot.borrow_mut() = Some(Box::new(move || {
                        let _ = at_tx.send(());
                        let _ = paused.recv_timeout(std::time::Duration::from_secs(20));
                    }));
                });
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                rt.block_on(client.connect_impl())
            }
        });
        at_rx.recv().await.expect("about to open its connection");
        assert_eq!(client.slot.phase(), Phase::Opening);
        client.disconnect_impl().await;

        client.connect_impl().await.expect("connect right after the disconnect");
        resume.send(()).unwrap();
        assert_client_closed(first.await.unwrap().expect_err("the first connect() was aborted"));
        assert!(client.is_connected(), "the new connection is gone");
        assert!(!client.is_closed(), "the state of the first connect() replaced the new one's");
        assert_nothing_of_the_aborted_connect(&client, &listener);
        client.disconnect_impl().await;
        until("a reader did not end", || Arc::strong_count(&listener) == 2);
    }

    /// Nothing of a connect aborted before it opened its connection reaches
    /// the listener, or `last_disconnect()`: to the listener it would be the
    /// end of the one connected since. The listener is held by the test, the
    /// client, and the reader of that connection: with no other left, the
    /// aborted connect's reader has ended.
    fn assert_nothing_of_the_aborted_connect(client: &WebSocketClient, listener: &Arc<TestListener>) {
        until("the reader of the aborted connect did not end", || Arc::strong_count(listener) == 3);
        until("not authenticated", || listener.events().len() >= 2);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let events = listener.events();
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0], "connected");
        assert!(events[1].starts_with("authenticated"), "{events:?}");
        assert!(client.last_disconnect().is_none(), "{:?}", client.last_disconnect());
        assert!(client.is_connected());
    }

    /// The same with nothing connected since: no event either, and
    /// `is_closed()`.
    #[tokio::test]
    async fn a_connect_aborted_before_it_opens_a_connection_reports_nothing() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), no_reconnect());
        BEFORE_HANDSHAKE.with(|slot| {
            let client = Arc::clone(&client);
            // Nothing to wait for yet.
            *slot.borrow_mut() = Some(Box::new(move || drop(client.begin_disconnect())));
        });
        assert_client_closed(client.connect_impl().await.expect_err("the client was disconnected"));
        assert!(client.is_closed());
        // This test and `client` hold the last two.
        until("its reader did not end", || Arc::strong_count(&listener) == 2);
        assert!(listener.events().is_empty(), "{:?}", listener.events());
        assert!(client.last_disconnect().is_none());
        client.disconnect_impl().await;
        assert!(listener.events().is_empty(), "{:?}", listener.events());
    }

    /// The same through the C++ calls.
    #[cfg(feature = "cpp")]
    #[test]
    fn connect_sync_right_after_a_disconnect_that_found_no_connection_to_abort() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let server = rt.block_on(MockWsServer::start_with_capacity(2));
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), no_reconnect());
        BEFORE_HANDSHAKE.with(|slot| {
            let client = Arc::clone(&client);
            *slot.borrow_mut() = Some(Box::new(move || {
                client.disconnect_sync();
                let next = std::thread::spawn({
                    let client = Arc::clone(&client);
                    move || client.connect_sync()
                });
                next.join().unwrap().expect("connect right after the disconnect");
            }));
        });
        assert_client_closed(client.connect_sync().expect_err("the first one was aborted"));
        assert_nothing_of_the_aborted_connect(&client, &listener);
        // Its runtime was left in place.
        client.ping_sync(None).expect("ping");
        client.disconnect_sync();
        until("a reader did not end", || Arc::strong_count(&listener) == 2);
    }

    /// A `connect()` dropped during its handshake leaves its listener method
    /// running: the next `disconnect()` waits for that one.
    #[tokio::test]
    async fn disconnect_waits_for_the_listener_of_a_dropped_connect() {
        let server = MockWsServer::start().await;
        server.set_auth_response(serde_json::json!({"event": "pong"}));
        let listener = Arc::new(HookListener::default());
        let client = hook_client(&server, &listener);
        let (entered_tx, entered) = std::sync::mpsc::channel::<()>();
        let (let_go, held) = std::sync::mpsc::channel::<()>();
        let (entered_tx, held) = (Mutex::new(entered_tx), Mutex::new(held));
        let returned = Arc::new(AtomicBool::new(false));
        let _ = listener.connected_hook.set(Box::new({
            let returned = Arc::clone(&returned);
            move |_, _| {
                let _ = entered_tx.lock().unwrap().send(());
                let _ = held.lock().unwrap().recv_timeout(std::time::Duration::from_secs(10));
                returned.store(true, Ordering::SeqCst);
            }
        }));

        let mut connecting = Box::pin(client.connect_impl());
        while entered.try_recv().is_err() {
            assert!(poll_once(&mut connecting).await.is_none(), "connect() returned");
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        drop(connecting);

        let mut disconnecting = Box::pin(client.disconnect_impl());
        tokio::select! {
            () = &mut disconnecting => panic!("did not wait for the listener"),
            () = tokio::time::sleep(std::time::Duration::from_millis(200)) => {}
        }
        assert!(!returned.load(Ordering::SeqCst));
        let_go.send(()).unwrap();
        disconnecting.await;
        assert!(returned.load(Ordering::SeqCst), "returned before the listener did");
    }

    /// #568: `disconnect_sync()` with nothing to close still ends a
    /// `connect_sync()` that has begun.
    #[cfg(feature = "cpp")]
    #[test]
    fn disconnect_sync_ends_a_connect_that_has_only_begun() {
        let client = WebSocketClient::new("test-key".to_string(), Arc::new(TestListener::new()));
        BEFORE_RUNTIME.with(|slot| {
            let client = Arc::clone(&client);
            *slot.borrow_mut() = Some(Box::new(move || client.disconnect_sync()));
        });
        assert_client_closed(client.connect_sync().expect_err("the client was disconnected"));
        assert!(client.is_closed());
        assert!(client.client().is_none());
    }

    /// #568: ended before it was let in, after a connect that had failed. The
    /// state of that one does not hide that the client was disconnected.
    #[tokio::test]
    async fn is_closed_after_ending_a_connect_that_follows_a_failed_one() {
        let server = MockWsServer::start_with_capacity(2).await;
        server.set_auth_response(serde_json::json!({
            "event": "error", "code": 1000, "data": {"message": "Invalid token"}
        }));
        let client = mock_client(&server, Arc::new(TestListener::new()), no_reconnect());
        client.connect_impl().await.expect_err("rejected");
        assert!(!client.is_closed(), "failed, not closed");

        let attempt = client.slot.begin();
        client.disconnect_impl().await;
        let (_, result) = client.connect_with_path(attempt).await;
        assert_client_closed(result.map(drop).expect_err("the client was disconnected"));
        assert!(client.is_closed());

        // As before: the next one has a state of its own.
        client.connect_impl().await.expect_err("rejected");
        assert!(!client.is_closed(), "failed, not closed");
    }

    /// Poll `future` once.
    async fn poll_once<F: std::future::Future + Unpin>(future: &mut F) -> Option<F::Output> {
        std::future::poll_fn(|cx| {
            std::task::Poll::Ready(match std::pin::Pin::new(&mut *future).poll(cx) {
                std::task::Poll::Ready(output) => Some(output),
                std::task::Poll::Pending => None,
            })
        })
        .await
    }

    /// The same for `connect_sync()`, disconnected as it is about to open its
    /// connection.
    #[cfg(feature = "cpp")]
    #[test]
    fn disconnect_as_connect_sync_opens_its_connection_ends_it() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start_with_capacity(2));
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);
        let hook = Arc::clone(&client);
        BEFORE_HANDSHAKE.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move || {
                // Nothing to wait for yet.
                drop(hook.begin_disconnect());
            }));
        });

        assert_client_closed(client.connect_sync().expect_err("the client was disconnected"));
        assert!(!client.is_connected(), "connected after the disconnect");
        assert!(client.is_closed());
        assert_eq!(listener.connected_count.load(Ordering::SeqCst), 0);

        client.connect_sync().expect("connect_sync after the disconnect");
        client.disconnect_sync();
    }

    /// #474: the claim goes with a `connect()` dropped before it returns.
    #[tokio::test]
    async fn connect_after_dropping_a_connect() {
        let server = MockWsServer::start_with_capacity(2).await;
        server.set_auth_response(serde_json::json!({"event": "pong"}));
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), no_reconnect());

        let mut first = Box::pin(client.connect_impl());
        tokio::select! {
            result = &mut first => panic!("connect() returned: {result:?}"),
            () = listener.wait_for("connected") => {}
        }
        drop(first);

        server.set_auth_response(serde_json::json!({"event": "authenticated"}));
        client.connect_impl().await.expect("connect after the drop");
        client.disconnect_impl().await;
    }

    /// Takes a while to drop, and tells when it has.
    struct SlowToDrop(Arc<AtomicBool>);

    impl Drop for SlowToDrop {
        fn drop(&mut self) {
            std::thread::sleep(std::time::Duration::from_millis(100));
            self.0.store(true, Ordering::SeqCst);
        }
    }

    impl WebSocketListener for SlowToDrop {
        fn on_connected(&self) {}
        fn on_authenticated(&self, _data_json: Option<String>) {}
        fn on_unauthenticated(&self, _data_json: Option<String>) {}
        fn on_disconnected(&self, _will_reconnect: bool) {}
        fn on_message(&self, _message: StreamMessage) {}
        fn on_error(&self, _error: ErrorInfo) {}
        fn on_reconnecting(&self, _attempt: u32) {}
        fn on_reconnect_failed(&self, _attempts: u32) {}
        fn on_messages_dropped(&self, _count: u64) {}
    }

    /// #463: what `disconnect()` waits for comes after the reader has let go
    /// of the listener.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_finished_reader_no_longer_holds_the_listener() {
        let core = CoreWebSocketClient::new(marketdata_core::ConnectionConfig::fugle_stock(
            AuthRequest::with_api_key("test-key"),
        ));
        let dropped = Arc::new(AtomicBool::new(false));
        let (_release, released) = std::sync::mpsc::channel();
        let reader = spawn_stream_reader(
            1,
            core.stream_receiver(),
            Arc::new(SlowToDrop(Arc::clone(&dropped))),
            Arc::default(),
            Delivered::default(),
            Arc::default(),
            Arc::default(),
            released,
            KeptClient::default(),
        )
        .expect("the thread started");
        assert!(!dropped.load(Ordering::SeqCst));
        drop(core);
        tokio::time::timeout(std::time::Duration::from_secs(5), reader.finished())
            .await
            .expect("the reader ended");
        assert!(dropped.load(Ordering::SeqCst));
    }

    /// A stream reader fed by a [`FakeStream`]: no server, no core client.
    struct FakeReader {
        fake: FakeStream,
        listener: Arc<TestListener>,
        stopping: Arc<AtomicBool>,
        release: ReleaseAuthenticated,
        reader: StreamReader,
    }

    impl FakeReader {
        fn start(message_buffer: usize) -> Self {
            let config = marketdata_core::ConnectionConfig::builder("ws://127.0.0.1", AuthRequest::with_api_key("k"))
                .message_buffer(message_buffer)
                .build();
            let (fake, stream) = FakeStream::new(&config);
            let listener = Arc::new(TestListener::recording_messages());
            let stopping = Arc::new(AtomicBool::new(false));
            let (release, released) = std::sync::mpsc::channel();
            let reader = spawn_stream_reader(
                1,
                stream,
                Arc::clone(&listener) as Arc<dyn WebSocketListener>,
                Arc::clone(&stopping),
                Delivered::default(),
                Arc::default(),
                Arc::default(),
                released,
                KeptClient::default(),
            )
            .expect("the thread started");
            Self { fake, listener, stopping, release, reader }
        }

        /// What the listener was told, once the reader has ended after the
        /// final event, not for want of a client.
        async fn ended(self) -> Vec<String> {
            drop(self.release);
            tokio::time::timeout(std::time::Duration::from_secs(5), self.reader.finished())
                .await
                .expect("the reader ended");
            drop(self.fake);
            self.listener.events()
        }
    }

    const AUTH: &str = r#"{"event":"authenticated"}"#;
    const DATA: &str = r#"{"event":"data"}"#;

    /// #569: the reader on its own. The frames of a rejected attempt are left
    /// out, and it ends after `ReconnectFailed`.
    #[tokio::test]
    async fn the_reader_forwards_messages_of_authenticated_connections_only() {
        let r = FakeReader::start(100);
        r.fake.connected();
        r.fake.authenticated(&[DATA, AUTH]);
        r.fake.message(DATA);
        r.fake.disconnected(true);
        r.fake.reconnecting(1);
        r.fake.connected();
        r.fake.unauthenticated(&[DATA, r#"{"event":"error"}"#]);
        r.fake.reconnect_failed(1);
        assert_eq!(
            r.ended().await,
            [
                "connected",
                "authenticated(None)",
                "message(data)",
                "message(authenticated)",
                "message(data)",
                "disconnected(true)",
                "reconnecting(1)",
                "connected",
                "unauthenticated(None)",
                "reconnect_failed(1)",
            ]
        );
    }

    /// Dropped by a full queue, the `authenticated` frame holds nothing up.
    #[tokio::test]
    async fn the_reader_goes_on_without_a_dropped_auth_frame() {
        let r = FakeReader::start(1);
        // Held at `on_authenticated`, so the queue stays full until then.
        r.fake.authenticated(&[DATA, AUTH]);
        assert_eq!(r.fake.messages_dropped(), 1);
        r.fake.disconnected(false);
        let events = r.ended().await;
        assert_eq!(events.first().map(String::as_str), Some("authenticated(None)"), "{events:?}");
        assert_eq!(events.last().map(String::as_str), Some("disconnected(false)"), "{events:?}");
        let messages: Vec<_> = events.iter().filter(|e| e.starts_with("message(")).collect();
        assert_eq!(messages, ["message(data)"], "{events:?}");
    }

    /// After `disconnect()` was called, events still arrive; messages do not.
    #[tokio::test]
    async fn the_reader_forwards_no_message_once_stopping() {
        let r = FakeReader::start(100);
        r.fake.authenticated(&[AUTH]);
        r.fake.message(DATA);
        r.stopping.store(true, Ordering::SeqCst);
        r.fake.disconnected(false);
        assert_eq!(r.ended().await, ["authenticated(None)", "disconnected(false)"]);
    }

    /// The join runs on the stream reader, which `disconnect()` waits for.
    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_while_on_disconnected_waits_on_the_reconnect() {
        let server = MockWsServer::start_with_capacity(1).await;
        let listener = Arc::new(TestListener::new());
        listener.connect_on_disconnect.store(true, Ordering::SeqCst);
        let client = mock_client(&server, Arc::clone(&listener), reconnect_every(0, 5000));
        let _ = listener.client.set(Arc::downgrade(&client));

        client.connect_impl().await.expect("connect");
        server.drop_transport_for(0).await;
        listener.wait_for("disconnected(true)").await;
        assert!(!listener.events().iter().any(|e| e.starts_with("connect(")), "{:?}", listener.events());

        let started = std::time::Instant::now();
        tokio::time::timeout(std::time::Duration::from_secs(5), client.disconnect_impl())
            .await
            .expect("disconnect() returned");
        assert!(started.elapsed() < std::time::Duration::from_secs(2), "disconnect() waited out the backoff");
        // disconnect() waited for the listener, this call included.
        let code = marketdata_core::error_code::CLIENT_CLOSED;
        assert!(listener.events().contains(&format!("connect({code})")), "{:?}", listener.events());
        assert_eq!(Arc::strong_count(&listener), 2, "the stream reader is still running");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn connect_during_reconnect_fails_with_3005_when_the_attempts_run_out() {
        let (_server, _listener, client) = lost_connection(1, reconnect_every(1, 1000)).await;

        let error = client.connect_impl().await.expect_err("the only attempt fails");
        assert!(matches!(error, MarketDataError::WebSocketError { .. }), "{error:?}");
        assert_eq!(error_code(&error), marketdata_core::error_code::RECONNECT_FAILED);
        client.disconnect_impl().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn connect_during_reconnect_fails_with_auth_error_when_it_is_rejected() {
        let server = MockWsServer::start_with_capacity(2).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), reconnect_every(0, 1000));
        client.connect_impl().await.expect("connect");
        server.set_auth_response(serde_json::json!({
            "event": "error", "code": 1000, "data": {"message": "Invalid token"}
        }));
        server.drop_transport_for(0).await;
        listener.wait_for("disconnected(true)").await;

        let error = client.connect_impl().await.expect_err("the reconnect is rejected");
        assert!(matches!(error, MarketDataError::AuthError { .. }), "{error:?}");
        client.disconnect_impl().await;
    }

    /// `connect()` returns before the reader has delivered
    /// `on_authenticated`; a second one is still refused, not joined.
    #[tokio::test(flavor = "multi_thread")]
    async fn second_connect_is_refused_before_on_authenticated_is_delivered() {
        let server = MockWsServer::start_with_capacity(2).await;
        let listener = Arc::new(TestListener::new());
        listener.connected_delay_ms.store(300, Ordering::SeqCst);
        let client = mock_client(&server, Arc::clone(&listener), reconnect_every(0, 100));

        client.connect_impl().await.expect("connect");
        assert!(!listener.events().iter().any(|e| e.starts_with("authenticated")));
        assert_already_connected(client.connect_impl().await);
        listener.wait_authenticated(1).await;
        assert_eq!(listener.connected_count.load(Ordering::SeqCst), 1);
        client.disconnect_impl().await;
    }

    /// Poll `listener` until `event` is recorded, off any runtime.
    fn wait_for_blocking(listener: &TestListener, event: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !listener.events().iter().any(|e| e == event) {
            assert!(std::time::Instant::now() < deadline, "no {event}; got {:?}", listener.events());
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    /// A `connect_sync()` that joined the reconnect keeps the runtime the
    /// connection runs on (#230): replacing it would abort that connection's
    /// tasks.
    #[cfg(feature = "cpp")]
    #[test]
    fn connect_sync_that_joins_keeps_the_connection_running() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start_with_capacity(3));
        let listener = Arc::new(TestListener::new());
        // Long enough a backoff that the second `connect_sync()` is within it:
        // 1.5–3 s, since the jitter takes up to half off (#297).
        let client = mock_client(&server, Arc::clone(&listener), reconnect_every(0, 3000));

        client.connect_sync().expect("connect_sync");
        server_rt.block_on(server.drop_transport_for(0));
        wait_for_blocking(&listener, "disconnected(true)");
        client.connect_sync().expect("connect_sync joins the reconnect");

        client.ping_sync(Some("after-join".to_string())).expect("ping_sync");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !server.pings_received().iter().any(|p| p["state"] == "after-join") {
            assert!(std::time::Instant::now() < deadline, "the ping never reached the server");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(client.is_connected());
        assert_eq!(listener.connected_count.load(Ordering::SeqCst), 2);
        client.disconnect_sync();
    }

    /// A `connect_sync()` refused with 2011 keeps it as well (#119): the
    /// connection it was refused for goes on working.
    #[cfg(feature = "cpp")]
    #[test]
    fn connect_sync_that_is_refused_keeps_the_connection_running() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start_with_capacity(2));
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        client.connect_sync().expect("connect_sync");
        assert_already_connected(client.connect_sync());

        client.ping_sync(Some("after-refusal".to_string())).expect("ping_sync");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !server.pings_received().iter().any(|p| p["state"] == "after-refusal") {
            assert!(std::time::Instant::now() < deadline, "the ping never reached the server");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(client.is_connected());
        assert_eq!(listener.connected_count.load(Ordering::SeqCst), 1);
        client.disconnect_sync();
    }

    /// One that joined and failed keeps it too; the connection is gone, and
    /// the next `connect_sync()` opens a working one on its own runtime.
    #[cfg(feature = "cpp")]
    #[test]
    fn connect_sync_after_a_failed_join_opens_a_working_connection() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start_with_capacity(3));
        let listener = Arc::new(TestListener::new());
        // 1.5–3 s of backoff (#297): the second `connect_sync()` joins it.
        let client = mock_client(&server, Arc::clone(&listener), reconnect_every(1, 3000));

        client.connect_sync().expect("connect_sync");
        server.set_auth_response(serde_json::json!({
            "event": "error", "code": 1000, "data": {"message": "Invalid token"}
        }));
        server_rt.block_on(server.drop_transport_for(0));
        wait_for_blocking(&listener, "disconnected(true)");
        let error = client.connect_sync().expect_err("the reconnect is rejected");
        assert!(matches!(error, MarketDataError::AuthError { .. }), "{error:?}");

        server.set_auth_response(serde_json::json!({ "event": "authenticated" }));
        client.connect_sync().expect("connect_sync after the failed join");
        client.ping_sync(Some("fresh".to_string())).expect("ping_sync");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !server.pings_received().iter().any(|p| p["state"] == "fresh") {
            assert!(std::time::Instant::now() < deadline, "the ping never reached the server");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        client.disconnect_sync();
    }

    /// `connect_sync()` on a thread of its own, so a test can bound it.
    #[cfg(feature = "cpp")]
    fn spawn_connect_sync(
        client: &Arc<WebSocketClient>,
    ) -> std::sync::mpsc::Receiver<Result<(), MarketDataError>> {
        let (tx, rx) = std::sync::mpsc::channel();
        let client = Arc::clone(client);
        std::thread::spawn(move || {
            let _ = tx.send(client.connect_sync());
        });
        rx
    }

    /// `disconnect_sync()` on a thread of its own, likewise.
    #[cfg(feature = "cpp")]
    fn disconnect_sync_within(client: &Arc<WebSocketClient>, limit: std::time::Duration) {
        let (tx, rx) = std::sync::mpsc::channel();
        let client = Arc::clone(client);
        std::thread::spawn(move || {
            client.disconnect_sync();
            let _ = tx.send(());
        });
        rx.recv_timeout(limit).expect("disconnect_sync() did not return");
    }

    /// Nothing of an aborted `connect_sync()` is left behind.
    #[cfg(feature = "cpp")]
    fn assert_nothing_left(client: &WebSocketClient) {
        assert!(!client.is_connected());
        assert!(client.client().is_none(), "a connection is stored");
        assert!(client.sync_runtime.lock().unwrap().is_none(), "a runtime is stored");
    }

    /// Well under the 10 s auth timeout and the connect timeout, so only the
    /// abort can end the handshake in time.
    #[cfg(feature = "cpp")]
    const ABORT_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

    /// #411: waiting for the auth response.
    #[cfg(feature = "cpp")]
    #[test]
    fn disconnect_sync_while_authenticating_aborts_connect_sync() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start_with_capacity(2));
        server.set_auth_response(serde_json::json!({"event": "pong"}));
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        let connecting = spawn_connect_sync(&client);
        wait_for_blocking(&listener, "connected");
        disconnect_sync_within(&client, ABORT_LIMIT);
        // Its reader was waited for, so the listener has seen the end.
        assert_eq!(listener.events().last().map(String::as_str), Some("disconnected(false)"));

        let error = connecting
            .recv_timeout(ABORT_LIMIT)
            .expect("connect_sync() returned")
            .expect_err("connect_sync() aborted");
        assert_client_closed(error);
        assert_nothing_left(&client);
        assert!(client.is_closed());
        assert_eq!(Arc::strong_count(&listener), 2, "the stream reader is still running");

        // As after `disconnect()`, the client may connect again.
        server.set_auth_response(serde_json::json!({"event": "authenticated"}));
        client.connect_sync().expect("connect_sync after the abort");
        assert!(client.is_connected());
        client.disconnect_sync();
    }

    /// #411: waiting for the server to answer the WebSocket upgrade.
    #[cfg(feature = "cpp")]
    #[test]
    fn disconnect_sync_while_opening_the_socket_aborts_connect_sync() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap();
        let (accepted_tx, accepted_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = accepted_tx.send(server.accept());
        });
        let listener = Arc::new(TestListener::new());
        let client = WebSocketClient::new_with_full_config(
            "test-key".to_string(),
            Arc::clone(&listener) as Arc<dyn WebSocketListener>,
            WebSocketEndpoint::Stock,
            Some(format!("ws://{address}/marketdata")),
            None,
            None,
            None,
            None,
        );

        let connecting = spawn_connect_sync(&client);
        // Held open and never answered.
        let _socket = accepted_rx.recv_timeout(ABORT_LIMIT).expect("accepted").unwrap();
        disconnect_sync_within(&client, ABORT_LIMIT);

        let error = connecting
            .recv_timeout(ABORT_LIMIT)
            .expect("connect_sync() returned")
            .expect_err("connect_sync() aborted");
        assert_client_closed(error);
        assert_nothing_left(&client);
        assert_eq!(Arc::strong_count(&listener), 2, "the stream reader is still running");
    }

    /// #411: a listener method runs on the reader thread, during the handshake.
    #[cfg(feature = "cpp")]
    #[test]
    fn disconnect_sync_from_on_connected_aborts_connect_sync() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start());
        server.set_auth_response(serde_json::json!({"event": "pong"}));
        let listener = Arc::new(TestListener::new());
        listener.disconnect_sync_on_connected.store(true, Ordering::SeqCst);
        let client = mock_client(&server, Arc::clone(&listener), None);
        let _ = listener.client.set(Arc::downgrade(&client));

        let error = spawn_connect_sync(&client)
            .recv_timeout(ABORT_LIMIT)
            .expect("connect_sync() returned")
            .expect_err("connect_sync() aborted");
        assert_client_closed(error);
        wait_for_blocking(&listener, "disconnected(false)");
        assert!(listener.events().iter().any(|e| e == "disconnect_sync returned"));
        assert_nothing_left(&client);
    }

    /// #411: the handshake of a `connect_sync()` that replaces a connection
    /// the server closed, whose runtime is still stored.
    #[cfg(feature = "cpp")]
    #[test]
    fn disconnect_sync_aborts_a_connect_sync_after_a_server_close() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start_with_capacity(2));
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), no_reconnect());

        client.connect_sync().expect("connect_sync");
        server_rt.block_on(server.close_for(0, 1000, "bye"));
        wait_for_blocking(&listener, "disconnected(false)");

        server.set_auth_response(serde_json::json!({"event": "pong"}));
        let connecting = spawn_connect_sync(&client);
        let deadline = std::time::Instant::now() + ABORT_LIMIT;
        while listener.connected_count.load(Ordering::SeqCst) < 2 {
            assert!(std::time::Instant::now() < deadline, "no second connection");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        disconnect_sync_within(&client, ABORT_LIMIT);

        let error = connecting
            .recv_timeout(ABORT_LIMIT)
            .expect("connect_sync() returned")
            .expect_err("connect_sync() aborted");
        assert_client_closed(error);
        assert_nothing_left(&client);
        assert_eq!(Arc::strong_count(&listener), 2, "a stream reader is still running");
    }

    /// #411: after the connection is stored and before the runtime is. The
    /// connect is over, so it returns `Ok`, but nothing of it is kept.
    #[cfg(feature = "cpp")]
    #[test]
    fn disconnect_sync_before_the_runtime_is_stored_closes_that_connection() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start());
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let calls = std::cell::Cell::new(0);
        let hook = {
            let client = Arc::clone(&client);
            move || {
                // The second call is `connect_sync()`'s own.
                calls.set(calls.get() + 1);
                if calls.get() != 2 {
                    return;
                }
                let done_tx = done_tx.clone();
                std::thread::spawn({
                    let client = Arc::clone(&client);
                    move || {
                        client.disconnect_sync();
                        let _ = done_tx.send(());
                    }
                });
                let deadline = std::time::Instant::now() + ABORT_LIMIT;
                while client.client().is_some() {
                    assert!(std::time::Instant::now() < deadline, "disconnect_sync() did nothing");
                    std::thread::yield_now();
                }
            }
        };
        AFTER_CONNECTED.with(|slot| *slot.borrow_mut() = Some(std::rc::Rc::new(hook)));

        client.connect_sync().expect("connect_sync");
        done_rx.recv_timeout(ABORT_LIMIT).expect("disconnect_sync() returned");
        AFTER_CONNECTED.with(|slot| *slot.borrow_mut() = None);

        wait_for_blocking(&listener, "disconnected(false)");
        assert_nothing_left(&client);
        assert_eq!(Arc::strong_count(&listener), 2, "the stream reader is still running");
    }

    /// A `disconnect_sync()` made before `connect_sync()` does not reach it.
    #[cfg(feature = "cpp")]
    #[test]
    fn disconnect_sync_before_connect_sync_does_not_cancel_it() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start());
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        client.disconnect_sync();
        client.connect_sync().expect("connect_sync");
        assert!(client.is_connected());
        client.disconnect_sync();
    }

    /// The same for the async pair: a connect replacing a connection the
    /// server closed is cancelled by a `disconnect()` during its handshake,
    /// though that one also has the closed connection to take.
    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_during_a_connect_after_a_server_close_cancels_it() {
        let limit = std::time::Duration::from_secs(10);
        let server = MockWsServer::start_with_capacity(2).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), no_reconnect());

        client.connect_impl().await.expect("connect");
        server.close_for(0, 1000, "bye").await;
        wait_closed(&client, true).await;

        server.set_auth_response(serde_json::json!({"event": "pong"}));
        let connecting = tokio::spawn({
            let client = Arc::clone(&client);
            async move { client.connect_impl().await }
        });
        let deadline = std::time::Instant::now() + limit;
        while listener.connected_count.load(Ordering::SeqCst) < 2 {
            assert!(std::time::Instant::now() < deadline, "no second connection");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let disconnecting = tokio::spawn({
            let client = Arc::clone(&client);
            async move { client.disconnect_impl().await }
        });
        while client.client().is_some() {
            assert!(std::time::Instant::now() < deadline, "disconnect() did not start");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        server.inject_frame_for(1, marketdata_core::models::streaming::StreamMessage::Authenticated).await;

        let error = tokio::time::timeout(limit, connecting)
            .await
            .expect("connect() returned")
            .unwrap()
            .expect_err("connect() cancelled by disconnect()");
        assert_client_closed(error);
        tokio::time::timeout(limit, disconnecting).await.expect("disconnect() returned").unwrap();
        assert!(client.client().is_none());
    }

    /// The old connection's `on_disconnected` blocks in `connect()`, and the
    /// new one's `on_connected` blocks in `disconnect()`: neither reader may
    /// be waited for from the other's listener method.
    #[test]
    fn disconnect_from_the_new_connections_listener_does_not_wait_for_the_old_reader() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start_with_capacity(2));
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), no_reconnect());
        let _ = listener.client.set(Arc::downgrade(&client));

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(client.connect_impl()).expect("connect");
        // The first connection's `on_connected` may come after the connect
        // returns, and is not the one to disconnect (#479).
        wait_for_blocking(&listener, "authenticated(None)");
        listener.hold_connect_on_disconnect.store(true, Ordering::SeqCst);
        listener.connect_on_disconnect.store(true, Ordering::SeqCst);
        listener.disconnect_on_connected.store(true, Ordering::SeqCst);
        // So that core has authenticated by the time it does.
        listener.connected_delay_ms.store(300, Ordering::SeqCst);
        server_rt.block_on(server.close_for(0, 1000, "bye"));

        wait_for_blocking(&listener, "disconnect returned");
        wait_for_blocking(&listener, "connect(2010)");
        assert!(client.client().is_none());
    }

    /// The same with the C++ sync API.
    #[cfg(feature = "cpp")]
    #[test]
    fn disconnect_sync_from_the_new_connections_listener_does_not_wait_for_the_old_reader() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start_with_capacity(2));
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), no_reconnect());
        let _ = listener.client.set(Arc::downgrade(&client));

        client.connect_sync().expect("connect_sync");
        // The first connection's `on_connected` may come after the connect
        // returns, and is not the one to disconnect (#479).
        wait_for_blocking(&listener, "authenticated(None)");
        listener.hold_connect_on_disconnect.store(true, Ordering::SeqCst);
        listener.connect_sync_on_disconnect.store(true, Ordering::SeqCst);
        listener.disconnect_sync_on_connected.store(true, Ordering::SeqCst);
        // So that core has authenticated by the time it does.
        listener.connected_delay_ms.store(300, Ordering::SeqCst);
        server_rt.block_on(server.close_for(0, 1000, "bye"));

        wait_for_blocking(&listener, "disconnect_sync returned");
        wait_for_blocking(&listener, "connect(2010)");
        assert!(client.client().is_none());
    }

    /// A `connect_sync()` held just before it stores its runtime, while its
    /// connection is taken and a second `connect_sync()` succeeds, leaves
    /// that one's runtime alone. `authenticate` is whether the first one's
    /// handshake completes before the `disconnect_sync()`.
    #[cfg(feature = "cpp")]
    fn late_connect_sync_keeps_the_next_connection(authenticate: bool) {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start_with_capacity(2));
        if !authenticate {
            server.set_auth_response(serde_json::json!({"event": "pong"}));
        }
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        let (at_tx, at_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let (first_tx, first_rx) = std::sync::mpsc::channel();
        std::thread::spawn({
            let client = Arc::clone(&client);
            move || {
                let calls = std::cell::Cell::new(0);
                AFTER_CONNECTED.with(|slot| {
                    *slot.borrow_mut() = Some(std::rc::Rc::new(move || {
                        // The second call is `connect_sync()`'s own.
                        calls.set(calls.get() + 1);
                        if calls.get() == 2 {
                            at_tx.send(()).unwrap();
                            let _ = go_rx.recv_timeout(std::time::Duration::from_secs(20));
                        }
                    }));
                });
                let _ = first_tx.send(client.connect_sync());
            }
        });
        if authenticate {
            at_rx.recv_timeout(ABORT_LIMIT).expect("first connect_sync()");
        } else {
            wait_for_blocking(&listener, "connected");
        }
        // Waits for the first connection's reader, which may be waiting for
        // the held `connect_sync()`.
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn({
            let client = Arc::clone(&client);
            move || {
                client.disconnect_sync();
                let _ = done_tx.send(());
            }
        });
        if !authenticate {
            at_rx.recv_timeout(ABORT_LIMIT).expect("first connect_sync()");
        }
        let deadline = std::time::Instant::now() + ABORT_LIMIT;
        while client.client().is_some() || client.slot.phase() == Phase::Handshaking {
            assert!(std::time::Instant::now() < deadline, "not disconnected");
            std::thread::yield_now();
        }

        server.set_auth_response(serde_json::json!({"event": "authenticated"}));
        spawn_connect_sync(&client)
            .recv_timeout(ABORT_LIMIT)
            .expect("second connect_sync() returned")
            .expect("second connect_sync()");
        go_tx.send(()).unwrap();
        let first = first_rx.recv_timeout(ABORT_LIMIT).expect("first connect_sync() returned");
        assert_eq!(first.is_ok(), authenticate, "{first:?}");
        done_rx.recv_timeout(ABORT_LIMIT).expect("disconnect_sync() returned");

        client.measure_latency_sync(Some(2000)).expect("the second connection is working");
        assert!(client.is_connected());
        client.disconnect_sync();
    }

    #[cfg(feature = "cpp")]
    #[test]
    fn an_aborted_connect_sync_keeps_the_next_connections_runtime() {
        late_connect_sync_keeps_the_next_connection(false);
    }

    #[cfg(feature = "cpp")]
    #[test]
    fn a_disconnected_connect_sync_keeps_the_next_connections_runtime() {
        late_connect_sync_keeps_the_next_connection(true);
    }

    /// `disconnect()` ends a handshake the server never answers, with and
    /// without a closed connection stored; it does not wait for the auth
    /// timeout (10 s).
    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_aborts_an_unanswered_handshake() {
        let limit = std::time::Duration::from_secs(5);
        for replacing in [false, true] {
            let server = MockWsServer::start_with_capacity(2).await;
            let listener = Arc::new(TestListener::new());
            let client = mock_client(&server, Arc::clone(&listener), no_reconnect());
            if replacing {
                client.connect_impl().await.expect("connect");
                server.close_for(0, 1000, "bye").await;
                wait_closed(&client, true).await;
            }
            server.set_answer_auth(false);
            let connecting = tokio::spawn({
                let client = Arc::clone(&client);
                async move { client.connect_impl().await }
            });
            let deadline = std::time::Instant::now() + limit;
            while listener.connected_count.load(Ordering::SeqCst) < 1 + usize::from(replacing) {
                assert!(std::time::Instant::now() < deadline, "no connection");
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            tokio::time::timeout(limit, client.disconnect_impl())
                .await
                .unwrap_or_else(|_| panic!("disconnect() waited, replacing={replacing}"));
            let error = tokio::time::timeout(limit, connecting)
                .await
                .expect("connect() returned")
                .unwrap()
                .expect_err("connect() aborted");
            assert_client_closed(error);
            assert!(client.client().is_none());
            assert_eq!(Arc::strong_count(&listener), 2, "a stream reader is still running");
        }
    }

    /// What a [`HookListener`] method runs: its call count, and the client.
    type Hook = Box<dyn Fn(usize, &Arc<WebSocketClient>) + Send + Sync>;

    /// A listener whose `on_connected` / `on_disconnected` run a test's code.
    #[derive(Default)]
    struct HookListener {
        client: std::sync::OnceLock<std::sync::Weak<WebSocketClient>>,
        connected: AtomicUsize,
        disconnected: AtomicUsize,
        connected_hook: std::sync::OnceLock<Hook>,
        disconnected_hook: std::sync::OnceLock<Hook>,
    }

    impl HookListener {
        fn run(&self, count: &AtomicUsize, hook: &std::sync::OnceLock<Hook>) {
            let n = count.fetch_add(1, Ordering::SeqCst) + 1;
            if let (Some(hook), Some(client)) =
                (hook.get(), self.client.get().and_then(std::sync::Weak::upgrade))
            {
                hook(n, &client);
            }
        }
    }

    impl WebSocketListener for HookListener {
        fn on_connected(&self) {
            self.run(&self.connected, &self.connected_hook);
        }
        fn on_authenticated(&self, _data_json: Option<String>) {}
        fn on_unauthenticated(&self, _data_json: Option<String>) {}
        fn on_disconnected(&self, _will_reconnect: bool) {
            self.run(&self.disconnected, &self.disconnected_hook);
        }
        fn on_message(&self, _message: StreamMessage) {}
        fn on_error(&self, _error: ErrorInfo) {}
        fn on_reconnecting(&self, _attempt: u32) {}
        fn on_reconnect_failed(&self, _attempts: u32) {}
        fn on_messages_dropped(&self, _count: u64) {}
    }

    fn hook_client(server: &MockWsServer, listener: &Arc<HookListener>) -> Arc<WebSocketClient> {
        let client = WebSocketClient::new_with_full_config(
            "test-key".to_string(),
            Arc::clone(listener) as Arc<dyn WebSocketListener>,
            WebSocketEndpoint::Stock,
            Some(format!("ws://{}/marketdata", server.address())),
            no_reconnect(),
            None,
            None,
            None,
        );
        let _ = listener.client.set(Arc::downgrade(&client));
        client
    }

    /// Poll `done` for up to 5 s.
    fn until(what: &str, done: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !done() {
            assert!(std::time::Instant::now() < deadline, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// `disconnect()` from a listener method, as a foreign listener blocks on it.
    fn disconnect_blocking(client: &WebSocketClient) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(client.disconnect_impl());
    }

    const HOOK_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

    /// The old connection's `on_disconnected` disconnects while a new
    /// `connect()` is handshaking, and the aborted one's does so too: neither
    /// may wait for the other.
    #[test]
    fn on_disconnected_of_two_connections_may_both_disconnect() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start_with_capacity(2));
        let listener = Arc::new(HookListener::default());
        let client = hook_client(&server, &listener);
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let seen = Arc::downgrade(&listener);
        let _ = listener.disconnected_hook.set(Box::new(move |n, client| {
            if n == 1 {
                let listener = seen.upgrade().unwrap();
                until("no new connection", || listener.connected.load(Ordering::SeqCst) == 2);
            }
            disconnect_blocking(client);
            let _ = tx.lock().unwrap().send(n);
        }));

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(client.connect_impl()).expect("connect");
        rt.spawn({
            let client = Arc::clone(&client);
            async move { client.disconnect_impl().await }
        });
        until("no on_disconnected", || listener.disconnected.load(Ordering::SeqCst) == 1);
        server.set_answer_auth(false);
        let connecting = rt.spawn({
            let client = Arc::clone(&client);
            async move { client.connect_impl().await }
        });
        for _ in 0..2 {
            rx.recv_timeout(HOOK_LIMIT).expect("disconnect() in on_disconnected did not return");
        }
        let error = rt.block_on(connecting).unwrap().expect_err("connect() aborted");
        assert_client_closed(error);
    }

    /// The new connection's `on_connected` disconnects, then the closed one's
    /// `on_disconnected` does, during the same handshake.
    #[test]
    fn on_connected_and_an_old_on_disconnected_may_both_disconnect() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start_with_capacity(2));
        let listener = Arc::new(HookListener::default());
        let client = hook_client(&server, &listener);
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Arc::new(Mutex::new(tx));
        let seen = Arc::downgrade(&listener);
        let done = Arc::clone(&tx);
        let _ = listener.disconnected_hook.set(Box::new(move |n, client| {
            if n != 1 {
                return;
            }
            let listener = seen.upgrade().unwrap();
            until("no new connection", || listener.connected.load(Ordering::SeqCst) == 2);
            // Once the other call has taken the closed connection.
            until("not taken", || client.client().is_none());
            disconnect_blocking(client);
            let _ = done.lock().unwrap().send(n);
        }));
        let _ = listener.connected_hook.set(Box::new(move |n, client| {
            if n != 2 {
                return;
            }
            disconnect_blocking(client);
            let _ = tx.lock().unwrap().send(n);
        }));

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(client.connect_impl()).expect("connect");
        server.set_answer_auth(false);
        server_rt.block_on(server.close_for(0, 1000, "bye"));
        until("no on_disconnected", || listener.disconnected.load(Ordering::SeqCst) == 1);
        let connecting = rt.spawn({
            let client = Arc::clone(&client);
            async move { client.connect_impl().await }
        });
        for _ in 0..2 {
            rx.recv_timeout(HOOK_LIMIT).expect("disconnect() in a listener method did not return");
        }
        let error = rt.block_on(connecting).unwrap().expect_err("connect() aborted");
        assert_client_closed(error);
    }

    /// A `disconnect()` from outside the listener still waits for a connection
    /// one from a listener method aborted and did not wait for.
    #[test]
    fn disconnect_waits_for_a_connection_aborted_from_a_listener_method() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start_with_capacity(2));
        let listener = Arc::new(HookListener::default());
        let client = hook_client(&server, &listener);
        let (returned_tx, returned) = std::sync::mpsc::channel();
        let returned_tx = Mutex::new(returned_tx);
        let (release, released) = std::sync::mpsc::channel::<()>();
        let released = Mutex::new(released);
        let seen = Arc::downgrade(&listener);
        let _ = listener.disconnected_hook.set(Box::new(move |n, client| {
            if n == 1 {
                let listener = seen.upgrade().unwrap();
                until("no new connection", || listener.connected.load(Ordering::SeqCst) == 2);
                disconnect_blocking(client);
                let _ = returned_tx.lock().unwrap().send(());
            } else {
                let _ = released.lock().unwrap().recv_timeout(HOOK_LIMIT * 2);
            }
        }));

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(client.connect_impl()).expect("connect");
        let first = rt.spawn({
            let client = Arc::clone(&client);
            async move { client.disconnect_impl().await }
        });
        until("no on_disconnected", || listener.disconnected.load(Ordering::SeqCst) == 1);
        server.set_answer_auth(false);
        let connecting = rt.spawn({
            let client = Arc::clone(&client);
            async move { client.connect_impl().await }
        });
        returned.recv_timeout(HOOK_LIMIT).expect("disconnect() in on_disconnected did not return");
        rt.block_on(connecting).unwrap().expect_err("connect() aborted");
        rt.block_on(first).unwrap();

        let (done_tx, done) = std::sync::mpsc::channel();
        rt.spawn({
            let client = Arc::clone(&client);
            async move {
                client.disconnect_impl().await;
                let _ = done_tx.send(());
            }
        });
        let early = done.recv_timeout(std::time::Duration::from_millis(300)).is_ok();
        release.send(()).unwrap();
        assert!(!early, "disconnect() did not wait for the aborted connection's listener");
        done.recv_timeout(HOOK_LIMIT).expect("disconnect() returned");
    }

    /// The stored connection's core client, without keeping it.
    fn core_client(client: &WebSocketClient) -> std::sync::Weak<CoreWebSocketClient> {
        Arc::downgrade(&client.client().expect("connected"))
    }

    async fn wait_released(core: &std::sync::Weak<CoreWebSocketClient>, listener: &Arc<TestListener>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while core.strong_count() > 0 || Arc::strong_count(listener) > 1 {
            assert!(
                std::time::Instant::now() < deadline,
                "core clients: {}, listeners: {}",
                core.strong_count(),
                Arc::strong_count(listener)
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    /// A client object freed without `disconnect()` — by a garbage
    /// collector, `Dispose()` or `Destroy()`, all one call here — leaves its
    /// connection up: messages and an automatic reconnect go on. The core
    /// client is released once that connection ends (#441).
    #[cfg(not(feature = "cpp"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_freed_client_keeps_its_connection_until_that_ends() {
        let server = MockWsServer::start_with_capacity(2).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), reconnect_every(3, 100));
        client.connect_impl().await.expect("connect");
        listener.wait_authenticated(1).await;
        let core = core_client(&client);

        drop(client);

        let before = listener.message_count.load(Ordering::SeqCst);
        server
            .inject_frame_for(0, marketdata_core::models::streaming::StreamMessage::Pong { state: None })
            .await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while listener.message_count.load(Ordering::SeqCst) <= before {
            assert!(std::time::Instant::now() < deadline, "no message after the client was freed");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        server.drop_transport_for(0).await;
        listener.wait_authenticated(2).await;
        assert_eq!(core.strong_count(), 1, "only the stream reader keeps it");

        server.close_for(1, 1000, "bye").await;
        listener.wait_for("disconnected(false)").await;
        wait_released(&core, &listener).await;
    }

    /// The same when the connection ends with the reconnect given up.
    #[cfg(not(feature = "cpp"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_freed_client_is_released_when_its_reconnect_is_given_up() {
        let (_server, listener, client) = lost_connection(1, one_fast_reconnect()).await;
        let core = core_client(&client);
        drop(client);
        listener.wait_for("reconnect_failed(1)").await;
        wait_released(&core, &listener).await;
    }

    /// With the client object still there, nothing but the object itself
    /// keeps the core client of a connection that ended, and `disconnect()`
    /// leaves none (#441).
    #[tokio::test(flavor = "multi_thread")]
    async fn an_ended_connection_keeps_no_core_client() {
        // disconnect(): released when it returns.
        let server = MockWsServer::start_with_capacity(1).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), no_reconnect());
        client.connect_impl().await.expect("connect");
        let core = core_client(&client);
        client.disconnect_impl().await;
        assert_eq!(core.strong_count(), 0);
        drop(client);
        wait_released(&core, &listener).await;

        // A reconnect given up.
        let (_server, listener, client) = lost_connection(1, one_fast_reconnect()).await;
        let core = core_client(&client);
        listener.wait_for("reconnect_failed(1)").await;
        until("the stream reader still keeps it", || core.strong_count() == 1);
        drop(client);
        wait_released(&core, &listener).await;

        // A connect() that fails leaves no reader, so no client either.
        let server = MockWsServer::start().await;
        server.set_auth_response(serde_json::json!({
            "event": "error",
            "code": 1000,
            "data": {"message": "Invalid token"}
        }));
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), no_reconnect());
        client.connect_impl().await.expect_err("rejected");
        // The object's own reference and this one.
        until("the stream reader is still running", || Arc::strong_count(&listener) == 2);
        assert!(client.client().is_none());
    }

    /// A `disconnect()` cancelled while it waits for the server — Java's
    /// `cancel()` drops the future — keeps no core client and no reader, and
    /// the next `disconnect()` returns (#441).
    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_disconnect_releases_the_core_client() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), no_reconnect());
        client.connect_impl().await.expect("connect");
        listener.wait_authenticated(1).await;
        let core = core_client(&client);
        // The server may answer the close within the poll; the listener does not.
        listener.disconnected_delay_ms.store(100, Ordering::SeqCst);
        // Polled once, then dropped.
        let mut disconnecting = Box::pin(client.disconnect_impl());
        std::future::poll_fn(|cx| {
            assert!(std::future::Future::poll(disconnecting.as_mut(), cx).is_pending(), "did not wait");
            std::task::Poll::Ready(())
        })
        .await;
        drop(disconnecting);

        until("the core client is still kept", || core.strong_count() == 0);
        tokio::time::timeout(std::time::Duration::from_secs(5), client.disconnect_impl())
            .await
            .expect("the next disconnect() returns");
        drop(client);
        wait_released(&core, &listener).await;
    }

    /// Destroying a C++ client object ends its connection, as before.
    #[cfg(feature = "cpp")]
    #[test]
    fn destroying_a_connect_sync_client_ends_its_connection() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start());
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);
        client.connect_sync().expect("connect");
        let core = core_client(&client);
        drop(client);
        server_rt.block_on(wait_released(&core, &listener));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn connect_after_server_close_without_reconnect_is_allowed() {
        let server = MockWsServer::start_with_capacity(2).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        client.connect_impl().await.expect("connect");
        server.close_for(0, 1000, "bye").await;
        wait_closed(&client, true).await;

        client.connect_impl().await.expect("connect after the server closed");
        assert!(client.is_connected());
        client.disconnect_impl().await;
    }

    /// Poll `is_connected()` until it equals `expected`.
    async fn wait_connected(client: &WebSocketClient, expected: bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while client.is_connected() != expected {
            assert!(std::time::Instant::now() < deadline, "is_connected() never became {expected}");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reconnects_by_default_without_a_record() {
        // No binding-side override: omitting the record keeps the core
        // default, auto-reconnect on (#149).
        let server = MockWsServer::start_with_capacity(2).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        client.connect_impl().await.expect("connect");
        server.drop_transport_for(0).await;
        wait_connected(&client, false).await;

        wait_connected(&client, true).await;
        listener.wait_authenticated(2).await;
        client.disconnect_impl().await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn is_connected_follows_core_state_across_reconnect() {
        let server = MockWsServer::start_with_capacity(2).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(
            &server,
            Arc::clone(&listener),
            Some(ReconnectConfigRecord {
                enabled: Some(true),
                max_attempts: 3,
                initial_delay_ms: 500,
                max_delay_ms: 500,
            }),
        );

        client.connect_impl().await.expect("connect");
        assert!(client.is_connected(), "connected as soon as connect() returns");

        // Core's state flips on the drop itself; no listener event is awaited.
        server.drop_transport_for(0).await;
        wait_connected(&client, false).await;

        wait_connected(&client, true).await;
        listener.wait_authenticated(2).await;

        client.disconnect_impl().await;
        assert!(!client.is_connected(), "false as soon as disconnect() returns");
    }

    /// Poll `is_closed()` until it equals `expected`.
    async fn wait_closed(client: &WebSocketClient, expected: bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while client.is_closed() != expected {
            assert!(std::time::Instant::now() < deadline, "is_closed() never became {expected}");
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    fn no_reconnect() -> Option<ReconnectConfigRecord> {
        Some(ReconnectConfigRecord { enabled: Some(false), ..Default::default() })
    }

    fn one_fast_reconnect() -> Option<ReconnectConfigRecord> {
        Some(ReconnectConfigRecord {
            enabled: Some(true),
            max_attempts: 1,
            initial_delay_ms: 100,
            max_delay_ms: 100,
        })
    }

    fn disconnect_info(
        code: Option<u16>,
        reason: &str,
        intent: DisconnectIntent,
        will_reconnect: bool,
    ) -> DisconnectInfo {
        DisconnectInfo { code, reason: reason.to_string(), intent, will_reconnect }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn last_disconnect_after_your_disconnect_is_client_and_read_inside_on_disconnected() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), no_reconnect());
        let _ = listener.client.set(Arc::downgrade(&client));
        assert_eq!(client.last_disconnect(), None, "none before connect()");

        client.connect_impl().await.expect("connect");
        listener.wait_authenticated(1).await;
        assert_eq!(client.last_disconnect(), None, "none while the first connection is up");
        client.disconnect_impl().await;

        let expected = disconnect_info(Some(1000), "Normal closure", DisconnectIntent::Client, false);
        assert_eq!(client.last_disconnect(), Some(expected.clone()));
        // Set before on_disconnected, so the listener read this disconnect.
        assert_eq!(*listener.last_disconnect_on_disconnect.lock().unwrap(), vec![Some(expected)]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn last_disconnect_after_server_close_1000_is_server_and_final() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), one_fast_reconnect());

        client.connect_impl().await.expect("connect");
        listener.wait_authenticated(1).await;
        server.close(1000, "bye").await;
        listener.wait_for("disconnected(false)").await;

        assert_eq!(
            client.last_disconnect(),
            Some(disconnect_info(Some(1000), "bye", DisconnectIntent::Server, false))
        );
        assert!(client.is_closed());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn last_disconnect_survives_the_reconnect_then_your_disconnect_is_client() {
        let server = MockWsServer::start_with_capacity(2).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), one_fast_reconnect());

        client.connect_impl().await.expect("connect");
        listener.wait_authenticated(1).await;
        server.close_for(0, 1001, "going away").await;
        listener.wait_authenticated(2).await;

        // Reconnected, and still the record of the drop.
        assert!(client.is_connected());
        assert_eq!(
            client.last_disconnect(),
            Some(disconnect_info(Some(1001), "going away", DisconnectIntent::Server, true))
        );

        client.disconnect_impl().await;
        assert_eq!(
            client.last_disconnect(),
            Some(disconnect_info(Some(1000), "Normal closure", DisconnectIntent::Client, false))
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn last_disconnect_is_not_overwritten_when_the_reconnect_is_given_up() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), one_fast_reconnect());

        client.connect_impl().await.expect("connect");
        listener.wait_authenticated(1).await;
        // Dropping the mock cuts the transport and stops accepting: the one
        // attempt fails.
        drop(server);
        listener.wait_for("reconnect_failed(1)").await;

        let info = client.last_disconnect().expect("the drop");
        assert_eq!((info.code, info.intent, info.will_reconnect), (None, DisconnectIntent::Network, true));
        assert!(client.is_closed());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn last_disconnect_after_transport_drop_is_network() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), no_reconnect());

        client.connect_impl().await.expect("connect");
        listener.wait_authenticated(1).await;
        server.drop_transport().await;
        listener.wait_for("disconnected(false)").await;

        let info = client.last_disconnect().expect("the drop");
        assert_eq!((info.code, info.intent, info.will_reconnect), (None, DisconnectIntent::Network, false));
    }

    #[test]
    fn disconnect_intent_follows_core() {
        use marketdata_core::websocket::DisconnectIntent as Core;
        assert_eq!(DisconnectIntent::from(Core::Client), DisconnectIntent::Client);
        assert_eq!(DisconnectIntent::from(Core::Server), DisconnectIntent::Server);
        assert_eq!(DisconnectIntent::from(Core::Network), DisconnectIntent::Network);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn is_closed_after_server_close_without_reconnect() {
        // Used to read a flag only `disconnect()` set (#95).
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(
            &server,
            Arc::clone(&listener),
            Some(ReconnectConfigRecord {
                enabled: Some(false),
                max_attempts: 0,
                initial_delay_ms: 0,
                max_delay_ms: 0,
            }),
        );
        assert!(!client.is_closed(), "not closed before connect()");

        client.connect_impl().await.expect("connect");
        assert!(!client.is_closed());

        server.drop_transport().await;
        wait_closed(&client, true).await;
        assert!(!client.is_connected());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn is_closed_is_false_while_reconnecting_and_true_after_disconnect() {
        let server = MockWsServer::start_with_capacity(2).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(
            &server,
            Arc::clone(&listener),
            Some(ReconnectConfigRecord {
                enabled: Some(true),
                max_attempts: 3,
                initial_delay_ms: 1000,
                max_delay_ms: 1000,
            }),
        );

        client.connect_impl().await.expect("connect");
        server.drop_transport_for(0).await;
        listener.wait_for("reconnecting(1)").await;
        assert!(!client.is_closed(), "false while reconnecting");

        client.disconnect_impl().await;
        assert!(client.is_closed(), "true as soon as disconnect() returns");
        assert!(!client.is_connected());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn is_connected_is_false_inside_on_disconnected() {
        // Core records the close before reporting it (#86): with or without
        // a reconnect to follow, the listener reads not connected.
        for reconnect in [
            None,
            Some(ReconnectConfigRecord {
                enabled: Some(true),
                max_attempts: 3,
                initial_delay_ms: 500,
                max_delay_ms: 500,
            }),
        ] {
            let server = MockWsServer::start().await;
            let listener = Arc::new(TestListener::new());
            let will_reconnect = reconnect.is_some();
            let client = mock_client(&server, Arc::clone(&listener), reconnect);
            let _ = listener.client.set(Arc::downgrade(&client));

            client.connect_impl().await.expect("connect");
            if will_reconnect {
                server.drop_transport().await;
            } else {
                // A close the (default, enabled) reconnect policy does not
                // retry: 1000, normal closure (4xxx reconnects since #201).
                server.close(1000, "bye").await;
            }
            listener.wait_for(&format!("disconnected({will_reconnect})")).await;
            assert_eq!(*listener.connected_on_disconnect.lock().unwrap(), vec![false]);

            client.disconnect_impl().await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_returns_after_the_listener_handled_disconnected() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        listener.disconnected_delay_ms.store(300, Ordering::SeqCst);
        let client = mock_client(&server, Arc::clone(&listener), None);

        client.connect_impl().await.expect("connect");
        listener.wait_for("authenticated(None)").await;
        client.disconnect_impl().await;
        assert_eq!(listener.events().last().map(String::as_str), Some("disconnected(false)"));
        // Nothing left to close or wait for.
        tokio::time::timeout(std::time::Duration::from_secs(5), client.disconnect_impl())
            .await
            .expect("second disconnect()");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_concurrent_disconnect_waits_for_the_same_connection() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        listener.disconnected_delay_ms.store(300, Ordering::SeqCst);
        let client = mock_client(&server, Arc::clone(&listener), None);

        client.connect_impl().await.expect("connect");
        listener.wait_for("authenticated(None)").await;

        let first = tokio::spawn({
            let client = Arc::clone(&client);
            async move { client.disconnect_impl().await }
        });
        // Past the point where the first call took the connection, so the
        // second finds none and has only the closing reader to wait for.
        while !listener.disconnected_entered.load(Ordering::SeqCst) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), client.disconnect_impl())
            .await
            .expect("concurrent disconnect()");
        assert_eq!(
            listener.events().last().map(String::as_str),
            Some("disconnected(false)"),
            "the concurrent disconnect() returned before the listener handled it"
        );
        first.await.unwrap();
    }

    /// A server whose auth handshake only completes once `Authenticated` is
    /// injected, so a test can act while `connect()` is still running.
    async fn server_holding_the_handshake() -> MockWsServer {
        let server = MockWsServer::start().await;
        server.set_auth_response(serde_json::json!({"event": "pong"}));
        server
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_during_connect_closes_that_connection(){
        let server = server_holding_the_handshake().await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        let connecting = tokio::spawn({
            let client = Arc::clone(&client);
            async move { client.connect_impl().await }
        });
        listener.wait_for("connected").await;

        let disconnecting = tokio::spawn({
            let client = Arc::clone(&client);
            async move { client.disconnect_impl().await }
        });
        // Its request, or already the end of the connect it aborted.
        until("disconnect() did not start", || {
            client.slot.phase() != Phase::Handshaking
        });
        // If it was not aborted already, the handshake completes now: `connect()`
        // gives the connection up instead of storing it (#121).
        server.inject_frame(marketdata_core::models::streaming::StreamMessage::Authenticated).await;

        let error = tokio::time::timeout(std::time::Duration::from_secs(10), connecting)
            .await
            .expect("connect() returned")
            .unwrap()
            .expect_err("connect() cancelled by disconnect()");
        assert_client_closed(error);
        tokio::time::timeout(std::time::Duration::from_secs(10), disconnecting)
            .await
            .expect("disconnect() returned")
            .unwrap();

        assert!(!client.is_connected());
        assert!(client.is_closed());
        // Closed like any other connection: the listener saw it end, and its
        // reader is gone (this test and `client` hold the last references).
        assert_eq!(listener.events().last().map(String::as_str), Some("disconnected(false)"));
        assert_eq!(Arc::strong_count(&listener), 2, "the stream reader is still running");
    }

    #[test]
    fn disconnect_with_nothing_to_close_does_not_wait_for_a_later_connect() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(server_holding_the_handshake());
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);

        // A `connect()` that starts once `disconnect()` has found nothing to
        // close, and has its handshake's reader in the slot before that
        // `disconnect()` goes on (#278). The server holds the handshake until
        // the test completes it, so the reader stays there meanwhile.
        let (connect_tx, connect_rx) = std::sync::mpsc::channel();
        // Whether the hook saw that reader, reported here rather than
        // panicking on the `disconnect()` thread.
        let (hook_tx, hook_rx) = std::sync::mpsc::channel();
        let hook = {
            let client = Arc::clone(&client);
            // A runtime that outlives the connection, which runs on it.
            let runtime = server_rt.handle().clone();
            move || {
                std::thread::spawn({
                    let client = Arc::clone(&client);
                    move || {
                        let _ = connect_tx.send(runtime.block_on(client.connect_impl()));
                    }
                });
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                let mut started = true;
                while client.slot.phase() != Phase::Handshaking {
                    if std::time::Instant::now() >= deadline {
                        started = false;
                        break;
                    }
                    std::thread::yield_now();
                }
                let _ = hook_tx.send(started);
            }
        };
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn({
            let client = Arc::clone(&client);
            move || {
                AFTER_NOTHING_TO_CLOSE.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
                let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                rt.block_on(client.disconnect_impl());
                let _ = done_tx.send(());
            }
        });

        let started = hook_rx.recv_timeout(std::time::Duration::from_secs(20));
        assert_eq!(started, Ok(true), "connect() did not start during disconnect()");
        // While that `connect()` is still in its handshake.
        let returned = done_rx.recv_timeout(std::time::Duration::from_secs(10)).is_ok();

        // Then the handshake completes and the connection is closed before
        // asserting, so a `disconnect()` still waiting on it ends rather
        // than outliving the test.
        server_rt.block_on(listener.wait_for("connected"));
        server_rt.block_on(server.inject_frame(marketdata_core::models::streaming::StreamMessage::Authenticated));
        let connected = connect_rx.recv_timeout(std::time::Duration::from_secs(10));
        let stored = client.is_connected();
        server_rt.block_on(client.disconnect_impl());

        assert!(returned, "disconnect() waited for a connection opened after it was called");
        connected
            .expect("connect() returned")
            .expect("connect() started after disconnect() is not cancelled by it");
        assert!(stored);
    }

    /// Widen the gap between core authenticating and `connect()` handing the
    /// connection over, on the calling thread.
    fn delay_after_connected() {
        AFTER_CONNECTED.with(|hook| {
            *hook.borrow_mut() = Some(std::rc::Rc::new(|| {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }));
        });
    }

    fn subscribe_outcomes(listener: &TestListener) -> Vec<String> {
        listener.events().into_iter().filter(|e| e.starts_with("subscribe(")).collect()
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn on_authenticated_can_subscribe() {
        for endpoint in [WebSocketEndpoint::Stock, WebSocketEndpoint::FutOpt] {
            let server = MockWsServer::start().await;
            let listener = Arc::new(TestListener::new());
            listener.subscribe_on_authenticated.store(true, Ordering::SeqCst);
            let client = mock_client_for(&server, Arc::clone(&listener), endpoint, None);
            let _ = listener.client.set(Arc::downgrade(&client));

            delay_after_connected();
            client.connect_impl().await.expect("connect");
            listener.wait_for("subscribe(ok)").await;
            assert_eq!(subscribe_outcomes(&listener), ["subscribe(ok)"]);
            client.disconnect_impl().await;
        }
    }

    #[cfg(feature = "cpp")]
    #[test]
    fn on_authenticated_of_connect_sync_can_subscribe_sync() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start());
        let listener = Arc::new(TestListener::new());
        listener.subscribe_sync_on_authenticated.store(true, Ordering::SeqCst);
        let client = mock_client(&server, Arc::clone(&listener), None);
        let _ = listener.client.set(Arc::downgrade(&client));

        delay_after_connected();
        client.connect_sync().expect("connect_sync");
        server_rt.block_on(listener.wait_for("subscribe(ok)"));
        assert_eq!(subscribe_outcomes(&listener), ["subscribe(ok)"]);
        client.disconnect_sync();
    }

    /// A `disconnect()` between core authenticating and `connect()` storing
    /// the connection waits for the reader, which waits for `connect()`:
    /// that has to release it before closing (#405).
    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_before_the_connection_is_stored_does_not_hang() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let hook = {
            let client = Arc::clone(&client);
            move || {
                let done_tx = done_tx.clone();
                std::thread::spawn({
                    let client = Arc::clone(&client);
                    move || {
                        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                        rt.block_on(client.disconnect_impl());
                        let _ = done_tx.send(());
                    }
                });
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while client.slot.phase() == Phase::Handshaking {
                    assert!(std::time::Instant::now() < deadline, "disconnect() did not start");
                    std::thread::yield_now();
                }
            }
        };
        AFTER_CONNECTED.with(|slot| *slot.borrow_mut() = Some(std::rc::Rc::new(hook)));

        let error = tokio::time::timeout(std::time::Duration::from_secs(10), client.connect_impl())
            .await
            .expect("connect() returned")
            .expect_err("connect() cancelled by disconnect()");
        assert_client_closed(error);
        done_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("disconnect() returned");
        assert_eq!(listener.events().last().map(String::as_str), Some("disconnected(false)"));
    }

    /// However `connect()` is left, `on_authenticated` is not held for good.
    #[test]
    fn a_connect_that_unwinds_releases_on_authenticated() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let server = rt.block_on(MockWsServer::start());
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), None);
        AFTER_CONNECTED.with(|slot| {
            *slot.borrow_mut() = Some(std::rc::Rc::new(|| panic!("injected")));
        });

        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rt.block_on(client.connect_impl())
        }));
        assert!(unwound.is_err());
        rt.block_on(listener.wait_authenticated(1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_from_on_authenticated_closes_that_connection() {
        // `on_authenticated` runs once `connect()` has stored the connection
        // (#405), while `connect()` itself may or may not have returned: the
        // run is repeated to cover both orders.
        for _ in 0..10 {
            let server = MockWsServer::start().await;
            let listener = Arc::new(TestListener::new());
            listener.disconnect_on_authenticated.store(true, Ordering::SeqCst);
            let client = mock_client(&server, Arc::clone(&listener), None);
            let _ = listener.client.set(Arc::downgrade(&client));

            // The listener disconnects on the reader thread, so this must not
            // wait for itself either.
            let result = tokio::time::timeout(std::time::Duration::from_secs(10), client.connect_impl())
                .await
                .expect("connect() returned");
            if let Err(error) = result {
                assert_client_closed(error);
            }

            listener.wait_for("disconnected(false)").await;
            assert!(!client.is_connected(), "{:?}", listener.events());
            let events = listener.events();
            let returned = events.iter().position(|e| e == "disconnect returned");
            assert!(
                returned.is_some() && returned < events.iter().position(|e| e == "disconnected(false)"),
                "{events:?}"
            );
            assert_eq!(Arc::strong_count(&listener), 2, "the stream reader is still running");
        }
    }

    /// A `subscribe_sync()` waiting on a full queue, on a thread of its own:
    /// the server has stopped reading.
    #[cfg(feature = "cpp")]
    struct WaitingSubscribe {
        /// Lets the server read again when dropped. First, so that a failed
        /// test does too: dropping `server_rt` waits for its worker.
        stalled: std::sync::mpsc::Sender<()>,
        server_rt: tokio::runtime::Runtime,
        _server: MockWsServer,
        listener: Arc<TestListener>,
        client: Arc<WebSocketClient>,
        /// Read before the thread waits: with its lock held meanwhile (#465),
        /// a test reading it later would hang rather than fail.
        runtime: std::sync::Weak<tokio::runtime::Runtime>,
        /// Set, the thread ends with the call it is in.
        last: Arc<AtomicBool>,
        /// Returns what its last call did.
        subscribing: std::thread::JoinHandle<Result<(), MarketDataError>>,
    }

    /// What the thread's last call did, failing if it does not end in time.
    #[cfg(feature = "cpp")]
    fn subscribed(
        subscribing: std::thread::JoinHandle<Result<(), MarketDataError>>,
    ) -> Result<(), MarketDataError> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while !subscribing.is_finished() {
            assert!(std::time::Instant::now() < deadline, "subscribe_sync() is still waiting");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        subscribing.join().expect("subscribe_sync() panicked")
    }

    #[cfg(feature = "cpp")]
    fn waiting_subscribe_sync() -> WaitingSubscribe {
        // Its one worker is blocked below, and the server with it.
        let server_rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let server = server_rt.block_on(MockWsServer::start());
        let listener = Arc::new(TestListener::new());
        let client = mock_client(&server, Arc::clone(&listener), no_reconnect());
        client.connect_sync().expect("connect_sync");
        let runtime = Arc::downgrade(&client.sync_runtime().expect("a runtime"));

        let (stalled, resumed) = std::sync::mpsc::channel::<()>();
        let (entered_tx, entered) = std::sync::mpsc::channel();
        server_rt.spawn(async move {
            let _ = entered_tx.send(());
            let _ = resumed.recv();
        });
        entered.recv_timeout(std::time::Duration::from_secs(5)).expect("the server stalled");

        let last = Arc::new(AtomicBool::new(false));
        let sent = Arc::new(AtomicUsize::new(0));
        let subscribing = std::thread::spawn({
            let (client, last, sent) = (Arc::clone(&client), Arc::clone(&last), Arc::clone(&sent));
            move || loop {
                // Large, to fill the socket's buffers and then the queue.
                let symbol = format!("{}-{}", sent.load(Ordering::SeqCst), "x".repeat(256 * 1024));
                let result = client.subscribe_sync("trades".to_string(), vec![symbol], None);
                if result.is_err() || last.load(Ordering::SeqCst) {
                    return result;
                }
                sent.fetch_add(1, Ordering::SeqCst);
            }
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut before = 0;
        loop {
            std::thread::sleep(std::time::Duration::from_millis(500));
            let now = sent.load(Ordering::SeqCst);
            if now > 0 && now == before {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "the queue never filled");
            before = now;
        }
        assert!(!subscribing.is_finished(), "subscribe_sync() is not waiting");
        WaitingSubscribe { stalled, server_rt, _server: server, listener, client, runtime, last, subscribing }
    }

    /// #465: it waited for the `subscribe_sync()`, and so for the server.
    #[cfg(feature = "cpp")]
    #[test]
    fn disconnect_sync_returns_while_a_subscribe_sync_waits_on_a_full_queue() {
        let waiting = waiting_subscribe_sync();
        // Its own timeout is 5 s.
        disconnect_sync_within(&waiting.client, std::time::Duration::from_secs(8));

        let error = subscribed(waiting.subscribing).expect_err("subscribe_sync() failed");
        assert_eq!(error_code(&error), 2001, "{error}");
        assert_nothing_left(&waiting.client);
        until("the runtime is still held", || waiting.runtime.strong_count() == 0);
        assert_eq!(waiting.listener.disconnected_count.load(Ordering::SeqCst), 1);
        assert_eq!(Arc::strong_count(&waiting.listener), 2, "the stream reader is still running");
    }

    /// The thread in the call then holds the client, and drops it, runtime
    /// included, once the call returns.
    #[cfg(feature = "cpp")]
    #[test]
    fn destroying_a_client_while_a_subscribe_sync_waits_is_safe() {
        let waiting = waiting_subscribe_sync();
        let core = core_client(&waiting.client);
        waiting.last.store(true, Ordering::SeqCst);
        drop(waiting.client);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!waiting.subscribing.is_finished(), "subscribe_sync() is not waiting");

        drop(waiting.stalled);
        subscribed(waiting.subscribing).expect("sent once the server reads");
        waiting.server_rt.block_on(wait_released(&core, &waiting.listener));
    }

    #[cfg(feature = "cpp")]
    #[test]
    fn listener_calling_a_sync_method_during_disconnect_sync_does_not_block() {
        let server_rt = tokio::runtime::Runtime::new().unwrap();
        let server = server_rt.block_on(MockWsServer::start());
        let listener = Arc::new(TestListener::new());
        listener.ping_sync_on_disconnect.store(true, Ordering::SeqCst);
        let client = mock_client(&server, Arc::clone(&listener), None);
        let _ = listener.client.set(Arc::downgrade(&client));

        client.connect_sync().expect("connect_sync");
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn({
            let client = Arc::clone(&client);
            move || {
                client.disconnect_sync();
                let _ = done_tx.send(());
            }
        });
        done_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("disconnect_sync() did not return");

        // disconnect_sync() waited for on_disconnected, whose ping_sync()
        // found the runtime already gone.
        let events = listener.events();
        assert_eq!(
            &events[events.len() - 2..],
            ["ping_sync(Connection error: Not connected)".to_string(), "disconnected(false)".to_string()],
            "{events:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_from_a_listener_callback_does_not_wait_for_itself() {
        let server = MockWsServer::start().await;
        let listener = Arc::new(TestListener::recording_messages());
        let client = mock_client(&server, Arc::clone(&listener), None);
        let _ = listener.client.set(Arc::downgrade(&client));

        client.connect_impl().await.expect("connect");
        listener.disconnect_on_message.store(true, Ordering::SeqCst);
        server
            .inject_frame(marketdata_core::models::streaming::StreamMessage::Pong { state: None })
            .await;
        listener.wait_for("disconnected(false)").await;
        tokio::time::timeout(std::time::Duration::from_secs(5), client.disconnect_impl())
            .await
            .expect("disconnect() after the callback's");

        let events = listener.events();
        let returned = events.iter().position(|e| e == "disconnect returned");
        let disconnected = events.iter().position(|e| e == "disconnected(false)");
        assert!(returned.is_some() && returned < disconnected, "{events:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn disconnect_while_reconnecting_reports_final_disconnect_and_stops_forwarder() {
        let server = MockWsServer::start_with_capacity(2).await;
        let listener = Arc::new(TestListener::new());
        let client = mock_client(
            &server,
            Arc::clone(&listener),
            Some(ReconnectConfigRecord {
                enabled: Some(true),
                max_attempts: 3,
                initial_delay_ms: 1000,
                max_delay_ms: 1000,
            }),
        );

        client.connect_impl().await.expect("connect");
        server.drop_transport_for(0).await;
        listener.wait_for("reconnecting(1)").await;
        client.disconnect_impl().await;
        let before = listener.events();

        // `disconnect()` returns once `on_disconnected(false)`, the final
        // event core queues for the stopped reconnect, was delivered (#98).
        let lifecycle: Vec<_> = before.iter().filter(|e| !e.starts_with("error(")).collect();
        assert_eq!(
            lifecycle,
            [
                "connected",
                "authenticated(None)",
                "disconnected(true)",
                "reconnecting(1)",
                "disconnected(false)",
            ],
            "{before:?}"
        );

        // Outlast the backoff: a reconnect that was not cancelled would have
        // reported `connected` by now.
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        assert_eq!(listener.events(), before, "events after disconnect()");

        // The stream reader holds a listener clone; once it exits only this
        // test and `client` remain.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while Arc::strong_count(&listener) > 2 {
            assert!(
                std::time::Instant::now() < deadline,
                "forwarder thread still running ({} listener refs)",
                Arc::strong_count(&listener)
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    /// A listener whose `on_message` fails the way a throwing foreign
    /// listener does: UniFFI panics with "Callback interface failure: ...".
    struct ThrowingListener {
        messages: AtomicUsize,
        connected: AtomicUsize,
        errors: Mutex<Vec<ErrorInfo>>,
        throw_in_on_error: bool,
    }

    impl ThrowingListener {
        fn new(throw_in_on_error: bool) -> Self {
            Self {
                messages: AtomicUsize::new(0),
                connected: AtomicUsize::new(0),
                errors: Mutex::new(Vec::new()),
                throw_in_on_error,
            }
        }
    }

    impl WebSocketListener for ThrowingListener {
        fn on_connected(&self) {
            self.connected.fetch_add(1, Ordering::SeqCst);
        }
        fn on_authenticated(&self, _data_json: Option<String>) {}
        fn on_unauthenticated(&self, _data_json: Option<String>) {}
        fn on_disconnected(&self, _will_reconnect: bool) {}
        fn on_message(&self, _message: StreamMessage) {
            self.messages.fetch_add(1, Ordering::SeqCst);
            panic!("Callback interface failure: java.lang.RuntimeException: boom");
        }
        fn on_error(&self, error: ErrorInfo) {
            self.errors.lock().unwrap().push(error);
            if self.throw_in_on_error {
                panic!("Callback interface failure: on_error boom");
            }
        }
        fn on_reconnecting(&self, _attempt: u32) {}
        fn on_reconnect_failed(&self, _attempts: u32) {}
        fn on_messages_dropped(&self, _count: u64) {}
    }

    fn stream_message() -> StreamMessage {
        let message: marketdata_core::WebSocketMessage =
            serde_json::from_str(r#"{"event":"data","data":{"price":1},"channel":"trades"}"#).unwrap();
        StreamMessage::from(message)
    }

    #[test]
    fn failing_listener_call_is_reported_through_on_error_and_later_calls_still_run() {
        let listener = ThrowingListener::new(false);
        let mut calls = ListenerCalls::new(&listener, CallbackFailures::default());

        for _ in 0..3 {
            calls.call("on_message", |l| l.on_message(stream_message()));
        }
        assert!(forward_event(ConnectionEvent::Connected, &mut calls, &LastDisconnect::default()));

        assert_eq!(listener.messages.load(Ordering::SeqCst), 3);
        assert_eq!(listener.connected.load(Ordering::SeqCst), 1);
        // Three failures within a second: the first is reported.
        let errors = listener.errors.lock().unwrap();
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert_eq!(errors[0].code, marketdata_core::error_code::CALLBACK_FAILED);
        assert!(matches!(errors[0].source_kind, crate::errors::ErrorSourceKind::Client));
        assert_eq!(
            errors[0].message,
            "Listener on_message failed: java.lang.RuntimeException: boom (1 in the last 1s)"
        );
        assert_eq!(calls.failures.lock().unwrap().pending(), 2);
    }

    #[test]
    fn throttle_is_shared_by_the_readers_of_one_client() {
        let listener = ThrowingListener::new(false);
        let failures = CallbackFailures::default();

        // A new connection's reader does not start a new throttle interval.
        ListenerCalls::new(&listener, Arc::clone(&failures))
            .call("on_message", |l| l.on_message(stream_message()));
        ListenerCalls::new(&listener, Arc::clone(&failures))
            .call("on_message", |l| l.on_message(stream_message()));

        assert_eq!(listener.errors.lock().unwrap().len(), 1);
        assert_eq!(failures.lock().unwrap().pending(), 1);
    }

    #[test]
    fn failing_on_error_is_not_re_reported() {
        let listener = ThrowingListener::new(true);
        let mut calls = ListenerCalls::new(&listener, CallbackFailures::default());

        calls.call("on_message", |l| l.on_message(stream_message()));
        let info = marketdata_core::ErrorInfo::new(
            marketdata_core::error_code::CONNECTION,
            marketdata_core::ErrorKind::Network,
            "down",
        );
        assert!(forward_event(ConnectionEvent::Error(info), &mut calls, &LastDisconnect::default()));

        // One report of the on_message failure, one SDK error; neither
        // failing on_error call led to another.
        let codes: Vec<i32> = listener.errors.lock().unwrap().iter().map(|e| e.code).collect();
        assert_eq!(
            codes,
            vec![marketdata_core::error_code::CALLBACK_FAILED, marketdata_core::error_code::CONNECTION]
        );
    }

    fn client_with_credentials(
        api_key: Option<&str>,
        bearer_token: Option<&str>,
        sdk_token: Option<&str>,
    ) -> Result<Arc<WebSocketClient>, MarketDataError> {
        WebSocketClient::new_with_credentials(
            CredentialsRecord {
                api_key: api_key.map(String::from),
                bearer_token: bearer_token.map(String::from),
                sdk_token: sdk_token.map(String::from),
            },
            Arc::new(TestListener::new()),
            WebSocketEndpoint::Stock,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
    }

    #[test]
    fn new_with_credentials_sends_each_kind_in_its_own_field() {
        // #91: every kind used to go out as `apikey`.
        let auth_data = |client: Arc<WebSocketClient>| serde_json::to_value(&client.auth).unwrap();
        assert_eq!(
            auth_data(client_with_credentials(Some("k"), None, None).unwrap()),
            serde_json::json!({ "apikey": "k" })
        );
        assert_eq!(
            auth_data(client_with_credentials(None, Some("t"), None).unwrap()),
            serde_json::json!({ "token": "t" })
        );
        assert_eq!(
            auth_data(client_with_credentials(Some("  "), None, Some("s")).unwrap()),
            serde_json::json!({ "sdkToken": "s" })
        );
    }

    #[test]
    fn credentials_record_debug_redacts_secrets() {
        let credentials = CredentialsRecord {
            api_key: None,
            bearer_token: Some("secret-bearer".into()),
            sdk_token: Some("secret-sdk".into()),
        };
        let printed = format!("{credentials:?}");
        assert_eq!(
            printed,
            "CredentialsRecord { api_key: None, bearer_token: Some(***), sdk_token: Some(***) }"
        );
        assert!(!printed.contains("secret"), "{printed}");
    }

    #[test]
    fn new_with_credentials_rejects_none_or_several() {
        for (api_key, bearer_token, sdk_token) in
            [(None, None, None), (Some(" "), None, None), (Some("k"), Some("t"), None)]
        {
            match client_with_credentials(api_key, bearer_token, sdk_token) {
                Err(MarketDataError::ConfigError { .. }) => {}
                Err(other) => panic!("expected ConfigError, got {other:?}"),
                Ok(_) => panic!("expected ConfigError for {api_key:?}/{bearer_token:?}/{sdk_token:?}"),
            }
        }
    }

    fn assert_invalid_parameter(result: Result<(), MarketDataError>, expected: &str) {
        match result {
            Err(MarketDataError::ApiError { msg, info }) => {
                assert_eq!(info.code, marketdata_core::error_code::INVALID_PARAMETER);
                assert_eq!(msg, expected);
            }
            other => panic!("expected INVALID_PARAMETER, got {other:?}"),
        }
    }

    fn assert_unknown_channel(result: Result<(), MarketDataError>) {
        assert_invalid_parameter(
            result,
            "Invalid parameter 'channel': unknown channel 'trade'. \
             Valid channels: trades, candles, books, aggregates, indices",
        );
    }

    const FUTOPT_INDICES: &str = "Invalid parameter 'channel': unknown channel 'indices'. \
                                  Valid channels: trades, candles, books, aggregates";

    #[cfg(not(feature = "cpp"))]
    const STOCK_AFTER_HOURS: &str =
        "Invalid parameter 'afterHours': only supported on the FutOpt endpoint";

    #[cfg(not(feature = "cpp"))]
    const FUTOPT_ODD_LOT: &str =
        "Invalid parameter 'intradayOddLot': only supported on the Stock endpoint";

    const EMPTY_SYMBOLS: &str = "Invalid parameter 'symbols': at least one symbol is required";

    fn futopt_client() -> Arc<WebSocketClient> {
        WebSocketClient::new_with_endpoint(
            "test-key".to_string(),
            Arc::new(TestListener::new()),
            WebSocketEndpoint::FutOpt,
        )
    }

    fn syms(symbols: &[&str]) -> Vec<String> {
        symbols.iter().map(|s| s.to_string()).collect()
    }

    fn after_hours(value: bool) -> Option<SubscribeOptions> {
        Some(SubscribeOptions { after_hours: Some(value), intraday_odd_lot: None })
    }

    fn odd_lot(value: bool) -> Option<SubscribeOptions> {
        Some(SubscribeOptions { after_hours: None, intraday_odd_lot: Some(value) })
    }

    /// The subscribe frame's `data` and the local keys `subscription()` builds.
    fn frame_and_keys(sub: Subscription) -> (serde_json::Value, Vec<String>) {
        match sub {
            Subscription::Stock(sub) => (sub.to_subscribe_data(), sub.keys()),
            Subscription::FutOpt(sub) => (sub.to_subscribe_data(), sub.keys()),
        }
    }

    #[cfg(not(feature = "cpp"))]
    fn assert_not_connected(result: Result<(), MarketDataError>) {
        match result {
            Err(MarketDataError::ConnectionError { msg, info }) if msg == "Not connected" => {
                assert_eq!(info.code, marketdata_core::error_code::CONNECTION, "{info:?}");
            }
            other => panic!("expected \"Not connected\", got {other:?}"),
        }
    }

    #[cfg(not(feature = "cpp"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn subscribe_rejects_unknown_channel_before_connecting() {
        let client = WebSocketClient::new("test-key".to_string(), Arc::new(TestListener::new()));
        assert_unknown_channel(client.subscribe("trade".into(), syms(&["2330"]), None).await);
        assert_unknown_channel(client.unsubscribe("trade".into(), syms(&["2330"]), None).await);
        // The channel is checked before the symbols and the options.
        assert_unknown_channel(client.subscribe("trade".into(), Vec::new(), after_hours(true)).await);
        // A known name, in any case, gets past the check to "not connected".
        assert_not_connected(client.subscribe("Trades".into(), syms(&["2330"]), None).await);
        assert_not_connected(client.unsubscribe("Trades".into(), syms(&["2330"]), None).await);
    }

    #[cfg(not(feature = "cpp"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn futopt_endpoint_parses_futopt_channels_before_connecting() {
        let client = futopt_client();
        assert_invalid_parameter(
            client.subscribe("indices".into(), syms(&["TXFE6"]), None).await,
            FUTOPT_INDICES,
        );
        assert_invalid_parameter(
            client.unsubscribe("indices".into(), syms(&["TXFE6"]), after_hours(true)).await,
            FUTOPT_INDICES,
        );
        assert_not_connected(client.subscribe("Books".into(), syms(&["TXFE6"]), after_hours(true)).await);
        assert_not_connected(client.unsubscribe("books".into(), syms(&["TXFE6"]), None).await);
    }

    #[cfg(not(feature = "cpp"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn stock_endpoint_rejects_after_hours_before_connecting() {
        let client = WebSocketClient::new("test-key".to_string(), Arc::new(TestListener::new()));
        for value in [true, false] {
            assert_invalid_parameter(
                client.subscribe("trades".into(), syms(&["2330"]), after_hours(value)).await,
                STOCK_AFTER_HOURS,
            );
            assert_invalid_parameter(
                client.unsubscribe("trades".into(), syms(&["2330"]), after_hours(value)).await,
                STOCK_AFTER_HOURS,
            );
        }
    }

    #[cfg(not(feature = "cpp"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn futopt_endpoint_rejects_intraday_odd_lot_before_connecting() {
        let client = futopt_client();
        for value in [true, false] {
            assert_invalid_parameter(
                client.subscribe("trades".into(), syms(&["TXFE6"]), odd_lot(value)).await,
                FUTOPT_ODD_LOT,
            );
            assert_invalid_parameter(
                client.unsubscribe("trades".into(), syms(&["TXFE6"]), odd_lot(value)).await,
                FUTOPT_ODD_LOT,
            );
        }
    }

    #[cfg(not(feature = "cpp"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn subscribe_rejects_empty_symbols_before_connecting() {
        for client in [
            WebSocketClient::new("test-key".to_string(), Arc::new(TestListener::new())),
            futopt_client(),
        ] {
            for symbols in [Vec::new(), syms(&[""]), syms(&["  ", "\t"])] {
                assert_invalid_parameter(
                    client.subscribe("trades".into(), symbols.clone(), None).await,
                    EMPTY_SYMBOLS,
                );
                assert_invalid_parameter(
                    client.unsubscribe("trades".into(), symbols, None).await,
                    EMPTY_SYMBOLS,
                );
            }
        }
        // The symbols are checked before the endpoint's session option.
        let stock = WebSocketClient::new("test-key".to_string(), Arc::new(TestListener::new()));
        assert_invalid_parameter(
            stock.subscribe("trades".into(), Vec::new(), after_hours(true)).await,
            EMPTY_SYMBOLS,
        );
        assert_invalid_parameter(
            futopt_client().subscribe("trades".into(), Vec::new(), odd_lot(true)).await,
            EMPTY_SYMBOLS,
        );
    }

    /// One symbol is sent as `symbol`, as the single-symbol API did; several
    /// as `symbols` in one frame. The options add the session field and the
    /// key suffix.
    #[test]
    fn subscription_frames_and_keys() {
        let stock = WebSocketClient::new("test-key".to_string(), Arc::new(TestListener::new()));
        let (frame, keys) = frame_and_keys(stock.subscription("trades", syms(&["2330"]), None).unwrap());
        assert_eq!(frame, serde_json::json!({ "channel": "trades", "symbol": "2330" }));
        assert_eq!(keys, ["trades:2330"]);

        let (frame, keys) =
            frame_and_keys(stock.subscription("trades", syms(&["2330", "2317"]), None).unwrap());
        assert_eq!(frame, serde_json::json!({ "channel": "trades", "symbols": ["2330", "2317"] }));
        assert_eq!(keys, ["trades:2330", "trades:2317"]);

        let (frame, keys) =
            frame_and_keys(stock.subscription("trades", syms(&["2330"]), odd_lot(true)).unwrap());
        assert_eq!(
            frame,
            serde_json::json!({ "channel": "trades", "symbol": "2330", "intradayOddLot": true })
        );
        assert_eq!(keys, ["trades:2330:oddlot"]);

        // `false` is the regular session, as is a default record.
        let (frame, _) = frame_and_keys(stock.subscription("trades", syms(&["2330"]), odd_lot(false)).unwrap());
        assert_eq!(frame, serde_json::json!({ "channel": "trades", "symbol": "2330" }));
        let (frame, _) = frame_and_keys(
            stock.subscription("trades", syms(&["2330"]), Some(SubscribeOptions::default())).unwrap(),
        );
        assert_eq!(frame, serde_json::json!({ "channel": "trades", "symbol": "2330" }));

        // Core normalises: trimmed, de-duplicated, one left is `symbol`.
        let (frame, _) =
            frame_and_keys(stock.subscription("books", syms(&[" 2330 ", "2330", ""]), None).unwrap());
        assert_eq!(frame, serde_json::json!({ "channel": "books", "symbol": "2330" }));

        let futopt = futopt_client();
        let (frame, keys) = frame_and_keys(
            futopt.subscription("books", syms(&["TXFE6", "MXFE6"]), after_hours(true)).unwrap(),
        );
        assert_eq!(
            frame,
            serde_json::json!({ "channel": "books", "symbols": ["TXFE6", "MXFE6"], "afterHours": true })
        );
        assert_eq!(keys, ["books:TXFE6:afterhours", "books:MXFE6:afterhours"]);
    }

    #[cfg(not(feature = "cpp"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn futopt_after_hours_subscription_is_unsubscribed_with_after_hours() {
        let server = MockWsServer::start().await;
        let client = mock_client_for(
            &server,
            Arc::new(TestListener::new()),
            WebSocketEndpoint::FutOpt,
            None,
        );
        client.connect_impl().await.expect("connect");
        let core = client.client().expect("connected");

        client.subscribe("books".into(), syms(&["TXFE6"]), after_hours(true)).await.expect("subscribe");
        client.subscribe("books".into(), syms(&["TXFE6"]), None).await.expect("subscribe");
        let mut keys: Vec<_> = core.subscriptions().iter().map(|sub| sub.key()).collect();
        keys.sort();
        assert_eq!(keys, ["books:TXFE6", "books:TXFE6:afterhours"]);

        client.unsubscribe("books".into(), syms(&["TXFE6"]), after_hours(true)).await.expect("unsubscribe");
        let keys: Vec<_> = core.subscriptions().iter().map(|sub| sub.key()).collect();
        assert_eq!(keys, ["books:TXFE6"]);

        client.unsubscribe("Books".into(), syms(&["TXFE6"]), None).await.expect("unsubscribe");
        assert_eq!(core.subscription_count(), 0);
        client.disconnect_impl().await;
    }

    /// A batch is one frame and N subscriptions; `unsubscribe` with the same
    /// list removes them all, and odd-lot is a separate subscription.
    #[cfg(not(feature = "cpp"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn stock_batch_and_odd_lot_subscriptions_are_tracked_per_symbol() {
        let server = MockWsServer::start().await;
        let client = mock_client_for(
            &server,
            Arc::new(TestListener::new()),
            WebSocketEndpoint::Stock,
            None,
        );
        client.connect_impl().await.expect("connect");
        let core = client.client().expect("connected");

        client.subscribe("trades".into(), syms(&["2330", "2317"]), None).await.expect("subscribe");
        client.subscribe("trades".into(), syms(&["2330"]), odd_lot(true)).await.expect("subscribe");
        let mut keys: Vec<_> = core.subscriptions().iter().map(|sub| sub.key()).collect();
        keys.sort();
        assert_eq!(keys, ["trades:2317", "trades:2330", "trades:2330:oddlot"]);

        client.unsubscribe("trades".into(), syms(&["2330", "2317"]), None).await.expect("unsubscribe");
        let keys: Vec<_> = core.subscriptions().iter().map(|sub| sub.key()).collect();
        assert_eq!(keys, ["trades:2330:oddlot"]);

        client.unsubscribe("trades".into(), syms(&["2330"]), odd_lot(true)).await.expect("unsubscribe");
        assert_eq!(core.subscription_count(), 0);
        client.disconnect_impl().await;
    }

    const EMPTY_IDS: &str = "Invalid parameter 'ids': must not be empty";

    #[cfg(not(feature = "cpp"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn unsubscribe_ids_rejects_empty_list_before_connecting() {
        let client = WebSocketClient::new("test-key".to_string(), Arc::new(TestListener::new()));
        assert_invalid_parameter(client.unsubscribe_ids(Vec::new()).await, EMPTY_IDS);
        assert_not_connected(client.unsubscribe_ids(vec!["abc".into()]).await);
    }

    /// The mock server does not ack, so this unsubscribes by local key with
    /// the ack outstanding: core records the cancel and removes the
    /// subscription. `core/tests/unsubscribe.rs` covers the server-id path.
    #[cfg(not(feature = "cpp"))]
    #[tokio::test(flavor = "multi_thread")]
    async fn unsubscribe_ids_removes_subscriptions_it_names() {
        let server = MockWsServer::start().await;
        let client = mock_client_for(
            &server,
            Arc::new(TestListener::new()),
            WebSocketEndpoint::Stock,
            None,
        );
        client.connect_impl().await.expect("connect");
        let core = client.client().expect("connected");

        client.subscribe("trades".into(), syms(&["2330"]), None).await.expect("subscribe");
        client.subscribe("books".into(), syms(&["2330"]), None).await.expect("subscribe");
        client.unsubscribe_ids(vec!["trades:2330".into()]).await.expect("unsubscribe");
        let keys: Vec<_> = core.subscriptions().iter().map(|sub| sub.key()).collect();
        assert_eq!(keys, ["books:2330"]);
        client.disconnect_impl().await;
    }

    #[cfg(feature = "cpp")]
    #[test]
    fn unsubscribe_ids_sync_rejects_empty_list_before_connecting() {
        let client = WebSocketClient::new("test-key".to_string(), Arc::new(TestListener::new()));
        assert_invalid_parameter(client.unsubscribe_ids_sync(Vec::new()), EMPTY_IDS);
    }

    #[cfg(feature = "cpp")]
    #[test]
    fn subscribe_sync_rejects_unknown_channel_before_connecting() {
        let client = WebSocketClient::new("test-key".to_string(), Arc::new(TestListener::new()));
        assert_unknown_channel(client.subscribe_sync("trade".into(), syms(&["2330"]), None));
        assert_unknown_channel(client.unsubscribe_sync("trade".into(), syms(&["2330"]), None));
        assert_invalid_parameter(client.subscribe_sync("trades".into(), Vec::new(), None), EMPTY_SYMBOLS);
        assert_invalid_parameter(
            client.subscribe_sync("trades".into(), syms(&["2330"]), after_hours(true)),
            "Invalid parameter 'afterHours': only supported on the FutOpt endpoint",
        );
    }

    #[cfg(feature = "cpp")]
    #[test]
    fn sync_futopt_endpoint_parses_futopt_channels() {
        let client = futopt_client();
        assert_invalid_parameter(client.subscribe_sync("indices".into(), syms(&["TXFE6"]), None), FUTOPT_INDICES);
        assert_invalid_parameter(client.unsubscribe_sync("indices".into(), syms(&["TXFE6"]), None), FUTOPT_INDICES);
        assert_invalid_parameter(
            client.subscribe_sync("trades".into(), syms(&["TXFE6"]), odd_lot(true)),
            "Invalid parameter 'intradayOddLot': only supported on the Stock endpoint",
        );
    }
}
