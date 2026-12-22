//! HTTP proxy settings: the environment variables, the `NO_PROXY` rules and
//! the `CONNECT` exchange, shared by the REST and WebSocket clients.
//!
//! No I/O happens here: each client writes the request and reads the answer
//! on its own stream.
//!
//! Proxy credentials never appear in an error message or in `Debug` output:
//! errors name the variable and the proxy as `http://host:port` only, and
//! never echo the configured value.

use crate::errors::MarketDataError;
use crate::rest::fork_safe::PerProcess;
use base64::Engine as _;
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;

/// Longest `CONNECT` response header accepted from a proxy.
const MAX_CONNECT_RESPONSE: usize = 16 * 1024;

/// Where a client takes its proxy settings from. Not part of the public API:
/// every client reads the environment, and tests inject the other variants.
#[derive(Clone, Default)]
pub enum ProxyConfig {
    /// The environment variables, read once per process.
    #[default]
    FromEnv,
    /// Never use a proxy.
    Disabled,
    /// The values the environment variables would have.
    Vars {
        /// `HTTP_PROXY`, for `http` and `ws` targets.
        http: Option<String>,
        /// `HTTPS_PROXY`, for `https` and `wss` targets.
        https: Option<String>,
        /// `NO_PROXY`.
        no_proxy: Option<String>,
    },
}

impl ProxyConfig {
    /// Whether no connection can go through a proxy.
    pub(crate) fn is_unset(&self) -> bool {
        match self {
            Self::FromEnv => {
                let env = ProxyEnv::process();
                env.http.is_none() && env.https.is_none()
            }
            Self::Disabled => true,
            Self::Vars { http, https, .. } => http.is_none() && https.is_none(),
        }
    }
}

impl fmt::Debug for ProxyConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The values may carry credentials.
        f.write_str(match self {
            Self::FromEnv => "FromEnv",
            Self::Disabled => "Disabled",
            Self::Vars { .. } => "Vars(<redacted>)",
        })
    }
}

/// A proxy to connect through.
#[derive(Clone, PartialEq, Eq)]
pub struct ProxyEndpoint {
    /// Host as in a URL: an IPv6 address keeps its brackets.
    host: String,
    port: u16,
    /// Percent-decoded user name and password.
    auth: Option<(Vec<u8>, Vec<u8>)>,
}

impl fmt::Debug for ProxyEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyEndpoint")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("auth", &self.auth.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

impl ProxyEndpoint {
    /// Parse the value of the variable `name`.
    fn parse(value: &str, name: &str) -> Result<Self, String> {
        let invalid = |reason: &str| format!("invalid proxy URL in {name}: {reason}");
        let with_scheme = match value.split_once("://") {
            Some((scheme, _)) if scheme.eq_ignore_ascii_case("http") => value.to_string(),
            Some((scheme, _)) => {
                // Only a scheme from this list is repeated: anything else
                // could be part of a credential.
                let known = ["https", "socks", "socks4", "socks4a", "socks5", "socks5h"]
                    .iter()
                    .find(|known| scheme.eq_ignore_ascii_case(known));
                let what = match known {
                    Some(scheme) => format!("{scheme} proxies are not supported"),
                    None => "unsupported scheme".to_string(),
                };
                return Err(invalid(&format!("{what}, only http:// proxies are")));
            }
            None => format!("http://{value}"),
        };
        // `ParseError` describes the fault without quoting the input.
        let url = url::Url::parse(&with_scheme).map_err(|e| invalid(&e.to_string()))?;
        let rest = [url.path(), url.query().unwrap_or(""), url.fragment().unwrap_or("")];
        if rest.iter().any(|part| part.contains('@')) {
            return Err(invalid(
                "'/', '\\', '?' and '#' in a user name or password must be percent-encoded",
            ));
        }
        let host = url.host_str().filter(|h| !h.is_empty()).ok_or_else(|| invalid("no host"))?;
        let decode = |s: &str| percent_encoding::percent_decode_str(s).collect::<Vec<u8>>();
        let user = decode(url.username());
        let password = decode(url.password().unwrap_or(""));
        let auth = (!user.is_empty() || !password.is_empty()).then_some((user, password));
        Ok(Self {
            host: host.to_string(),
            port: url.port_or_known_default().unwrap_or(80),
            auth,
        })
    }

    /// Host to resolve and connect to, without IPv6 brackets.
    #[must_use]
    pub fn host(&self) -> &str {
        unbracket(&self.host)
    }

    /// Host as written in a URL.
    pub(crate) fn uri_host(&self) -> &str {
        &self.host
    }

    /// Port to connect to.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The proxy as written in messages: `http://host:port`, never with
    /// credentials.
    #[must_use]
    pub fn display(&self) -> String {
        format!("http://{}:{}", self.host, self.port)
    }

    /// The decoded user name and password, if any.
    pub(crate) fn auth(&self) -> Option<(&[u8], &[u8])> {
        self.auth.as_ref().map(|(u, p)| (u.as_slice(), p.as_slice()))
    }

    /// The `CONNECT` request opening a tunnel to `target_host:target_port`.
    #[must_use]
    pub fn connect_request(&self, target_host: &str, target_port: u16) -> Vec<u8> {
        let authority = authority(target_host, target_port);
        let mut request = format!(
            "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nUser-Agent: fugle-marketdata/{}\r\n",
            env!("CARGO_PKG_VERSION"),
        );
        if let Some((user, password)) = self.auth() {
            let pair = [user, b":", password].concat();
            let encoded = base64::engine::general_purpose::STANDARD.encode(pair);
            request.push_str("Proxy-Authorization: Basic ");
            request.push_str(&encoded);
            request.push_str("\r\n");
        }
        request.push_str("\r\n");
        request.into_bytes()
    }
}

/// `host:port`, bracketing a bare IPv6 address.
#[must_use]
pub fn authority(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn unbracket(host: &str) -> &str {
    host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host)
}

/// Why a proxy's answer to `CONNECT` does not open a tunnel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectReject {
    /// The proxy answered with a status outside 2xx.
    Status(u16),
    /// The answer is not an HTTP response header.
    Malformed(&'static str),
}

/// Judge the bytes read so far in answer to a `CONNECT`: `Ok(None)` until the
/// header is complete, then `Ok(Some(its length))` for a 2xx status.
///
/// # Errors
///
/// Returns [`ConnectReject`] for any other status, a header over 16 KiB, data
/// after the header (the target has not been spoken to yet, so there is none
/// to expect) and anything that is not HTTP/1.x.
pub fn parse_connect_response(bytes: &[u8]) -> Result<Option<usize>, ConnectReject> {
    let end = bytes.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4);
    if end.unwrap_or(bytes.len()) > MAX_CONNECT_RESPONSE {
        return Err(ConnectReject::Malformed("response header too long"));
    }
    let Some(end) = end else { return Ok(None) };
    let line = bytes.split(|&b| b == b'\r' || b == b'\n').next().unwrap_or_default();
    let status = std::str::from_utf8(line)
        .ok()
        .filter(|line| line.starts_with("HTTP/1."))
        .and_then(|line| line.split(' ').nth(1))
        .filter(|code| code.len() == 3)
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or(ConnectReject::Malformed("not an HTTP response"))?;
    if !(200..300).contains(&status) {
        return Err(ConnectReject::Status(status));
    }
    if bytes.len() > end {
        return Err(ConnectReject::Malformed("data after the response header"));
    }
    Ok(Some(end))
}

/// One `NO_PROXY` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Exclusion {
    All,
    /// The name and every subdomain of it.
    Domain(String, Option<u16>),
    Address(IpAddr, Option<u16>),
    Network(IpAddr, u8),
}

impl Exclusion {
    /// `None` for an entry that can match nothing.
    fn parse(entry: &str) -> Option<Self> {
        let entry = entry.trim().to_ascii_lowercase();
        if entry == "*" {
            return Some(Self::All);
        }
        if let Some((address, prefix)) = entry.split_once('/') {
            let address: IpAddr = unbracket(address).parse().ok()?;
            let prefix: u8 = prefix.parse().ok()?;
            let bits = if address.is_ipv4() { 32 } else { 128 };
            return (prefix <= bits).then_some(Self::Network(address, prefix));
        }
        if let Ok(address) = unbracket(&entry).parse() {
            return Some(Self::Address(address, None));
        }
        let (host, port) = match entry.rsplit_once(':') {
            Some((host, port)) => (host, Some(port.parse().ok()?)),
            None => (entry.as_str(), None),
        };
        if let Ok(address) = unbracket(host).parse() {
            return Some(Self::Address(address, port));
        }
        let domain = host.strip_prefix('*').unwrap_or(host);
        let domain = domain.strip_prefix('.').unwrap_or(domain);
        let domain = domain.strip_suffix('.').unwrap_or(domain);
        (!domain.is_empty()).then(|| Self::Domain(domain.to_string(), port))
    }

    /// `host` is lowercase, without brackets or a trailing dot.
    fn matches(&self, host: &str, address: Option<IpAddr>, port: u16) -> bool {
        let port_is = |wanted: &Option<u16>| wanted.is_none_or(|wanted| wanted == port);
        match self {
            Self::All => true,
            // Names never match an address: there is no DNS lookup.
            Self::Domain(domain, wanted) => {
                address.is_none()
                    && port_is(wanted)
                    && host
                        .strip_suffix(domain.as_str())
                        .is_some_and(|head| head.is_empty() || head.ends_with('.'))
            }
            Self::Address(excluded, wanted) => address == Some(*excluded) && port_is(wanted),
            Self::Network(network, prefix) => {
                address.is_some_and(|address| in_network(address, *network, *prefix))
            }
        }
    }
}

fn in_network(address: IpAddr, network: IpAddr, prefix: u8) -> bool {
    fn same(a: u128, b: u128, width: u8, prefix: u8) -> bool {
        prefix == 0 || a >> (width - prefix) == b >> (width - prefix)
    }
    match (address, network) {
        (IpAddr::V4(a), IpAddr::V4(n)) => {
            same(u32::from(a).into(), u32::from(n).into(), 32, prefix)
        }
        (IpAddr::V6(a), IpAddr::V6(n)) => same(a.into(), n.into(), 128, prefix),
        _ => false,
    }
}

type Endpoint = Result<Arc<ProxyEndpoint>, String>;

/// The proxy settings taken from a set of environment variables.
#[derive(Clone, Default)]
pub struct ProxyEnv {
    http: Option<Endpoint>,
    https: Option<Endpoint>,
    no_proxy: Vec<Exclusion>,
}

impl ProxyEnv {
    /// Read the settings through `lookup`, which returns a variable's value.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        // As in 2.x: the lowercase name wins whenever it is set, even to
        // nothing.
        let read = |lower: &'static str, upper: Option<&'static str>| {
            let (name, value) = match lookup(lower) {
                Some(value) => (lower, value),
                None => (upper?, lookup(upper?)?),
            };
            let value = value.trim().to_string();
            (!value.is_empty()).then_some((name, value))
        };
        // Under CGI, `HTTP_PROXY` is set by the request's `Proxy` header
        // (httpoxy). Windows ignores the case of variable names, so the
        // lowercase name cannot be trusted there either.
        let cgi = lookup("REQUEST_METHOD").is_some();
        let endpoint = |found: Option<(&str, String)>| {
            found.map(|(name, value)| ProxyEndpoint::parse(&value, name).map(Arc::new))
        };
        let http = if cgi && cfg!(windows) {
            None
        } else {
            read("http_proxy", (!cgi).then_some("HTTP_PROXY"))
        };
        Self {
            http: endpoint(http),
            https: endpoint(read("https_proxy", Some("HTTPS_PROXY"))),
            no_proxy: read("no_proxy", Some("NO_PROXY"))
                .map(|(_, list)| list.split(',').filter_map(Exclusion::parse).collect())
                .unwrap_or_default(),
        }
    }

    /// The process environment, read on first use and kept: later changes are
    /// not seen, and reconnecting threads never race a `setenv`. A forked
    /// child keeps what its parent had read (#424).
    pub fn process() -> &'static Self {
        static ENV: PerProcess<ProxyEnv> = PerProcess::empty();
        ENV.get_or_build(|inherited| {
            inherited.cloned().unwrap_or_else(|| {
                Self::from_lookup(|name| {
                    std::env::var_os(name).map(|v| v.to_string_lossy().into_owned())
                })
            })
        })
    }

    fn resolve(
        &self,
        secure: bool,
        host: &str,
        port: u16,
    ) -> Result<Option<Arc<ProxyEndpoint>>, MarketDataError> {
        let host = unbracket(host).to_ascii_lowercase();
        let host = host.strip_suffix('.').unwrap_or(&host);
        let address: Option<IpAddr> = host.parse().ok();
        let loopback = host == "localhost"
            || host.ends_with(".localhost")
            || address.is_some_and(|a| a.is_loopback());
        if loopback || self.no_proxy.iter().any(|e| e.matches(host, address, port)) {
            return Ok(None);
        }
        match if secure { &self.https } else { &self.http } {
            None => Ok(None),
            Some(Ok(endpoint)) => Ok(Some(Arc::clone(endpoint))),
            Some(Err(message)) => Err(MarketDataError::ConfigError(message.clone())),
        }
    }
}

/// The proxy for a connection to `host:port`, `secure` for `https` and `wss`;
/// `None` for a direct one.
///
/// # Errors
///
/// Returns [`MarketDataError::ConfigError`] if the variable that applies holds
/// something other than an `http://` proxy URL. The message never quotes it.
pub fn resolve(
    config: &ProxyConfig,
    secure: bool,
    host: &str,
    port: u16,
) -> Result<Option<Arc<ProxyEndpoint>>, MarketDataError> {
    match config {
        ProxyConfig::Disabled => Ok(None),
        ProxyConfig::FromEnv => ProxyEnv::process().resolve(secure, host, port),
        ProxyConfig::Vars { http, https, no_proxy } => ProxyEnv::from_lookup(|name| match name {
            "http_proxy" => http.clone(),
            "https_proxy" => https.clone(),
            "no_proxy" => no_proxy.clone(),
            _ => None,
        })
        .resolve(secure, host, port),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(vars: &[(&str, &str)]) -> ProxyEnv {
        ProxyEnv::from_lookup(|name| {
            vars.iter().find(|(k, _)| *k == name).map(|(_, v)| (*v).to_string())
        })
    }

    fn used(env: &ProxyEnv, secure: bool, host: &str, port: u16) -> Option<String> {
        env.resolve(secure, host, port).expect("valid settings").map(|p| p.display())
    }

    fn proxied(env: &ProxyEnv, host: &str) -> bool {
        used(env, true, host, 443).is_some()
    }

    #[test]
    fn scheme_picks_the_variable() {
        let env = env(&[("HTTP_PROXY", "http://plain:1"), ("HTTPS_PROXY", "http://tls:2")]);
        assert_eq!(used(&env, false, "example.com", 80).unwrap(), "http://plain:1");
        assert_eq!(used(&env, true, "example.com", 443).unwrap(), "http://tls:2");
    }

    #[test]
    fn lowercase_wins_even_when_empty() {
        let both = env(&[("https_proxy", "lower:1"), ("HTTPS_PROXY", "upper:2")]);
        assert_eq!(used(&both, true, "example.com", 443).unwrap(), "http://lower:1");
        let emptied = env(&[("https_proxy", ""), ("HTTPS_PROXY", "upper:2")]);
        assert!(!proxied(&emptied, "example.com"));
        assert!(!proxied(&env(&[("HTTPS_PROXY", "  ")]), "example.com"));
    }

    #[test]
    fn all_proxy_is_not_read() {
        let env = env(&[("ALL_PROXY", "p:1"), ("all_proxy", "p:1")]);
        assert!(!proxied(&env, "example.com"));
        assert!(used(&env, false, "example.com", 80).is_none());
    }

    #[test]
    fn cgi_ignores_the_uppercase_http_proxy() {
        let env = env(&[("REQUEST_METHOD", "GET"), ("HTTP_PROXY", "evil:1"), ("HTTPS_PROXY", "p:2")]);
        assert!(used(&env, false, "example.com", 80).is_none());
        assert!(proxied(&env, "example.com"));
    }

    #[test]
    fn no_proxy_domains_match_the_name_and_its_subdomains() {
        for entry in ["example.com", ".example.com", "*.example.com", "EXAMPLE.com.", " x , example.com "] {
            let env = env(&[("HTTPS_PROXY", "p:1"), ("NO_PROXY", entry)]);
            for host in ["example.com", "a.b.example.com", "A.Example.COM", "example.com."] {
                assert!(!proxied(&env, host), "{entry} should exclude {host}");
            }
            assert!(proxied(&env, "notexample.com"), "{entry}");
            assert!(proxied(&env, "example.com.tw"), "{entry}");
        }
    }

    #[test]
    fn no_proxy_port_must_match() {
        let env = env(&[("HTTPS_PROXY", "p:1"), ("NO_PROXY", "example.com:443,[2001:db8::1]:8443,10.1.1.1:80")]);
        assert!(used(&env, true, "example.com", 443).is_none());
        assert!(used(&env, true, "example.com", 8443).is_some());
        assert!(used(&env, true, "[2001:db8::1]", 8443).is_none());
        assert!(used(&env, true, "[2001:db8::1]", 443).is_some());
        assert!(used(&env, true, "10.1.1.1", 80).is_none());
        assert!(used(&env, true, "10.1.1.1", 443).is_some());
    }

    #[test]
    fn no_proxy_addresses_and_networks() {
        let env = env(&[
            ("HTTPS_PROXY", "p:1"),
            ("NO_PROXY", "192.0.2.7,10.0.0.0/8,2001:db8::/32,fe80::1,0.2.8"),
        ]);
        for host in ["192.0.2.7", "10.255.0.1", "[2001:db8:1::5]", "[fe80:0::1]"] {
            assert!(!proxied(&env, host), "{host}");
        }
        // A name is not resolved, and a suffix entry never matches an address.
        for host in ["192.0.2.8", "11.0.0.1", "[2001:db9::1]", "ten.example.com", "192.0.2.8"] {
            assert!(proxied(&env, host), "{host}");
        }
    }

    #[test]
    fn no_proxy_star_and_the_lowercase_name() {
        assert!(!proxied(&env(&[("HTTPS_PROXY", "p:1"), ("no_proxy", "*")]), "example.com"));
        assert!(proxied(&env(&[("HTTPS_PROXY", "p:1"), ("no_proxy", ""), ("NO_PROXY", "*")]), "example.com"));
    }

    #[test]
    fn loopback_is_always_direct() {
        let env = env(&[("HTTPS_PROXY", "socks5://p"), ("HTTP_PROXY", "p:1")]);
        for host in ["localhost", "LOCALHOST", "api.localhost", "127.0.0.1", "127.8.9.1", "[::1]"] {
            assert!(used(&env, true, host, 443).is_none(), "{host}");
            assert!(used(&env, false, host, 80).is_none(), "{host}");
        }
    }

    #[test]
    fn url_forms() {
        for (value, display) in [
            ("proxy.example.com", "http://proxy.example.com:80"),
            ("proxy.example.com:8080", "http://proxy.example.com:8080"),
            ("HTTP://proxy.example.com:8080/", "http://proxy.example.com:8080"),
            ("http://[2001:db8::2]:3128", "http://[2001:db8::2]:3128"),
        ] {
            let endpoint = ProxyEndpoint::parse(value, "HTTPS_PROXY").expect(value);
            assert_eq!(endpoint.display(), display);
            assert!(endpoint.auth().is_none());
        }
        let v6 = ProxyEndpoint::parse("[2001:db8::2]:3128", "x").unwrap();
        assert_eq!(v6.host(), "2001:db8::2");
    }

    #[test]
    fn credentials_are_decoded() {
        let endpoint = ProxyEndpoint::parse("http://us%40er:P%40ss%231%20x@p:1", "x").unwrap();
        assert_eq!(endpoint.auth().unwrap(), (&b"us@er"[..], &b"P@ss#1 x"[..]));
        let raw_at = ProxyEndpoint::parse("u:p@ss@p:1", "x").unwrap();
        assert_eq!(raw_at.auth().unwrap(), (&b"u"[..], &b"p@ss"[..]));
        let domain_user = ProxyEndpoint::parse("DOMAIN%5Cuser:p%5Cw@p:1", "x").unwrap();
        assert_eq!(domain_user.auth().unwrap(), (&b"DOMAIN\\user"[..], &b"p\\w"[..]));
        let user_only = ProxyEndpoint::parse("token@p:1", "x").unwrap();
        assert_eq!(user_only.auth().unwrap(), (&b"token"[..], &b""[..]));
    }

    #[test]
    fn invalid_urls_are_config_errors_that_quote_nothing() {
        for value in [
            "https://zed:sekret@p:1",
            "socks5://zed:sekret@p:1",
            "sekret://p",
            "zed:sekret@p:99999",
            "zed:sekret@",
            "zed:12#sekret@p:1",
            "zed:12/sekret@p:1",
            "zed:se#kret@p:1",
            "DOMAIN\\zed:sekret@p:1",
            "http://",
        ] {
            let env = env(&[("HTTPS_PROXY", value)]);
            let err = env.resolve(true, "example.com", 443).expect_err(value);
            assert!(matches!(err, MarketDataError::ConfigError(_)), "{value}: {err:?}");
            let text = format!("{err} {err:?}");
            assert!(text.contains("HTTPS_PROXY"), "{text}");
            for secret in ["sekret", "kret", "zed"] {
                assert!(!text.contains(secret), "{value}: {text}");
            }
        }
        // `NO_PROXY` is the way out of a bad setting.
        let env = env(&[("HTTPS_PROXY", "socks5://p"), ("NO_PROXY", ".fugle.tw")]);
        assert!(!proxied(&env, "api.fugle.tw"));
    }

    #[test]
    fn debug_output_hides_credentials() {
        let endpoint = ProxyEndpoint::parse("sekretuser:sekretpass@p:1", "x").unwrap();
        let config = ProxyConfig::Vars {
            http: Some("sekretuser:sekretpass@p:1".into()),
            https: None,
            no_proxy: None,
        };
        let text = format!("{endpoint:?} {config:?} {}", endpoint.display());
        assert!(!text.contains("sekret"), "{text}");
    }

    #[test]
    fn connect_request_lines() {
        let endpoint = ProxyEndpoint::parse("user:pass@p:1", "x").unwrap();
        let request = String::from_utf8(endpoint.connect_request("2001:db8::1", 443)).unwrap();
        assert!(request.starts_with("CONNECT [2001:db8::1]:443 HTTP/1.1\r\nHost: [2001:db8::1]:443\r\n"));
        assert!(request.contains("\r\nUser-Agent: fugle-marketdata/"));
        assert!(request.contains("\r\nProxy-Authorization: Basic dXNlcjpwYXNz\r\n"));
        assert!(request.ends_with("\r\n\r\n"));
        let anonymous = ProxyEndpoint::parse("p:1", "x").unwrap().connect_request("example.com", 80);
        assert!(!String::from_utf8(anonymous).unwrap().contains("Proxy-Authorization"));
    }

    #[test]
    fn connect_responses() {
        let ok = b"HTTP/1.1 200 Connection established\r\nVia: x\r\n\r\n";
        for split in 0..ok.len() {
            assert_eq!(parse_connect_response(&ok[..split]), Ok(None), "{split}");
        }
        assert_eq!(parse_connect_response(ok), Ok(Some(ok.len())));
        assert_eq!(
            parse_connect_response(b"HTTP/1.0 407 Auth\r\n\r\nbody"),
            Err(ConnectReject::Status(407))
        );
        assert!(matches!(
            parse_connect_response(b"HTTP/1.1 200 OK\r\n\r\nextra"),
            Err(ConnectReject::Malformed(_))
        ));
        assert!(matches!(
            parse_connect_response(b"SSH-2.0-x\r\n\r\n"),
            Err(ConnectReject::Malformed(_))
        ));
        let long = [b"HTTP/1.1 200 OK\r\nX: ".as_slice(), &[b'a'; MAX_CONNECT_RESPONSE]].concat();
        assert!(matches!(parse_connect_response(&long), Err(ConnectReject::Malformed(_))));
    }
}
