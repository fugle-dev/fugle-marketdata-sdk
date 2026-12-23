//! REST client for Fugle marketdata API

use super::auth::Auth;
use super::fork_safe::{PerProcess, Swap};
use super::resolver::DeadlineResolver;
use crate::errors::{HttpErrorContext, MarketDataError};
use crate::proxy::{ProxyConfig, ProxyEndpoint};
use super::error::{body_error, dropped_before_response, status_error, transport_error};
use crate::tls::{build_ureq_tls_config, TlsConfig};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Idle connections kept per host.
///
/// With too few idle slots, concurrent callers sharing a client (for example
/// `Promise.all` in Node or threads in Python) open a fresh TCP + TLS
/// connection for every overlapping request and leave sockets in TIME_WAIT.
/// ureq 2 kept one by default and ureq 3 keeps three.
/// Against the live API a new connection costs roughly 60 ms versus about
/// 20 ms on a reused one.
const MAX_IDLE_CONNECTIONS_PER_HOST: usize = 16;

/// How long a request may take in all, unless `with_request_timeout` says so.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Longer timeouts count as this one (about 136 years), as adding
/// `Duration::MAX` to the current time overflows.
const MAX_REQUEST_TIMEOUT: Duration = Duration::from_secs(u32::MAX as u64);

/// Redirects followed before a request fails, as ureq does by default.
const MAX_REDIRECTS: u32 = 10;

/// Main REST client with connection pooling.
///
/// Cloning the client is cheap: clones share the same connection pool, and
/// the client is `Send + Sync`, so one client can serve many threads.
///
/// A forked child process may keep using the client: its first request opens
/// its own connections and leaves the parent's alone.
///
/// # Proxy
///
/// Requests go through the HTTP proxy named by `HTTPS_PROXY` / `HTTP_PROXY`,
/// except to hosts in `NO_PROXY` and to loopback addresses. The variables are
/// read once per process; WebSocket connections follow the same rules.
///
/// # Redirects
///
/// Up to 10 redirects (301, 302, 303, 307, 308) are followed. The credential
/// is sent only to the scheme, host and port of the original URL, or to the
/// same host over `https` when the original was `http` on the default ports;
/// once a redirect leaves those, it is not sent again.
///
/// # Timeout
///
/// A request may take 30 seconds in all, from the call to the last byte of
/// the response; [`with_request_timeout`](Self::with_request_timeout) changes
/// that.
///
/// # Connection Pooling
///
/// The underlying HTTP agent:
/// - Reuses TCP and TLS connections across requests
/// - Keeps up to 16 idle connections per host for concurrent callers
/// - Drops idle connections after 15 seconds
///
/// A GET whose connection the server closes before a full response header
/// arrives — typically a pooled connection that timed out on the server side
/// — is sent once more automatically; if the second send fails too, that
/// error is returned. Nothing else is retried: decide with
/// [`MarketDataError::is_retryable`].
pub struct RestClient {
    /// The connection pool, shared by clones and built anew by a forked
    /// child (#414).
    agent: Arc<PerProcess<ureq::Agent>>,
    /// Credential header, validated at construction and by
    /// [`set_credentials`](Self::set_credentials). `Err` holds the message
    /// for a blank credential or one that is not a valid header value; it is
    /// reported from the first request so construction stays infallible.
    /// Shared by clones, so a credential set on one is sent by all (#322).
    /// Lock-free, as a child forked while a lock was held would wait on it
    /// forever (#414).
    auth_header: Arc<Swap<AuthHeader>>,
    base_url: String,
    /// Rejection message from [`RestClient::base_url`], held until the first
    /// request so the builder chain stays infallible.
    ///
    /// Stored as a `String` rather than a `MarketDataError` because the error
    /// type isn't `Clone` and `execute` only has `&self`.
    config_error: Option<String>,
    /// Where the proxy settings come from: the environment, except in tests.
    proxy: ProxyConfig,
    /// The pools for requests through a proxy, one for `http` targets and one
    /// for `https`, each built on first use and shared by clones. The proxy
    /// belongs to the agent, not to each request, so that ureq keeps the TLS
    /// configuration, and with it TLS session resumption.
    proxied: Arc<[PerProcess<ureq::Agent>; 2]>,
    /// How long one request may take, resend and redirects included.
    timeout: Duration,
}

/// The settings shared by the direct and the proxied agents.
fn agent_config(
    tls: ureq::tls::TlsConfig,
    timeout: Duration,
    proxy: Option<ureq::Proxy>,
) -> ureq::config::Config {
    ureq::Agent::config_builder()
        .tls_config(tls)
        // ureq reads ALL_PROXY and friends by its own rules; the SDK
        // decides the proxy itself.
        .proxy(proxy)
        // Redirects are followed by `follow`, which decides what each hop
        // gets; ureq would pass the API key on to any host.
        .max_redirects(0)
        // Error statuses come back as responses so their body can become
        // the error message.
        .http_status_as_error(false)
        .max_idle_connections_per_host(MAX_IDLE_CONNECTIONS_PER_HOST)
        .timeout_global(Some(timeout))
        .build()
}

fn new_agent(config: ureq::config::Config) -> ureq::Agent {
    let connector = ureq::unversioned::transport::DefaultConnector::default();
    ureq::Agent::with_parts(config, connector, DeadlineResolver::default())
}

/// Have `ureq` build what it keeps in a `LazyLock` for every later request,
/// now rather than during the first one: a child forked while a thread was
/// building it would wait on it for good (#424). A Python client is
/// constructed with the GIL held, so no `fork` falls inside this.
///
/// `ureq` offers no call for it, so this is a request that gets as far as its
/// headers and then fails on its URL, before any name is resolved.
#[cfg(unix)]
fn initialize_ureq_statics() {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !DONE.load(std::sync::atomic::Ordering::Acquire) {
        let agent: ureq::Agent = ureq::Agent::config_builder().proxy(None).build().into();
        let _ = agent.get("unsupported://localhost/").call();
        DONE.store(true, std::sync::atomic::Ordering::Release);
    }
}

fn empty_pools() -> Arc<[PerProcess<ureq::Agent>; 2]> {
    Arc::new([PerProcess::empty(), PerProcess::empty()])
}

/// A response, and the proxy the request for it went through.
type Routed = (ureq::http::Response<ureq::Body>, Option<Arc<ProxyEndpoint>>);

/// Why no response came.
enum Failure {
    /// The request failed, on its way through this proxy.
    Transport(ureq::Error, Option<Arc<ProxyEndpoint>>),
    /// The request could not be made.
    Refused(MarketDataError),
}

/// Whether this is a 3xx response that does not say where a body would end:
/// it has no `Content-Length` and is not chunked. ureq reads such a body until the
/// server closes the connection, so with a server that keeps it open the
/// request would wait out its timeout for a body that is not there (#464).
///
/// A gzip body with a length counts as none too. ureq takes that length off
/// the response, so it looks the same as a missing one, and losing the text of
/// such an error is better than waiting for nothing.
fn redirect_without_body(response: &ureq::http::Response<ureq::Body>) -> bool {
    let chunked = response.version() != ureq::http::Version::HTTP_10
        && response
            .headers()
            .get_all(ureq::http::header::TRANSFER_ENCODING)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|coding| coding.trim().eq_ignore_ascii_case("chunked"));
    response.status().is_redirection()
        && !response.headers().contains_key(ureq::http::header::CONTENT_LENGTH)
        && !chunked
}

/// Where `response` to a request for `current` redirects to, if the SDK
/// follows it. Any user name or password in the `Location` is dropped.
fn redirect_target(current: &url::Url, response: &ureq::http::Response<ureq::Body>) -> Option<url::Url> {
    if !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
        return None;
    }
    let location = response.headers().get("location")?.to_str().ok()?;
    let mut next = current.join(location).ok()?;
    if !matches!(next.scheme(), "http" | "https") {
        return None;
    }
    next.set_username("").ok()?;
    next.set_password(None).ok()?;
    next.set_fragment(None);
    Some(next)
}

/// Whether a redirect from `current` to `next` may carry the credential of a
/// request first sent to `original`.
pub(crate) fn may_send_credential(original: &url::Url, current: &url::Url, next: &url::Url) -> bool {
    if current.scheme() == "https" && next.scheme() == "http" {
        return false;
    }
    let same_host = original.host_str() == next.host_str();
    let ports = (original.port_or_known_default(), next.port_or_known_default());
    match (original.scheme(), next.scheme()) {
        (from, to) if from == to => same_host && ports.0 == ports.1,
        ("http", "https") => same_host && ports == (Some(80), Some(443)),
        _ => false,
    }
}

/// The credential's header, or the message for one that cannot be sent.
type AuthHeader = Result<(&'static str, ureq::http::HeaderValue), String>;

fn auth_header(auth: &Auth) -> AuthHeader {
    let (name, value) = auth.header();
    match auth.validate() {
        Err(MarketDataError::ConfigError(message)) => Err(message),
        Err(err) => Err(err.to_string()),
        Ok(()) => ureq::http::HeaderValue::from_str(&value)
            .map(|mut v| {
                v.set_sensitive(true);
                (name, v)
            })
            .map_err(|_| {
                format!("{name} credential contains characters not allowed in an HTTP header")
            }),
    }
}

/// `endpoint` as ureq takes it: ureq accepts credentials only inside a URI,
/// and decodes them once.
fn ureq_proxy(endpoint: &ProxyEndpoint) -> Result<ureq::Proxy, MarketDataError> {
    let userinfo = match endpoint.auth() {
        None => String::new(),
        // ureq holds them as strings.
        Some((user, password)) if [user, password].iter().all(|b| std::str::from_utf8(b).is_ok()) => {
            let encode = |bytes| percent_encoding::percent_encode(bytes, percent_encoding::NON_ALPHANUMERIC);
            format!("{}:{}@", encode(user), encode(password))
        }
        Some(_) => {
            return Err(MarketDataError::ConfigError(format!(
                "the REST client cannot send the user name or password of proxy {}: they are not UTF-8",
                endpoint.display()
            )))
        }
    };
    // ureq's error names no part of the URI.
    ureq::Proxy::new(&format!("http://{userinfo}{}:{}", endpoint.uri_host(), endpoint.port()))
        .map_err(|_| {
            MarketDataError::ConfigError(format!("invalid proxy URL {}", endpoint.display()))
        })
}

impl RestClient {
    /// Create a new REST client with authentication
    ///
    /// # Example
    /// ```
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// ```
    pub fn new(auth: Auth) -> Self {
        // Building a default rustls config can only realistically fail if the
        // crypto provider installs unexpectedly differently (extremely rare).
        // Panic at construction so consumers get a clear failure mode instead
        // of an opaque error on first request.
        Self::with_tls(auth, TlsConfig::default())
            .expect("default rustls config should build on supported platforms")
    }

    /// Create a REST client with custom TLS configuration (custom root CA
    /// or "accept invalid certs"). Prefer `new()` for production usage
    /// against public Fugle endpoints.
    ///
    /// Returns a `ConfigError` if `tls.root_cert_pem` is malformed or holds no
    /// PEM certificate.
    ///
    /// # Errors
    /// Returns [`MarketDataError`] on transport, deserialization, validation,
    /// or non-2xx API failures.
    pub fn with_tls(auth: Auth, tls: TlsConfig) -> Result<Self, MarketDataError> {
        let config = agent_config(build_ureq_tls_config(&tls)?, REQUEST_TIMEOUT, None);
        #[cfg(unix)]
        initialize_ureq_statics();

        Ok(Self {
            agent: Arc::new(PerProcess::new(new_agent(config))),
            auth_header: Arc::new(Swap::new(auth_header(&auth))),
            base_url: crate::urls::REST_BASE.to_string(),
            config_error: None,
            proxy: ProxyConfig::default(),
            proxied: empty_pools(),
            timeout: REQUEST_TIMEOUT,
        })
    }

    /// Set how long a request may take in all (default 30 seconds).
    ///
    /// The time runs from the call to the last byte of the response. It
    /// covers looking up the host name, connecting, a proxy, the TLS
    /// handshake, redirects and the automatic resend. A request that takes
    /// longer fails with [`MarketDataError::TimeoutError`]; if only the body of
    /// an HTTP error is late, with that error, without its body.
    ///
    /// Call it while building the client: the returned client has its own
    /// connections, and clones made before keep theirs and their timeout.
    ///
    /// # Example
    /// ```
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{Auth, RestClient};
    /// use std::time::Duration;
    ///
    /// let client = RestClient::new(Auth::ApiKey("my-key".into()))
    ///     .with_request_timeout(Duration::from_secs(60))?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`MarketDataError::ConfigError`] for less than 1 millisecond.
    pub fn with_request_timeout(mut self, timeout: Duration) -> Result<Self, MarketDataError> {
        if timeout < Duration::from_millis(1) {
            return Err(MarketDataError::ConfigError(format!(
                "request_timeout must be at least 1 ms (got {timeout:?})"
            )));
        }
        self.timeout = timeout.min(MAX_REQUEST_TIMEOUT);
        let tls = self.direct_agent().config().tls_config().clone();
        self.agent = Arc::new(PerProcess::new(new_agent(agent_config(tls, self.timeout, None))));
        self.proxied = empty_pools();
        Ok(self)
    }

    /// Replace the credential that later requests send — on this client and
    /// on every clone of it, such as the product clients taken from it — with
    /// `auth`, which may be of another kind (#322). A request already sent
    /// keeps the credential it was sent with.
    ///
    /// # Errors
    ///
    /// Returns [`MarketDataError::ConfigError`] for a blank credential or
    /// one that is not a valid HTTP header value; the current credential is
    /// then kept.
    pub fn set_credentials(&self, auth: Auth) -> Result<(), MarketDataError> {
        let header = auth_header(&auth).map_err(MarketDataError::ConfigError)?;
        self.auth_header.store(Ok(header));
        Ok(())
    }

    /// Replace where the proxy settings come from. For tests; clients read
    /// the environment.
    #[doc(hidden)]
    #[must_use]
    pub fn proxy_config(mut self, proxy: ProxyConfig) -> Self {
        self.proxy = proxy;
        self.proxied = empty_pools();
        self
    }

    /// Send an authenticated GET and return the whole (already decompressed)
    /// response body.
    ///
    /// Every endpoint builder routes its request through here, so
    /// status handling and error mapping stay in one place. Error statuses
    /// (4xx/5xx) are returned as `Err` with the response body as message.
    /// The body is read here so that a connection lost or timed out halfway
    /// through it is a transport error like any other (#400).
    pub(crate) fn get(&self, url: &str) -> Result<Vec<u8>, MarketDataError> {
        // `base_url` is an infallible builder setter, so a rejected prefix is
        // parked until here — the first point on the path that can report it.
        // Every endpoint routes its request through `execute`, so there is no
        // way to reach the network with a poisoned base URL.
        if let Some(message) = &self.config_error {
            return Err(MarketDataError::ConfigError(message.clone()));
        }

        // One deadline for everything below, the resend and redirects included.
        let deadline = Instant::now() + self.timeout;
        // Read once per send, so a resend carries the header of its first try.
        let (name, value) = self.auth_header.load().map_err(MarketDataError::ConfigError)?;
        // A pooled connection the server has just closed fails before a full
        // response header arrives. GET is idempotent, so send it once more
        // on its own. See `dropped_before_response` for the scope.
        let outcome = match self.follow(url, name, &value, deadline, true) {
            Err(Failure::Transport(e, _)) if dropped_before_response(&e) => {
                self.follow(url, name, &value, deadline, false)
            }
            outcome => outcome,
        };
        // Where a failure says the request went: the URL asked for, never a
        // `Location`, and without the credentials it may carry (#494).
        let sent_to = |proxy: &Option<Arc<ProxyEndpoint>>| {
            let url = crate::urls::redact(url);
            match proxy {
                Some(endpoint) => format!("{url} via proxy {}", endpoint.display()),
                None => url,
            }
        };
        let (mut response, proxy) = outcome.map_err(|failure| match failure {
            Failure::Transport(e, proxy) => transport_error(&sent_to(&proxy), e),
            Failure::Refused(e) => e,
        })?;

        let status = response.status().as_u16();
        // A redirect that was not followed is an error like any other.
        if status >= 300 {
            let headers: Vec<(String, String)> = response
                .headers()
                .iter()
                // It may carry a user name and password.
                .filter(|(name, value)| *name != "location" || !value.as_bytes().contains(&b'@'))
                .map(|(name, value)| {
                    (name.as_str().to_string(), String::from_utf8_lossy(value.as_bytes()).into_owned())
                })
                .collect();
            let body = if redirect_without_body(&response) {
                Some(String::new())
            } else {
                response.body_mut().read_to_string().ok()
            };
            return Err(status_error(HttpErrorContext::new(status, body, headers)));
        }
        // No body size limit, matching the SDK's behaviour before ureq 3,
        // whose default limit is 10 MB.
        response
            .body_mut()
            .with_config()
            .limit(u64::MAX)
            .read_to_vec()
            .map_err(|e| body_error(&sent_to(&proxy), e))
    }

    /// Send a GET for `url` and follow its redirects. Every hop is routed on
    /// its own: through a proxy, or direct for `NO_PROXY` and loopback.
    /// `first` says that nothing has been sent for this request yet.
    fn follow(
        &self,
        url: &str,
        name: &str,
        value: &ureq::http::HeaderValue,
        deadline: Instant,
        first: bool,
    ) -> Result<Routed, Failure> {
        // Parsed only once a redirect has to be judged.
        let mut original = None;
        let mut current: Option<url::Url> = None;
        let mut with_credential = true;
        let mut redirects = 0;
        loop {
            let target = current.as_ref().map_or(url, url::Url::as_str);
            let (agent, proxy) = self.route(target).map_err(Failure::Refused)?;
            let mut request = agent.get(target);
            if with_credential {
                request = request.header(name, value);
            }
            // The first send has the whole time, which the agent is set to:
            // ureq keeps the TLS settings it builds, and with them the
            // sessions to resume, only for a request without settings of its
            // own. Later ones get what is left.
            if !first || redirects > 0 {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    let timeout = ureq::Error::Timeout(ureq::Timeout::Global);
                    return Err(Failure::Transport(timeout, proxy));
                }
                request = request.config().timeout_global(Some(left)).build();
            }
            let mut response = match request.call() {
                Ok(response) => response,
                Err(e) => return Err(Failure::Transport(e, proxy)),
            };
            if !response.status().is_redirection() {
                return Ok((response, proxy));
            }
            let Ok(from) = url::Url::parse(target) else {
                return Ok((response, proxy));
            };
            let Some(mut next) = redirect_target(&from, &response) else {
                return Ok((response, proxy));
            };
            if redirects == MAX_REDIRECTS {
                return Err(Failure::Transport(ureq::Error::TooManyRedirects, proxy));
            }
            redirects += 1;
            // Read so that the connection can be used again. A body that
            // stalls fails the request, or every hop could wait as long.
            // Without a body the response is dropped, which closes the
            // connection: whatever the server sends on it answers nothing.
            if !redirect_without_body(&response) {
                let body = response.body_mut().with_config().limit(64 * 1024).read_to_vec();
                if let Err(e @ ureq::Error::Timeout(_)) = body {
                    return Err(Failure::Transport(e, proxy));
                }
            }
            let original = original.get_or_insert_with(|| from.clone());
            with_credential = with_credential && may_send_credential(original, &from, &next);
            if with_credential {
                // The base URL's own user name and password, for a gateway.
                let _ = next.set_username(original.username());
                let _ = next.set_password(original.password());
            }
            current = Some(next);
        }
    }

    /// This process's agent for requests that go through no proxy.
    fn direct_agent(&self) -> &ureq::Agent {
        self.agent.get(|inherited| new_agent(inherited.config().clone()))
    }

    /// The agent for a request to `url`, and the proxy it goes through, if
    /// any. A URL this cannot take apart is left to ureq to report.
    fn route(
        &self,
        url: &str,
    ) -> Result<(&ureq::Agent, Option<Arc<ProxyEndpoint>>), MarketDataError> {
        let direct = self.direct_agent();
        if self.proxy.is_unset() {
            return Ok((direct, None));
        }
        let Ok(url) = url::Url::parse(url) else { return Ok((direct, None)) };
        let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else {
            return Ok((direct, None));
        };
        let secure = url.scheme() == "https";
        let Some(endpoint) = crate::proxy::resolve(&self.proxy, secure, host, port)? else {
            return Ok((direct, None));
        };
        let proxied = self.proxied[usize::from(secure)].get_or_try_build(|inherited| {
            let config = match inherited {
                Some(agent) => agent.config().clone(),
                // The direct agent's TLS settings, so both verify alike.
                None => agent_config(
                    direct.config().tls_config().clone(),
                    self.timeout,
                    Some(ureq_proxy(&endpoint)?),
                ),
            };
            Ok::<_, MarketDataError>(new_agent(config))
        })?;
        Ok((proxied, Some(endpoint)))
    }

    /// Override the base URL (useful for testing or custom endpoints).
    ///
    /// `url` carries the **host and path prefix and nothing else** — the SDK
    /// appends the version segment. REST serves a single version, so unlike
    /// streaming there is no option to choose it with, but a version written
    /// into `url` is still rejected rather than silently doubled.
    ///
    /// # Example
    /// ```
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()))
    ///     .base_url("https://custom.api.example.com/marketdata");
    ///
    /// assert_eq!(
    ///     client.resolved_base_url(),
    ///     "https://custom.api.example.com/marketdata/v1.0"
    /// );
    /// ```
    ///
    /// An empty `url` counts as not given and changes nothing, as in the 2.x
    /// Python and 1.x Node.js SDKs (#415).
    ///
    /// # Deferred rejection
    ///
    /// This setter is infallible so it stays chainable. A `url` that already
    /// ends in a version segment is parked and surfaces as
    /// [`MarketDataError::ConfigError`] from the first request made with this
    /// client. [`try_base_url`](Self::try_base_url) reports it immediately.
    ///
    /// # ⚠️ Breaking change in 0.8.0
    ///
    /// 0.6.0 through 0.7.x required `url` to *include* `/v1.0`. That form now
    /// fails. See `MIGRATION-0.8.md`.
    #[must_use]
    pub fn base_url(self, url: &str) -> Self {
        self.base_url_worded(
            url,
            crate::urls::BaseUrlWording {
                option: "base_url",
                version_hint: "",
            },
        )
    }

    fn base_url_worded(mut self, url: &str, wording: crate::urls::BaseUrlWording<'_>) -> Self {
        if url.is_empty() {
            return self;
        }
        // REST serves a single version: there is no version option to point at.
        let wording = crate::urls::BaseUrlWording {
            version_hint: "",
            ..wording
        };
        match crate::urls::with_version_worded(url, crate::urls::API_VERSION, wording) {
            Ok(resolved) => {
                self.base_url = resolved;
                self.config_error = None;
            }
            // Store the inner message, not the formatted error: `execute`
            // re-wraps it in `ConfigError`, and `err.to_string()` already
            // carries that prefix — keeping it would double it.
            Err(MarketDataError::ConfigError(message)) => self.config_error = Some(message),
            Err(err) => self.config_error = Some(err.to_string()),
        }
        self
    }

    /// Same as [`base_url`](Self::base_url), but reports a rejected prefix
    /// immediately instead of parking it until the first request.
    ///
    /// # Errors
    ///
    /// Returns [`MarketDataError::ConfigError`] if `url` already ends in a
    /// version segment.
    pub fn try_base_url(self, url: &str) -> Result<Self, MarketDataError> {
        let client = self.base_url(url);
        Self::reject_parked(client)
    }

    /// Same as [`try_base_url`](Self::try_base_url), with the rejection
    /// naming the option as the binding spells it (`baseUrl` in Node) rather
    /// than `base_url` (#316). `wording.version_hint` is ignored: REST serves
    /// a single version, so there is no version option to point at.
    ///
    /// Hidden from the docs and the public-API baseline like
    /// [`get_json`](Self::get_json): it serves the bindings.
    ///
    /// # Errors
    ///
    /// Returns [`MarketDataError::ConfigError`] if `url` already ends in a
    /// version segment.
    #[doc(hidden)]
    pub fn try_base_url_worded(
        self,
        url: &str,
        wording: crate::urls::BaseUrlWording<'_>,
    ) -> Result<Self, MarketDataError> {
        Self::reject_parked(self.base_url_worded(url, wording))
    }

    fn reject_parked(client: Self) -> Result<Self, MarketDataError> {
        match &client.config_error {
            Some(message) => Err(MarketDataError::ConfigError(message.clone())),
            None => Ok(client),
        }
    }

    /// The prefix every request from this client is built on, fully resolved —
    /// host, path prefix and version segment. Endpoints are appended to it.
    ///
    /// The version segment is chosen by the SDK rather than written by the
    /// caller, so this is the only way to see what a client actually resolved
    /// to. If [`base_url`](Self::base_url) rejected its argument, this still
    /// reports the last accepted prefix — the rejection surfaces from the
    /// request itself.
    #[must_use]
    pub fn resolved_base_url(&self) -> &str {
        &self.base_url
    }

    /// Send a GET to `path` with an arbitrary query string and return the
    /// response body as-is.
    ///
    /// The typed builders under [`stock`](Self::stock) and
    /// [`futopt`](Self::futopt) only emit the query params they declare. This
    /// is the escape hatch for bindings that forward caller-supplied params
    /// verbatim, the way the official Node SDK does, so a param the API
    /// documents is reachable without an SDK release.
    ///
    /// Each `path` element is one URL path segment and each query key and
    /// value is percent-encoded, so a spread symbol, which
    /// carries a `/`, stays a single segment. Auth and status handling are the
    /// same as for the typed builders.
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::ApiKey("my-key".to_string()));
    /// let trades = client.get_json(
    ///     &["stock", "intraday", "trades", "2330"],
    ///     &[("limit", "5"), ("isTrial", "false")],
    /// )?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    ///
    /// # Errors
    /// Same as the typed builders' `send()`: [`MarketDataError::ApiError`] on
    /// a non-2xx status, transport and timeout errors (also while the body is
    /// being read), and [`MarketDataError::Other`] if the body is not JSON.
    ///
    /// Hidden from the docs and the public-API baseline: it exists for the
    /// bindings, not as a supported Rust API, and bypasses every typed check.
    #[doc(hidden)]
    pub fn get_json<K, V>(
        &self,
        path: &[&str],
        query: &[(K, V)],
    ) -> Result<serde_json::Value, MarketDataError>
    where
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let url = self.endpoint_url(path, query);
        let body = self.get(&url)?;
        super::parse_json(&body)
    }

    /// Build `{base}/{segment}/...?{key}={value}&...`, encoding every part.
    pub(crate) fn endpoint_url<K, V>(&self, path: &[&str], query: &[(K, V)]) -> String
    where
        K: AsRef<str>,
        V: AsRef<str>,
    {
        let mut url = self.base_url.clone();
        for segment in path {
            url.push('/');
            url.push_str(&super::encode_symbol(segment));
        }
        if !query.is_empty() {
            let query = url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(query.iter().map(|(k, v)| (k.as_ref(), v.as_ref())))
                .finish();
            url.push('?');
            url.push_str(&query);
        }
        url
    }

    /// Access stock-related endpoints
    ///
    /// # Example
    /// ```
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let stock_client = client.stock();
    /// ```
    pub fn stock(&self) -> StockClient<'_> {
        StockClient { client: self }
    }

    /// Access FutOpt (futures and options) endpoints
    ///
    /// # Example
    /// ```
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let futopt_client = client.futopt();
    /// ```
    pub fn futopt(&self) -> super::futopt::FutOptClient<'_> {
        super::futopt::FutOptClient { client: self }
    }

    /// Internal helper to get the base URL
    pub(crate) fn get_base_url(&self) -> &str {
        &self.base_url
    }
}

impl Clone for RestClient {
    /// Clone the RestClient, sharing the same connection pool
    ///
    /// Cloning is cheap because the agent shares its connection pool through an `Arc`.
    /// Multiple cloned clients will share the same connection pool, and the
    /// same credential: [`set_credentials`](RestClient::set_credentials) on
    /// one changes what every clone sends.
    fn clone(&self) -> Self {
        Self {
            agent: Arc::clone(&self.agent),
            auth_header: Arc::clone(&self.auth_header),
            base_url: self.base_url.clone(),
            config_error: self.config_error.clone(),
            proxy: self.proxy.clone(),
            proxied: Arc::clone(&self.proxied),
            timeout: self.timeout,
        }
    }
}

/// Stock-related endpoints client
pub struct StockClient<'a> {
    client: &'a RestClient,
}

impl<'a> StockClient<'a> {
    /// The prefix every stock request is built on: the client's resolved
    /// base URL plus the product segment, e.g.
    /// `https://api.fugle.tw/marketdata/v1.0/stock`. The legacy SDKs' product
    /// clients exposed this value as their `base_url`. The
    /// value without the product segment is
    /// [`RestClient::resolved_base_url`].
    pub fn resolved_base_url(&self) -> String {
        self.client.endpoint_url::<&str, &str>(&["stock"], &[])
    }

    /// Access intraday (real-time) endpoints
    ///
    /// # Example
    /// ```
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let intraday = client.stock().intraday();
    /// ```
    pub fn intraday(&self) -> IntradayClient<'a> {
        IntradayClient {
            client: self.client,
        }
    }

    /// Access historical data endpoints
    ///
    /// # Example
    /// ```
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let historical = client.stock().historical();
    /// ```
    pub fn historical(&self) -> HistoricalClient<'a> {
        HistoricalClient {
            client: self.client,
        }
    }

    /// Access technical indicator endpoints
    ///
    /// # Example
    /// ```
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let technical = client.stock().technical();
    /// ```
    pub fn technical(&self) -> crate::rest::stock::technical::TechnicalClient<'a> {
        crate::rest::stock::technical::TechnicalClient::new(self.client)
    }

    /// Access snapshot endpoints for market-wide data
    ///
    /// # Example
    /// ```
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let snapshot = client.stock().snapshot();
    /// ```
    pub fn snapshot(&self) -> crate::rest::stock::snapshot::SnapshotClient<'a> {
        crate::rest::stock::snapshot::SnapshotClient::new(self.client)
    }

    /// Access corporate actions endpoints (capital changes, dividends, IPO listings)
    ///
    /// # Example
    /// ```
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let corporate_actions = client.stock().corporate_actions();
    /// ```
    pub fn corporate_actions(&self) -> CorporateActionsClient<'a> {
        CorporateActionsClient {
            client: self.client,
        }
    }

    /// Access ownership endpoints (ETF holdings)
    ///
    /// # Example
    /// ```
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let ownership = client.stock().ownership();
    /// ```
    pub fn ownership(&self) -> OwnershipClient<'a> {
        OwnershipClient {
            client: self.client,
        }
    }
}

/// Ownership endpoints client
pub struct OwnershipClient<'a> {
    client: &'a RestClient,
}

impl<'a> OwnershipClient<'a> {
    /// Get the constituents an ETF held over a date range.
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let holdings = client
    ///     .stock()
    ///     .ownership()
    ///     .etf_holdings()
    ///     .symbol("0050")
    ///     .send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn etf_holdings(
        &self,
    ) -> crate::rest::stock::ownership::EtfHoldingsRequestBuilder<'_> {
        crate::rest::stock::ownership::EtfHoldingsRequestBuilder::new(self.client)
    }

    /// Get daily trading by the three major institutional investors
    /// (foreign, investment trust, dealer) over a date range.
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let trades = client
    ///     .stock()
    ///     .ownership()
    ///     .institutional_trades()
    ///     .symbol("2330")
    ///     .send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn institutional_trades(
        &self,
    ) -> crate::rest::stock::ownership::InstitutionalTradesRequestBuilder<'_> {
        crate::rest::stock::ownership::InstitutionalTradesRequestBuilder::new(self.client)
    }

    /// Get the monthly holdings and pledges disclosed by a company's directors
    /// and supervisors over a date range.
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let holdings = client
    ///     .stock()
    ///     .ownership()
    ///     .director_holdings()
    ///     .symbol("2330")
    ///     .send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn director_holdings(
        &self,
    ) -> crate::rest::stock::ownership::DirectorHoldingsRequestBuilder<'_> {
        crate::rest::stock::ownership::DirectorHoldingsRequestBuilder::new(self.client)
    }

    /// Get the weekly TDCC shareholder distribution by holding-size bracket
    /// over a date range.
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let distribution = client
    ///     .stock()
    ///     .ownership()
    ///     .tdcc_distribution()
    ///     .symbol("2330")
    ///     .send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn tdcc_distribution(
        &self,
    ) -> crate::rest::stock::ownership::TdccDistributionRequestBuilder<'_> {
        crate::rest::stock::ownership::TdccDistributionRequestBuilder::new(self.client)
    }
}

/// Corporate actions endpoints client
pub struct CorporateActionsClient<'a> {
    client: &'a RestClient,
}

impl<'a> CorporateActionsClient<'a> {
    /// Get capital structure changes
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let changes = client.stock().corporate_actions().capital_changes().send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn capital_changes(&self) -> crate::rest::stock::corporate_actions::CapitalChangesRequestBuilder<'_> {
        crate::rest::stock::corporate_actions::CapitalChangesRequestBuilder::new(self.client)
    }

    /// Get dividend announcements
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let dividends = client.stock().corporate_actions().dividends().send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn dividends(&self) -> crate::rest::stock::corporate_actions::DividendsRequestBuilder<'_> {
        crate::rest::stock::corporate_actions::DividendsRequestBuilder::new(self.client)
    }

    /// Get IPO listing applicants
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let applicants = client.stock().corporate_actions().listing_applicants().send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn listing_applicants(&self) -> crate::rest::stock::corporate_actions::ListingApplicantsRequestBuilder<'_> {
        crate::rest::stock::corporate_actions::ListingApplicantsRequestBuilder::new(self.client)
    }
}

/// Historical data endpoints client
pub struct HistoricalClient<'a> {
    client: &'a RestClient,
}

impl<'a> HistoricalClient<'a> {
    /// Get historical candles for a symbol
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let candles = client.stock().historical().candles()
    ///     .symbol("2330")
    ///     .from("2024-01-01")
    ///     .to("2024-01-31")
    ///     .send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn candles(&self) -> crate::rest::stock::historical::HistoricalCandlesRequestBuilder<'_> {
        crate::rest::stock::historical::HistoricalCandlesRequestBuilder::new(self.client)
    }

    /// Get historical stats for a symbol
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let stats = client.stock().historical().stats()
    ///     .symbol("2330")
    ///     .send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn stats(&self) -> crate::rest::stock::historical::StatsRequestBuilder<'_> {
        crate::rest::stock::historical::StatsRequestBuilder::new(self.client)
    }
}

/// Intraday (real-time) endpoints client
pub struct IntradayClient<'a> {
    client: &'a RestClient,
}

impl<'a> IntradayClient<'a> {
    /// Get intraday quote for a symbol
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let quote = client.stock().intraday().quote().symbol("2330").send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn quote(&self) -> crate::rest::stock::intraday::QuoteRequestBuilder<'_> {
        crate::rest::stock::intraday::QuoteRequestBuilder::new(self.client)
    }

    /// Get intraday ticker info for a symbol
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let ticker = client.stock().intraday().ticker().symbol("2330").send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn ticker(&self) -> crate::rest::stock::intraday::TickerRequestBuilder<'_> {
        crate::rest::stock::intraday::TickerRequestBuilder::new(self.client)
    }

    /// Get intraday tickers (batch list) for a security type
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let tickers = client.stock().intraday().tickers().typ("EQUITY").send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn tickers(&self) -> crate::rest::stock::intraday::TickersRequestBuilder<'_> {
        crate::rest::stock::intraday::TickersRequestBuilder::new(self.client)
    }

    /// Get intraday candles for a symbol
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let candles = client.stock().intraday().candles().symbol("2330").timeframe("5").send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn candles(&self) -> crate::rest::stock::intraday::CandlesRequestBuilder<'_> {
        crate::rest::stock::intraday::CandlesRequestBuilder::new(self.client)
    }

    /// Get intraday trades for a symbol
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let trades = client.stock().intraday().trades().symbol("2330").send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn trades(&self) -> crate::rest::stock::intraday::TradesRequestBuilder<'_> {
        crate::rest::stock::intraday::TradesRequestBuilder::new(self.client)
    }

    /// Get intraday volumes for a symbol
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let volumes = client.stock().intraday().volumes().symbol("2330").send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn volumes(&self) -> crate::rest::stock::intraday::VolumesRequestBuilder<'_> {
        crate::rest::stock::intraday::VolumesRequestBuilder::new(self.client)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rest_client_creation() {
        let client = RestClient::new(Auth::SdkToken("test-token".to_string()));
        assert_eq!(client.get_base_url(), "https://api.fugle.tw/marketdata/v1.0");
    }

    #[test]
    fn the_request_timeout_is_30_seconds_unless_set() {
        let client = RestClient::new(Auth::SdkToken("t".to_string()));
        assert_eq!(client.timeout, Duration::from_secs(30));
        let client = client.with_request_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(client.timeout, Duration::from_secs(1));
    }

    #[test]
    fn test_endpoint_url_encodes_segments_and_query() {
        let client = RestClient::new(Auth::SdkToken("t".to_string()));
        let url = client.endpoint_url(
            &["futopt", "intraday", "quote", "TXFC4/TXFD4"],
            &[("session", "afterhours"), ("a b", "x&y=z")],
        );
        assert_eq!(
            url,
            "https://api.fugle.tw/marketdata/v1.0/futopt/intraday/quote/TXFC4%2FTXFD4?session=afterhours&a+b=x%26y%3Dz"
        );
    }

    #[test]
    fn test_endpoint_url_without_query() {
        let client = RestClient::new(Auth::SdkToken("t".to_string()));
        let url = client.endpoint_url::<&str, &str>(&["stock", "corporate-actions", "dividends"], &[]);
        assert_eq!(url, "https://api.fugle.tw/marketdata/v1.0/stock/corporate-actions/dividends");
    }

    #[test]
    fn test_product_base_url_includes_product_segment() {
        let client = RestClient::new(Auth::SdkToken("t".to_string()));
        assert_eq!(client.stock().resolved_base_url(), "https://api.fugle.tw/marketdata/v1.0/stock");
        assert_eq!(client.futopt().resolved_base_url(), "https://api.fugle.tw/marketdata/v1.0/futopt");
        for url in ["https://custom.api/prefix", "https://custom.api/prefix/", "https://custom.api/prefix//"] {
            let custom = client.clone().try_base_url(url).unwrap();
            assert_eq!(custom.stock().resolved_base_url(), "https://custom.api/prefix/v1.0/stock", "{url}");
            assert_eq!(custom.futopt().resolved_base_url(), "https://custom.api/prefix/v1.0/futopt", "{url}");
        }
    }

    #[test]
    fn test_rest_client_custom_base_url_gets_version_appended() {
        // 0.8.0: the caller passes host + prefix; the SDK owns /v1.0.
        let client = RestClient::new(Auth::SdkToken("test-token".to_string()))
            .base_url("https://custom.example.com");
        assert_eq!(client.get_base_url(), "https://custom.example.com/v1.0");
        assert_eq!(client.resolved_base_url(), "https://custom.example.com/v1.0");
    }

    #[test]
    fn test_rest_client_base_url_strips_trailing_slashes() {
        let client = RestClient::new(Auth::SdkToken("t".to_string()))
            .base_url("https://custom.example.com/marketdata///");
        assert_eq!(
            client.resolved_base_url(),
            "https://custom.example.com/marketdata/v1.0"
        );
    }

    #[test]
    fn test_legacy_0_6_base_url_is_rejected_on_request() {
        // 0.6.0-0.7.x required base_url to INCLUDE /v1.0. That form is now
        // rejected — but the setter stays chainable, so the rejection is
        // parked until the request. Pins the deferred-error contract.
        let client = RestClient::new(Auth::SdkToken("t".to_string()))
            .base_url("https://api.fugle.tw/marketdata/v1.0"); // <-- 0.6-era form

        let msg = match client.get("https://example.invalid/unused") {
            Err(err) => err.to_string(),
            Ok(_) => panic!("a poisoned base_url must not reach the network"),
        };
        assert!(msg.contains("/v1.0"), "names the offending segment: {msg}");
        assert!(
            msg.contains("'https://api.fugle.tw/marketdata'"),
            "names the prefix to use instead: {msg}"
        );
    }

    #[test]
    fn test_try_base_url_worded_names_the_binding_option() {
        // Node's option is `baseUrl`; the message names it, not the Rust
        // setter. The WebSocket version hint has no place in REST (#316).
        const NODE_WORDING: crate::urls::BaseUrlWording<'static> = crate::urls::BaseUrlWording {
            option: "baseUrl",
            version_hint: "The version comes from version: { futopt: 'v1.1' }.",
        };
        let msg = RestClient::new(Auth::SdkToken("t".to_string()))
            .try_base_url_worded("https://api.fugle.tw/marketdata/v1.0", NODE_WORDING)
            .err()
            .expect("a versioned base_url must be rejected")
            .to_string();
        assert!(
            msg.contains("baseUrl must not include a version segment (found '/v1.0')"),
            "{msg}"
        );
        assert!(!msg.contains("base_url"), "{msg}");
        assert!(msg.ends_with("'https://api.fugle.tw/marketdata'."), "{msg}");
        let ok = RestClient::new(Auth::SdkToken("t".to_string()))
            .try_base_url_worded("https://staging.example.com/marketdata", NODE_WORDING)
            .unwrap();
        assert_eq!(ok.resolved_base_url(), "https://staging.example.com/marketdata/v1.0");
    }

    #[test]
    fn test_try_base_url_reports_rejection_immediately() {
        let err = RestClient::new(Auth::SdkToken("t".to_string()))
            .try_base_url("https://api.fugle.tw/marketdata/v1.0")
            .err()
            .expect("0.6-era base_url must be rejected");
        let msg = err.to_string();
        assert!(msg.contains("must not include a version segment"));
        assert_eq!(
            msg.matches("Configuration error").count(),
            1,
            "the stored message must not carry its own prefix — \
             `execute` adds one: {msg}"
        );
    }

    #[test]
    fn test_try_base_url_accepts_host_prefix() {
        let client = RestClient::new(Auth::SdkToken("t".to_string()))
            .try_base_url("https://staging.example.com/marketdata")
            .expect("host + prefix is the accepted form");
        assert_eq!(
            client.resolved_base_url(),
            "https://staging.example.com/marketdata/v1.0"
        );
    }

    #[test]
    fn test_default_client_has_no_config_error() {
        // The default base URL already carries /v1.0, but it is set directly
        // rather than through `base_url`, so it must not self-reject.
        let client = RestClient::new(Auth::SdkToken("t".to_string()));
        assert!(client.config_error.is_none());
        assert_eq!(client.resolved_base_url(), "https://api.fugle.tw/marketdata/v1.0");
    }

    #[test]
    fn test_stock_client_creation() {
        let client = RestClient::new(Auth::ApiKey("test-key".to_string()));
        let stock_client = client.stock();
        assert_eq!(stock_client.client.get_base_url(), "https://api.fugle.tw/marketdata/v1.0");
    }

    #[test]
    fn test_intraday_client_creation() {
        let client = RestClient::new(Auth::BearerToken("test-bearer".to_string()));
        let intraday = client.stock().intraday();
        assert_eq!(intraday.client.get_base_url(), "https://api.fugle.tw/marketdata/v1.0");
    }

    #[test]
    fn test_chained_client_access() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let _intraday = client.stock().intraday();
        // Compilation success proves the chaining works
    }

    #[test]
    fn test_auth_types() {
        // Test all three auth types
        let _client1 = RestClient::new(Auth::ApiKey("key".to_string()));
        let _client2 = RestClient::new(Auth::BearerToken("token".to_string()));
        let _client3 = RestClient::new(Auth::SdkToken("sdk".to_string()));
    }

    #[test]
    fn test_client_clone() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let cloned = client.clone();

        // Cloned client should have same base URL and auth
        assert_eq!(client.get_base_url(), cloned.get_base_url());
    }

    #[test]
    fn test_connection_pool_sharing() {
        // Create client with connection pool
        let client = RestClient::new(Auth::SdkToken("test".to_string()));

        // Clone shares the same connection pool (via Arc in ureq::Agent)
        let cloned = client.clone();

        // Both clients should be usable
        let _stock1 = client.stock().intraday();
        let _stock2 = cloned.stock().intraday();

        // Compilation and execution success proves connection pool works
    }

    #[test]
    fn test_custom_base_url_preserved_in_clone() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()))
            .base_url("https://custom.example.com");

        let cloned = client.clone();
        assert_eq!(cloned.get_base_url(), "https://custom.example.com/v1.0");
    }

    #[test]
    fn test_config_error_survives_clone() {
        // A poisoned client must not launder its rejection through a clone.
        let client = RestClient::new(Auth::SdkToken("t".to_string()))
            .base_url("https://custom.example.com/v1.0");
        let cloned = client.clone();

        assert!(cloned.get("https://example.invalid/unused").is_err());
    }

    #[test]
    fn test_futopt_client_creation() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let futopt = client.futopt();
        assert_eq!(futopt.client.get_base_url(), "https://api.fugle.tw/marketdata/v1.0");
    }

    #[test]
    fn test_futopt_intraday_client_creation() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let intraday = client.futopt().intraday();
        assert_eq!(intraday.client.get_base_url(), "https://api.fugle.tw/marketdata/v1.0");
    }

    #[test]
    fn test_futopt_chained_client_access() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let _intraday = client.futopt().intraday();
        // Compilation success proves the chaining works
    }

    #[test]
    fn test_both_stock_and_futopt() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));

        // Both stock and futopt should be accessible from the same client
        let _stock = client.stock().intraday();
        let _futopt = client.futopt().intraday();
    }

    #[test]
    fn test_corporate_actions_client_creation() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let corporate_actions = client.stock().corporate_actions();
        assert_eq!(corporate_actions.client.get_base_url(), "https://api.fugle.tw/marketdata/v1.0");
    }

    #[test]
    fn test_corporate_actions_chained_access() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        // Test that all corporate actions endpoints are accessible
        let _capital_changes = client.stock().corporate_actions().capital_changes();
        let _dividends = client.stock().corporate_actions().dividends();
        let _listing_applicants = client.stock().corporate_actions().listing_applicants();
    }
}
