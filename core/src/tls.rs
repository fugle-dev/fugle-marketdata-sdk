//! TLS configuration for REST (`ureq`) and WebSocket (`tungstenite` / `tokio-tungstenite`).
//!
//! Both transports share the same [`TlsConfig`] shape and the
//! [`build_rustls_config`] helper, so a user-supplied root CA or
//! "accept invalid certs" flag applies uniformly across the SDK.

use std::sync::Arc;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, SignatureScheme};

use crate::errors::MarketDataError;
use crate::rest::fork_safe::PerProcess;

/// Optional TLS customization. When all fields are default the SDK uses
/// the OS trust store loaded by `rustls-native-certs`.
#[non_exhaustive]
#[derive(Clone, Debug, Default)]
pub struct TlsConfig {
    /// PEM-encoded additional root CA. Added to the rustls `RootCertStore`
    /// alongside the system trust store, so the client accepts chains
    /// signed by either this CA or any OS-trusted root. Content without a
    /// PEM certificate (DER, say) is a `ConfigError`; ignored when
    /// `accept_invalid_certs` is set.
    pub root_cert_pem: Option<Vec<u8>>,

    /// Disable ALL TLS verification (chain + hostname + expiry + EKU).
    /// Equivalent to `wscat --no-check` or `curl -k`. Do not use in
    /// production — exposes the client to trivial MITM. Prefer
    /// `root_cert_pem` with a properly-issued server cert.
    pub accept_invalid_certs: bool,
}

// Not `OnceLock`: a child forked while a thread was loading would wait on it
// for good (#424). A child keeps what its parent had finished loading.
static SYSTEM_ROOTS: PerProcess<Arc<RootCertStore>> = PerProcess::empty();
static SYSTEM_ROOT_CERTS: PerProcess<Arc<Vec<CertificateDer<'static>>>> = PerProcess::empty();

/// The crypto provider used for every TLS config built by this crate.
///
/// Reuses the process-default `CryptoProvider` when the host program has
/// installed one (for example a FIPS build); otherwise falls back to
/// aws-lc-rs. The SDK never installs a process default itself, so a host that
/// calls `CryptoProvider::install_default` after the SDK is unaffected.
fn crypto_provider() -> Arc<CryptoProvider> {
    let provider = CryptoProvider::get_default()
        .cloned()
        .unwrap_or_else(|| Arc::new(rustls::crypto::aws_lc_rs::default_provider()));
    seed_random(&provider);
    provider
}

/// Take a byte of randomness while the config is being built, so the
/// provider's one-time setup of its generator does not happen in the first
/// handshake (#424).
///
/// aws-lc sets it up in a `pthread_once` on first use: a child forked while a
/// thread was in there hangs, or is killed on macOS (`os_once_t is corrupt`),
/// in its own first handshake. A Python client builds its config with the GIL
/// held, so no `fork` falls inside this. A failure is left for the handshake
/// to report.
fn seed_random(provider: &CryptoProvider) {
    let _ = provider.secure_random.fill(&mut [0u8; 1]);
}

/// OS trust store certificates, loaded once per process.
fn system_root_certs() -> &'static Arc<Vec<CertificateDer<'static>>> {
    SYSTEM_ROOT_CERTS.get_or_build(|inherited| {
        inherited.cloned().unwrap_or_else(|| {
            // rustls-native-certs 0.8 returns CertificateResult { certs, errors }.
            // We ignore per-cert errors — reading some OS stores may fail on
            // locked-down systems, but usable roots still load.
            Arc::new(rustls_native_certs::load_native_certs().certs)
        })
    })
}

fn system_root_store() -> &'static Arc<RootCertStore> {
    SYSTEM_ROOTS.get_or_build(|inherited| {
        inherited.cloned().unwrap_or_else(|| {
            let mut store = RootCertStore::empty();
            for cert in system_root_certs().iter() {
                let _ = store.add(cert.clone());
            }
            Arc::new(store)
        })
    })
}

/// A PEM certificate block that holds no certificate. rustls's own text is left
/// out: it says "invalid peer certificate", as for a server's (#456).
fn unusable_root() -> MarketDataError {
    MarketDataError::ConfigError(
        "invalid TLS root cert PEM: a CERTIFICATE block in the custom root CA is not a valid \
         certificate"
            .to_string(),
    )
}

/// Parse the extra root CA PEM and check it has at least one certificate and
/// every one is usable as a trust anchor, so a bad CA is a `ConfigError`
/// rather than a rejected server certificate later. Used for REST and
/// WebSocket alike.
fn extra_root_certs(tls: &TlsConfig) -> Result<Vec<CertificateDer<'static>>, MarketDataError> {
    let Some(pem) = &tls.root_cert_pem else {
        return Ok(Vec::new());
    };
    // A UTF-8 byte order mark would hide the first `-----BEGIN` from the parser.
    let pem = pem.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(pem);
    let mut certs = Vec::new();
    for cert_result in CertificateDer::pem_slice_iter(pem) {
        let cert = cert_result.map_err(|e| {
            MarketDataError::ConfigError(format!("invalid TLS root cert PEM: {e}"))
        })?;
        RootCertStore::empty().add(cert.clone()).map_err(|_| unusable_root())?;
        certs.push(cert);
    }
    // The parser skips whatever is not PEM (#459).
    if certs.is_empty() {
        return Err(MarketDataError::ConfigError(
            "invalid TLS root cert PEM: no certificate found; expected PEM with a \
             \"-----BEGIN CERTIFICATE-----\" block (DER is not accepted)"
                .to_string(),
        ));
    }
    Ok(certs)
}

/// Build the TLS configuration for the REST client (ureq).
///
/// Mirrors [`build_rustls_config`]: the OS trust store plus any extra root CA,
/// or no verification at all when `accept_invalid_certs` is set. ureq 3 does
/// not take a rustls `ClientConfig`, so the same policy is expressed through
/// its own TLS settings, with the crypto provider (the host's process default,
/// else aws-lc-rs) passed explicitly.
///
/// # Errors
/// Returns [`MarketDataError::ConfigError`] when the extra root CA PEM is
/// malformed, holds no certificate, or one that is not a usable trust anchor.
pub(crate) fn build_ureq_tls_config(tls: &TlsConfig) -> Result<ureq::tls::TlsConfig, MarketDataError> {
    let builder = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(crypto_provider());

    if tls.accept_invalid_certs {
        return Ok(builder.disable_verification(true).build());
    }

    let roots: Vec<ureq::tls::Certificate<'static>> = system_root_certs()
        .iter()
        .chain(extra_root_certs(tls)?.iter())
        .map(|der| ureq::tls::Certificate::from_der(der.as_ref()).to_owned())
        .collect();
    Ok(builder
        .root_certs(ureq::tls::RootCerts::new_with_certs(&roots))
        .build())
}

/// Build a rustls [`ClientConfig`] honoring any custom root CA or
/// `accept_invalid_certs` flag in `tls`. On default config this returns
/// a config using the OS trust store loaded once into a process-wide
/// `RootCertStore`. The crypto provider is the host's process default when one
/// is installed, else aws-lc-rs; this function never installs a default. The
/// WebSocket clients consume this `Arc<ClientConfig>`; the REST client uses
/// [`build_ureq_tls_config`], which applies the same policy through ureq's own
/// TLS settings.
///
/// # Errors
/// Returns [`MarketDataError::ConfigError`] when the extra root CA PEM is
/// malformed, holds no certificate, or one that is not a usable trust anchor.
pub fn build_rustls_config(tls: &TlsConfig) -> Result<Arc<ClientConfig>, MarketDataError> {
    if tls.accept_invalid_certs {
        // DangerousClientConfigBuilder lives inline on the builder since
        // rustls 0.23 (no feature flag required).
        let config = ClientConfig::builder_with_provider(crypto_provider())
            .with_safe_default_protocol_versions()
            .map_err(|e| MarketDataError::ConfigError(format!("TLS crypto provider / protocol versions: {e}")))?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AlwaysTrustVerifier))
            .with_no_client_auth();
        return Ok(Arc::new(config));
    }

    // Clone the cached system store so callers can't mutate it.
    let mut store = (**system_root_store()).clone();

    for cert in extra_root_certs(tls)? {
        store.add(cert).map_err(|_| unusable_root())?;
    }

    let config = ClientConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| MarketDataError::ConfigError(format!("TLS crypto provider / protocol versions: {e}")))?
        .with_root_certificates(store)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

/// Verifier that accepts any server certificate. Only used when the
/// caller opts in via `TlsConfig::accept_invalid_certs`.
#[derive(Debug)]
struct AlwaysTrustVerifier;

impl ServerCertVerifier for AlwaysTrustVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        vec![
            SignatureScheme::RSA_PKCS1_SHA256,
            SignatureScheme::RSA_PKCS1_SHA384,
            SignatureScheme::RSA_PKCS1_SHA512,
            SignatureScheme::ECDSA_NISTP256_SHA256,
            SignatureScheme::ECDSA_NISTP384_SHA384,
            SignatureScheme::RSA_PSS_SHA256,
            SignatureScheme::RSA_PSS_SHA384,
            SignatureScheme::RSA_PSS_SHA512,
            SignatureScheme::ED25519,
        ]
    }
}

/// The two ends of a TLS connection to `localhost`: a certificate made for it,
/// and a client that trusts it.
#[cfg(test)]
pub(crate) fn localhost_configs() -> (Arc<rustls::ServerConfig>, Arc<ClientConfig>) {
    let key = rcgen::KeyPair::generate().expect("key");
    let cert = rcgen::CertificateParams::new(vec!["localhost".to_string()])
        .and_then(|params| params.self_signed(&key))
        .expect("certificate");
    let server = rustls::ServerConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()
        .expect("versions")
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivateKeyDer::try_from(key.serialize_der()).expect("key"),
        )
        .expect("server config");
    let client = TlsConfig { root_cert_pem: Some(cert.pem().into_bytes()), ..Default::default() };
    (Arc::new(server), build_rustls_config(&client).expect("client config"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_builds_rustls_config() {
        let cfg = TlsConfig::default();
        let _ = build_rustls_config(&cfg).expect("default should always build");
    }

    #[test]
    fn accept_invalid_certs_builds_rustls_config() {
        let cfg = TlsConfig {
            accept_invalid_certs: true,
            ..Default::default()
        };
        let _ = build_rustls_config(&cfg).expect("should build");
    }

    // No test in this crate's unit-test binary installs a process default, so
    // this is stable under parallel test execution.
    #[test]
    fn building_config_does_not_install_process_default() {
        let _ = build_rustls_config(&TlsConfig::default()).expect("default should build");
        let _ = build_rustls_config(&TlsConfig {
            accept_invalid_certs: true,
            ..Default::default()
        })
        .expect("insecure should build");
        let _ = build_ureq_tls_config(&TlsConfig::default()).expect("ureq should build");
        assert!(CryptoProvider::get_default().is_none());
    }

    #[test]
    fn fallback_provider_is_aws_lc_rs_with_cipher_suites() {
        let cfg = build_rustls_config(&TlsConfig::default()).expect("should build");
        assert!(!cfg.crypto_provider().cipher_suites.is_empty());
    }

    #[test]
    fn a_root_without_a_certificate_is_config_error() {
        let mut cfg = TlsConfig {
            root_cert_pem: Some(b"not a real pem".to_vec()),
            ..Default::default()
        };
        for err in [build_rustls_config(&cfg).err(), build_ureq_tls_config(&cfg).err()] {
            match err {
                Some(MarketDataError::ConfigError(msg)) => assert!(msg.contains("PEM"), "{msg}"),
                other => panic!("expected ConfigError, got {other:?}"),
            }
        }
        // Nothing is verified, so the root is not looked at.
        cfg.accept_invalid_certs = true;
        assert!(build_rustls_config(&cfg).is_ok());
        assert!(build_ureq_tls_config(&cfg).is_ok());
    }

    #[test]
    fn ureq_tls_config_builds_for_default_and_insecure() {
        let default = build_ureq_tls_config(&TlsConfig::default()).expect("default should build");
        assert!(!default.disable_verification());
        let insecure = build_ureq_tls_config(&TlsConfig {
            accept_invalid_certs: true,
            ..Default::default()
        })
        .expect("insecure should build");
        assert!(insecure.disable_verification());
    }

    #[test]
    fn ureq_tls_config_rejects_malformed_certificate_section() {
        let cfg = TlsConfig {
            root_cert_pem: Some(
                b"-----BEGIN CERTIFICATE-----\n!!not base64!!\n-----END CERTIFICATE-----\n".to_vec(),
            ),
            ..Default::default()
        };
        assert!(matches!(build_ureq_tls_config(&cfg), Err(MarketDataError::ConfigError(_))));
    }

    #[test]
    fn malformed_certificate_section_is_config_error() {
        let cfg = TlsConfig {
            root_cert_pem: Some(
                b"-----BEGIN CERTIFICATE-----\n!!not base64!!\n-----END CERTIFICATE-----\n".to_vec(),
            ),
            ..Default::default()
        };
        match build_rustls_config(&cfg) {
            Err(MarketDataError::ConfigError(msg)) => assert!(msg.contains("PEM"), "{msg}"),
            other => panic!("expected ConfigError for a malformed PEM section, got {other:?}"),
        }
    }
}
