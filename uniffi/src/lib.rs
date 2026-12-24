//! UniFFI bindings for Fugle marketdata-core
//!
//! This crate provides FFI bindings for C#, Go, C++, and other languages using UniFFI.
//!
//! # Architecture
//!
//! REST methods return the response body as a JSON string, as the server sent
//! it. WebSocket messages, options and errors are typed records.
//!
//! # Error Handling
//!
//! Errors are mapped to the `MarketDataError` enum, which becomes exceptions in target languages:
//! - C#: `MarketDataException` with typed variants
//! - Go: `error` type with specific error types
//! - C++: `std::exception` subclasses
//!
//! # Example (C#)
//!
//! ```csharp
//! using uniffi.marketdata_uniffi;
//!
//! var client = MarketdataUniffiMethods.NewRestClientWithSdkToken("your-token");
//! string json = await client.Stock().Intraday().GetQuote("2330");
//! Console.WriteLine(json); // The response body, as JSON
//! ```

// The WebSocket factories take every option positionally: they predate the
// records and are part of the generated API in four languages, so they stay
// as they are. The REST methods take one params record each (#202).
#![allow(clippy::too_many_arguments)]
// Every `MarketDataError` variant carries an `ErrorInfo` record (#81), which
// makes the error large. UniFFI errors cannot hold a `Box`, and the variant
// shape is the generated API, so the size is accepted.
#![allow(clippy::result_large_err)]

mod client;
mod errors;
mod models;
mod params;
mod tls;
mod websocket;

use std::sync::Arc;
use marketdata_core::Auth;

// Re-export model types for UniFFI scaffolding
pub use models::*;

// Re-export error type
pub use errors::{ErrorInfo, ErrorSourceKind, MarketDataError};

// Re-export client types (FutOpt now consolidated in client module)
pub use client::{RestClient, StockClient, StockIntradayClient, FutOptClient, FutOptIntradayClient};

// Re-export the REST params records (#202)
pub use params::*;

// Re-export TLS record
pub use tls::TlsConfigRecord;

// Re-export WebSocket types
pub use websocket::{
    DisconnectInfo, DisconnectIntent, SubscribeOptions, WebSocketClient, WebSocketEndpoint, WebSocketListener,
};

// Setup UniFFI scaffolding using proc macros
// This replaces include_scaffolding!() and allows using derive macros for types
uniffi::setup_scaffolding!();

/// Which credential [`validate_credentials`] accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CredentialKind {
    /// `api_key` was the credential provided.
    ApiKey,
    /// `bearer_token` was the credential provided.
    BearerToken,
    /// `sdk_token` was the credential provided.
    SdkToken,
}

/// Check a set of credentials the way every client constructor does.
///
/// A value that is empty or only whitespace counts as not provided; exactly
/// one of the three must remain. Wrappers call this to report the core's error
/// (a `ConfigError`, code 1004) before they create a client;
/// [`new_rest_client_with_options`] applies the same rule.
#[uniffi::export]
pub fn validate_credentials(
    api_key: Option<String>,
    bearer_token: Option<String>,
    sdk_token: Option<String>,
) -> Result<CredentialKind, MarketDataError> {
    Ok(match Auth::from_credentials(api_key, bearer_token, sdk_token)? {
        Auth::ApiKey(_) => CredentialKind::ApiKey,
        Auth::BearerToken(_) => CredentialKind::BearerToken,
        Auth::SdkToken(_) => CredentialKind::SdkToken,
        _ => return Err(errors::config_error("unsupported credential kind")),
    })
}

/// Validate a single credential and build a REST client from it.
fn build_rest_client(auth: Auth) -> Result<Arc<RestClient>, MarketDataError> {
    auth.validate()?;
    Ok(Arc::new(RestClient::new(auth)))
}

/// Create a REST client with API key authentication
///
/// # Arguments
/// * `api_key` - The Fugle API key
///
/// # Returns
/// A RestClient instance wrapped in Arc for thread-safe access
#[uniffi::export]
pub fn new_rest_client_with_api_key(api_key: String) -> Result<Arc<RestClient>, MarketDataError> {
    build_rest_client(Auth::ApiKey(api_key))
}

/// Create a REST client with bearer token authentication
///
/// # Arguments
/// * `bearer_token` - OAuth bearer token
///
/// # Returns
/// A RestClient instance wrapped in Arc for thread-safe access
#[uniffi::export]
pub fn new_rest_client_with_bearer_token(bearer_token: String) -> Result<Arc<RestClient>, MarketDataError> {
    build_rest_client(Auth::BearerToken(bearer_token))
}

/// Create a REST client with SDK token authentication
///
/// # Arguments
/// * `sdk_token` - Fugle SDK token
///
/// # Returns
/// A RestClient instance wrapped in Arc for thread-safe access
#[uniffi::export]
pub fn new_rest_client_with_sdk_token(sdk_token: String) -> Result<Arc<RestClient>, MarketDataError> {
    build_rest_client(Auth::SdkToken(sdk_token))
}

// ============================================================================
// TLS-aware REST factories — rc.9
//
// Additive. The three original factories above stay untouched for existing
// consumers. These variants expose `base_url` override (previously only WS
// had it) and a `TlsConfigRecord` so Java/C#/Go/C++ callers can pin a
// custom CA or disable cert checking — parity with the py binding kwargs.
// ============================================================================

fn build_rest_client_with_tls(
    auth: Auth,
    base_url: Option<String>,
    tls: TlsConfigRecord,
) -> Result<Arc<RestClient>, MarketDataError> {
    auth.validate()?;
    let mut client = RestClient::with_tls(auth, tls.to_core())?;
    if let Some(url) = base_url {
        client = client.with_base_url(&url)?;
    }
    Ok(Arc::new(client))
}

/// Create a REST client with API key authentication, custom base URL, and TLS config
#[uniffi::export]
pub fn new_rest_client_with_api_key_and_tls(
    api_key: String,
    base_url: Option<String>,
    tls: TlsConfigRecord,
) -> Result<Arc<RestClient>, MarketDataError> {
    build_rest_client_with_tls(Auth::ApiKey(api_key), base_url, tls)
}

/// Create a REST client with bearer token authentication, custom base URL, and TLS config
#[uniffi::export]
pub fn new_rest_client_with_bearer_token_and_tls(
    bearer_token: String,
    base_url: Option<String>,
    tls: TlsConfigRecord,
) -> Result<Arc<RestClient>, MarketDataError> {
    build_rest_client_with_tls(Auth::BearerToken(bearer_token), base_url, tls)
}

/// Create a REST client with SDK token authentication, custom base URL, and TLS config
#[uniffi::export]
pub fn new_rest_client_with_sdk_token_and_tls(
    sdk_token: String,
    base_url: Option<String>,
    tls: TlsConfigRecord,
) -> Result<Arc<RestClient>, MarketDataError> {
    build_rest_client_with_tls(Auth::SdkToken(sdk_token), base_url, tls)
}

/// Options of a REST client for [`new_rest_client_with_options`]. Leaving one
/// unset keeps its default.
// C++ users initialize the fields by name, in this order: add new ones at the end.
#[derive(Clone, Default, uniffi::Record)]
pub struct RestClientOptionsRecord {
    /// Custom base URL: the host and path prefix, without a version segment
    #[uniffi(default = None)]
    pub base_url: Option<String>,
    /// TLS customization
    #[uniffi(default = None)]
    pub tls: Option<TlsConfigRecord>,
    /// How long a request may take in all, in milliseconds (default: 30000):
    /// from the call to the last byte of the response, with the host name
    /// lookup, a proxy, redirects and the automatic resend. A request that
    /// takes longer fails with a `TimeoutError` (code 3001). 0 is a
    /// `ConfigError` (code 1004). The value is unsigned: a negative number,
    /// which C++ and Java let you pass, becomes a very long timeout.
    #[uniffi(default = None)]
    pub request_timeout_ms: Option<u64>,
}

impl std::fmt::Debug for RestClientOptionsRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RestClientOptionsRecord")
            // It may carry a user name and password.
            .field("base_url", &self.base_url.as_deref().map(marketdata_core::urls::redact))
            .field("tls", &self.tls)
            .field("request_timeout_ms", &self.request_timeout_ms)
            .finish()
    }
}

/// Create a REST client with any of the three credentials and with options.
///
/// Exactly one credential must be non-empty; otherwise, or if an option is
/// not accepted, this returns a `ConfigError` (code 1004).
#[uniffi::export]
pub fn new_rest_client_with_options(
    credentials: websocket::CredentialsRecord,
    options: RestClientOptionsRecord,
) -> Result<Arc<RestClient>, MarketDataError> {
    let tls = options.tls.unwrap_or_default().to_core();
    let mut client = RestClient::with_tls(credentials.into_auth()?, tls)?;
    if let Some(url) = options.base_url {
        client = client.with_base_url(&url)?;
    }
    if let Some(ms) = options.request_timeout_ms {
        client = client.with_request_timeout_ms(ms)?;
    }
    Ok(Arc::new(client))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_options(
        options: RestClientOptionsRecord,
    ) -> Result<Arc<RestClient>, MarketDataError> {
        let credentials = websocket::CredentialsRecord {
            api_key: Some("k".into()),
            bearer_token: None,
            sdk_token: None,
        };
        new_rest_client_with_options(credentials, options)
    }

    #[test]
    fn rest_options_are_validated() {
        assert!(with_options(RestClientOptionsRecord::default()).is_ok());
        let timeout = |ms| RestClientOptionsRecord { request_timeout_ms: Some(ms), ..Default::default() };
        assert_config_error(with_options(timeout(0)));
        assert!(with_options(timeout(1)).is_ok());
        assert!(with_options(timeout(u64::MAX)).is_ok());
        assert_config_error(with_options(RestClientOptionsRecord {
            base_url: Some("https://example.com/v1.0".into()),
            ..Default::default()
        }));
        assert_config_error(new_rest_client_with_options(
            websocket::CredentialsRecord { api_key: None, bearer_token: None, sdk_token: None },
            RestClientOptionsRecord::default(),
        ));
    }

    #[test]
    fn rest_options_debug_hides_the_base_url_credentials() {
        let options = RestClientOptionsRecord {
            base_url: Some("https://zed:sekret@example.com/md".into()),
            ..Default::default()
        };
        let rendered = format!("{options:?}");
        assert!(rendered.contains("***@example.com/md"), "{rendered}");
        assert!(!rendered.contains("sekret") && !rendered.contains("zed"), "{rendered}");
    }

    fn assert_config_error<T>(result: Result<T, MarketDataError>) {
        match result {
            Err(MarketDataError::ConfigError { info, .. }) => {
                assert_eq!(info.code, marketdata_core::error_code::CONFIG)
            }
            Err(other) => panic!("expected ConfigError, got {other:?}"),
            Ok(_) => panic!("expected ConfigError, got Ok"),
        }
    }

    #[test]
    fn validate_credentials_requires_exactly_one_non_blank() {
        assert_eq!(
            validate_credentials(Some(" ".into()), Some("t".into()), None).unwrap(),
            CredentialKind::BearerToken
        );
        assert_eq!(
            validate_credentials(None, Some("".into()), Some("s".into())).unwrap(),
            CredentialKind::SdkToken
        );
        assert_eq!(
            validate_credentials(Some("k".into()), None, None).unwrap(),
            CredentialKind::ApiKey
        );
        assert_config_error(validate_credentials(None, None, None));
        assert_config_error(validate_credentials(Some("".into()), None, Some("\t".into())));
        assert_config_error(validate_credentials(Some("k".into()), Some("t".into()), None));
    }

    #[test]
    fn rest_factories_reject_blank_credentials() {
        assert_config_error(new_rest_client_with_api_key(String::new()));
        assert_config_error(new_rest_client_with_bearer_token("  ".into()));
        assert_config_error(new_rest_client_with_sdk_token_and_tls(
            String::new(),
            None,
            TlsConfigRecord { root_cert_pem: None, accept_invalid_certs: false },
        ));
        assert!(new_rest_client_with_api_key("k".into()).is_ok());
    }
}
