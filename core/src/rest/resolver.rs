//! Host name lookup that ends at the request's deadline (#444).

use std::io;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::NextTimeout;

/// Looks host names up on a thread of their own, so that a request stops
/// waiting for a DNS server that does not answer.
///
/// The system's lookup cannot be cancelled. Its thread ends when the lookup
/// does, so requests that time out on it leave at most as many threads as
/// were started within the time the system takes to give up.
///
/// ureq's own resolver does the same, but waits on an `mpsc` channel. That
/// parks the thread, which kills a child forked on macOS (`SIGTRAP`): parking
/// uses a semaphore made before the fork. A `Condvar` does not.
#[derive(Debug)]
pub(super) struct DeadlineResolver {
    lookup: fn(&str) -> io::Result<Vec<SocketAddr>>,
}

impl Default for DeadlineResolver {
    fn default() -> Self {
        Self { lookup: |address| address.to_socket_addrs().map(Iterator::collect) }
    }
}

impl DeadlineResolver {
    fn look_up(&self, address: String, timeout: NextTimeout) -> Result<Vec<SocketAddr>, ureq::Error> {
        // An IP address needs no lookup, and so no thread.
        if let Ok(address) = address.parse() {
            return Ok(vec![address]);
        }
        let lookup = self.lookup;
        let answer = Arc::new((Mutex::new(None), Condvar::new()));
        let theirs = Arc::clone(&answer);
        std::thread::Builder::new().name("fugle-dns".into()).spawn(move || {
            let found = lookup(&address);
            *theirs.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(found);
            theirs.1.notify_one();
        })
        // Its own kind, `WouldBlock`, would be reported as a timeout.
        .map_err(|e| io::Error::other(format!("cannot start a thread for the DNS lookup: {e}")))?;
        let slot = answer.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut slot, _) = answer
            .1
            .wait_timeout_while(slot, *timeout.after, |found| found.is_none())
            .unwrap_or_else(PoisonError::into_inner);
        match slot.take() {
            Some(found) => Ok(found?),
            None => Err(ureq::Error::Timeout(timeout.reason)),
        }
    }
}

impl Resolver for DeadlineResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let host = uri.host().ok_or(ureq::Error::HostNotFound)?;
        let port = uri.port_u16().unwrap_or(if uri.scheme_str() == Some("https") { 443 } else { 80 });
        let found = self.look_up(format!("{host}:{port}"), timeout)?;
        let mut addresses = self.empty();
        // As many as `ResolvedSocketAddrs` holds.
        for address in config.ip_family().keep_wanted(found.into_iter()).take(16) {
            addresses.push(address);
        }
        if addresses.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(addresses)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use ureq::unversioned::transport::DefaultConnector;

    fn get(
        lookup: fn(&str) -> io::Result<Vec<SocketAddr>>,
        url: &str,
    ) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
        let config = ureq::Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(Duration::from_millis(300)))
            .build();
        ureq::Agent::with_parts(config, DefaultConnector::default(), DeadlineResolver { lookup })
            .get(url)
            .call()
    }

    #[test]
    fn a_lookup_that_does_not_answer_ends_at_the_deadline() {
        let started = Instant::now();
        let slow = |_: &str| {
            std::thread::sleep(Duration::from_secs(3));
            Ok(Vec::new())
        };
        let error = get(slow, "http://slow.test/").unwrap_err();
        assert!(matches!(error, ureq::Error::Timeout(_)), "{error:?}");
        assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
    }

    #[test]
    fn a_lookup_that_fails_or_finds_nothing_is_an_error() {
        let failed = get(|_| Err(io::Error::other("no such host")), "http://a.test/").unwrap_err();
        assert!(matches!(&failed, ureq::Error::Io(e) if e.to_string() == "no such host"), "{failed:?}");
        let nothing = get(|_| Ok(Vec::new()), "http://a.test/").unwrap_err();
        assert!(matches!(nothing, ureq::Error::HostNotFound), "{nothing:?}");
    }

    #[test]
    fn an_ip_address_is_not_looked_up() {
        for url in ["http://127.0.0.1:1/", "http://[::1]:1/"] {
            let error = get(|_| panic!("looked up"), url).unwrap_err();
            assert!(!matches!(error, ureq::Error::Timeout(_) | ureq::Error::HostNotFound), "{url}: {error:?}");
        }
    }

    #[test]
    fn the_default_port_follows_the_scheme() {
        for (url, address) in [("http://a.test/", "a.test:80"), ("https://a.test/", "a.test:443"), ("https://a.test:8443/", "a.test:8443")] {
            let error = get(|address| Err(io::Error::other(address.to_string())), url).unwrap_err();
            assert!(matches!(&error, ureq::Error::Io(e) if e.to_string() == address), "{url}: {error:?}");
        }
    }
}
