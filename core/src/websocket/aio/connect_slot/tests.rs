//! Every interleaving here is made by calling one step after the other: no
//! socket, no sleep, no thread.

use super::*;
use crate::websocket::{ConnectionConfig, ConnectionEvent, DisconnectIntent};
use crate::AuthRequest;
use std::cell::{Cell, RefCell};
use std::future::poll_fn;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::task::Poll;

/// What comes with a handshake: a name, and whether it still holds the
/// callbacks back.
#[derive(Debug, PartialEq)]
struct Shake {
    name: &'static str,
    holds_callbacks: bool,
}

#[derive(Default)]
struct Owner {
    given_up: Vec<(&'static str, GivenUp)>,
}

impl SlotOwner for Owner {
    type Stored = &'static str;
    type Handshake = Shake;

    fn given_up(&mut self, handshake: Shake, why: GivenUp) {
        self.given_up.push((handshake.name, why));
    }
}

type Slot = ConnectSlot<Owner>;

fn slot() -> Slot {
    Slot::new(Owner::default())
}

fn client() -> Arc<WebSocketClient> {
    let config = ConnectionConfig::fugle_stock(AuthRequest::with_api_key("test-key"));
    Arc::new(WebSocketClient::new(config))
}

fn shake(name: &'static str) -> Shake {
    Shake { name, holds_callbacks: true }
}

async fn open(slot: &Slot) -> Opening<Owner> {
    opened(slot.begin().admit().await)
}

#[track_caller]
fn opened(admission: Result<Admission<Opening<Owner>>, MarketDataError>) -> Opening<Owner> {
    match admission {
        Ok(Admission::Open(opening)) => opening,
        Ok(Admission::Joined) => panic!("joined"),
        Err(e) => panic!("refused: {e:?}"),
    }
}

/// A connect under the handshake of a new client, both named `name`.
async fn handshaking(slot: &Slot, name: &'static str) -> Handshake<Owner> {
    open(slot).await.handshake(client(), shake(name)).expect("not aborted")
}

fn settle(handshake: Handshake<Owner>, result: Result<(), MarketDataError>) -> Settled<Owner> {
    handshake.settle(result, |_, own, _| own.name, |own| own.holds_callbacks = false)
}

#[track_caller]
fn stored(settled: Settled<Owner>) -> Option<&'static str> {
    match settled {
        Settled::Stored { replaced } => replaced.map(|replaced| replaced.own),
        Settled::Aborted { error, .. } => panic!("aborted: {error:?}"),
        Settled::Failed { error, .. } => panic!("failed: {error:?}"),
    }
}

/// The error of an aborted connect, and whether it had connected.
#[track_caller]
fn aborted(settled: Settled<Owner>) -> (MarketDataError, bool) {
    match settled {
        Settled::Aborted { error, connected, .. } => (error, connected),
        Settled::Stored { .. } => panic!("stored"),
        Settled::Failed { error, .. } => panic!("failed: {error:?}"),
    }
}

#[track_caller]
fn failed(settled: Settled<Owner>) -> FailedConnect<Owner> {
    match settled {
        Settled::Failed { hold, .. } => hold,
        Settled::Stored { .. } => panic!("stored"),
        Settled::Aborted { error, .. } => panic!("aborted: {error:?}"),
    }
}

fn disconnect(slot: &Slot) -> Found<Owner> {
    slot.disconnect(|_, _| ()).0
}

fn stored_name(slot: &Slot) -> Option<&'static str> {
    slot.with_stored(|stored| stored.map(|stored| stored.own))
}

fn given_up(slot: &Slot) -> Vec<(&'static str, GivenUp)> {
    slot.lock().owner.given_up.clone()
}

fn is_2010<T>(result: &Result<T, MarketDataError>) -> bool {
    matches!(result, Err(MarketDataError::ConnectionAborted))
}

fn is_2011<T>(result: &Result<T, MarketDataError>) -> bool {
    matches!(result, Err(MarketDataError::AlreadyConnected))
}

fn timed_out() -> MarketDataError {
    MarketDataError::TimeoutError { operation: "auth".to_string() }
}

fn lost() -> ConnectionEvent {
    ConnectionEvent::Disconnected {
        code: None,
        reason: String::new(),
        intent: DisconnectIntent::Network,
        will_reconnect: true,
    }
}

// --- a connect on its own ---

#[tokio::test]
async fn a_connect_goes_from_opening_to_stored() {
    let slot = slot();
    assert_eq!(slot.phase(), Phase::Idle);
    let opening = open(&slot).await;
    assert_eq!(slot.phase(), Phase::Opening);
    let client = client();
    let handshake = opening.handshake(Arc::clone(&client), shake("a")).unwrap();
    assert_eq!(slot.phase(), Phase::Handshaking);
    assert!(slot.client().is_none(), "found before it was stored");

    assert_eq!(stored(settle(handshake, Ok(()))), None);
    assert_eq!(slot.phase(), Phase::Idle);
    assert_eq!(stored_name(&slot), Some("a"));
    assert!(Arc::ptr_eq(&slot.client().unwrap(), &client));
    assert!(given_up(&slot).is_empty());
}

/// #119.
#[tokio::test]
async fn one_connect_at_a_time_from_admission_to_stored() {
    let slot = slot();
    let opening = open(&slot).await;
    assert!(is_2011(&slot.begin().admit().await));
    let handshake = opening.handshake(client(), shake("a")).unwrap();
    assert!(is_2011(&slot.begin().admit().await));
    stored(settle(handshake, Ok(())));
    // Counts as delivered at once, before any event was observed.
    assert!(is_2011(&slot.begin().admit().await));
    assert_eq!(stored_name(&slot), Some("a"));
}

#[tokio::test]
async fn a_lost_connection_is_joined_and_a_closed_one_replaced() {
    let slot = slot();
    let opening = open(&slot).await;
    let delivered = opening.delivered();
    let first = client();
    stored(settle(opening.handshake(Arc::clone(&first), shake("a")).unwrap(), Ok(())));

    delivered.observe(&lost());
    let joined = slot.begin().admit_waiting(|_| async { Ok(()) }).await;
    assert!(matches!(joined, Ok(Admission::Joined)));

    first.force_close().await.unwrap();
    let handshake = handshaking(&slot, "b").await;
    // Still there for a `disconnect()` meanwhile.
    assert_eq!(stored_name(&slot), Some("a"));
    let replaced = handshake.settle(
        Ok(()),
        |_, own, replaced| {
            let replaced = replaced.expect("the lost connection");
            assert_eq!(replaced.own, "a");
            replaced.own = "a, parked";
            own.name
        },
        |_| panic!("did not fail"),
    );
    assert_eq!(stored(replaced), Some("a, parked"));
    assert_eq!(stored_name(&slot), Some("b"));
}

// --- disconnect() ---

/// Where a connect is when a `disconnect()` comes.
#[derive(Debug, Clone, Copy, PartialEq)]
enum At {
    Begun,
    Opening,
    Handshaking,
    Connected,
}

/// #121, #143, #451, #461, #474: wherever it comes, the connect ends in 2010,
/// nothing is stored, the next connect is let in at once, and the aborted one
/// leaves that one alone.
#[tokio::test]
async fn a_disconnect_aborts_a_connect_at_every_step() {
    for at in [At::Begun, At::Opening, At::Handshaking, At::Connected] {
        let slot = slot();
        let first = client();
        let attempt = slot.begin();
        let next = |slot: &Slot| {
            let slot = slot.clone();
            async move {
                assert_eq!(stored_name(&slot), None, "{at:?}");
                stored(settle(handshaking(&slot, "next").await, Ok(())));
                assert!(!slot.closed(), "{at:?}");
            }
        };

        if at == At::Begun {
            assert!(disconnect(&slot).is_empty());
            next(&slot).await;
            assert!(is_2010(&attempt.admit().await), "2010, not 2011: it was disconnected");
        } else {
            let opening = opened(attempt.admit().await);
            if at == At::Opening {
                let found = disconnect(&slot);
                let connect = found.aborted.expect("a connect under way");
                assert!(connect.client.is_none() && connect.handshake.is_none());
                assert!(slot.closed());
                next(&slot).await;
                opening.publish(|| panic!("replaced what the next connect set"));
                assert_eq!(opening.handshake(first, shake("first")).err(), Some(shake("first")));
            } else {
                let handshake = opening.handshake(Arc::clone(&first), shake("first")).unwrap();
                let found = disconnect(&slot);
                assert!(found.stored.is_none());
                let connect = found.aborted.expect("a connect under way");
                assert!(Arc::ptr_eq(&connect.client.expect("to abort"), &first));
                assert_eq!(connect.handshake, Some(shake("first")));
                assert!(slot.closed());
                next(&slot).await;
                let (result, had_connected) = match at {
                    At::Connected => (Ok(()), true),
                    _ => (Err(MarketDataError::ConnectionAborted), false),
                };
                let (error, connected) = aborted(settle(handshake, result));
                assert!(matches!(error, MarketDataError::ConnectionAborted), "{error:?}");
                assert_eq!(connected, had_connected);
            }
        }
        assert_eq!(stored_name(&slot), Some("next"), "{at:?}");
        assert!(!slot.closed(), "{at:?}");
        assert!(given_up(&slot).is_empty(), "{at:?}");
    }
}

#[tokio::test]
async fn an_aborted_connect_ends_in_what_it_had_failed_with() {
    let slot = slot();
    for (result, expected) in [
        // Aborted before core's `connect()` had begun.
        (MarketDataError::ClientClosed, "ConnectionAborted"),
        (timed_out(), "TimeoutError"),
    ] {
        let handshake = handshaking(&slot, "a").await;
        let _ = disconnect(&slot);
        let (error, connected) = aborted(settle(handshake, Err(result)));
        assert!(format!("{error:?}").starts_with(expected), "{error:?}");
        assert!(!connected);
    }
}

/// #451: begun, and not let in yet.
#[tokio::test]
async fn a_disconnect_ends_a_connect_that_has_only_begun() {
    let slot = slot();
    let attempt = slot.begin();
    assert!(disconnect(&slot).is_empty());
    assert!(!slot.closed(), "nothing has been closed yet");
    assert!(is_2010(&attempt.admit().await));
    assert!(slot.closed());
    assert_eq!(slot.phase(), Phase::Idle);
    // One begun after it is not affected.
    let _opening = open(&slot).await;
}

/// The same with the next connection reconnecting: that is not waited for.
#[tokio::test]
async fn a_disconnected_connect_does_not_join_the_next_ones_reconnect() {
    let slot = slot();
    let attempt = slot.begin();
    let _ = disconnect(&slot);
    store(&slot, &client(), "next").await.observe(&lost());
    let result = attempt.admit_waiting(|_| async { panic!("waited") }).await;
    assert!(is_2010(&result));
    assert_eq!(stored_name(&slot), Some("next"));
    assert!(!slot.closed());
}

/// The same with the next connect under way: that one is not marked closed.
#[tokio::test]
async fn a_connect_ended_late_does_not_mark_the_next_one_closed() {
    let slot = slot();
    let attempt = slot.begin();
    let _ = disconnect(&slot);
    let next = open(&slot).await;
    assert!(is_2010(&attempt.admit().await), "2010, not 2011: it was disconnected");
    assert!(!slot.closed());
    assert_eq!(slot.phase(), Phase::Opening);
    drop(next);
}

/// #451: the reconnect a connect waits for comes up and is closed for good,
/// then the client is disconnected. Nothing is left to wait for, and no
/// connection is opened instead.
#[tokio::test]
async fn a_disconnect_ends_a_connect_whose_reconnect_is_over() {
    for disconnected in [true, false] {
        let slot = slot();
        let opening = open(&slot).await;
        let delivered = opening.delivered();
        stored(settle(opening.handshake(client(), shake("a")).unwrap(), Ok(())));
        delivered.observe(&lost());

        let over = Cell::new(false);
        let mut joining = Box::pin(slot.begin().admit_waiting(|_| {
            poll_fn(|_| match over.get() {
                true => Poll::Ready(Err(MarketDataError::ClientClosed)),
                false => Poll::Pending,
            })
        }));
        poll_fn(|cx| {
            assert!(joining.as_mut().poll(cx).is_pending(), "did not wait");
            Poll::Ready(())
        })
        .await;
        assert_eq!(slot.phase(), Phase::Idle, "waits without keeping others out");

        over.set(true);
        if disconnected {
            assert_eq!(disconnect(&slot).stored.expect("the lost one").own, "a");
            assert!(is_2010(&joining.await));
            assert!(slot.closed());
        } else {
            drop(opened(joining.await));
        }
    }
}

/// #411: a connect under way beside a stored connection that was lost.
#[tokio::test]
async fn a_disconnect_takes_the_stored_connection_and_the_connect() {
    let slot = slot();
    let first = client();
    let handshake = open(&slot).await.handshake(Arc::clone(&first), shake("a")).unwrap();
    stored(settle(handshake, Ok(())));
    first.force_close().await.unwrap();
    let handshake = handshaking(&slot, "b").await;

    let found = disconnect(&slot);
    assert_eq!(found.stored.expect("stored").own, "a");
    assert_eq!(found.aborted.expect("under way").handshake, Some(shake("b")));
    aborted(settle(handshake, Ok(())));
    assert_eq!(stored_name(&slot), None);
    assert!(disconnect(&slot).is_empty(), "found twice");
}

/// #278: what a `disconnect()` found is settled in the step that found it.
#[tokio::test]
async fn a_disconnect_does_not_find_a_later_connect() {
    let slot = slot();
    let (found, saw) = slot.disconnect(|_, found| found.is_empty());
    assert!(saw);
    let _handshake = handshaking(&slot, "later").await;
    assert!(found.is_empty());
    assert_eq!(slot.phase(), Phase::Handshaking);
}

#[tokio::test]
async fn closed_follows_what_was_closed_and_stored() {
    let slot = slot();
    assert!(!slot.closed());
    let _ = disconnect(&slot);
    assert!(!slot.closed(), "there was nothing to close");
    stored(settle(handshaking(&slot, "a").await, Ok(())));
    // As it is under the lock: no new connect can have been stored yet.
    let _ = disconnect(&slot);
    assert!(slot.closed());
    let handshake = handshaking(&slot, "b").await;
    assert!(slot.closed(), "until it is stored");
    stored(settle(handshake, Ok(())));
    assert!(!slot.closed());
}

// --- a connect that fails ---

/// #480: refused until the failed one is done with its callbacks, or a
/// `disconnect()` comes.
#[tokio::test]
async fn a_failed_connect_keeps_others_out_until_it_is_reclaimed() {
    let slot = slot();
    let hold = failed(settle(handshaking(&slot, "a").await, Err(timed_out())));
    assert!(is_2011(&slot.begin().admit().await));
    let own = hold.reclaim().expect("nothing took its place");
    assert_eq!(own.name, "a");
    drop(open(&slot).await);

    // Dropped, for an owner that waits for nothing.
    drop(failed(settle(handshaking(&slot, "b").await, Err(timed_out()))));
    drop(open(&slot).await);
    assert!(given_up(&slot).is_empty());
}

/// What holds the callbacks back goes as the connect fails, not once it has
/// waited for them.
#[tokio::test]
async fn a_failed_connect_lets_go_of_the_callbacks_at_once() {
    let slot = slot();
    let released = Cell::new(false);
    let settled = handshaking(&slot, "a").await.settle(
        Err(timed_out()),
        |_, _, _| panic!("stored"),
        |own| {
            own.holds_callbacks = false;
            released.set(true);
        },
    );
    assert!(released.get());
    let own = failed(settled).reclaim().unwrap();
    assert!(!own.holds_callbacks);
}

#[tokio::test]
async fn a_disconnect_lets_the_next_connect_take_a_failed_ones_place() {
    let slot = slot();
    let hold = failed(settle(handshaking(&slot, "a").await, Err(timed_out())));
    // Not something to close.
    assert!(disconnect(&slot).is_empty());
    assert!(!slot.closed());
    assert!(given_up(&slot).is_empty(), "still waits for its callbacks");

    let next = handshaking(&slot, "b").await;
    assert_eq!(given_up(&slot), [("a", GivenUp::Superseded)]);
    assert_eq!(hold.reclaim(), None);
    assert_eq!(slot.phase(), Phase::Handshaking, "the next one was left alone");
    stored(settle(next, Ok(())));
}

/// The callback that does so on every failure: each is let in, none piles up.
#[tokio::test]
async fn a_disconnect_does_not_free_a_connect_that_fails_later() {
    let slot = slot();
    let mut hold = failed(settle(handshaking(&slot, "a").await, Err(timed_out())));
    for _ in 0..3 {
        let _ = disconnect(&slot);
        let next = failed(settle(handshaking(&slot, "a").await, Err(timed_out())));
        assert_eq!(hold.reclaim(), None);
        assert!(is_2011(&slot.begin().admit().await));
        hold = next;
    }
    assert_eq!(given_up(&slot).len(), 3);
}

// --- dropped, or a panic ---

#[tokio::test]
async fn a_connect_dropped_at_any_step_lets_the_next_one_in() {
    let slot = slot();
    drop(slot.begin());
    drop(open(&slot).await);
    assert!(given_up(&slot).is_empty(), "it had nothing yet");
    drop(open(&slot).await);

    let handshake = handshaking(&slot, "a").await;
    let client = Arc::downgrade(&handshake.client);
    drop(handshake);
    assert_eq!(given_up(&slot), [("a", GivenUp::Dropped)]);
    assert!(client.upgrade().is_none(), "the slot kept its client");
    assert!(disconnect(&slot).is_empty());
    assert!(!slot.closed());
    drop(open(&slot).await);
}

#[tokio::test]
async fn a_dropped_connect_leaves_the_next_one_alone() {
    let slot = slot();
    let (opening, handshake);
    opening = open(&slot).await;
    let _ = disconnect(&slot);
    handshake = handshaking(&slot, "b").await;
    drop(opening);
    assert_eq!(slot.phase(), Phase::Handshaking);
    let _ = disconnect(&slot);
    let next = open(&slot).await;
    drop(handshake);
    assert_eq!(slot.phase(), Phase::Opening);
    assert!(given_up(&slot).is_empty());
    drop(next);
}

#[tokio::test]
async fn a_dropped_wait_on_a_reconnect_leaves_nothing() {
    let slot = slot();
    let opening = open(&slot).await;
    let delivered = opening.delivered();
    stored(settle(opening.handshake(client(), shake("a")).unwrap(), Ok(())));
    delivered.observe(&lost());
    let mut joining = Box::pin(slot.begin().admit_waiting(|_| std::future::pending()));
    poll_fn(|cx| {
        assert!(joining.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    drop(joining);
    assert_eq!(slot.phase(), Phase::Idle);
    assert_eq!(stored_name(&slot), Some("a"));
}

#[tokio::test]
async fn a_panic_in_a_handshake_lets_the_next_connect_in() {
    let slot = slot();
    let handshake = handshaking(&slot, "a").await;
    let panicked = catch_unwind(AssertUnwindSafe(move || {
        let _handshake = handshake;
        panic!("while connecting");
    }));
    assert!(panicked.is_err());
    assert_eq!(given_up(&slot), [("a", GivenUp::Dropped)]);
    drop(open(&slot).await);
}

#[tokio::test]
async fn a_panic_while_storing_keeps_the_stored_connection() {
    let slot = slot();
    let first = client();
    let handshake = open(&slot).await.handshake(Arc::clone(&first), shake("a")).unwrap();
    stored(settle(handshake, Ok(())));
    first.force_close().await.unwrap();

    let handshake = handshaking(&slot, "b").await;
    let panicked = catch_unwind(AssertUnwindSafe(|| {
        let _ = handshake.settle(Ok(()), |_, _, _| panic!("while storing"), |_| ());
    }));
    assert!(panicked.is_err());
    assert_eq!(stored_name(&slot), Some("a"));
    stored(settle(handshaking(&slot, "c").await, Ok(())));
    assert_eq!(stored_name(&slot), Some("c"));
}

// --- the rest ---

#[tokio::test]
async fn publish_runs_until_a_later_connect_is_let_in() {
    let slot = slot();
    let set = RefCell::new(Vec::new());
    let first = open(&slot).await;
    first.publish(|| set.borrow_mut().push("first"));
    let _ = disconnect(&slot);
    // Aborted, and still the last one.
    first.publish(|| set.borrow_mut().push("first, aborted"));
    let second = open(&slot).await;
    second.publish(|| set.borrow_mut().push("second"));
    first.publish(|| set.borrow_mut().push("first, late"));
    drop(second);
    first.publish(|| set.borrow_mut().push("first, later"));
    assert_eq!(set.into_inner(), ["first", "first, aborted", "second"]);
}

#[tokio::test]
async fn if_closed_runs_until_a_later_connect_is_let_in() {
    let slot = slot();
    let ran = |slot: &Slot| {
        let ran = Cell::new(false);
        slot.if_closed(|| ran.set(true));
        ran.get()
    };
    assert!(!ran(&slot), "never connected");
    let attempt = slot.begin();
    let _ = disconnect(&slot);
    assert!(is_2010(&attempt.admit().await));
    assert!(ran(&slot));
    let handshake = handshaking(&slot, "a").await;
    assert!(slot.closed() && !ran(&slot), "a later connect is under way");
    stored(settle(handshake, Ok(())));
    assert!(!ran(&slot));
}

#[tokio::test]
async fn a_weak_slot_does_not_keep_the_connection() {
    let slot = slot();
    let client = client();
    let handshake = open(&slot).await.handshake(Arc::clone(&client), shake("a")).unwrap();
    stored(settle(handshake, Ok(())));
    let weak = slot.downgrade();
    assert_eq!(stored_name(&weak.upgrade().unwrap()), Some("a"));
    drop(slot);
    assert!(weak.upgrade().is_none());
    assert_eq!(Arc::strong_count(&client), 1);
}

// --- admit, on the client's own wait_connected() ---

/// Store `client` as `name`, handed over as up; the record of what was
/// delivered of it.
async fn store(slot: &Slot, client: &Arc<WebSocketClient>, name: &'static str) -> Delivered {
    let opening = open(slot).await;
    let delivered = opening.delivered();
    stored(settle(opening.handshake(Arc::clone(client), shake(name)).unwrap(), Ok(())));
    assert!(delivered.is_authenticated());
    delivered
}

#[tokio::test]
async fn admit_opens_in_place_of_a_client_with_no_reconnect_under_way() {
    // Never connected: `wait_connected()` ends in `ConnectionError`.
    let slot = slot();
    store(&slot, &client(), "a").await.observe(&lost());
    let result = slot.begin().admit().await;
    assert!(matches!(result, Ok(Admission::Open(_))));
}

#[tokio::test]
async fn admit_opens_in_place_of_a_closed_client() {
    let slot = slot();
    let closed = client();
    store(&slot, &closed, "a").await;
    closed.force_close().await.unwrap();
    assert!(closed.is_closed_sync());
    let result = slot.begin().admit().await;
    assert!(matches!(result, Ok(Admission::Open(_))));
}

/// `admit()` included.
#[test]
fn a_connect_can_move_between_threads() {
    fn assert_send<T: Send>(_: &T) {}
    let slot = slot();
    assert_send(&slot);
    assert_send(&slot.begin().admit());
    fn steps<T: Send>() {}
    steps::<Opening<Owner>>();
    steps::<Handshake<Owner>>();
    steps::<Settled<Owner>>();
}
