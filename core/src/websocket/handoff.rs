//! The handoff of the stored subscriptions to a connection, the same for both
//! clients.
//!
//! Each client keeps what differs: which locks it takes and in what order, how
//! it puts a frame on its outbound queue, and how it waits. The functions here
//! take `handoff` and the write slot from the caller, never on their own.
//!
//! Reporting the connection `Authenticated` is not part of this: it goes on the
//! event queue in one step with the frames read during the handshake (see
//! `StreamSender::authenticated`), and the failures reported here follow it.

use crate::websocket::protocol::{frame_resubscribe, ResubscribeFrame};
use crate::websocket::stream_queue::StreamSender;
use crate::websocket::{ConnectionEvent, ConnectionState, SubscriptionManager};
use crate::MarketDataError;
use std::sync::{MutexGuard, PoisonError, RwLock};

/// Make `change` to the stored subscriptions, and pick what to send its frame
/// on. `None` when not connected: nothing is to be sent, as the handoff to the
/// next connection sends what is stored by then (#407, #409). Otherwise what
/// `sender` returned: the content of the write slot.
///
/// `handoff` is held by the caller, so that the sender is the one of the
/// connection the state is of, and that a handoff sees the change either not
/// at all or whole.
///
/// `ClientClosed`, and no change, once the client is closed or closing: no
/// connection follows, so "not connected" would not mean "sent later" (#502).
/// A close does not take `handoff`, so this is checked last: it sets what
/// `closing` reads before it clears the slot or changes the state, and whoever
/// read either as it left them sees it here.
///
/// None of the closures is called with `state` locked.
pub(crate) fn change_subscriptions<S, T>(
    _handoff: &MutexGuard<'_, ()>,
    state: &RwLock<ConnectionState>,
    sender: impl FnOnce() -> S,
    closing: impl FnOnce() -> bool,
    change: impl FnOnce() -> T,
) -> Result<(Option<S>, T), MarketDataError> {
    let is = |wanted: fn(&ConnectionState) -> bool| {
        wanted(&state.read().unwrap_or_else(PoisonError::into_inner))
    };
    let connected = is(|state| matches!(state, ConnectionState::Connected));
    let sender = connected.then(sender);
    if closing() || is(|state| matches!(state, ConnectionState::Closed { .. })) {
        return Err(MarketDataError::ClientClosed);
    }
    Ok((sender, change()))
}

/// Whether a change already made to the stored subscriptions, whose frame
/// could not be sent, reaches the server on a later connection (#409).
/// `retries` is whether the client reconnects once this one is lost.
///
/// Call it only once the frame has failed, on a client that is not closing,
/// with `retries` read before.
pub(crate) fn sent_later(state: &RwLock<ConnectionState>, retries: bool) -> bool {
    match *state.read().unwrap_or_else(PoisonError::into_inner) {
        ConnectionState::Closed { .. } => false,
        // Still to be reported lost: the policy decides what follows.
        ConnectionState::Connected => retries,
        // Lost, or being replaced by `reconnect()`.
        _ => true,
    }
}

/// A resubscribe frame that could not be built or queued: its label and
/// why, for [`report_resubscribe_failures`].
pub(crate) type ResubscribeFailure = (String, MarketDataError);

/// The frames that subscribe a new connection to what is stored. Called under
/// `handoff`, along with queueing them and the state becoming `Connected`
/// (#407, #409).
///
/// The ids an earlier connection issued are stale, and dropped before the
/// subscriptions are read: a cancel whose key this leaves unsubscribed can be
/// dropped with them (#136).
pub(crate) fn stored_frames(subscriptions: &SubscriptionManager) -> Vec<ResubscribeFrame> {
    subscriptions.clear_server_ids();
    let frames = frame_resubscribe(subscriptions.replay_rows());
    #[cfg(test)]
    let frames = subscriptions.with_unbuildable(frames);
    frames
}

/// Queue each of `frames`, in order, on the outbound queue `open` returns,
/// skipping the ones that could not be built or queued. Returns the queue and
/// those failures, unreported: they are reported after `Authenticated` (#174).
///
/// `open` is given the number of frames. Nothing drains the queue yet, so it
/// must have room for all of them, and nobody else may have its sender until
/// this returns, or a `put` that waits for room would wait forever (#587).
pub(crate) fn queue_frames<Q>(
    frames: Vec<ResubscribeFrame>,
    open: impl FnOnce(usize) -> Q,
    mut put: impl FnMut(&Q, String) -> Result<(), MarketDataError>,
) -> (Q, Vec<ResubscribeFailure>) {
    let queue = open(frames.len());
    let mut failures = Vec::new();
    for ResubscribeFrame { label, frame } in frames {
        if let Err(e) = frame.and_then(|json| put(&queue, json)) {
            failures.push((label, e));
        }
    }
    (queue, failures)
}

/// Report an `Error` per failure, naming its label, in order, unless the
/// client's close has been reported (#145). Returns the first failure.
pub(crate) fn report_resubscribe_failures(
    stream: &StreamSender,
    failures: Vec<ResubscribeFailure>,
) -> Result<(), MarketDataError> {
    let mut first_err = None;
    for (label, e) in failures {
        stream.emit_unless_closed(ConnectionEvent::resubscribe_failed(&label, &e));
        first_err.get_or_insert(e);
    }
    first_err.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics_compat::DropCounter;
    use crate::models::{Channel, SubscribeRequest};
    use crate::websocket::stream_queue::{stream, QueueReceiver};
    use crate::websocket::{ConnectionConfig, DisconnectIntent, StreamItem};
    use crate::AuthRequest;
    use std::cell::RefCell;
    use std::sync::Mutex;

    fn subscribed(rows: &[(Channel, &str)]) -> SubscriptionManager {
        let subscriptions = SubscriptionManager::new();
        for (channel, symbol) in rows {
            subscriptions.subscribe(SubscribeRequest::new(*channel, *symbol));
        }
        subscriptions
    }

    fn failure(msg: &str) -> MarketDataError {
        MarketDataError::ConnectionError { msg: msg.to_string() }
    }

    fn event_stream() -> (StreamSender, QueueReceiver) {
        let config = ConnectionConfig::new("ws://localhost", AuthRequest::with_api_key("k"));
        let counter = || DropCounter::new("test", "localhost", "test");
        stream(&config, counter(), counter())
    }

    fn errors(events: &QueueReceiver) -> Vec<String> {
        std::iter::from_fn(|| events.try_recv().ok())
            .filter_map(|item| match item {
                StreamItem::Event(ConnectionEvent::Error(info)) => Some(info.message),
                _ => None,
            })
            .collect()
    }

    fn closed() -> ConnectionState {
        ConnectionState::Closed { code: None, reason: String::new(), intent: DisconnectIntent::Client }
    }

    fn not_connected() -> [ConnectionState; 4] {
        [
            ConnectionState::Disconnected,
            ConnectionState::Connecting,
            ConnectionState::Authenticating,
            ConnectionState::Reconnecting { attempt: 1 },
        ]
    }

    type Changed = Result<(Option<&'static str>, &'static str), MarketDataError>;

    /// Calls `change_subscriptions` with the state `before`, which becomes
    /// `after` once the sender has been read. Returns the result and the
    /// closures called, each of which could have locked the state.
    fn change(
        before: ConnectionState,
        after: Option<ConnectionState>,
        closing: bool,
    ) -> (Changed, Vec<&'static str>) {
        let (handoff, state) = (Mutex::new(()), RwLock::new(before));
        let calls = RefCell::new(Vec::new());
        let called = |name| {
            drop(state.try_write().unwrap_or_else(|_| panic!("the state is locked in {name}")));
            calls.borrow_mut().push(name);
        };
        let result = change_subscriptions(
            &handoff.lock().unwrap(),
            &state,
            || {
                called("sender");
                "sender"
            },
            || {
                called("closing");
                if let Some(after) = after {
                    *state.write().unwrap() = after;
                }
                closing
            },
            || {
                called("change");
                "changed"
            },
        );
        (result, calls.into_inner())
    }

    #[test]
    fn a_change_picks_the_sender_then_looks_for_a_close_then_is_made() {
        let (result, calls) = change(ConnectionState::Connected, None, false);
        assert_eq!(result.expect("open"), (Some("sender"), "changed"));
        assert_eq!(calls, ["sender", "closing", "change"]);
    }

    #[test]
    fn a_change_while_not_connected_is_made_with_nothing_to_send_it_on() {
        for state in not_connected() {
            let (result, calls) = change(state.clone(), None, false);
            assert_eq!(result.expect("open"), (None, "changed"), "{state:?}");
            assert_eq!(calls, ["closing", "change"], "{state:?}");
        }
    }

    /// Whatever the state was when the sender was picked.
    #[test]
    fn a_change_is_refused_once_the_client_closes() {
        for before in not_connected().into_iter().chain([ConnectionState::Connected]) {
            for (after, closing) in [(None, true), (Some(closed()), false)] {
                let (result, calls) = change(before.clone(), after, closing);
                assert!(matches!(result, Err(MarketDataError::ClientClosed)), "{before:?}: {result:?}");
                assert!(!calls.contains(&"change"), "{before:?}: {calls:?}");
            }
        }
    }

    #[test]
    fn a_frame_not_sent_is_sent_later_unless_no_connection_follows() {
        for retries in [false, true] {
            let later = |state| sent_later(&RwLock::new(state), retries);
            assert!(!later(closed()));
            assert_eq!(later(ConnectionState::Connected), retries);
            for state in not_connected() {
                assert!(later(state.clone()), "{state:?}");
            }
        }
    }

    #[test]
    fn stored_frames_drop_what_an_earlier_connection_left() {
        let subscriptions = subscribed(&[(Channel::Trades, "2330"), (Channel::Books, "2317")]);
        subscriptions.record_server_id("trades:2330".into(), "old".into());
        assert_eq!(subscriptions.resolve_unsubscribe("books:2317"), None, "waits for its ack");

        let frames = stored_frames(&subscriptions);

        let labels: Vec<_> = frames.iter().map(|frame| frame.label.as_str()).collect();
        assert_eq!(labels, ["trades:2330"]);
        assert_eq!(subscriptions.take_server_id("trades:2330"), None, "a stale id");
        assert_eq!(subscriptions.record_ack("books:2317".into(), "new".into()), None, "a stale cancel");
    }

    /// The queue is made for the number of frames before any goes on it, those
    /// that could not be built included, and one that fails stops no other.
    #[test]
    fn queue_frames_makes_room_first_and_goes_on_after_a_failure() {
        let subscriptions = subscribed(&[
            (Channel::Trades, "2330"),
            (Channel::Books, "2317"),
            (Channel::Candles, "2454"),
            (Channel::Aggregates, "2603"),
        ]);
        subscriptions.fail_resubscribe("books:2317");
        let calls = RefCell::new(Vec::new());

        let (queue, failures) = queue_frames(
            stored_frames(&subscriptions),
            |frames| {
                calls.borrow_mut().push(format!("open {frames}"));
                "the queue"
            },
            |queue, json| {
                assert_eq!(*queue, "the queue");
                let symbol = ["2330", "2317", "2454", "2603"].into_iter().find(|s| json.contains(s));
                calls.borrow_mut().push(format!("put {}", symbol.expect("a symbol")));
                if symbol == Some("2454") { Err(failure("full")) } else { Ok(()) }
            },
        );

        assert_eq!(queue, "the queue");
        assert_eq!(*calls.borrow(), ["open 4", "put 2330", "put 2454", "put 2603"]);
        let failures: Vec<_> = failures.into_iter().map(|(label, e)| (label, e.to_string())).collect();
        assert_eq!(failures.len(), 2, "{failures:?}");
        assert!(failures[0].0 == "books:2317" && failures[0].1.contains("injected"), "{failures:?}");
        assert!(failures[1].0 == "candles:2454" && failures[1].1.contains("full"), "{failures:?}");
    }

    #[test]
    fn failures_are_reported_in_order_and_the_first_is_returned() {
        let (stream, events) = event_stream();
        let failures = vec![("a".to_string(), failure("one")), ("b".to_string(), failure("two"))];

        let first = report_resubscribe_failures(&stream, failures).expect_err("the first failure");

        assert!(first.to_string().contains("one"), "{first}");
        let errors = errors(&events);
        assert_eq!(errors.len(), 2, "{errors:?}");
        assert!(errors[0].contains("resubscribe a") && errors[0].contains("one"), "{errors:?}");
        assert!(errors[1].contains("resubscribe b") && errors[1].contains("two"), "{errors:?}");
        report_resubscribe_failures(&stream, Vec::new()).expect("nothing failed");
    }

    #[test]
    fn failures_are_not_reported_after_the_client_s_close() {
        let (stream, events) = event_stream();
        stream.client_closed(&RwLock::new(ConnectionState::Connected), 1000, "closed".to_string());

        report_resubscribe_failures(&stream, vec![("a".to_string(), failure("one"))])
            .expect_err("still returned");

        assert!(errors(&events).is_empty());
    }
}
