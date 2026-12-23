//! Centralized endpoint URL constants for the Fugle marketdata SDK.
//!
//! All production endpoints are defined here so version bumps (e.g. `v1.0`
//! → `v2.0`) are a single-line change. Internal callers (`ConnectionConfig`,
//! `RestClient`) read from this module instead of inlining literal strings.
//!
//! # Custom endpoints
//!
//! A caller-supplied base URL carries the **host and path prefix and nothing
//! else** — the version segment is always appended by the SDK. A base URL that
//! already ends in a version segment is rejected by [`with_version`] rather
//! than swapped or appended on top of.
//!
//! Letting two options decide the same path segment is what forces precedence
//! rules, and those rules mean anyone who only wants to change host is made to
//! manage the version by hand. For WebSocket the version comes from the
//! [`StockVersion`](crate::websocket::StockVersion) /
//! [`FutOptVersion`](crate::websocket::FutOptVersion) options; REST serves a
//! single version, so there is no option to choose it with.
//!
//! - REST: chain [`RestClient::base_url`](crate::RestClient::base_url) onto
//!   [`RestClient::new`](crate::RestClient::new) to point at a custom host.
//! - WebSocket: chain
//!   [`WebSocketFactory::base_url`](crate::WebSocketFactory::base_url).
//!
//! # ⚠️ Breaking change in 0.8.0
//!
//! 0.6.0 through 0.7.x required the caller to *include* the version segment.
//! 0.8.0 reverses that: including it is now an error. This realigns with the
//! official Node / Python SDKs (`@fugle/marketdata` 1.5.0, `fugle-marketdata`
//! 2.5.0). See `MIGRATION-0.8.md`.

use crate::MarketDataError;

// ---- Full production endpoints (default values used by convenience constructors) ----

/// Stock market WebSocket streaming endpoint, at the default stock version
/// ([`StockVersion::V1_0`](crate::websocket::StockVersion::V1_0)).
pub const STOCK_WS: &str = "wss://api.fugle.tw/marketdata/v1.0/stock/streaming";

/// Futures and options WebSocket streaming endpoint, at the default futopt
/// version ([`FutOptVersion::V1_1`](crate::websocket::FutOptVersion::V1_1)).
///
/// # ⚠️ Behaviour change in 0.8.0
///
/// This moved from `v1.0` to `v1.1`, so connections built from it now receive
/// trial-matching (試撮) frames on `trades` / `books`. Branch on the frame's
/// `is_trial` before acting on a price. Pin
/// [`FutOptVersion::V1_0`](crate::websocket::FutOptVersion::V1_0) on
/// [`WebSocketFactory`](crate::WebSocketFactory) to opt out.
pub const FUTOPT_WS: &str = "wss://api.fugle.tw/marketdata/v1.1/futopt/streaming";

/// REST API base URL (host + version, no trailing slash).
pub const REST_BASE: &str = "https://api.fugle.tw/marketdata/v1.0";

// ---- Host roots (no version) — what `base_url` overrides now take ----

/// REST API host root (no version segment).
///
/// This is the shape [`RestClient::base_url`](crate::RestClient::base_url)
/// expects: host and path prefix only.
pub const REST_BASE_ROOT: &str = "https://api.fugle.tw/marketdata";

/// WebSocket host root (no version segment).
///
/// This is the shape
/// [`WebSocketFactory::base_url`](crate::WebSocketFactory::base_url) expects:
/// host and path prefix only.
pub const WS_BASE_ROOT: &str = "wss://api.fugle.tw/marketdata";

/// API version segment used by REST.
///
/// WebSocket versions are per-product and live in
/// [`crate::websocket::version`]; this constant covers REST, which serves a
/// single version.
pub const API_VERSION: &str = "v1.0";

/// Return the trailing `/vMAJOR.MINOR` segment of `s`, if it has one.
///
/// Equivalent to the official SDK's `/\/v\d+\.\d+$/` test, without pulling in
/// a regex dependency.
fn trailing_version_segment(s: &str) -> Option<&str> {
    let slash = s.rfind('/')?;
    let segment = &s[slash..];
    let body = segment.strip_prefix("/v")?;
    let (major, minor) = body.split_once('.')?;

    let numeric = |part: &str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    (numeric(major) && numeric(minor)).then_some(segment)
}

/// Query parameters whose value may be a credential, in any case.
const SENSITIVE_QUERY_KEYS: &[&str] = &[
    "token",
    "key",
    "apikey",
    "api_key",
    "secret",
    "password",
    "access_token",
    "bearer_token",
    "sdk_token",
    "sdktoken",
];

/// `url` as shown in messages and `Debug` output: `***` in place of the user
/// name and password, and of the value of each [`SENSITIVE_QUERY_KEYS`]
/// parameter in the query or fragment.
///
/// Works on the text, so a URL that does not parse is redacted too. Where a
/// character that should have been escaped makes the text ambiguous, it hides
/// too much rather than too little:
///
/// - Everything up to the last `@` is taken for a user name and password, as a
///   password may contain `/`, `?` or `#`. An `@` in the path hides the host.
/// - With a `?` or `#` before that `@`, what follows it may be the rest of a
///   value, so it is hidden as well, up to the next `&`.
/// - A sensitive value goes on to the next `&` that starts a `name=value`.
///
/// Hidden from the docs like [`BaseUrlWording`]: it serves the bindings.
#[doc(hidden)]
#[must_use]
pub fn redact(url: &str) -> String {
    let is_scheme = |s: &str| {
        !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
    };
    let (mut shown, rest, mut in_value) = match url.rsplit_once('@') {
        None => (String::new(), url, false),
        Some((before, rest)) => {
            let scheme = before.split_once("://").map(|(scheme, _)| scheme).filter(|s| is_scheme(s));
            let shown = scheme.map_or("***@".to_string(), |scheme| format!("{scheme}://***@"));
            (shown, rest, before.contains(['?', '#']))
        }
    };
    for (index, pair) in rest.split('&').enumerate() {
        if index > 0 {
            shown.push('&');
            let name = pair.split(['?', '#', ';']).next().unwrap_or(pair);
            in_value = in_value && !name.contains('=');
        }
        if in_value {
            shown.push_str("***");
            continue;
        }
        // The first piece also holds the host and path, the last one the
        // fragment, so a name may start after any of these.
        for piece in pair.split_inclusive(['?', '#', ';']) {
            match piece.split_once('=') {
                Some((key, _)) if is_sensitive(key) => {
                    shown.push_str(key);
                    shown.push_str("=***");
                    in_value = true;
                    break;
                }
                _ => shown.push_str(piece),
            }
        }
    }
    shown
}

fn is_sensitive(key: &str) -> bool {
    let key = percent_encoding::percent_decode_str(key).decode_utf8_lossy();
    SENSITIVE_QUERY_KEYS.iter().any(|name| key.eq_ignore_ascii_case(name))
}

/// Join a caller-supplied `base` with the version the SDK resolved.
///
/// `base` carries the host and path prefix and nothing else; the version
/// segment is always appended here. Trailing slashes are stripped.
///
/// `hint` is appended to the rejection message to point at whichever option
/// owns the version for this transport — pass `""` when there isn't one.
///
/// The message is in Rust's terms: it names the option `base_url`. The
/// bindings word it in their own through [`BaseUrlWording`] (#316).
///
/// # Errors
///
/// Returns [`MarketDataError::ConfigError`] if `base` already ends in a
/// version segment. It is rejected rather than swapped or appended on top of,
/// because letting two options decide the same path segment is what forces
/// precedence rules.
pub fn with_version(base: &str, version: &str, hint: &str) -> Result<String, MarketDataError> {
    with_version_worded(
        base,
        version,
        BaseUrlWording {
            option: "base_url",
            version_hint: hint,
        },
    )
}

/// How a binding words the rejection of a base URL that already ends in a
/// version segment, so the message names its own option rather than the
/// Rust one (#316).
///
/// Taken by [`websocket::stream_config_worded`](crate::websocket::stream_config_worded)
/// and [`RestClient::try_base_url_worded`](crate::RestClient::try_base_url_worded).
/// Hidden from the docs and the public-API baseline like
/// [`rest::params`](crate::rest::params): it serves the bindings.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BaseUrlWording<'a> {
    /// The option's name in the binding: `base_url` in Python, `baseUrl` in
    /// Node. The message starts with it.
    pub option: &'a str,
    /// The sentence that ends the message, naming the option that owns the
    /// version in the binding's syntax; `""` ends it at the corrected prefix.
    pub version_hint: &'a str,
}

/// [`with_version`] with the rejection worded for a binding.
pub(crate) fn with_version_worded(
    base: &str,
    version: &str,
    wording: BaseUrlWording<'_>,
) -> Result<String, MarketDataError> {
    let trimmed = base.trim_end_matches('/');

    if let Some(existing) = trailing_version_segment(trimmed) {
        let prefix = redact(&trimmed[..trimmed.len() - existing.len()]);
        let BaseUrlWording { option, version_hint } = wording;
        return Err(MarketDataError::ConfigError(format!(
            "{option} must not include a version segment (found '{existing}'). \
             Pass the host and path prefix only: '{prefix}'.{}",
            if version_hint.is_empty() {
                String::new()
            } else {
                format!(" {version_hint}")
            }
        )));
    }

    Ok(format!("{trimmed}/{version}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stock_ws() {
        assert_eq!(STOCK_WS, "wss://api.fugle.tw/marketdata/v1.0/stock/streaming");
    }

    #[test]
    fn test_futopt_ws() {
        // 0.8.0: the futopt default moved to v1.1 (trial frames).
        assert_eq!(FUTOPT_WS, "wss://api.fugle.tw/marketdata/v1.1/futopt/streaming");
    }

    #[test]
    fn test_rest_base() {
        assert_eq!(REST_BASE, "https://api.fugle.tw/marketdata/v1.0");
    }

    #[test]
    fn test_roots_match_full_urls() {
        // Sanity: roots + version + channel must reconstruct the full URLs so
        // the canonical constants and the per-product version defaults agree.
        // A drift here means `ConnectionConfig::stock()` / `::futopt()` would
        // resolve to a different endpoint than `WebSocketFactory`.
        use crate::websocket::{FutOptVersion, StockVersion};

        assert_eq!(
            format!(
                "{}/{}/stock/streaming",
                WS_BASE_ROOT,
                StockVersion::default().as_str()
            ),
            STOCK_WS
        );
        assert_eq!(
            format!(
                "{}/{}/futopt/streaming",
                WS_BASE_ROOT,
                FutOptVersion::default().as_str()
            ),
            FUTOPT_WS
        );
        assert_eq!(format!("{}/{}", REST_BASE_ROOT, API_VERSION), REST_BASE);
    }

    #[test]
    fn test_with_version_appends() {
        assert_eq!(
            with_version("https://api.fugle.tw/marketdata", "v1.0", "").unwrap(),
            "https://api.fugle.tw/marketdata/v1.0"
        );
    }

    #[test]
    fn test_with_version_strips_trailing_slashes() {
        assert_eq!(
            with_version("https://example.com/marketdata///", "v1.0", "").unwrap(),
            "https://example.com/marketdata/v1.0"
        );
    }

    #[test]
    fn test_with_version_rejects_version_segment() {
        let err = with_version("https://api.fugle.tw/marketdata/v1.0", "v1.0", "")
            .expect_err("a base ending in a version segment must be rejected");
        let msg = err.to_string();
        assert!(msg.contains("/v1.0"), "message names the offending segment: {msg}");
        assert!(
            msg.contains("'https://api.fugle.tw/marketdata'"),
            "message names the prefix to use instead: {msg}"
        );
    }

    #[test]
    fn test_with_version_rejects_any_version_segment() {
        // Not just the current one — a base pinned to a different version is
        // equally ambiguous.
        assert!(with_version("wss://example.com/md/v2.11", "v1.0", "").is_err());
    }

    #[test]
    fn test_with_version_rejection_carries_hint() {
        let err = with_version("wss://example.com/md/v1.0", "v1.0", "Use the version option.")
            .expect_err("must reject");
        assert!(err.to_string().ends_with("Use the version option."));
    }

    #[test]
    fn test_with_version_worded_names_the_binding_option() {
        let wording = BaseUrlWording {
            option: "baseUrl",
            version_hint: "Use version: { futopt: 'v1.1' }.",
        };
        let msg = with_version_worded("wss://example.com/md/v1.0", "v1.0", wording)
            .expect_err("must reject")
            .to_string();
        assert!(msg.contains("baseUrl must not include a version segment"), "{msg}");
        assert!(!msg.contains("base_url"), "{msg}");
        assert!(msg.ends_with("'wss://example.com/md'. Use version: { futopt: 'v1.1' }."), "{msg}");
    }

    #[test]
    fn redact_hides_credentials_only() {
        for (url, shown) in [
            ("https://api.fugle.tw/marketdata/v1.0?type=oddlot#x", "https://api.fugle.tw/marketdata/v1.0?type=oddlot#x"),
            ("http://[::1]:80/a", "http://[::1]:80/a"),
            ("not a url", "not a url"),
            ("", ""),
            ("http://u:p@h:1/a?b=c", "http://***@h:1/a?b=c"),
            ("http://token@h", "http://***@h"),
            ("http://u:p%40x@h", "http://***@h"),
            // Not valid, or not what was meant.
            ("http://u:p@x@h", "http://***@h"),
            ("http://u:p/x@h/a", "http://***@h/a"),
            // The `@` may be in the query: what follows it may be a value.
            ("http://u:p?x@h/a", "http://***@***"),
            ("http://u:p#x@h/a", "http://***@***"),
            ("http://u:p?token=x@h/a", "http://***@***"),
            ("wss://h/s?email=a@b.c&token=t&v=1", "wss://***@***&token=***&v=1"),
            ("wss://h/s?token=abc@def&apikey=t", "wss://***@***&apikey=***"),
            ("wss://h/s?token=abc@def", "wss://***@***"),
            ("wss://h/s#token=abc@def&key=t", "wss://***@***&key=***"),
            ("http://u:p@h:99999/a", "http://***@h:99999/a"),
            ("http:/u:p@h", "***@h"),
            ("//u:p@h/a", "***@h/a"),
            ("u:p@h", "***@h"),
            ("u:p://x@h", "***@h"),
            // The query.
            ("ws://h/?ToKen=a&v=1&sdkToken=b", "ws://h/?ToKen=***&v=1&sdkToken=***"),
            ("ws://h:x/?api%5Fkey=a%20b#f", "ws://h:x/?api%5Fkey=***"),
            ("ws://h/?v=1#access_token=t&x=1", "ws://h/?v=1#access_token=***&x=1"),
            ("ws://h/?v=1;token=t&x=1#f", "ws://h/?v=1;token=***&x=1#f"),
            // A value may go on after a character that should be escaped.
            ("ws://h/?token=a?b#c&d&v=1", "ws://h/?token=***&***&v=1"),
            ("ws://h/?token&monkey=1&=2", "ws://h/?token&monkey=1&=2"),
        ] {
            assert_eq!(redact(url), shown, "{url}");
        }
    }

    /// `SEKRET` stands in the user name, the password or a sensitive value,
    /// next to each character that delimits a part of a URL.
    #[test]
    fn redact_never_shows_a_secret() {
        let userinfos = [
            "", "SEKRET@", "u:SEKRET@", "SEKRET:p@", "u:a@SEKRET@", "u:a?SEKRET@", "u:a#SEKRET@",
            "u:a&SEKRET@", "u:a/SEKRET@", "u:SEKRET?token=SEKRET@", "u:SEKRET#a&key=SEKRET@",
        ];
        let paths = ["", "/a", "/a@b", "/a&b"];
        let queries = [
            "", "?v=1", "?v=a@b", "?token=SEKRET", "?token=a@SEKRET", "?token=SEKRET@b&v=1",
            "?token=a?SEKRET", "?token=a&SEKRET", "?token=a#SEKRET", "?v=a@b&token=SEKRET",
            "?v=1&ApiKey=SEKRET&w=a@b", "?v=1?token=SEKRET", "?token=a@b&key=SEKRET",
        ];
        let fragments = [
            "", "#f", "#a@b", "#token=SEKRET", "#a?token=SEKRET", "#a&key=SEKRET", "#a@b&token=SEKRET",
            "#token=a@SEKRET",
        ];
        for scheme in ["wss://", "", "//", "wss:/"] {
            for userinfo in userinfos {
                for path in paths {
                    for query in queries {
                        for fragment in fragments {
                            let url = format!("{scheme}{userinfo}h:1{path}{query}{fragment}");
                            let shown = redact(&url);
                            assert!(!shown.contains("SEKRET"), "{url} -> {shown}");
                        }
                    }
                }
            }
        }
    }

    /// The prefix the message suggests has no user name or password (#494).
    #[test]
    fn test_with_version_rejection_hides_credentials() {
        for (base, prefix) in [
            ("wss://zed:sekret@example.com/md/v1.0", "'wss://***@example.com/md'"),
            // Not a URL: no scheme, and a port that is out of range.
            ("zed:sekret@example.com:99999/md/v1.0", "'***@example.com:99999/md'"),
            ("wss://example.com/md?token=sekret/v1.0", "'wss://example.com/md?token=***'"),
        ] {
            let err = with_version(base, "v1.0", "").expect_err(base);
            let text = format!("{err} {err:?}");
            assert!(text.contains(prefix), "{text}");
            assert!(!text.contains("sekret") && !text.contains("zed"), "{text}");
        }
    }

    #[test]
    fn test_with_version_allows_version_like_prefixes() {
        // Only a *trailing* `/vN.N` is a version segment. These are not.
        for base in [
            "https://example.com/v1.0/marketdata",
            "https://example.com/v1",
            "https://example.com/version",
            "https://example.com/v1.0.1",
            "https://v1.0.example.com/md",
        ] {
            assert!(
                with_version(base, "v1.0", "").is_ok(),
                "{base} should not be treated as ending in a version segment"
            );
        }
    }
}
