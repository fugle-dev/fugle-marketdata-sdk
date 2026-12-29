//! Reconnecting after a connection was lost, the same for both clients: which
//! attempt is next, what a failed one means, and how giving up is reported.
//!
//! Each client keeps what takes time: the wait before an attempt, the attempt
//! itself, and what interrupts them. It looks at whether it is to stop before
//! each step.

use crate::tracing_compat::warn;
use crate::websocket::stream_queue::{rejected_reason, StreamSender, MAX_ATTEMPTS_REASON};
use crate::websocket::{ConnectionEvent, ConnectionState, DisconnectIntent, ReconnectionManager};
use crate::MarketDataError;
use std::sync::RwLock;
use std::time::Duration;

/// The reconnect that follows a lost connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Retry {
    /// The code of the Close that started it, if the server sent one with a
    /// code. Giving up is reported with it.
    code: Option<u16>,
}

/// What a reconnect does next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Next {
    /// Attempt number `attempt`, after waiting for `delay`.
    Attempt { attempt: u32, delay: Duration },
    GiveUp(GivenUp),
}

/// What follows a failed attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Failed {
    /// Nothing: whoever stopped the client reports its end.
    Stop,
    /// The failure was reported; on to the next attempt.
    Again,
    GiveUp(GivenUp),
}

/// A reconnect that gave up, not reported yet: the async client first tells
/// the `connect()` calls that wait for it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use]
pub(crate) struct GivenUp {
    code: Option<u16>,
    pub(crate) attempts: u32,
    pub(crate) cause: Cause,
}

/// Why a reconnect gave up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Cause {
    /// Every attempt the policy allows has failed.
    MaxAttempts,
    /// The server rejected the credentials, as it would again (#201).
    Rejected { message: String },
}

impl Retry {
    pub(crate) fn new(code: Option<u16>) -> Self {
        Self { code }
    }

    /// The next attempt the policy allows, counted by it. Bind the result
    /// before acting on it: in the head of a `match`, the caller's lock on the
    /// policy would last to its end, and reporting may need that lock.
    pub(crate) fn next(&self, policy: &mut ReconnectionManager) -> Next {
        match policy.next_delay() {
            Some(delay) => Next::Attempt { attempt: policy.current_attempt(), delay },
            None => Next::GiveUp(self.give_up(policy.current_attempt(), Cause::MaxAttempts)),
        }
    }

    /// Report the attempt, before the wait. `false`: the client's close has
    /// been reported, and nothing may follow it (#145).
    #[must_use]
    #[cfg_attr(not(feature = "tracing"), allow(unused_variables))]
    pub(crate) fn begin(
        stream: &StreamSender,
        state: &RwLock<ConnectionState>,
        attempt: u32,
        delay: Duration,
    ) -> bool {
        let begun = stream.connect_step(
            state,
            ConnectionState::Reconnecting { attempt },
            Some(ConnectionEvent::Reconnecting { attempt }),
        );
        if begun {
            warn!(
                target: "fugle_marketdata::ws",
                attempt,
                delay_ms = delay.as_millis() as u64,
                "ws reconnect attempt"
            );
        }
        begun
    }

    /// What follows attempt number `attempt`, which failed with `error`.
    ///
    /// In this order: `ClientClosed` is an attempt that was stopped, or whose
    /// client's close was reported meanwhile (#145). `stopping`, whether the
    /// client is to stop, comes before any other error, which may well be a
    /// result of stopping. Rejected credentials (reported as `Unauthenticated`
    /// by the attempt) would be rejected again (#201). Any other failure is
    /// reported here, before the next `Reconnecting` (#200).
    pub(crate) fn failed(
        &self,
        stream: &StreamSender,
        attempt: u32,
        error: MarketDataError,
        stopping: impl FnOnce() -> bool,
    ) -> Failed {
        if matches!(error, MarketDataError::ClientClosed) || stopping() {
            return Failed::Stop;
        }
        if let MarketDataError::AuthError { msg: message, .. } = error {
            return Failed::GiveUp(self.give_up(attempt, Cause::Rejected { message }));
        }
        if stream.emit_unless_closed(ConnectionEvent::error(&error)) {
            Failed::Again
        } else {
            Failed::Stop
        }
    }

    fn give_up(&self, attempts: u32, cause: Cause) -> GivenUp {
        GivenUp { code: self.code, attempts, cause }
    }
}

impl GivenUp {
    /// Report `ReconnectFailed`, the state `Closed`, unless a `disconnect()`
    /// got there first.
    pub(crate) fn report(self, stream: &StreamSender, state: &RwLock<ConnectionState>) {
        let (reason, intent) = match self.cause {
            Cause::MaxAttempts => (MAX_ATTEMPTS_REASON.to_string(), DisconnectIntent::Network),
            Cause::Rejected { message } => (rejected_reason(&message), DisconnectIntent::Server),
        };
        stream.reconnect_failed(state, self.code, self.attempts, reason, intent);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics_compat::DropCounter;
    use crate::websocket::stream_queue::{stream, QueueReceiver};
    use crate::websocket::{ConnectionConfig, ReconnectionConfig, StreamItem};
    use crate::AuthRequest;

    /// A client that lost its connection, without a socket.
    struct Client {
        stream: StreamSender,
        queue: QueueReceiver,
        state: RwLock<ConnectionState>,
    }

    impl Client {
        fn new() -> Self {
            let config = ConnectionConfig::new("ws://localhost", AuthRequest::with_api_key("k"));
            let counter = || DropCounter::new("test", "localhost", "test");
            let (stream, queue) = stream(&config, counter(), counter());
            Self { stream, queue, state: RwLock::new(ConnectionState::Disconnected) }
        }

        /// One whose close has been reported.
        fn closed() -> Self {
            let client = Self::new();
            client.stream.client_closed(&client.state, 1000, "bye".to_string());
            assert_eq!(client.events().len(), 1, "Disconnected");
            client
        }

        fn events(&self) -> Vec<ConnectionEvent> {
            std::iter::from_fn(|| self.queue.try_recv().ok())
                .map(|item| match item {
                    StreamItem::Event(event) => event,
                    StreamItem::Message(message) => panic!("{message:?}"),
                })
                .collect()
        }

        fn state(&self) -> ConnectionState {
            self.state.read().unwrap().clone()
        }
    }

    fn policy(max_attempts: u32) -> ReconnectionManager {
        let second = Duration::from_secs(1);
        ReconnectionManager::new(ReconnectionConfig::new(max_attempts, second, second).unwrap())
    }

    fn rejected() -> MarketDataError {
        MarketDataError::AuthError { msg: "no".to_string(), http: None }
    }

    fn refused() -> MarketDataError {
        MarketDataError::ConnectionError { msg: "refused".to_string() }
    }

    #[test]
    fn attempts_are_counted_until_the_policy_allows_no_more() {
        let retry = Retry::new(Some(1001));
        let mut policy = policy(2);
        for expected in [1, 2] {
            let Next::Attempt { attempt, delay } = retry.next(&mut policy) else {
                panic!("gave up before attempt {expected}")
            };
            assert_eq!(attempt, expected);
            assert!(delay > Duration::from_millis(500) && delay <= Duration::from_secs(1), "{delay:?}");
        }
        let given_up = GivenUp { code: Some(1001), attempts: 2, cause: Cause::MaxAttempts };
        assert_eq!(retry.next(&mut policy), Next::GiveUp(given_up));
    }

    #[test]
    fn without_a_limit_it_goes_on() {
        let mut policy = policy(0);
        for expected in 1..=50 {
            let next = Retry::new(None).next(&mut policy);
            assert!(matches!(next, Next::Attempt { attempt, .. } if attempt == expected), "{next:?}");
        }
    }

    #[test]
    fn an_attempt_is_reported_unless_the_client_closed() {
        let client = Client::new();
        assert!(Retry::begin(&client.stream, &client.state, 3, Duration::ZERO));
        assert_eq!(client.events(), [ConnectionEvent::Reconnecting { attempt: 3 }]);
        assert_eq!(client.state(), ConnectionState::Reconnecting { attempt: 3 });

        let client = Client::closed();
        let closed = client.state();
        assert!(!Retry::begin(&client.stream, &client.state, 3, Duration::ZERO));
        assert_eq!(client.events(), []);
        assert_eq!(client.state(), closed);
    }

    /// Every kind of failure, with the client to stop or not. Only one that
    /// leads to another attempt is reported here.
    #[test]
    fn what_follows_a_failed_attempt() {
        let given_up = || {
            let cause = Cause::Rejected { message: "no".to_string() };
            Failed::GiveUp(GivenUp { code: Some(1001), attempts: 3, cause })
        };
        let cases: [(MarketDataError, bool, Failed); 6] = [
            (MarketDataError::ClientClosed, false, Failed::Stop),
            (MarketDataError::ClientClosed, true, Failed::Stop),
            (rejected(), false, given_up()),
            (rejected(), true, Failed::Stop),
            (refused(), false, Failed::Again),
            (refused(), true, Failed::Stop),
        ];
        for (error, stopping, expected) in cases {
            let case = format!("{error:?}, stopping: {stopping}");
            let client = Client::new();
            let reported = match expected {
                Failed::Again => vec![ConnectionEvent::error(&error)],
                _ => vec![],
            };
            // It says all there is to know.
            let stopped = matches!(error, MarketDataError::ClientClosed);
            let failed = Retry::new(Some(1001)).failed(&client.stream, 3, error, || {
                assert!(!stopped, "looked at the flag");
                stopping
            });
            assert_eq!(failed, expected, "{case}");
            assert_eq!(client.events(), reported, "{case}");
            assert_eq!(client.state(), ConnectionState::Disconnected, "{case}");
        }
    }

    #[test]
    fn a_failed_attempt_is_not_reported_after_the_client_s_close() {
        let client = Client::closed();
        let failed = Retry::new(None).failed(&client.stream, 1, refused(), || false);
        assert_eq!(failed, Failed::Stop);
        assert_eq!(client.events(), []);
    }

    #[test]
    fn giving_up_is_reported_with_its_cause() {
        let rejected = Cause::Rejected { message: "no".to_string() };
        for (cause, reason, intent) in [
            (Cause::MaxAttempts, MAX_ATTEMPTS_REASON.to_string(), DisconnectIntent::Network),
            (rejected, rejected_reason("no"), DisconnectIntent::Server),
        ] {
            let given_up = GivenUp { code: Some(1001), attempts: 3, cause };
            let client = Client::new();
            given_up.clone().report(&client.stream, &client.state);
            assert_eq!(client.events(), [ConnectionEvent::ReconnectFailed { attempts: 3 }]);
            let code = Some(1001);
            assert_eq!(client.state(), ConnectionState::Closed { code, reason, intent });

            let client = Client::closed();
            let closed = client.state();
            given_up.report(&client.stream, &client.state);
            assert_eq!(client.events(), []);
            assert_eq!(client.state(), closed);
        }
    }
}
