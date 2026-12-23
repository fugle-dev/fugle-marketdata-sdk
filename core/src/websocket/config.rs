//! WebSocket connection configuration types

use crate::models::AuthRequest;
use crate::tls::TlsConfig;
use crate::MarketDataError;
use std::fmt;
use crate::proxy::ProxyConfig;
use std::time::Duration;

/// Configuration for WebSocket connection.
///
/// `Debug` is implemented manually so embedded credentials cannot leak.
/// The `auth` field is rendered as `<redacted>`. In `url`, `***` replaces the
/// user name and password, and the value of any query-string parameter with
/// the name of a secret, such as `token`, `apikey` or `password`.
#[non_exhaustive]
#[derive(Clone)]
pub struct ConnectionConfig {
    /// WebSocket endpoint URL
    pub url: String,

    /// Authentication credentials
    pub auth: AuthRequest,

    /// Connection timeout (default: 30 seconds)
    pub connect_timeout: Duration,

    /// How long the auth handshake may take once the WebSocket is open:
    /// from the auth frame being sent until the server's verdict arrives.
    /// Defaults to [`DEFAULT_AUTH_TIMEOUT`] (10 seconds); use
    /// [`ConnectionConfigBuilder::auth_timeout`] to override. Applies to
    /// the first `connect()` and to every reconnect. Elapsing it fails the
    /// attempt with `TimeoutError { operation: "WebSocket authentication" }`.
    /// Independent of `connect_timeout`, which covers only the TCP + TLS +
    /// HTTP upgrade before it. Must be greater than zero.
    pub auth_timeout: Duration,

    /// Optional TLS customization (custom CA / accept invalid certs).
    /// Default means "use the OS trust store" — identical to pre-3.0.1
    /// behaviour.
    pub tls: TlsConfig,

    /// How many unread messages the client's stream (`stream()` /
    /// `stream_receiver()`) holds. Defaults to [`DEFAULT_MESSAGE_BUFFER`]. Use
    /// [`ConnectionConfigBuilder::message_buffer`] to override. Ignored
    /// when `message_overflow` is [`MessageOverflow::Unbounded`].
    pub message_buffer: usize,

    /// What happens to an inbound message when the queue already holds
    /// `message_buffer` unread messages. Defaults to
    /// [`MessageOverflow::DropNewest`]. Use
    /// [`ConnectionConfigBuilder::message_overflow`] to override.
    pub message_overflow: MessageOverflow,

    /// How long an unread message may wait in the queue. When a message
    /// arrives, queued messages that have waited longer are dropped,
    /// oldest first, counted and reported like overflow drops. Works with
    /// every [`MessageOverflow`]; with [`MessageOverflow::Unbounded`] the
    /// queue is bounded by time alone. Defaults to `None` (no limit). Use
    /// [`ConnectionConfigBuilder::message_max_age`] to set it.
    ///
    /// Ages are checked only when a message arrives: once the server stops
    /// sending, the messages still queued are delivered however long they
    /// have waited.
    pub message_max_age: Option<Duration>,

    /// How many unread lifecycle events the client's stream (`stream()` /
    /// `stream_receiver()`) holds, separately from messages. Defaults to
    /// [`DEFAULT_EVENT_BUFFER`]. Use [`ConnectionConfigBuilder::event_buffer`]
    /// to override.
    ///
    /// While that many are unread, further events are dropped, except
    /// `Authenticated`, `Unauthenticated`, `Disconnected` and
    /// `ReconnectFailed`, which are always queued.
    pub event_buffer: usize,

    /// Optional caller-supplied identifier used as a metric label on the
    /// `metrics` feature. Defaults to `None`. **Low-cardinality only** —
    /// suitable for deployment / instance / service identifiers, never for
    /// per-request UUIDs (Prometheus storage explodes on high-cardinality
    /// labels). Values longer than [`CLIENT_ID_MAX_LEN`] are truncated by
    /// the builder.
    pub client_id: Option<String>,

    /// Where the proxy settings come from: the environment, except in tests.
    pub(crate) proxy: ProxyConfig,
}

/// Default auth handshake timeout (`auth_timeout`): 10 seconds.
///
/// The server gives a client 60 seconds to send its auth frame, so the
/// client-side limit is well inside the server's. Hardcoded at 10 s in every
/// client before 0.9.0; configurable since (#199).
pub const DEFAULT_AUTH_TIMEOUT: Duration = Duration::from_secs(10);

/// The auth handshake timeout the bindings take in milliseconds, validated
/// once for all of them: zero is a `ConfigError` (1004), as no handshake can
/// complete in no time.
///
/// # Errors
///
/// [`MarketDataError::ConfigError`] when `ms` is 0.
///
/// # Example
///
/// ```rust
/// use marketdata_core::websocket::auth_timeout_from_millis;
/// use std::time::Duration;
///
/// assert_eq!(auth_timeout_from_millis(15_000).unwrap(), Duration::from_secs(15));
/// assert!(auth_timeout_from_millis(0).is_err());
/// ```
pub fn auth_timeout_from_millis(ms: u64) -> Result<Duration, MarketDataError> {
    if ms == 0 {
        return Err(MarketDataError::ConfigError(
            "auth_timeout_ms must be greater than 0".to_string(),
        ));
    }
    Ok(Duration::from_millis(ms))
}

/// Default capacity for the inbound message channel (`message_buffer`).
///
/// Sized for multi-symbol consumers (50–200 symbols across all channels at
/// the TWSE 9:00 open burst, ~2000 msg/s). The queue does not pre-allocate,
/// so a higher cap costs nothing at idle and only manifests memory cost on
/// saturation. At 4096 this provides ~2 s of headroom at 2000 msg/s before
/// drop-newest backpressure kicks in.
///
/// Pre-0.4.0 the cap was hardcoded to 1024. Increased to 4096 in 0.4.0.
pub const DEFAULT_MESSAGE_BUFFER: usize = 4096;

/// What the client does with an inbound message when its consumer falls
/// behind (#46).
///
/// Whichever policy is in force, the network read loop never waits for the
/// consumer: waiting would leave frames piling up on the server, whose
/// bounded per-connection send queue, once full, discards new messages
/// without telling the client. Dropping here instead is counted and
/// reported.
///
/// How far behind the consumer can fall:
/// - `DropNewest`: up to `message_buffer` × the time to handle a message;
///   the backlog keeps the oldest messages, so a consumer that stays slow
///   stays that far behind.
/// - `DropOldest`: up to `message_buffer` ÷ the arrival rate; the backlog
///   keeps the newest messages.
/// - With [`ConnectionConfig::message_max_age`] set, up to that age,
///   whatever the policy.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MessageOverflow {
    /// Hold at most `message_buffer` unread messages and discard new ones
    /// while the queue is full. Every discarded message counts towards
    /// `messages_dropped_total()` and is reported by
    /// [`ConnectionEvent::MessagesDropped`](crate::websocket::ConnectionEvent::MessagesDropped).
    #[default]
    DropNewest,
    /// Hold at most `message_buffer` unread messages and, while the queue is
    /// full, discard the oldest unread message to make room for each new
    /// one. Events are never discarded this way, and keep their order
    /// relative to the messages. Every discarded message counts towards
    /// `messages_dropped_total()`; the
    /// [`ConnectionEvent::MessagesDropped`](crate::websocket::ConnectionEvent::MessagesDropped)
    /// reporting it takes the place of a discarded message, so the consumer
    /// reads it next.
    DropOldest,
    /// Never discard: the queue grows for as long as the consumer lags, so
    /// memory is bounded only by how far behind the consumer falls.
    Unbounded,
}

/// Default capacity for the lifecycle event channel (`event_buffer`).
///
/// Lifecycle events fire on the order of one per heartbeat period (30 s)
/// plus reconnect/error bursts, so 1024 is generous; kept at 1024 for
/// "no event left behind" safety. May be reduced in a future release once
/// production telemetry confirms it is consistently underused.
pub const DEFAULT_EVENT_BUFFER: usize = 1024;

/// Maximum byte length accepted for [`ConnectionConfig::client_id`].
///
/// Values supplied to [`ConnectionConfigBuilder::client_id`] longer than this
/// are truncated to `CLIENT_ID_MAX_LEN` bytes; truncation emits a
/// `tracing::warn!` (no-op without the `tracing` feature). The cap exists
/// to bound metric-label cardinality and Prometheus storage cost.
pub const CLIENT_ID_MAX_LEN: usize = 64;

impl fmt::Debug for ConnectionConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionConfig")
            .field("url", &crate::urls::redact(&self.url))
            .field("auth", &"<redacted>")
            .field("connect_timeout", &self.connect_timeout)
            .field("auth_timeout", &self.auth_timeout)
            .field("tls", &self.tls)
            .field("message_buffer", &self.message_buffer)
            .field("message_overflow", &self.message_overflow)
            .field("message_max_age", &self.message_max_age)
            .field("event_buffer", &self.event_buffer)
            .field("client_id", &self.client_id)
            .field("proxy", &self.proxy)
            .finish()
    }
}

impl ConnectionConfig {
    /// Create a new connection configuration
    pub fn new(url: impl Into<String>, auth: AuthRequest) -> Self {
        Self {
            url: url.into(),
            auth,
            connect_timeout: Duration::from_secs(30),
            auth_timeout: DEFAULT_AUTH_TIMEOUT,
            tls: TlsConfig::default(),
            message_buffer: DEFAULT_MESSAGE_BUFFER,
            message_overflow: MessageOverflow::DropNewest,
            message_max_age: None,
            event_buffer: DEFAULT_EVENT_BUFFER,
            client_id: None,
            proxy: ProxyConfig::default(),
        }
    }

    /// Capacity of the inbound message queue: `None` when unbounded.
    pub(crate) fn message_capacity(&self) -> Option<usize> {
        match self.message_overflow {
            MessageOverflow::DropNewest | MessageOverflow::DropOldest => Some(self.message_buffer),
            MessageOverflow::Unbounded => None,
        }
    }

    /// Create a builder for fluent configuration
    pub fn builder(url: impl Into<String>, auth: AuthRequest) -> ConnectionConfigBuilder {
        ConnectionConfigBuilder {
            url: url.into(),
            auth,
            connect_timeout: Duration::from_secs(30),
            auth_timeout: DEFAULT_AUTH_TIMEOUT,
            tls: TlsConfig::default(),
            message_buffer: DEFAULT_MESSAGE_BUFFER,
            message_overflow: MessageOverflow::DropNewest,
            message_max_age: None,
            event_buffer: DEFAULT_EVENT_BUFFER,
            client_id: None,
            proxy: ProxyConfig::default(),
        }
    }

    /// Caller-supplied identifier used as a metric label, or `None` if
    /// unset. See [`ConnectionConfigBuilder::client_id`].
    #[must_use]
    pub fn client_id(&self) -> Option<&str> {
        self.client_id.as_deref()
    }

    /// Create configuration for Fugle stock WebSocket endpoint
    ///
    /// # Example
    ///
    /// ```rust
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::websocket::ConnectionConfig;
    /// use fugle_marketdata::AuthRequest;
    ///
    /// let config = ConnectionConfig::fugle_stock(
    ///     AuthRequest::with_api_key("my-api-key")
    /// );
    /// assert_eq!(config.url, "wss://api.fugle.tw/marketdata/v1.0/stock/streaming");
    /// ```
    pub fn fugle_stock(auth: AuthRequest) -> Self {
        Self::new(crate::urls::STOCK_WS, auth)
    }

    /// Create configuration for Fugle futures/options WebSocket endpoint,
    /// at the default futopt streaming version
    /// ([`FutOptVersion::V1_1`](crate::websocket::FutOptVersion::V1_1)).
    ///
    /// # ⚠️ Behaviour change in 0.8.0
    ///
    /// This moved from `v1.0` to `v1.1`, so trial-matching (試撮) frames now
    /// arrive on `trades` / `books`. Branch on the frame's `is_trial` before
    /// acting on a price. To stay on `v1.0`, build through
    /// [`WebSocketFactory`](crate::WebSocketFactory) with
    /// `.futopt_version(FutOptVersion::V1_0)`.
    ///
    /// # Example
    ///
    /// ```rust
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::websocket::ConnectionConfig;
    /// use fugle_marketdata::AuthRequest;
    ///
    /// let config = ConnectionConfig::fugle_futopt(
    ///     AuthRequest::with_api_key("my-api-key")
    /// );
    /// assert_eq!(config.url, "wss://api.fugle.tw/marketdata/v1.1/futopt/streaming");
    /// ```
    pub fn fugle_futopt(auth: AuthRequest) -> Self {
        Self::new(crate::urls::FUTOPT_WS, auth)
    }
}

/// Builder for ConnectionConfig with fluent API
pub struct ConnectionConfigBuilder {
    url: String,
    auth: AuthRequest,
    connect_timeout: Duration,
    auth_timeout: Duration,
    tls: TlsConfig,
    message_buffer: usize,
    message_overflow: MessageOverflow,
    message_max_age: Option<Duration>,
    event_buffer: usize,
    client_id: Option<String>,
    proxy: ProxyConfig,
}

impl ConnectionConfigBuilder {
    /// Set connection timeout
    pub fn connect_timeout(mut self, timeout: Duration) -> Self {
        self.connect_timeout = timeout;
        self
    }

    /// Set the auth handshake timeout.
    ///
    /// Defaults to [`DEFAULT_AUTH_TIMEOUT`] (10 seconds). Counted from the
    /// auth frame being sent until the server's verdict arrives, on the
    /// first `connect()` and on every reconnect; independent of
    /// `connect_timeout`. Raise it where the round trip to the server is
    /// slow; the server itself allows 60 seconds.
    ///
    /// # Panics
    ///
    /// Panics if `timeout` is zero — no handshake can complete in no time,
    /// so it is always a configuration mistake. Bindings that take the
    /// value from user input validate it with [`auth_timeout_from_millis`]
    /// first.
    pub fn auth_timeout(mut self, timeout: Duration) -> Self {
        assert!(!timeout.is_zero(), "auth_timeout must be greater than zero");
        self.auth_timeout = timeout;
        self
    }

    /// Replace the TLS config wholesale
    pub fn tls(mut self, tls: TlsConfig) -> Self {
        self.tls = tls;
        self
    }

    /// Override the inbound message-queue capacity.
    ///
    /// Defaults to [`DEFAULT_MESSAGE_BUFFER`] (4096). Under the default
    /// [`MessageOverflow::DropNewest`] a full queue discards new messages;
    /// tune this when the consumer
    /// can experience long pauses (e.g. trade peaks while a UI thread is
    /// blocked) or when subscribing to many high-volume symbols at once.
    ///
    /// # Panics
    ///
    /// Panics if `cap` is zero — a zero-capacity channel cannot make
    /// progress and is always a configuration mistake.
    pub fn message_buffer(mut self, cap: usize) -> Self {
        assert!(cap > 0, "message_buffer must be greater than zero");
        self.message_buffer = cap;
        self
    }

    /// Choose what happens to inbound messages while the queue is full.
    ///
    /// Defaults to [`MessageOverflow::DropNewest`].
    pub fn message_overflow(mut self, overflow: MessageOverflow) -> Self {
        self.message_overflow = overflow;
        self
    }

    /// Drop unread messages that have waited longer than `max_age` (see
    /// [`ConnectionConfig::message_max_age`]). Not set by default.
    ///
    /// # Panics
    ///
    /// Panics if `max_age` is zero: every message would be dropped.
    pub fn message_max_age(mut self, max_age: Duration) -> Self {
        assert!(!max_age.is_zero(), "message_max_age must be greater than zero");
        self.message_max_age = Some(max_age);
        self
    }

    /// Override the lifecycle event-channel capacity.
    ///
    /// Defaults to [`DEFAULT_EVENT_BUFFER`] (1024). Event volume is
    /// orders of magnitude lower than message volume; tune only if you
    /// retain raw events for an extended period without consuming them.
    /// `Authenticated`, `Unauthenticated`, `Disconnected` and
    /// `ReconnectFailed` are queued even past it.
    ///
    /// # Panics
    ///
    /// Panics if `cap` is zero.
    pub fn event_buffer(mut self, cap: usize) -> Self {
        assert!(cap > 0, "event_buffer must be greater than zero");
        self.event_buffer = cap;
        self
    }

    /// Set a low-cardinality identifier used as a `client_id` metric label
    /// when the `metrics` feature is enabled.
    ///
    /// **Cardinality**: pass a deployment, instance, or service identifier
    /// (e.g. `"monitor-stock-probe"`, `"trader-prod-3"`). Per-request UUIDs
    /// or any value derived from request data will explode Prometheus
    /// storage and break the metrics pipeline.
    ///
    /// **Length**: values longer than [`CLIENT_ID_MAX_LEN`] are truncated
    /// to that many bytes; truncation emits `tracing::warn!` so the
    /// overflow is observable in operational logs.
    pub fn client_id(mut self, id: impl Into<String>) -> Self {
        let mut id = id.into();
        if id.len() > CLIENT_ID_MAX_LEN {
            // Truncate at a UTF-8 char boundary at or below CLIENT_ID_MAX_LEN
            // so the resulting string is always valid UTF-8. The tracing
            // warning fires on the original length so the operator sees the
            // intended overflow size.
            let _original_len = id.len();
            let mut cut = CLIENT_ID_MAX_LEN;
            while cut > 0 && !id.is_char_boundary(cut) {
                cut -= 1;
            }
            id.truncate(cut);
            crate::tracing_compat::warn!(
                target: "fugle_marketdata::config",
                original_len = _original_len,
                truncated_len = cut,
                max_len = CLIENT_ID_MAX_LEN,
                "client_id exceeded CLIENT_ID_MAX_LEN; truncated"
            );
        }
        self.client_id = Some(id);
        self
    }

    /// Convenience for `Option<impl Into<String>>` callers (e.g. forwarding
    /// from a binding layer that may have an `Option<String>` in hand).
    /// Equivalent to `client_id(...)` when `Some`; no-op when `None`.
    pub fn maybe_client_id(self, id: Option<impl Into<String>>) -> Self {
        match id {
            Some(id) => self.client_id(id),
            None => self,
        }
    }

    /// Replace where the proxy settings come from. For tests; clients read
    /// the environment.
    #[doc(hidden)]
    pub fn proxy_config(mut self, proxy: ProxyConfig) -> Self {
        self.proxy = proxy;
        self
    }

    /// Build the configuration
    pub fn build(self) -> ConnectionConfig {
        ConnectionConfig {
            url: self.url,
            auth: self.auth,
            connect_timeout: self.connect_timeout,
            auth_timeout: self.auth_timeout,
            tls: self.tls,
            message_buffer: self.message_buffer,
            message_overflow: self.message_overflow,
            message_max_age: self.message_max_age,
            event_buffer: self.event_buffer,
            client_id: self.client_id,
            proxy: self.proxy,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_connection_config_new() {
        let auth = AuthRequest::with_api_key("test-key");
        let config = ConnectionConfig::new("wss://example.com", auth);

        assert_eq!(config.url, "wss://example.com");
        assert_eq!(config.connect_timeout, Duration::from_secs(30));
        assert_eq!(config.auth_timeout, Duration::from_secs(10));
    }

    /// The default is pinned at the 10 s every client hardcoded before #199,
    /// so making it configurable changed no behaviour.
    #[test]
    fn auth_timeout_defaults_to_ten_seconds() {
        assert_eq!(DEFAULT_AUTH_TIMEOUT, Duration::from_secs(10));
        let auth = AuthRequest::with_api_key("test-key");
        let built = ConnectionConfig::builder("wss://example.com", auth.clone()).build();
        assert_eq!(built.auth_timeout, DEFAULT_AUTH_TIMEOUT);
        assert_eq!(ConnectionConfig::fugle_stock(auth).auth_timeout, DEFAULT_AUTH_TIMEOUT);
    }

    #[test]
    fn builder_sets_auth_timeout_independently_of_connect_timeout() {
        let auth = AuthRequest::with_api_key("test-key");
        // No ordering between the two is enforced.
        let config = ConnectionConfig::builder("wss://example.com", auth)
            .connect_timeout(Duration::from_secs(5))
            .auth_timeout(Duration::from_secs(45))
            .build();

        assert_eq!(config.connect_timeout, Duration::from_secs(5));
        assert_eq!(config.auth_timeout, Duration::from_secs(45));
        assert!(format!("{config:?}").contains("auth_timeout: 45s"));
    }

    #[test]
    #[should_panic(expected = "auth_timeout must be greater than zero")]
    fn builder_rejects_zero_auth_timeout() {
        let auth = AuthRequest::with_api_key("test-key");
        let _ = ConnectionConfig::builder("wss://example.com", auth).auth_timeout(Duration::ZERO);
    }

    #[test]
    fn message_max_age_defaults_to_none_and_is_set_by_the_builder() {
        let auth = AuthRequest::with_api_key("test-key");
        assert_eq!(ConnectionConfig::new("wss://example.com", auth.clone()).message_max_age, None);
        let config = ConnectionConfig::builder("wss://example.com", auth)
            .message_overflow(MessageOverflow::DropOldest)
            .message_max_age(Duration::from_millis(250))
            .build();
        assert_eq!(config.message_max_age, Some(Duration::from_millis(250)));
        assert_eq!(config.message_capacity(), Some(DEFAULT_MESSAGE_BUFFER));
        assert!(format!("{config:?}").contains("message_max_age: Some(250ms)"));
    }

    #[test]
    #[should_panic(expected = "message_max_age must be greater than zero")]
    fn builder_rejects_zero_message_max_age() {
        let auth = AuthRequest::with_api_key("test-key");
        let _ = ConnectionConfig::builder("wss://example.com", auth).message_max_age(Duration::ZERO);
    }

    #[test]
    fn auth_timeout_from_millis_rejects_zero_as_config_error() {
        assert_eq!(auth_timeout_from_millis(2_500).unwrap(), Duration::from_millis(2_500));
        let err = auth_timeout_from_millis(0).unwrap_err();
        assert!(
            matches!(&err, MarketDataError::ConfigError(msg) if msg == "auth_timeout_ms must be greater than 0"),
            "{err:?}"
        );
    }

    #[test]
    fn test_connection_config_builder() {
        let auth = AuthRequest::with_api_key("test-key");
        let config = ConnectionConfig::builder("wss://example.com", auth)
            .connect_timeout(Duration::from_secs(10))
            .build();

        assert_eq!(config.url, "wss://example.com");
        assert_eq!(config.connect_timeout, Duration::from_secs(10));
    }

    #[test]
    fn test_fugle_stock_config() {
        let auth = AuthRequest::with_api_key("test-key");
        let config = ConnectionConfig::fugle_stock(auth);

        assert_eq!(config.url, "wss://api.fugle.tw/marketdata/v1.0/stock/streaming");
    }

    #[test]
    fn test_fugle_futopt_config() {
        let auth = AuthRequest::with_api_key("test-key");
        let config = ConnectionConfig::fugle_futopt(auth);

        // 0.8.0: the futopt default moved to v1.1, so this convenience
        // constructor and `WebSocketFactory::futopt()` stay in agreement.
        assert_eq!(config.url, "wss://api.fugle.tw/marketdata/v1.1/futopt/streaming");
    }

    #[test]
    fn test_debug_redacts_auth() {
        let auth = AuthRequest::with_api_key("super-secret-api-key");
        let config = ConnectionConfig::fugle_stock(auth);
        let rendered = format!("{:?}", config);

        assert!(rendered.contains("auth: \"<redacted>\""));
        assert!(!rendered.contains("super-secret-api-key"));
    }

    #[test]
    fn test_debug_redacts_url_query_token() {
        let auth = AuthRequest::with_api_key("k");
        let config =
            ConnectionConfig::new("wss://example.com/stream?token=secret&v=1", auth);
        let rendered = format!("{:?}", config);

        assert!(rendered.contains("token=***"));
        assert!(rendered.contains("v=1"));
        assert!(!rendered.contains("token=secret"));
    }

    #[test]
    fn test_debug_redacts_multiple_sensitive_keys() {
        let auth = AuthRequest::with_api_key("k");
        let config = ConnectionConfig::new(
            "wss://example.com/stream?api_key=AAA&secret=BBB&safe=CCC",
            auth,
        );
        let rendered = format!("{:?}", config);

        assert!(rendered.contains("api_key=***"));
        assert!(rendered.contains("secret=***"));
        assert!(rendered.contains("safe=CCC"));
        assert!(!rendered.contains("AAA"));
        assert!(!rendered.contains("BBB"));
    }

    #[test]
    fn test_debug_redacts_url_userinfo() {
        for url in [
            "wss://zed:sekret@example.com/stream",
            "wss://zed:sekret@example.com:99999/stream",
            "zed:sekret@example.com/stream",
        ] {
            let config = ConnectionConfig::new(url, AuthRequest::with_api_key("k"));
            let rendered = format!("{config:?}");
            assert!(rendered.contains("***@example.com"), "{rendered}");
            assert!(!rendered.contains("sekret") && !rendered.contains("zed"), "{rendered}");
        }
    }

    /// An unescaped `@` in the query is no reason to show what follows.
    #[test]
    fn test_debug_redacts_a_query_with_an_at_sign() {
        for url in [
            "wss://h/s?email=a@b.c&token=sekret",
            "wss://h/s?token=abc@def&apikey=sekret",
            "wss://h/s?token=abc@sekret",
        ] {
            let config = ConnectionConfig::new(url, AuthRequest::with_api_key("k"));
            let rendered = format!("{config:?}");
            assert!(!rendered.contains("sekret"), "{rendered}");
        }
    }

    #[test]
    fn test_debug_redacts_the_query_of_an_unparseable_url() {
        let auth = AuthRequest::with_api_key("k");
        let config = ConnectionConfig::new("wss://example.com:99999/s?token=sekret&v=1", auth);
        let rendered = format!("{config:?}");
        assert!(rendered.contains("token=***&v=1"), "{rendered}");
        assert!(!rendered.contains("sekret"), "{rendered}");
    }

    #[test]
    fn test_debug_handles_unparseable_url() {
        let auth = AuthRequest::with_api_key("k");
        let config = ConnectionConfig::new("not a real url", auth);
        let rendered = format!("{:?}", config);
        assert!(rendered.contains("not a real url"));
    }
}
