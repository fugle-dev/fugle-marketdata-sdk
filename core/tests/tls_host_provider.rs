//! A host-installed process-default `CryptoProvider` is reused by the SDK.
//!
//! Kept in its own integration-test binary (own process) because
//! `install_default` is process-global.

use std::sync::Arc;

use marketdata_core::tls::{build_rustls_config, TlsConfig};
use rustls::crypto::CryptoProvider;

#[test]
fn host_installed_provider_is_used() {
    let mut provider = rustls::crypto::aws_lc_rs::default_provider();
    provider.cipher_suites.truncate(1);
    let expected = provider.cipher_suites[0].suite();
    provider.install_default().expect("no default installed yet");
    assert!(CryptoProvider::get_default().is_some());

    for tls in [
        TlsConfig::default(),
        TlsConfig {
            accept_invalid_certs: true,
            ..Default::default()
        },
    ] {
        let cfg: Arc<_> = build_rustls_config(&tls).expect("should build");
        let suites = &cfg.crypto_provider().cipher_suites;
        assert_eq!(suites.len(), 1);
        assert_eq!(suites[0].suite(), expected);
    }
}
