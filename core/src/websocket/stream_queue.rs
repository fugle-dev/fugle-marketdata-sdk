//! The client's ordered stream of messages and connection events (#46, #68).
//!
//! Runtime-free: a `Mutex<VecDeque<StreamItem>>` read through a `Condvar` by
//! blocking consumers ([`StreamReceiver`](crate::websocket::StreamReceiver))
//! and through a stored [`Waker`] by async ones
//! ([`ConnectionStream`](crate::websocket::ConnectionStream)). Everything the
//! client reports goes through one [`StreamSender`], so the order items are
//! queued in is the order they are delivered in.
//!
//! Messages and events have separate capacities: messages are bounded by
//! `message_buffer` under [`MessageOverflow::DropNewest`] and
//! [`MessageOverflow::DropOldest`], events by `event_buffer`. A full message
//! allowance never costs an event, and a full event allowance never costs
//! one that changes what the consumer knows about the connection
//! ([`always_queued`], #406). Each message is queued with the time it
//! arrived, for `message_max_age`.
//!
//! Per connection, the lock also guards:
//! - the window in which messages are accepted: opened together with
//!   `Authenticated`, closed together with `Disconnected`, so no message of a
//!   connection is delivered before its `Authenticated` or after its
//!   `Disconnected`;
//! - the claim on reporting that connection's `Disconnected` (#41), and
//!   whether the client's close has been reported: one final event per
//!   disconnect, even when `disconnect()` stops a reconnect (#98), and
//!   nothing after it from the reconnect loop (#145) or from the connection
//!   that failed (#159);
//! - the drop bookkeeping behind `MessagesDropped`;
//! - when an automatic reconnect last restored the connection, behind the
//!   reconnect-conflict warning (#226), and the client's
//!   [`ReconnectConflictHandle`].
//!
//! [`MessageOverflow::DropNewest`]: crate::websocket::MessageOverflow::DropNewest
//! [`MessageOverflow::DropOldest`]: crate::websocket::MessageOverflow::DropOldest

use crate::metrics_compat::DropCounter;
use crate::models::WebSocketMessage;
use crate::websocket::report_throttle::ReportThrottle;
#[cfg(test)]
use crate::websocket::report_throttle::REPORT_INTERVAL;
use crate::websocket::stream::StreamItem;
use crate::websocket::{
    ConnectionConfig, ConnectionEvent, ConnectionState, DisconnectIntent, MessageOverflow,
};
use std::collections::VecDeque;
use std::sync::mpsc::{RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

/// The `Closed` reason recorded by [`StreamSender::reconnect_failed`] when
/// the reconnect loop ran out of attempts.
pub(crate) const MAX_ATTEMPTS_REASON: &str = "Max reconnection attempts reached";

/// The `Closed` reason recorded by [`StreamSender::reconnect_failed`] when
/// a reconnect attempt's credentials were rejected (#201): the server's
/// rejection message, so the state names why the loop stopped.
pub(crate) fn rejected_reason(message: &str) -> String {
    format!("Credentials rejected: {message}")
}

/// The frame that decided an auth handshake, as the server sent it: the last
/// of the handshake's `frames` (#304). Every handshake reader
/// (`owner_thread::do_auth_handshake`, `reconnect::await_auth_response`)
/// pushes the frame it classified and returns at once on a verdict, so the
/// deciding frame is always last. A frame built without `raw` (through
/// `Deserialize`) is serialized again; no frame gives an empty string.
fn auth_frame(frames: &[WebSocketMessage]) -> String {
    match frames.last() {
        Some(frame) if !frame.raw.is_empty() => frame.raw.clone(),
        Some(frame) => serde_json::to_string(frame).unwrap_or_default(),
        None => String::new(),
    }
}

/// How soon after an automatic reconnect a caller's close, and how soon
/// after that close a caller's `connect()`, are taken for code that
/// reconnects on its own as well, and warned about (#226, #242). Such code
/// closes the connection the reconnect restored a few seconds later and
/// opens a new one straight away; a close with no `connect()` after it is
/// just the end of the program.
pub(crate) const RECONNECT_CONFLICT_WINDOW: Duration = Duration::from_secs(30);

/// What the reconnect-conflict warning (#226, #242) remembers across
/// connections: a caller's close soon after an automatic reconnect, waiting
/// for a `connect()`, and whether the warning has been given.
///
/// Every client starts with its own, from
/// [`reconnect_conflict_handle`](crate::aio::WebSocketClient::reconnect_conflict_handle).
/// Code that builds a new client for each connection — the Python, Node and
/// UniFFI bindings do — hands the same handle to each with
/// [`use_reconnect_conflict_handle`](crate::aio::WebSocketClient::use_reconnect_conflict_handle)
/// before its `connect()`, so a close on one client and the `connect()` of
/// the next are seen together, and the warning is given once for all of
/// them. Cheap to clone; every clone is the same record.
#[doc(hidden)]
#[derive(Clone, Default)]
pub struct ReconnectConflictHandle {
    inner: Arc<Mutex<ConflictRecord>>,
}

#[derive(Default)]
struct ConflictRecord {
    /// A caller's close of a connection the reconnect loop authenticated
    /// `elapsed` before it; when it happened.
    closed: Option<(Duration, Instant)>,
    /// The warning has been queued.
    warned: bool,
}

impl ReconnectConflictHandle {
    fn lock(&self) -> MutexGuard<'_, ConflictRecord> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl std::fmt::Debug for ReconnectConflictHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let record = self.lock();
        f.debug_struct("ReconnectConflictHandle")
            .field("closed_after_reconnect", &record.closed.map(|(elapsed, _)| elapsed))
            .field("warned", &record.warned)
            .finish()
    }
}

/// An item as queued. A message keeps the time it was queued, for
/// `message_max_age`; an event, the connection it was queued on
/// ([`State::connection`]), so a drop is only added to a `MessagesDropped`
/// of the connection counting it. Consumers get the [`StreamItem`] without
/// either.
enum Queued {
    Message(WebSocketMessage, Instant),
    Event(ConnectionEvent, u64),
}

impl Queued {
    fn into_item(self) -> StreamItem {
        match self {
            Self::Message(message, _) => StreamItem::Message(message),
            Self::Event(event, _) => StreamItem::Event(event),
        }
    }
}

struct State {
    items: VecDeque<Queued>,
    /// Messages currently in `items`.
    messages: usize,
    /// Events currently in `items`; above the event allowance by the
    /// [`always_queued`] ones queued while it was full.
    events: usize,
    senders: usize,
    receiver_alive: bool,
    waker: Option<Waker>,
    /// Messages are accepted: the current connection has authenticated and
    /// has not been reported closed.
    open: bool,
    /// The current connection's `Disconnected` has been reported (#41).
    disconnect_claimed: bool,
    /// The client's close has been reported: a `Disconnected` with
    /// `will_reconnect: false` or a `ReconnectFailed` is queued (#98), or the
    /// client was dropped. Never unset: nothing is queued from then on (#145,
    /// #159), and the stream ends once what was queued has been read (#441).
    close_reported: bool,
    /// When the reconnect loop authenticated the current connection; `None`
    /// once a caller's `connect()` has authenticated one since.
    reconnected_at: Option<Instant>,
    /// The reconnect-conflict record, possibly shared with other clients.
    /// Locked only inside this lock.
    conflict: ReconnectConflictHandle,
    /// Message drops not covered by a `MessagesDropped` yet, and when the
    /// last one was queued on the current connection.
    drop_reports: ReportThrottle,
    /// The current connection attempt, counted by `start_connection`: the
    /// drop count restarts with each.
    connection: u64,
    /// Inside the lock: a bare `DropCounter` (it may hold a `metrics`
    /// handle) would make the public receivers `!RefUnwindSafe`.
    messages_dropped: DropCounter,
    events_dropped: DropCounter,
}

impl State {
    /// Nothing will be queued any more: the stream ends once it is empty.
    fn ended(&self) -> bool {
        self.close_reported || self.senders == 0
    }
}

struct Shared {
    state: Mutex<State>,
    available: Condvar,
    /// `None` means unbounded.
    message_capacity: Option<usize>,
    /// What a message arriving at a full queue does.
    overflow: MessageOverflow,
    /// Queued messages older than this are dropped when a message arrives.
    max_age: Option<Duration>,
    event_capacity: usize,
}

impl Shared {
    /// Every critical section leaves the state consistent, so a poisoned
    /// lock still yields a usable value.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Create the stream for a client built from `config`.
pub(crate) fn stream(
    config: &ConnectionConfig,
    messages_dropped: DropCounter,
    events_dropped: DropCounter,
) -> (StreamSender, QueueReceiver) {
    let shared = Arc::new(Shared {
        state: Mutex::new(State {
            items: VecDeque::new(),
            messages: 0,
            events: 0,
            senders: 1,
            receiver_alive: true,
            waker: None,
            open: false,
            disconnect_claimed: false,
            close_reported: false,
            reconnected_at: None,
            conflict: ReconnectConflictHandle::default(),
            drop_reports: ReportThrottle::new(),
            connection: 0,
            messages_dropped,
            events_dropped,
        }),
        available: Condvar::new(),
        message_capacity: config.message_capacity(),
        overflow: config.message_overflow,
        max_age: config.message_max_age,
        event_capacity: config.event_buffer,
    });
    (
        StreamSender {
            shared: Arc::clone(&shared),
        },
        QueueReceiver { shared },
    )
}

/// What a push did besides queueing, reported after the lock is released.
#[derive(Default)]
struct Outcome {
    queued: bool,
    dropped_event: Option<ConnectionEvent>,
    report: Option<(u64, u64)>,
    /// Messages taken out of the queue to make room or for their age,
    /// released outside the lock: the first, which is all `DropOldest`
    /// takes per push, without allocating; any more (several too old at
    /// once) in `more_evicted`.
    evicted: Option<Queued>,
    more_evicted: Vec<Queued>,
}

impl Outcome {
    fn evicted(&mut self, item: Queued) {
        match self.evicted {
            None => self.evicted = Some(item),
            Some(_) => self.more_evicted.push(item),
        }
    }
}

/// Whether `event` is queued even when the event allowance is full (#406).
/// A consumer keeps its connection state from these: without an
/// `Authenticated` it would hold back the connection's messages, and
/// without the last `Disconnected` or `ReconnectFailed` it would wait
/// forever. A connection queues a few at most, each attempt after a backoff,
/// so they cannot pile up quickly.
fn always_queued(event: &ConnectionEvent) -> bool {
    matches!(
        event,
        ConnectionEvent::Authenticated { .. }
            | ConnectionEvent::Unauthenticated { .. }
            | ConnectionEvent::Disconnected { .. }
            | ConnectionEvent::ReconnectFailed { .. }
    )
}

/// A connection's `Disconnected`, before it is queued.
struct Disconnect {
    code: Option<u16>,
    reason: String,
    intent: DisconnectIntent,
    will_reconnect: bool,
}

impl Disconnect {
    /// The state a consumer handling the event reads (#86); see
    /// [`StreamSender::connection_lost`].
    fn state(&self) -> ConnectionState {
        if self.will_reconnect {
            ConnectionState::Disconnected
        } else {
            ConnectionState::Closed {
                code: self.code,
                reason: self.reason.clone(),
                intent: self.intent,
            }
        }
    }

    fn event(self) -> ConnectionEvent {
        ConnectionEvent::Disconnected {
            code: self.code,
            reason: self.reason,
            intent: self.intent,
            will_reconnect: self.will_reconnect,
        }
    }
}

/// Producer end, shared by everything that reports on a client. Cloneable;
/// the stream reports closed once the client's close has been reported, or
/// every clone is dropped, and the remaining items have been read.
pub(crate) struct StreamSender {
    shared: Arc<Shared>,
}

impl Clone for StreamSender {
    fn clone(&self) -> Self {
        self.shared.lock().senders += 1;
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl Drop for StreamSender {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.senders -= 1;
        if state.senders > 0 {
            return;
        }
        let waker = state.waker.take();
        drop(state);
        self.shared.available.notify_all();
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl StreamSender {
    /// Queue `event`, or drop it (counted in `events_dropped`) if the event
    /// allowance is full and it is not [`always_queued`]. Nothing is queued
    /// after the client's close.
    #[cfg_attr(not(feature = "tokio-comp"), allow(dead_code))]
    pub(crate) fn emit(&self, event: ConnectionEvent) {
        self.emit_unless_closed(event);
    }

    /// Queue a message of the open connection. Outside a connection's window
    /// it is discarded uncounted. Queued messages older than
    /// `message_max_age` are dropped first; then, while the message
    /// allowance is full, the new message is dropped (`DropNewest`) or the
    /// oldest queued one (`DropOldest`), counted either way (see
    /// [`push_message_locked`](Self::push_message_locked)). Queues a
    /// `MessagesDropped` right after it when one is due: the first on this
    /// connection, or [`REPORT_INTERVAL`](crate::websocket::REPORT_INTERVAL)
    /// after the previous one. Checking after successful pushes too reports
    /// the tail of a drop burst within the interval.
    pub(crate) fn push_message(&self, message: WebSocketMessage) {
        self.push_message_at(message, Instant::now());
    }

    /// [`push_message`](Self::push_message) arriving at `now`: the one
    /// reading of the clock serves the message's age and the report
    /// throttle.
    fn push_message_at(&self, message: WebSocketMessage, now: Instant) {
        let mut state = self.shared.lock();
        if !state.open {
            return;
        }
        let mut outcome = Outcome::default();
        self.push_message_locked(&mut state, message, now, &mut outcome);
        self.push_report(&mut state, now, false, &mut outcome);
        self.finish(state, outcome);
    }

    /// Start a connection attempt, before its auth handshake: the drop count
    /// restarts from zero, and the first drop report is not held back by a
    /// report on the previous connection. Until then the count of the
    /// previous connection stays readable. Messages of whatever connection
    /// came before are no longer accepted.
    pub(crate) fn start_connection(&self) {
        let mut state = self.shared.lock();
        if state.close_reported {
            return;
        }
        state.open = false;
        state.messages_dropped.reset();
        state.drop_reports.reset();
        state.connection += 1;
    }

    /// The reconnect-conflict record in use.
    pub(crate) fn reconnect_conflict_handle(&self) -> ReconnectConflictHandle {
        self.shared.lock().conflict.clone()
    }

    /// Use `handle` as the reconnect-conflict record from now on.
    pub(crate) fn use_reconnect_conflict_handle(&self, handle: ReconnectConflictHandle) {
        self.shared.lock().conflict = handle;
    }

    /// A caller's `connect()` is opening a new connection. If the last close
    /// a caller made was of a connection the reconnect loop had authenticated
    /// less than [`RECONNECT_CONFLICT_WINDOW`] before, and was itself less
    /// than that ago, queue the reconnect-conflict warning, once per record
    /// (#226, #242). Either way that close is used up.
    pub(crate) fn caller_connecting(&self) {
        let mut state = self.shared.lock();
        if state.close_reported {
            return;
        }
        let conflict = state.conflict.clone();
        let mut record = conflict.lock();
        let Some((elapsed, closed_at)) = record.closed.take() else {
            return;
        };
        if record.warned || closed_at.elapsed() >= RECONNECT_CONFLICT_WINDOW {
            return;
        }
        record.warned = true;
        drop(record);
        crate::tracing_compat::warn!(
            target: "fugle_marketdata::ws",
            elapsed_ms = elapsed.as_millis() as u64,
            "ws connect() soon after the caller closed a connection an automatic reconnect restored"
        );
        let mut outcome = Outcome::default();
        self.push_event(&mut state, ConnectionEvent::reconnect_conflict(elapsed), &mut outcome);
        self.finish(state, outcome);
    }

    /// Report the connection authenticated: queue `Authenticated`, then the
    /// frames the handshake read, and start accepting its messages. `false`
    /// if the client's close has been reported, and nothing was changed.
    pub(crate) fn authenticated(&self, data: serde_json::Value, frames: Vec<WebSocketMessage>) -> bool {
        self.unless_closed(|state, outcome| {
            state.reconnected_at = None;
            self.open_connection(state, data, frames, outcome);
        })
    }

    fn open_connection(
        &self,
        state: &mut State,
        data: serde_json::Value,
        frames: Vec<WebSocketMessage>,
        outcome: &mut Outcome,
    ) {
        state.disconnect_claimed = false;
        state.open = true;
        let frame = auth_frame(&frames);
        self.push_event(state, ConnectionEvent::Authenticated { data, frame }, outcome);
        let now = Instant::now();
        for frame in frames {
            self.push_message_locked(state, frame, now, outcome);
        }
    }

    /// Report the credentials rejected: queue `Unauthenticated`, then the
    /// frames the handshake read. The connection never opens. `false` if the
    /// client's close has been reported, and nothing was queued (#145).
    pub(crate) fn unauthenticated(
        &self,
        message: String,
        data: serde_json::Value,
        frames: Vec<WebSocketMessage>,
    ) -> bool {
        self.unless_closed(|state, outcome| {
            let frame = auth_frame(&frames);
            self.push_event(state, ConnectionEvent::Unauthenticated { message, data, frame }, outcome);
            let now = Instant::now();
            for frame in frames {
                self.push_message_locked(state, frame, now, outcome);
            }
        })
    }

    /// Report a step of connecting, by the reconnect loop or the sync
    /// client's `connect()`: set `connection` to `next` and queue `event`,
    /// unless the client's close has been reported (#145). `false` means it
    /// has: nothing was changed and the caller must stop, so the final event
    /// stays final and its `Closed` state is kept. Same lock order as
    /// [`connection_lost`](Self::connection_lost).
    pub(crate) fn connect_step(
        &self,
        connection: &RwLock<ConnectionState>,
        next: ConnectionState,
        event: Option<ConnectionEvent>,
    ) -> bool {
        self.unless_closed(|state, outcome| {
            // Writers only assign, so a poisoned lock holds a whole value.
            *connection.write().unwrap_or_else(PoisonError::into_inner) = next;
            if let Some(event) = event {
                self.push_event(state, event, outcome);
            }
        })
    }

    /// Queue `event` unless the client's close has been reported: an
    /// `Error` of a reconnect attempt or a subscription replay (#145), or of
    /// a frame the closed connection still delivered (#159), is not reported
    /// after the final event. `false` if it was not queued.
    pub(crate) fn emit_unless_closed(&self, event: ConnectionEvent) -> bool {
        self.unless_closed(|state, outcome| self.push_event(state, event, outcome))
    }

    /// [`authenticated`](Self::authenticated) for the reconnect loop, with
    /// `connection` set to `Connected` first, unless the client's close has
    /// been reported (#145): a stopped reconnect never reopens. `false`
    /// means it has, and nothing was changed.
    pub(crate) fn reconnect_authenticated(
        &self,
        connection: &RwLock<ConnectionState>,
        data: serde_json::Value,
        frames: Vec<WebSocketMessage>,
    ) -> bool {
        self.unless_closed(|state, outcome| {
            // Writers only assign, so a poisoned lock holds a whole value.
            *connection.write().unwrap_or_else(PoisonError::into_inner) =
                ConnectionState::Connected;
            state.reconnected_at = Some(Instant::now());
            self.open_connection(state, data, frames, outcome);
        })
    }

    /// Run `report` under the lock unless the client's close has been
    /// reported; `false` if it has.
    fn unless_closed(&self, report: impl FnOnce(&mut State, &mut Outcome)) -> bool {
        let mut state = self.shared.lock();
        if state.close_reported {
            return false;
        }
        let mut outcome = Outcome::default();
        report(&mut state, &mut outcome);
        self.finish(state, outcome);
        true
    }

    /// Queue the current connection's `Disconnected`, unless it has one
    /// already. Drops not reported yet are reported first, and the
    /// connection stops accepting messages, all under one lock.
    #[cfg(test)]
    pub(crate) fn emit_disconnected(
        &self,
        code: Option<u16>,
        reason: String,
        intent: DisconnectIntent,
        will_reconnect: bool,
    ) {
        let mut state = self.shared.lock();
        if state.disconnect_claimed {
            return;
        }
        let mut outcome = Outcome::default();
        let disconnect = Disconnect { code, reason, intent, will_reconnect };
        self.push_disconnected(&mut state, disconnect, &mut outcome);
        self.finish(state, outcome);
    }

    /// Queue the `Disconnected` of a connection lost without the caller
    /// asking, unless it has one already. Under the same claim, and before
    /// the event is queued, `connection` is set to what the event reports: a
    /// consumer handling the `Disconnected` reads a matching state (#86).
    /// That is [`ConnectionState::Disconnected`] if the client reconnects next
    /// (its reconnect loop moves on to `Reconnecting`), otherwise `Closed`
    /// with the event's code, reason and intent.
    ///
    /// Takes `connection`'s write lock inside the stream's lock: nothing may
    /// call into the stream while holding `connection`'s lock.
    pub(crate) fn connection_lost(
        &self,
        connection: &RwLock<ConnectionState>,
        code: Option<u16>,
        reason: String,
        intent: DisconnectIntent,
        will_reconnect: bool,
    ) {
        let mut state = self.shared.lock();
        let mut outcome = Outcome::default();
        let disconnect = Disconnect { code, reason, intent, will_reconnect };
        self.lose_connection(&mut state, connection, disconnect, &mut outcome);
        self.finish(state, outcome);
    }

    /// [`connection_lost`](Self::connection_lost) for a connection that
    /// failed: queue `event`, its `Error` or `HeartbeatTimeout`, then its
    /// `Disconnected` with [`DisconnectIntent::Network`] and no code, under
    /// one lock, unless the client's close has been reported (#159). `false`
    /// means it has: `disconnect()` / `force_close()` reported the close
    /// between the caller reading its stop flag and this, and nothing was
    /// queued, so the final event stays final.
    ///
    /// Same lock order as [`connection_lost`](Self::connection_lost).
    pub(crate) fn connection_failed(
        &self,
        connection: &RwLock<ConnectionState>,
        event: ConnectionEvent,
        reason: String,
        will_reconnect: bool,
    ) -> bool {
        self.unless_closed(|state, outcome| {
            self.push_event(state, event, outcome);
            // Past the gate, the claim below is free: the flags only differ
            // (`disconnect_claimed` set, `close_reported` unset) after a
            // `Disconnected { will_reconnect: true }`, which only the
            // connection's own reader queues, and it returns right after
            // instead of reporting a failure of the same connection. Every
            // other report leaves them equal: `client_closed` sets both,
            // `reconnect_failed` sets `close_reported` after that
            // `Disconnected` took the claim, and `open_connection`, which
            // clears the claim, runs only while `close_reported` is unset.
            // Were the claim taken anyway, `event` would be queued and
            // the `Disconnected` skipped, as before #159: not after a final
            // event, since that would have set `close_reported`.
            let disconnect = Disconnect {
                code: None,
                reason,
                intent: DisconnectIntent::Network,
                will_reconnect,
            };
            self.lose_connection(state, connection, disconnect, outcome);
        })
    }

    /// Close the client on the caller's request (`disconnect()`,
    /// `force_close()`): set `connection` to `Closed` with
    /// [`DisconnectIntent::Client`] and queue the matching `Disconnected`
    /// with `will_reconnect: false`, unless the client's close has been
    /// reported already (#93). Then that report stands:
    /// - a `Closed` state it recorded is left as it is, so the state keeps
    ///   agreeing with the event;
    /// - any other state is set to `Closed` without a further event.
    ///
    /// A connection lost with `will_reconnect: true` has not reported the
    /// client's close: stopping its reconnect queues the final
    /// `Disconnected` here, so the stream itself says no reconnect follows
    /// (#98).
    ///
    /// Closing an open connection that the reconnect loop authenticated less
    /// than [`RECONNECT_CONFLICT_WINDOW`] ago is recorded for the
    /// reconnect-conflict warning, which the next
    /// [`caller_connecting`](Self::caller_connecting) gives (#226, #242).
    ///
    /// Same lock order as [`connection_lost`](Self::connection_lost).
    pub(crate) fn client_closed(
        &self,
        connection: &RwLock<ConnectionState>,
        code: u16,
        reason: String,
    ) {
        let mut state = self.shared.lock();
        {
            // Writers only assign, so a poisoned lock holds a whole value.
            let mut current = connection.write().unwrap_or_else(PoisonError::into_inner);
            let keep = state.close_reported && matches!(*current, ConnectionState::Closed { .. });
            if !keep {
                *current = ConnectionState::Closed {
                    code: Some(code),
                    reason: reason.clone(),
                    intent: DisconnectIntent::Client,
                };
            }
        }
        let mut outcome = Outcome::default();
        if !state.close_reported {
            let elapsed = state.reconnected_at.map(|at| at.elapsed());
            let conflict = elapsed.filter(|elapsed| state.open && *elapsed < RECONNECT_CONFLICT_WINDOW);
            state.conflict.lock().closed = conflict.map(|elapsed| (elapsed, Instant::now()));
            let disconnect = Disconnect {
                code: Some(code),
                reason,
                intent: DisconnectIntent::Client,
                will_reconnect: false,
            };
            self.push_disconnected(&mut state, disconnect, &mut outcome);
        }
        self.finish(state, outcome);
    }

    /// Report the reconnect loop giving up after `attempts`: set
    /// `connection` to `Closed` with `code`, the close that started the
    /// loop, `reason` and `intent` — [`DisconnectIntent::Network`] and
    /// [`MAX_ATTEMPTS_REASON`] when the attempts ran out,
    /// [`DisconnectIntent::Server`] and [`rejected_reason`] when the server
    /// rejected an attempt's credentials (#201) — then queue
    /// `ReconnectFailed`, unless the client's close has been reported
    /// already (a `disconnect()` got there first). Same lock order as
    /// [`connection_lost`](Self::connection_lost).
    pub(crate) fn reconnect_failed(
        &self,
        connection: &RwLock<ConnectionState>,
        code: Option<u16>,
        attempts: u32,
        reason: String,
        intent: DisconnectIntent,
    ) {
        let mut state = self.shared.lock();
        if state.close_reported {
            return;
        }
        state.close_reported = true;
        // Writers only assign, so a poisoned lock holds a whole value.
        *connection.write().unwrap_or_else(PoisonError::into_inner) =
            ConnectionState::Closed { code, reason, intent };
        let mut outcome = Outcome::default();
        self.push_event(&mut state, ConnectionEvent::ReconnectFailed { attempts }, &mut outcome);
        self.finish(state, outcome);
    }

    /// End the stream of a client that is being dropped: nothing is queued
    /// from here on, and it ends once what was queued has been read (#441).
    /// No `Disconnected` is added, as the sync client adds none when dropped.
    ///
    /// `connection` is set to `Closed` like `force_close()` does, unless it
    /// is already or no connection was up or being reconnected: a client
    /// whose `connect()` failed stays `Disconnected`, and one whose
    /// `connect()` was cancelled becomes it. `running` is whether the client
    /// had a dispatch task, or was being closed; that task changes neither
    /// the state nor the stream afterwards. Same lock order as
    /// [`connection_lost`](Self::connection_lost).
    #[cfg(feature = "tokio-comp")]
    pub(crate) fn client_dropped(&self, connection: &RwLock<ConnectionState>, running: bool) {
        let mut state = self.shared.lock();
        {
            // Writers only assign, so a poisoned lock holds a whole value.
            let mut current = connection.write().unwrap_or_else(PoisonError::into_inner);
            match *current {
                ConnectionState::Closed { .. } => {}
                ConnectionState::Disconnected
                | ConnectionState::Connecting
                | ConnectionState::Authenticating
                    if !running =>
                {
                    *current = ConnectionState::Disconnected;
                }
                _ => {
                    *current = ConnectionState::Closed {
                        code: Some(1006),
                        reason: "Client dropped".to_string(),
                        intent: DisconnectIntent::Client,
                    };
                }
            }
        }
        state.close_reported = true;
        // A connection lost at this moment reports nothing more either.
        state.disconnect_claimed = true;
        state.open = false;
        let waker = state.waker.take();
        drop(state);
        self.shared.available.notify_all();
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// Under `state`: claim the connection's `Disconnected`, set
    /// `connection` to what it reports, and queue it, unless it is claimed
    /// already (see [`connection_lost`](Self::connection_lost)).
    fn lose_connection(
        &self,
        state: &mut State,
        connection: &RwLock<ConnectionState>,
        disconnect: Disconnect,
        outcome: &mut Outcome,
    ) {
        if state.disconnect_claimed {
            return;
        }
        // Writers only assign, so a poisoned lock holds a whole value.
        *connection.write().unwrap_or_else(PoisonError::into_inner) = disconnect.state();
        self.push_disconnected(state, disconnect, outcome);
    }

    /// Claim the connection's `Disconnected` and queue it under `state`.
    /// The caller has checked the claim is free, or, for the final event of
    /// a stopped reconnect, that the client's close is unreported.
    fn push_disconnected(&self, state: &mut State, disconnect: Disconnect, outcome: &mut Outcome) {
        state.disconnect_claimed = true;
        state.close_reported |= !disconnect.will_reconnect;
        state.open = false;
        self.push_report(state, Instant::now(), true, outcome);
        self.push_event(state, disconnect.event(), outcome);
    }

    fn push_event(&self, state: &mut State, event: ConnectionEvent, outcome: &mut Outcome) {
        if !state.receiver_alive {
            return;
        }
        if state.events >= self.shared.event_capacity && !always_queued(&event) {
            state.events_dropped.bump();
            outcome.dropped_event = Some(event);
            return;
        }
        state.events += 1;
        state.items.push_back(Queued::Event(event, state.connection));
        outcome.queued = true;
    }

    /// Queue `message`, arriving at `now`, under `state`:
    /// 1. while the first queued message has waited longer than
    ///    `message_max_age`, drop it;
    /// 2. if the message allowance is still full, drop `message`
    ///    (`DropNewest`), or the first queued message (`DropOldest`) to make
    ///    room for it.
    ///
    /// Events are never dropped here. A queued message dropped is reported
    /// where it was (see [`evict`](Self::evict)); a new message dropped is
    /// counted for the next report due.
    fn push_message_locked(
        &self,
        state: &mut State,
        message: WebSocketMessage,
        now: Instant,
        outcome: &mut Outcome,
    ) {
        if !state.receiver_alive {
            return;
        }
        if let Some(max_age) = self.shared.max_age {
            self.evict_expired(state, now, max_age, outcome);
        }
        let full = self
            .shared
            .message_capacity
            .is_some_and(|capacity| state.messages >= capacity);
        if full {
            let oldest = match self.shared.overflow {
                MessageOverflow::DropOldest => first_message(&state.items, 0),
                _ => None,
            };
            let Some(index) = oldest else {
                state.drop_reports.count();
                state.messages_dropped.bump();
                return;
            };
            self.evict(state, index, now, outcome);
        }
        state.messages += 1;
        state.items.push_back(Queued::Message(message, now));
        outcome.queued = true;
    }

    /// Drop queued messages, oldest first, while they have waited longer
    /// than `max_age` at `now`.
    fn evict_expired(&self, state: &mut State, now: Instant, max_age: Duration, outcome: &mut Outcome) {
        let mut from = 0;
        while let Some(index) = first_message(&state.items, from) {
            let Queued::Message(_, queued_at) = &state.items[index] else {
                unreachable!("first_message finds messages");
            };
            if now.saturating_duration_since(*queued_at) <= max_age {
                return;
            }
            from = self.evict(state, index, now, outcome);
        }
    }

    /// Drop the queued message at `index`, counted, and report it in its
    /// place, so the consumer learns of it when it reaches that point:
    /// - right after a `MessagesDropped` of the current connection, the drop
    ///   is added to that report, even when another report would be due (a
    ///   report of an earlier connection counts that connection's drops, so
    ///   it is left as it is);
    /// - otherwise, if a report is due, a `MessagesDropped` for the drops
    ///   not reported yet takes the message's place (unless the event
    ///   allowance is full, which loses it like any event);
    /// - otherwise the drop is counted for the next report due.
    ///
    /// Returns where the next queued message can be looked for.
    fn evict(&self, state: &mut State, index: usize, now: Instant, outcome: &mut Outcome) -> usize {
        state.messages -= 1;
        state.messages_dropped.bump();
        let total = state.messages_dropped.load();
        let connection = state.connection;
        let previous = index.checked_sub(1).and_then(|i| state.items.get_mut(i));
        if let Some(Queued::Event(ConnectionEvent::MessagesDropped { dropped, total: reported }, of)) = previous {
            if *of == connection {
                *dropped += 1;
                *reported = total;
                outcome.evicted(state.items.remove(index).expect("index is in the queue"));
                return index;
            }
        }
        state.drop_reports.count();
        let Some(dropped) = state.drop_reports.take_due(now, false) else {
            outcome.evicted(state.items.remove(index).expect("index is in the queue"));
            return index;
        };
        outcome.report = Some((dropped, total));
        let report = ConnectionEvent::MessagesDropped { dropped, total };
        if state.events >= self.shared.event_capacity {
            state.events_dropped.bump();
            outcome.dropped_event = Some(report);
            outcome.evicted(state.items.remove(index).expect("index is in the queue"));
            return index;
        }
        state.events += 1;
        let report = Queued::Event(report, connection);
        outcome.evicted(std::mem::replace(&mut state.items[index], report));
        index + 1
    }

    /// Queue a `MessagesDropped` for the unreported drops if one is due at
    /// `now` (`force`: regardless of the throttle).
    fn push_report(&self, state: &mut State, now: Instant, force: bool, outcome: &mut Outcome) {
        let Some(dropped) = state.drop_reports.take_due(now, force) else {
            return;
        };
        let total = state.messages_dropped.load();
        outcome.report = Some((dropped, total));
        self.push_event(state, ConnectionEvent::MessagesDropped { dropped, total }, outcome);
    }

    /// Release the lock, wake the consumer if anything was queued, and log.
    fn finish(&self, mut state: MutexGuard<'_, State>, outcome: Outcome) {
        let waker = if outcome.queued {
            state.waker.take()
        } else {
            None
        };
        drop(state);
        drop(outcome.evicted);
        drop(outcome.more_evicted);
        if outcome.queued {
            self.shared.available.notify_all();
            if let Some(waker) = waker {
                waker.wake();
            }
        }
        if let Some((_dropped, _total)) = outcome.report {
            crate::tracing_compat::warn!(
                target: "fugle_marketdata::ws",
                dropped = _dropped,
                dropped_total = _total,
                overflow = ?self.shared.overflow,
                max_age = ?self.shared.max_age,
                "consumer falling behind; dropping messages"
            );
        }
        if let Some(_event) = outcome.dropped_event {
            crate::tracing_compat::warn!(
                target: "fugle_marketdata::ws",
                dropped = ?_event,
                "event allowance saturated; consumer is likely stuck"
            );
        }
    }
}

/// Where the first message at or after `from` is in `items`.
fn first_message(items: &VecDeque<Queued>, from: usize) -> Option<usize> {
    items
        .iter()
        .skip(from)
        .position(|item| matches!(item, Queued::Message(..)))
        .map(|offset| from + offset)
}

/// Consumer end. Every method takes `&self`, so it can be shared between
/// threads; each item is delivered to exactly one caller.
pub(crate) struct QueueReceiver {
    shared: Arc<Shared>,
}

impl Drop for QueueReceiver {
    fn drop(&mut self) {
        let mut state = self.shared.lock();
        state.receiver_alive = false;
        state.waker = None;
        state.messages = 0;
        state.events = 0;
        let items = std::mem::take(&mut state.items);
        drop(state);
        drop(items);
    }
}

impl QueueReceiver {
    fn pop(state: &mut State) -> Option<StreamItem> {
        let item = state.items.pop_front()?;
        match item {
            Queued::Message(..) => state.messages -= 1,
            Queued::Event(..) => state.events -= 1,
        }
        Some(item.into_item())
    }

    /// Next item without waiting.
    pub(crate) fn try_recv(&self) -> Result<StreamItem, TryRecvError> {
        let mut state = self.shared.lock();
        match Self::pop(&mut state) {
            Some(item) => Ok(item),
            None if state.ended() => Err(TryRecvError::Disconnected),
            None => Err(TryRecvError::Empty),
        }
    }

    /// Next item, waiting for one. `None` once the stream is closed and empty.
    pub(crate) fn recv(&self) -> Option<StreamItem> {
        let mut state = self.shared.lock();
        loop {
            if let Some(item) = Self::pop(&mut state) {
                return Some(item);
            }
            if state.ended() {
                return None;
            }
            state = self
                .shared
                .available
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Next item, waiting at most `timeout` for one.
    pub(crate) fn recv_timeout(&self, timeout: Duration) -> Result<StreamItem, RecvTimeoutError> {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.lock();
        loop {
            if let Some(item) = Self::pop(&mut state) {
                return Ok(item);
            }
            if state.ended() {
                return Err(RecvTimeoutError::Disconnected);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(RecvTimeoutError::Timeout);
            }
            state = self
                .shared
                .available
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// Poll for the next item; `Ready(None)` once closed and empty. Only the
    /// most recent task to poll is woken.
    pub(crate) fn poll_recv(&self, cx: &mut Context<'_>) -> Poll<Option<StreamItem>> {
        let mut state = self.shared.lock();
        if let Some(item) = Self::pop(&mut state) {
            return Poll::Ready(Some(item));
        }
        if state.ended() {
            return Poll::Ready(None);
        }
        match &state.waker {
            Some(waker) if waker.will_wake(cx.waker()) => {}
            _ => state.waker = Some(cx.waker().clone()),
        }
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AuthRequest;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Wake;
    use std::thread;

    fn counter(name: &'static str) -> DropCounter {
        DropCounter::new(name, "localhost", "test")
    }

    struct Fixture {
        tx: StreamSender,
        rx: QueueReceiver,
        messages_dropped: DropCounter,
        events_dropped: DropCounter,
    }

    fn fixture(message_buffer: usize, event_buffer: usize) -> Fixture {
        let config = ConnectionConfig::builder("ws://localhost", AuthRequest::with_api_key("k"))
            .message_buffer(message_buffer)
            .event_buffer(event_buffer)
            .build();
        let messages_dropped = counter("test_messages_dropped");
        let events_dropped = counter("test_events_dropped");
        let (tx, rx) = stream(&config, messages_dropped.clone(), events_dropped.clone());
        Fixture {
            tx,
            rx,
            messages_dropped,
            events_dropped,
        }
    }

    fn message(id: u32) -> WebSocketMessage {
        WebSocketMessage::parse(&format!(r#"{{"event":"data","id":"{id}"}}"#)).unwrap()
    }

    fn open(tx: &StreamSender) {
        tx.start_connection();
        tx.authenticated(serde_json::Value::Null, Vec::new());
    }

    /// Everything queued, as `m<id>` for messages and the event's `Debug`.
    fn drain(rx: &QueueReceiver) -> Vec<String> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .map(|item| match item {
                StreamItem::Message(m) => format!("m{}", m.id.unwrap_or_default()),
                StreamItem::Event(e) => format!("{e:?}"),
            })
            .collect()
    }

    fn closed(code: Option<u16>) -> ConnectionEvent {
        ConnectionEvent::Disconnected {
            code,
            reason: "bye".into(),
            intent: DisconnectIntent::Server,
            will_reconnect: false,
        }
    }

    struct CountingWaker(AtomicUsize);

    impl Wake for CountingWaker {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn items_come_out_in_the_order_they_were_queued() {
        let f = fixture(8, 8);
        f.tx.emit(ConnectionEvent::Connecting);
        f.tx.start_connection();
        f.tx.authenticated(serde_json::Value::Null, vec![message(0)]);
        f.tx.push_message(message(1));
        f.tx.emit_disconnected(Some(1000), "bye".into(), DisconnectIntent::Server, false);
        assert_eq!(
            drain(&f.rx),
            vec![
                "Connecting".to_string(),
                "Authenticated { data: Null, frame: \"{\\\"event\\\":\\\"data\\\",\\\"id\\\":\\\"0\\\"}\" }".into(),
                "m0".into(),
                "m1".into(),
                format!("{:?}", closed(Some(1000))),
            ]
        );
    }

    #[test]
    fn connection_lost_records_the_state_before_queuing_disconnected() {
        let f = fixture(8, 8);
        let connection = RwLock::new(ConnectionState::Connected);
        open(&f.tx);
        f.tx.connection_lost(&connection, Some(4001), "bye".into(), DisconnectIntent::Server, false);
        assert_eq!(
            *connection.read().unwrap(),
            ConnectionState::Closed {
                code: Some(4001),
                reason: "bye".into(),
                intent: DisconnectIntent::Server,
            }
        );
        assert_eq!(drain(&f.rx).last(), Some(&format!("{:?}", closed(Some(4001)))));

        // Reconnecting next: not connected, not closed either.
        let f = fixture(8, 8);
        let connection = RwLock::new(ConnectionState::Connected);
        open(&f.tx);
        f.tx.connection_lost(&connection, None, "lost".into(), DisconnectIntent::Network, true);
        assert_eq!(*connection.read().unwrap(), ConnectionState::Disconnected);
    }

    #[test]
    fn connection_lost_leaves_the_state_alone_once_disconnected_is_claimed() {
        let f = fixture(8, 8);
        open(&f.tx);
        let client_close = ConnectionState::Closed {
            code: Some(1000),
            reason: "Normal closure".into(),
            intent: DisconnectIntent::Client,
        };
        let connection = RwLock::new(client_close.clone());
        f.tx.emit_disconnected(Some(1000), "Normal closure".into(), DisconnectIntent::Client, false);
        f.tx.connection_lost(&connection, None, "lost".into(), DisconnectIntent::Network, false);
        assert_eq!(*connection.read().unwrap(), client_close);
    }

    fn client_close(code: u16, reason: &str) -> ConnectionState {
        ConnectionState::Closed {
            code: Some(code),
            reason: reason.into(),
            intent: DisconnectIntent::Client,
        }
    }

    #[test]
    fn client_closed_records_the_state_before_queuing_disconnected() {
        let f = fixture(8, 8);
        let connection = Arc::new(RwLock::new(ConnectionState::Connected));
        open(&f.tx);
        drain(&f.rx);
        let reader = {
            let connection = Arc::clone(&connection);
            thread::spawn(move || {
                let item = f.rx.recv().expect("an item");
                (format!("{item:?}"), connection.read().unwrap().clone())
            })
        };
        f.tx.client_closed(&connection, 1000, "Normal closure".into());
        let (item, state) = reader.join().unwrap();
        assert!(item.contains("Disconnected") && item.contains("Client"), "{item}");
        assert_eq!(state, client_close(1000, "Normal closure"));
    }

    #[test]
    fn client_closed_keeps_the_closed_state_of_a_reported_close() {
        let f = fixture(8, 8);
        open(&f.tx);
        let connection = RwLock::new(ConnectionState::Connected);
        f.tx.connection_lost(&connection, Some(4001), "bye".into(), DisconnectIntent::Server, false);
        let server_close = connection.read().unwrap().clone();
        drain(&f.rx);

        f.tx.client_closed(&connection, 1000, "Normal closure".into());
        f.tx.client_closed(&connection, 1006, "Force closed".into());
        assert_eq!(*connection.read().unwrap(), server_close);
        assert!(drain(&f.rx).is_empty());
    }

    /// A connection the reconnect loop authenticated, after one the caller
    /// opened was lost.
    fn reconnected(f: &Fixture, connection: &RwLock<ConnectionState>) {
        open(&f.tx);
        f.tx.connection_lost(connection, None, "lost".into(), DisconnectIntent::Network, true);
        f.tx.start_connection();
        assert!(f.tx.reconnect_authenticated(connection, serde_json::Value::Null, Vec::new()));
        drain(&f.rx);
    }

    fn is_conflict_warning(item: &str) -> bool {
        item.starts_with("Error") && item.contains("code: 3006")
    }

    /// A caller's close soon after a reconnect, then the `connect()` of a
    /// new client sharing the record, as the bindings do: the items the
    /// close queued, and those of the `connect()`.
    fn close_then_connect(f: &Fixture, next: &Fixture, connection: &RwLock<ConnectionState>) -> (Vec<String>, Vec<String>) {
        f.tx.client_closed(connection, 1000, "Normal closure".into());
        let closed = drain(&f.rx);
        next.tx.use_reconnect_conflict_handle(f.tx.reconnect_conflict_handle());
        next.tx.caller_connecting();
        (closed, drain(&next.rx))
    }

    #[test]
    fn connect_after_closing_soon_after_a_reconnect_warns() {
        let f = fixture(8, 8);
        let next = fixture(8, 8);
        let connection = RwLock::new(ConnectionState::Connected);
        reconnected(&f, &connection);

        let (closed, connecting) = close_then_connect(&f, &next, &connection);
        // The close itself is reported as before, without the warning.
        assert_eq!(closed.len(), 1, "{closed:?}");
        assert!(closed[0].starts_with("Disconnected") && closed[0].contains("Client"), "{closed:?}");
        assert_eq!(connecting.len(), 1, "{connecting:?}");
        assert!(is_conflict_warning(&connecting[0]), "{connecting:?}");
        assert!(connecting[0].contains("source_kind: Client"), "{connecting:?}");
        assert!(connecting[0].contains("then called connect() again"), "{connecting:?}");
    }

    #[test]
    fn closing_soon_after_a_reconnect_without_a_connect_does_not_warn() {
        let f = fixture(8, 8);
        let connection = RwLock::new(ConnectionState::Connected);
        reconnected(&f, &connection);
        f.tx.client_closed(&connection, 1000, "Normal closure".into());
        let items = drain(&f.rx);
        assert!(!items.iter().any(|i| is_conflict_warning(i)), "{items:?}");
        assert_eq!(disconnected_items(&items).len(), 1, "{items:?}");
    }

    #[test]
    fn the_reconnect_conflict_is_warned_about_once_per_record() {
        let f = fixture(8, 8);
        let second = fixture(8, 8);
        let third = fixture(8, 8);
        let connection = RwLock::new(ConnectionState::Connected);
        reconnected(&f, &connection);
        let (_, connecting) = close_then_connect(&f, &second, &connection);
        assert!(connecting.iter().any(|i| is_conflict_warning(i)), "{connecting:?}");

        // The next client's connection is lost, reconnected and closed the
        // same way: the warning was given already.
        let connection = RwLock::new(ConnectionState::Connected);
        reconnected(&second, &connection);
        let (closed, connecting) = close_then_connect(&second, &third, &connection);
        assert_eq!(disconnected_items(&closed).len(), 1, "{closed:?}");
        assert!(!connecting.iter().any(|i| is_conflict_warning(i)), "{connecting:?}");
    }

    #[test]
    fn no_reconnect_conflict_without_a_recent_reconnect_and_close() {
        // A connection the caller opened.
        let f = fixture(8, 8);
        let next = fixture(8, 8);
        let connection = RwLock::new(ConnectionState::Connected);
        reconnected(&f, &connection);
        f.tx.start_connection();
        f.tx.authenticated(serde_json::Value::Null, Vec::new());
        let (_, connecting) = close_then_connect(&f, &next, &connection);
        assert!(connecting.is_empty(), "{connecting:?}");

        // A reconnect longer ago than the window.
        let f = fixture(8, 8);
        let next = fixture(8, 8);
        let connection = RwLock::new(ConnectionState::Connected);
        reconnected(&f, &connection);
        f.tx.shared.lock().reconnected_at =
            Instant::now().checked_sub(RECONNECT_CONFLICT_WINDOW + Duration::from_secs(1));
        let (_, connecting) = close_then_connect(&f, &next, &connection);
        assert!(connecting.is_empty(), "{connecting:?}");

        // A connect() longer after the close than the window.
        let f = fixture(8, 8);
        let next = fixture(8, 8);
        let connection = RwLock::new(ConnectionState::Connected);
        reconnected(&f, &connection);
        f.tx.client_closed(&connection, 1000, "Normal closure".into());
        drain(&f.rx);
        {
            let handle = f.tx.reconnect_conflict_handle();
            let mut record = handle.lock();
            let (elapsed, _) = record.closed.expect("the close is recorded");
            record.closed = Instant::now()
                .checked_sub(RECONNECT_CONFLICT_WINDOW + Duration::from_secs(1))
                .map(|at| (elapsed, at));
        }
        next.tx.use_reconnect_conflict_handle(f.tx.reconnect_conflict_handle());
        next.tx.caller_connecting();
        assert!(drain(&next.rx).is_empty());

        // Stopping a reconnect in progress: the connection is not open.
        let f = fixture(8, 8);
        let next = fixture(8, 8);
        let connection = RwLock::new(ConnectionState::Connected);
        reconnected(&f, &connection);
        f.tx.connection_lost(&connection, None, "lost".into(), DisconnectIntent::Network, true);
        drain(&f.rx);
        let (_, connecting) = close_then_connect(&f, &next, &connection);
        assert!(connecting.is_empty(), "{connecting:?}");
    }

    #[test]
    fn a_connect_uses_up_the_close() {
        let f = fixture(8, 8);
        let connection = RwLock::new(ConnectionState::Connected);
        reconnected(&f, &connection);
        // Warned already by another client: this close is recorded, and the
        // connect() after it takes it without a warning.
        f.tx.reconnect_conflict_handle().lock().warned = true;
        let next = fixture(8, 8);
        let (_, connecting) = close_then_connect(&f, &next, &connection);
        assert!(connecting.is_empty(), "{connecting:?}");
        assert!(f.tx.reconnect_conflict_handle().lock().closed.is_none());
    }

    fn disconnected_items(items: &[String]) -> Vec<&String> {
        items.iter().filter(|e| e.starts_with("Disconnected")).collect()
    }

    #[test]
    fn client_closed_while_reconnecting_reports_the_final_disconnected() {
        let f = fixture(8, 8);
        open(&f.tx);
        let connection = Arc::new(RwLock::new(ConnectionState::Connected));
        f.tx.connection_lost(&connection, None, "lost".into(), DisconnectIntent::Network, true);
        *connection.write().unwrap() = ConnectionState::Reconnecting { attempt: 1 };
        drain(&f.rx);

        // The state is recorded before the event is queued (#86).
        let tx = f.tx.clone();
        let reader = {
            let connection = Arc::clone(&connection);
            thread::spawn(move || {
                let item = f.rx.recv().expect("an item");
                let state = connection.read().unwrap().clone();
                (format!("{item:?}"), state, f)
            })
        };
        tx.client_closed(&connection, 1000, "Normal closure".into());
        let (item, state, f) = reader.join().unwrap();
        assert_eq!(
            item,
            format!(
                "{:?}",
                StreamItem::Event(ConnectionEvent::Disconnected {
                    code: Some(1000),
                    reason: "Normal closure".into(),
                    intent: DisconnectIntent::Client,
                    will_reconnect: false,
                })
            )
        );
        assert_eq!(state, client_close(1000, "Normal closure"));

        // Reported once: a second close, even after a racing writer moved
        // the state on, only restores `Closed`.
        *connection.write().unwrap() = ConnectionState::Reconnecting { attempt: 2 };
        f.tx.client_closed(&connection, 1006, "Force closed".into());
        assert_eq!(*connection.read().unwrap(), client_close(1006, "Force closed"));
        assert!(drain(&f.rx).is_empty());
    }

    #[test]
    fn reconnect_failed_records_the_state_and_ends_the_close() {
        let f = fixture(8, 8);
        open(&f.tx);
        let connection = RwLock::new(ConnectionState::Connected);
        f.tx.connection_lost(&connection, Some(1006), "lost".into(), DisconnectIntent::Network, true);
        drain(&f.rx);

        f.tx.reconnect_failed(&connection, Some(1006), 3, MAX_ATTEMPTS_REASON.to_string(), DisconnectIntent::Network);
        let failed = ConnectionState::Closed {
            code: Some(1006),
            reason: MAX_ATTEMPTS_REASON.into(),
            intent: DisconnectIntent::Network,
        };
        assert_eq!(*connection.read().unwrap(), failed);
        assert_eq!(drain(&f.rx), vec!["ReconnectFailed { attempts: 3 }".to_string()]);

        f.tx.client_closed(&connection, 1000, "Normal closure".into());
        f.tx.reconnect_failed(&connection, Some(1006), 3, MAX_ATTEMPTS_REASON.to_string(), DisconnectIntent::Network);
        assert_eq!(*connection.read().unwrap(), failed);
        assert!(drain(&f.rx).is_empty());
    }

    #[test]
    fn reconnect_failed_after_client_closed_reports_nothing() {
        let f = fixture(8, 8);
        open(&f.tx);
        let connection = RwLock::new(ConnectionState::Connected);
        f.tx.connection_lost(&connection, None, "lost".into(), DisconnectIntent::Network, true);
        drain(&f.rx);

        f.tx.client_closed(&connection, 1000, "Normal closure".into());
        f.tx.reconnect_failed(&connection, None, 1, MAX_ATTEMPTS_REASON.to_string(), DisconnectIntent::Network);
        assert_eq!(*connection.read().unwrap(), client_close(1000, "Normal closure"));
        assert_eq!(disconnected_items(&drain(&f.rx)).len(), 1);
    }

    #[test]
    fn a_stopped_reconnect_reports_exactly_one_final_event() {
        for _ in 0..200 {
            let f = fixture(8, 8);
            open(&f.tx);
            let connection = Arc::new(RwLock::new(ConnectionState::Connected));
            f.tx.connection_lost(&connection, None, "lost".into(), DisconnectIntent::Network, true);
            drain(&f.rx);
            let closers: Vec<_> = (0..4)
                .map(|i| {
                    let tx = f.tx.clone();
                    let connection = Arc::clone(&connection);
                    thread::spawn(move || {
                        if i == 0 {
                            tx.reconnect_failed(&connection, None, 1, MAX_ATTEMPTS_REASON.to_string(), DisconnectIntent::Network);
                        } else {
                            tx.client_closed(&connection, 1000, "Normal closure".into());
                        }
                    })
                })
                .collect();
            for closer in closers {
                closer.join().expect("closer");
            }
            let items = drain(&f.rx);
            let finals = items
                .iter()
                .filter(|e| e.starts_with("Disconnected") || e.starts_with("ReconnectFailed"))
                .count();
            assert_eq!(finals, 1, "{items:?}");
            assert!(matches!(*connection.read().unwrap(), ConnectionState::Closed { .. }));
        }
    }

    /// Every step the reconnect loop reports; `true` if all were reported.
    fn connect_steps(tx: &StreamSender, connection: &RwLock<ConnectionState>) -> Vec<bool> {
        vec![
            tx.connect_step(
                connection,
                ConnectionState::Reconnecting { attempt: 1 },
                Some(ConnectionEvent::Reconnecting { attempt: 1 }),
            ),
            tx.connect_step(connection, ConnectionState::Connecting, Some(ConnectionEvent::Connecting {})),
            tx.connect_step(connection, ConnectionState::Disconnected, None),
            tx.emit_unless_closed(ConnectionEvent::Connected {}),
            tx.unauthenticated("nope".into(), serde_json::Value::Null, vec![message(1)]),
            tx.reconnect_authenticated(connection, serde_json::Value::Null, vec![message(2)]),
        ]
    }

    #[test]
    fn a_reported_close_ends_the_reconnect_loop_s_reports() {
        // By the caller, and by the loop giving up.
        for close_by_client in [true, false] {
            let f = fixture(8, 8);
            open(&f.tx);
            let connection = RwLock::new(ConnectionState::Connected);
            f.tx.connection_lost(&connection, None, "lost".into(), DisconnectIntent::Network, true);
            if close_by_client {
                f.tx.client_closed(&connection, 1006, "Force closed".into());
            } else {
                f.tx.reconnect_failed(&connection, None, 1, MAX_ATTEMPTS_REASON.to_string(), DisconnectIntent::Network);
            }
            let closed_state = connection.read().unwrap().clone();
            let before = drain(&f.rx);

            assert_eq!(connect_steps(&f.tx, &connection), vec![false; 6]);
            assert!(drain(&f.rx).is_empty(), "nothing follows {before:?}");
            assert_eq!(*connection.read().unwrap(), closed_state);
            // Not reopened: messages are still refused.
            f.tx.push_message(message(3));
            assert!(drain(&f.rx).is_empty());
        }
    }

    fn timeout() -> ConnectionEvent {
        ConnectionEvent::HeartbeatTimeout {
            elapsed: Duration::from_secs(1),
        }
    }

    #[test]
    fn connection_failed_reports_the_event_and_the_disconnected_together() {
        for will_reconnect in [true, false] {
            let f = fixture(8, 8);
            open(&f.tx);
            let connection = RwLock::new(ConnectionState::Connected);
            drain(&f.rx);

            assert!(f.tx.connection_failed(&connection, timeout(), "dead".into(), will_reconnect));
            let expected_state = if will_reconnect {
                ConnectionState::Disconnected
            } else {
                ConnectionState::Closed {
                    code: None,
                    reason: "dead".into(),
                    intent: DisconnectIntent::Network,
                }
            };
            assert_eq!(*connection.read().unwrap(), expected_state);
            assert_eq!(
                drain(&f.rx),
                vec![
                    format!("{:?}", timeout()),
                    format!(
                        "{:?}",
                        ConnectionEvent::Disconnected {
                            code: None,
                            reason: "dead".into(),
                            intent: DisconnectIntent::Network,
                            will_reconnect,
                        }
                    ),
                ]
            );
            // The connection's close is reported once: a further failure of
            // it queues its event alone, or nothing once the close was final.
            let again = f.tx.connection_failed(&connection, timeout(), "dead".into(), will_reconnect);
            assert_eq!(again, will_reconnect);
            let expected = if will_reconnect { vec![format!("{:?}", timeout())] } else { vec![] };
            assert_eq!(drain(&f.rx), expected);
            assert_eq!(*connection.read().unwrap(), expected_state);
        }
    }

    /// The client's close reported between the caller's stop-flag check and
    /// its report (#159): neither the event nor a `Disconnected` follows.
    #[test]
    fn connection_failed_after_the_client_s_close_is_reported_reports_nothing() {
        let f = fixture(8, 8);
        open(&f.tx);
        let connection = RwLock::new(ConnectionState::Connected);
        f.tx.client_closed(&connection, 1006, "Force closed".into());
        let closed_state = connection.read().unwrap().clone();
        assert_eq!(disconnected_items(&drain(&f.rx)).len(), 1);

        for will_reconnect in [true, false] {
            assert!(!f.tx.connection_failed(&connection, timeout(), "dead".into(), will_reconnect));
        }
        assert!(drain(&f.rx).is_empty());
        assert_eq!(*connection.read().unwrap(), closed_state);
    }

    #[test]
    fn the_reconnect_loop_reports_until_the_close_is_reported() {
        let f = fixture(16, 16);
        open(&f.tx);
        let connection = RwLock::new(ConnectionState::Connected);
        f.tx.connection_lost(&connection, None, "lost".into(), DisconnectIntent::Network, true);
        drain(&f.rx);

        assert_eq!(connect_steps(&f.tx, &connection), vec![true; 6]);
        assert_eq!(*connection.read().unwrap(), ConnectionState::Connected);
        assert_eq!(
            drain(&f.rx),
            vec![
                "Reconnecting { attempt: 1 }".to_string(),
                "Connecting".into(),
                "Connected".into(),
                "Unauthenticated { message: \"nope\", data: Null, frame: \"{\\\"event\\\":\\\"data\\\",\\\"id\\\":\\\"1\\\"}\" }".into(),
                "m1".into(),
                "Authenticated { data: Null, frame: \"{\\\"event\\\":\\\"data\\\",\\\"id\\\":\\\"2\\\"}\" }".into(),
                "m2".into(),
            ]
        );
    }

    /// Nothing opens a stream again, whichever call reports it (#441).
    #[test]
    fn nothing_is_queued_after_the_close() {
        let f = fixture(16, 16);
        open(&f.tx);
        f.tx.push_message(message(0));
        let connection = RwLock::new(ConnectionState::Connected);
        f.tx.client_closed(&connection, 1000, "Normal closure".into());
        let closed = connection.read().unwrap().clone();

        f.tx.caller_connecting();
        f.tx.emit(ConnectionEvent::Connecting);
        f.tx.start_connection();
        assert!(!f.tx.authenticated(serde_json::Value::Null, vec![message(1)]));
        f.tx.push_message(message(2));
        assert!(!f.tx.unauthenticated("no".into(), serde_json::Value::Null, vec![message(3)]));
        assert!(!f.tx.connect_step(&connection, ConnectionState::Connected, None));
        f.tx.client_closed(&connection, 1006, "Force closed".into());
        f.tx.reconnect_failed(&connection, None, 1, "gave up".into(), DisconnectIntent::Network);

        let items = drain(&f.rx);
        assert_eq!(items.len(), 3, "{items:?}");
        assert!(items[2].starts_with("Disconnected"), "{items:?}");
        assert_eq!(*connection.read().unwrap(), closed);
    }

    /// The stream ends once the final event is read, while senders are left;
    /// a consumer already waiting is woken (#441).
    #[test]
    fn the_stream_ends_after_the_final_event() {
        let final_events: [fn(&StreamSender, &RwLock<ConnectionState>); 3] = [
            |tx, state| tx.client_closed(state, 1000, "Normal closure".into()),
            |tx, state| tx.connection_lost(state, None, "lost".into(), DisconnectIntent::Network, false),
            |tx, state| tx.reconnect_failed(state, None, 1, "gave up".into(), DisconnectIntent::Network),
        ];
        for report in final_events {
            let f = fixture(8, 8);
            open(&f.tx);
            drain(&f.rx);
            let waker = Arc::new(CountingWaker(AtomicUsize::new(0)));
            let task = Waker::from(Arc::clone(&waker));
            let mut cx = Context::from_waker(&task);
            assert!(f.rx.poll_recv(&mut cx).is_pending());

            report(&f.tx, &RwLock::new(ConnectionState::Connected));

            assert_eq!(waker.0.load(Ordering::SeqCst), 1);
            assert!(matches!(f.rx.poll_recv(&mut cx), Poll::Ready(Some(_))));
            assert!(matches!(f.rx.poll_recv(&mut cx), Poll::Ready(None)));
            assert!(f.rx.recv().is_none());
            assert_eq!(f.rx.try_recv().err(), Some(TryRecvError::Disconnected));
            assert_eq!(
                f.rx.recv_timeout(Duration::from_secs(5)).err(),
                Some(RecvTimeoutError::Disconnected)
            );
        }
    }

    /// A dropped client's stream keeps what was queued, adds nothing, and
    /// wakes a waiting consumer although nothing is queued (#441).
    #[cfg(feature = "tokio-comp")]
    #[test]
    fn dropping_the_client_ends_the_stream_without_an_event() {
        let f = fixture(8, 8);
        open(&f.tx);
        drain(&f.rx);
        let waker = Arc::new(CountingWaker(AtomicUsize::new(0)));
        let task = Waker::from(Arc::clone(&waker));
        assert!(f.rx.poll_recv(&mut Context::from_waker(&task)).is_pending());
        let connection = RwLock::new(ConnectionState::Connected);
        f.tx.client_dropped(&connection, true);
        assert_eq!(waker.0.load(Ordering::SeqCst), 1);
        assert_eq!(*connection.read().unwrap(), client_close(1006, "Client dropped"));
        assert!(f.rx.recv().is_none());

        let f = fixture(8, 8);
        open(&f.tx);
        drain(&f.rx);
        f.tx.push_message(message(0));
        let connection = RwLock::new(ConnectionState::Connected);
        f.tx.client_dropped(&connection, true);
        // The dispatch task was about to report the connection lost.
        f.tx.push_message(message(1));
        f.tx.connection_lost(&connection, None, "lost".into(), DisconnectIntent::Network, true);
        assert_eq!(drain(&f.rx), strings(&["m0"]));
        assert_eq!(*connection.read().unwrap(), client_close(1006, "Client dropped"));

        // Without a dispatch task: no connection was up, unless the state
        // says so.
        let closed = client_close(1000, "Normal closure");
        let dropped = client_close(1006, "Client dropped");
        for (state, after) in [
            (ConnectionState::Disconnected, ConnectionState::Disconnected),
            (ConnectionState::Authenticating, ConnectionState::Disconnected),
            (ConnectionState::Connected, dropped.clone()),
            (ConnectionState::Reconnecting { attempt: 1 }, dropped),
            (closed.clone(), closed),
        ] {
            let connection = RwLock::new(state);
            fixture(8, 8).tx.client_dropped(&connection, false);
            assert_eq!(*connection.read().unwrap(), after);
        }
    }

    #[test]
    fn a_close_racing_the_reconnect_loop_is_the_last_event() {
        for _ in 0..200 {
            // Room for every step the loop can report, so none is dropped.
            let f = fixture(1_000, 4_000);
            open(&f.tx);
            let connection = Arc::new(RwLock::new(ConnectionState::Connected));
            f.tx.connection_lost(&connection, None, "lost".into(), DisconnectIntent::Network, true);
            drain(&f.rx);
            let reconnecting = {
                let tx = f.tx.clone();
                let connection = Arc::clone(&connection);
                thread::spawn(move || {
                    for _ in 0..500 {
                        if !connect_steps(&tx, &connection).iter().all(|&ok| ok) {
                            break;
                        }
                    }
                })
            };
            f.tx.client_closed(&connection, 1006, "Force closed".into());
            reconnecting.join().expect("reconnect loop");
            let items = drain(&f.rx);
            let last = items.last().expect("the final event");
            assert!(last.starts_with("Disconnected") && last.contains("will_reconnect: false"), "{items:?}");
            assert_eq!(*connection.read().unwrap(), client_close(1006, "Force closed"));
        }
    }

    #[test]
    fn unbounded_message_allowance_never_drops() {
        let config = ConnectionConfig::builder("ws://localhost", AuthRequest::with_api_key("k"))
            .message_buffer(1)
            .message_overflow(crate::websocket::MessageOverflow::Unbounded)
            .build();
        let dropped = counter("test_messages_dropped");
        let (tx, rx) = stream(&config, dropped.clone(), counter("test_events_dropped"));
        open(&tx);
        for id in 0..1000 {
            tx.push_message(message(id));
        }
        assert_eq!(dropped.load(), 0);
        assert_eq!(drain(&rx).len(), 1001);
    }

    #[test]
    fn disconnected_is_reported_once_per_connection() {
        let f = fixture(8, 8);
        open(&f.tx);
        f.tx.emit_disconnected(None, "server".into(), DisconnectIntent::Server, true);
        f.tx.emit_disconnected(Some(1000), "client".into(), DisconnectIntent::Client, false);
        assert_eq!(drain(&f.rx).iter().filter(|e| e.starts_with("Disconnected")).count(), 1);
        // A new connection may report its own close.
        f.tx.start_connection();
        f.tx.authenticated(serde_json::Value::Null, Vec::new());
        f.tx.emit_disconnected(Some(1000), "client".into(), DisconnectIntent::Client, false);
        assert_eq!(drain(&f.rx).iter().filter(|e| e.starts_with("Disconnected")).count(), 1);
    }

    #[test]
    fn concurrent_closers_report_exactly_one_disconnected() {
        for _ in 0..200 {
            let f = fixture(8, 8);
            open(&f.tx);
            let closers: Vec<_> = (0..4)
                .map(|_| {
                    let tx = f.tx.clone();
                    thread::spawn(move || {
                        tx.emit_disconnected(None, "bye".into(), DisconnectIntent::Client, false)
                    })
                })
                .collect();
            for closer in closers {
                closer.join().expect("closer");
            }
            let items = drain(&f.rx);
            assert_eq!(items.iter().filter(|e| e.starts_with("Disconnected")).count(), 1);
        }
    }

    #[test]
    fn rejected_connection_queues_its_frames_after_unauthenticated_and_stays_closed() {
        let f = fixture(8, 8);
        f.tx.start_connection();
        f.tx.unauthenticated("no".into(), serde_json::Value::Null, vec![message(0)]);
        f.tx.push_message(message(1));
        assert_eq!(
            drain(&f.rx),
            vec![
                "Unauthenticated { message: \"no\", data: Null, frame: \"{\\\"event\\\":\\\"data\\\",\\\"id\\\":\\\"0\\\"}\" }".to_string(),
                "m0".into(),
            ]
        );
    }

    #[test]
    fn report_comes_due_after_the_interval_even_on_a_successful_push() {
        let f = fixture(1, 8);
        open(&f.tx);
        drain(&f.rx);
        f.tx.push_message(message(0));
        f.tx.push_message(message(1)); // dropped, reported at once
        f.tx.push_message(message(2)); // dropped, throttled
        drain(&f.rx);
        thread::sleep(REPORT_INTERVAL);
        f.tx.push_message(message(3));
        assert_eq!(
            drain(&f.rx),
            vec![
                "m3".to_string(),
                format!("{:?}", ConnectionEvent::MessagesDropped { dropped: 1, total: 2 }),
            ]
        );
    }

    #[test]
    fn a_new_connection_counts_from_zero_and_reports_its_first_drop_at_once() {
        let f = fixture(1, 8);
        open(&f.tx);
        drain(&f.rx);
        f.tx.push_message(message(0));
        f.tx.push_message(message(1));
        f.tx.push_message(message(2));
        assert_eq!(f.messages_dropped.load(), 2);
        f.tx.emit_disconnected(None, "bye".into(), DisconnectIntent::Network, true);
        assert_eq!(f.messages_dropped.load(), 2, "readable after the connection ended");
        drain(&f.rx);

        f.tx.start_connection();
        assert_eq!(f.messages_dropped.load(), 0);
        f.tx.authenticated(serde_json::Value::Null, vec![message(3)]);
        drain(&f.rx);
        f.tx.push_message(message(4));
        f.tx.push_message(message(5));
        assert_eq!(
            drain(&f.rx),
            vec![
                "m4".to_string(),
                format!("{:?}", ConnectionEvent::MessagesDropped { dropped: 1, total: 1 }),
            ]
        );
    }

    #[test]
    fn frames_of_a_full_handshake_are_dropped_and_reported_on_the_next_push() {
        let f = fixture(1, 8);
        f.tx.start_connection();
        f.tx.authenticated(serde_json::Value::Null, vec![message(0), message(1)]);
        assert_eq!(f.messages_dropped.load(), 1);
        drain(&f.rx);
        f.tx.push_message(message(2));
        assert_eq!(
            drain(&f.rx),
            vec![
                "m2".to_string(),
                format!("{:?}", ConnectionEvent::MessagesDropped { dropped: 1, total: 1 }),
            ]
        );
    }

    /// A fixture whose config `configure` finishes.
    fn fixture_with(
        configure: impl FnOnce(crate::websocket::ConnectionConfigBuilder) -> crate::websocket::ConnectionConfigBuilder,
    ) -> Fixture {
        let builder = ConnectionConfig::builder("ws://localhost", AuthRequest::with_api_key("k"));
        let config = configure(builder).build();
        let messages_dropped = counter("test_messages_dropped");
        let events_dropped = counter("test_events_dropped");
        let (tx, rx) = stream(&config, messages_dropped.clone(), events_dropped.clone());
        Fixture {
            tx,
            rx,
            messages_dropped,
            events_dropped,
        }
    }

    fn drop_oldest(message_buffer: usize, event_buffer: usize) -> Fixture {
        fixture_with(|b| {
            b.message_buffer(message_buffer)
                .event_buffer(event_buffer)
                .message_overflow(MessageOverflow::DropOldest)
        })
    }

    fn report(dropped: u64, total: u64) -> String {
        format!("{:?}", ConnectionEvent::MessagesDropped { dropped, total })
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    /// The counts kept under the lock match what is queued.
    fn assert_counts_match(f: &Fixture) {
        let state = f.tx.shared.lock();
        let messages = state.items.iter().filter(|i| matches!(i, Queued::Message(..))).count();
        assert_eq!(state.messages, messages, "messages");
        assert_eq!(state.events, state.items.len() - messages, "events");
    }

    #[test]
    fn drop_oldest_keeps_the_newest_messages_and_reports_in_front_of_them() {
        let f = drop_oldest(4, 8);
        open(&f.tx);
        drain(&f.rx);
        let start = Instant::now();
        for id in 0..10 {
            f.tx.push_message_at(message(id), start);
        }
        assert_counts_match(&f);
        // One report, in the place of the first message dropped, so it is
        // read next; every later drop is added to it.
        assert_eq!(f.messages_dropped.load(), 6);
        // Still added to it once another report would be due.
        f.tx.push_message_at(message(10), start + 2 * REPORT_INTERVAL);
        assert_eq!(drain(&f.rx), vec![report(7, 7), "m7".into(), "m8".into(), "m9".into(), "m10".into()]);
        assert_eq!(f.messages_dropped.load(), 7);
        assert_counts_match(&f);
    }

    #[test]
    fn drop_oldest_never_drops_events_and_keeps_their_order() {
        let f = drop_oldest(2, 16);
        open(&f.tx);
        drain(&f.rx);
        let start = Instant::now();
        f.tx.emit(ConnectionEvent::Connecting);
        f.tx.push_message_at(message(0), start);
        f.tx.push_message_at(message(1), start);
        f.tx.emit(ConnectionEvent::Connected);
        // m0 goes; the first drop is reported in its place.
        f.tx.push_message_at(message(2), start);
        // m1 goes, right after that report: added to it.
        f.tx.push_message_at(message(3), start);
        // m2 goes, after `Connected`: counted, no report due yet.
        f.tx.push_message_at(message(4), start);
        assert_counts_match(&f);
        // m3 goes once a report is due: it reports both.
        f.tx.push_message_at(message(5), start + REPORT_INTERVAL);
        assert_eq!(
            drain(&f.rx),
            vec![
                "Connecting".to_string(),
                report(2, 2),
                "Connected".into(),
                report(2, 4),
                "m4".into(),
                "m5".into(),
            ]
        );
        assert_eq!(f.messages_dropped.load(), 4);
    }

    #[test]
    fn a_message_older_than_max_age_is_dropped_when_the_next_arrives() {
        let f = fixture_with(|b| {
            b.message_overflow(MessageOverflow::Unbounded)
                .message_max_age(Duration::from_millis(100))
        });
        open(&f.tx);
        drain(&f.rx);
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        f.tx.push_message_at(message(0), at(0));
        f.tx.push_message_at(message(1), at(50));
        f.tx.push_message_at(message(2), at(120)); // m0 is 120 ms old
        assert_counts_match(&f);
        f.tx.push_message_at(message(3), at(300)); // m1 and m2 too old
        f.tx.push_message_at(message(4), at(400)); // m3 exactly 100 ms: kept
        assert_eq!(drain(&f.rx), vec![report(3, 3), "m3".into(), "m4".into()]);
        assert_eq!(f.messages_dropped.load(), 3);
        assert_counts_match(&f);
    }

    #[test]
    fn max_age_applies_before_drop_newest() {
        let f = fixture_with(|b| b.message_buffer(2).message_max_age(Duration::from_millis(100)));
        open(&f.tx);
        drain(&f.rx);
        let start = Instant::now();
        f.tx.push_message_at(message(0), start);
        f.tx.push_message_at(message(1), start);
        f.tx.push_message_at(message(2), start); // full: m2 dropped, reported
        // m0 and m1 are too old: they make room for m3, which is kept. No
        // report is due within the interval; the disconnect reports them.
        f.tx.push_message_at(message(3), start + Duration::from_millis(200));
        assert_counts_match(&f);
        f.tx.emit_disconnected(None, "bye".into(), DisconnectIntent::Network, true);
        let items = drain(&f.rx);
        assert_eq!(items[..3], [report(1, 1), "m3".into(), report(2, 3)]);
        assert!(items[3].starts_with("Disconnected"), "{items:?}");
        assert_eq!(f.messages_dropped.load(), 3);
    }

    #[test]
    fn a_report_that_finds_the_event_allowance_full_is_lost_but_counted() {
        // `Authenticated` fills the event allowance.
        let f = drop_oldest(2, 1);
        open(&f.tx);
        let start = Instant::now();
        for id in 0..3 {
            f.tx.push_message_at(message(id), start);
        }
        assert_counts_match(&f);
        assert_eq!((f.messages_dropped.load(), f.events_dropped.load()), (1, 1));
        // The lost report started the interval: the next drop within it is
        // only counted, and no event is lost for it.
        f.tx.push_message_at(message(3), start);
        assert_eq!((f.messages_dropped.load(), f.events_dropped.load()), (2, 1));
        let items = drain(&f.rx);
        assert_eq!(items[1..], strings(&["m2", "m3"]));

        // The next report due covers the drops since the lost one, not that
        // one again.
        f.tx.push_message_at(message(4), start);
        f.tx.push_message_at(message(5), start);
        f.tx.push_message_at(message(6), start + REPORT_INTERVAL);
        assert_counts_match(&f);
        assert_eq!(drain(&f.rx), vec![report(2, 3), "m5".into(), "m6".into()]);
    }

    #[test]
    fn a_report_is_only_added_to_on_its_own_connection() {
        let f = drop_oldest(2, 16);
        open(&f.tx);
        let start = Instant::now();
        for id in 0..3 {
            f.tx.push_message_at(message(id), start);
        }
        f.tx.emit_disconnected(None, "lost".into(), DisconnectIntent::Network, true);
        f.tx.start_connection();
        f.tx.authenticated(serde_json::Value::Null, Vec::new());
        // m1 follows the previous connection's report: that report counts
        // the previous connection's drops, so m1 gets a report of its own,
        // due at once as the first drop on this connection.
        f.tx.push_message_at(message(3), start);
        assert_counts_match(&f);
        let items = drain(&f.rx);
        assert_eq!(items[1..4], [report(1, 1), report(1, 1), "m2".into()], "{items:?}");
        assert!(items[4].starts_with("Disconnected"), "{items:?}");
        assert!(items[5].starts_with("Authenticated"), "{items:?}");
        assert_eq!(items[6..], strings(&["m3"]));
    }

    /// DropNewest reports drops of new messages at the tail, and a max age
    /// reports drops of queued messages in their place, ahead of it: reports
    /// are not in the order they were made, and `total` need not grow from
    /// one to the next.
    #[test]
    fn max_age_reports_can_come_before_an_earlier_drop_newest_report() {
        let f = fixture_with(|b| b.message_buffer(1).message_max_age(Duration::from_millis(100)));
        open(&f.tx);
        drain(&f.rx);
        let start = Instant::now();
        f.tx.push_message_at(message(0), start);
        f.tx.push_message_at(message(1), start); // full: dropped, reported at the tail
        f.tx.push_message_at(message(2), start + Duration::from_millis(1500)); // m0 too old
        assert_counts_match(&f);
        assert_eq!(drain(&f.rx), vec![report(1, 2), report(1, 1), "m2".into()]);
    }

    #[test]
    fn drop_oldest_may_drop_a_message_of_the_previous_connection() {
        let f = drop_oldest(2, 16);
        open(&f.tx);
        drain(&f.rx);
        let start = Instant::now();
        f.tx.push_message_at(message(0), start);
        f.tx.push_message_at(message(1), start);
        f.tx.emit_disconnected(None, "lost".into(), DisconnectIntent::Network, true);
        f.tx.start_connection();
        f.tx.authenticated(serde_json::Value::Null, Vec::new());
        f.tx.push_message_at(message(2), start);
        assert_counts_match(&f);
        // The report takes m0's place, before the previous connection's
        // `Disconnected`, and counts this connection's drops.
        let items = drain(&f.rx);
        assert_eq!(items[..2], [report(1, 1), "m1".to_string()]);
        assert!(items[2].starts_with("Disconnected"), "{items:?}");
        assert!(items[3].starts_with("Authenticated"), "{items:?}");
        assert_eq!(items[4..], strings(&["m2"]));
        assert_eq!(f.messages_dropped.load(), 1);
    }

    /// Small deterministic generator for the sequence test.
    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, n: u64) -> u64 {
            self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) % n
        }
    }

    #[test]
    fn counts_and_reports_add_up_after_any_sequence() {
        // Room for every event, so every report arrives; then an allowance of
        // 2, which loses reports and events, where only the counts must hold.
        for event_buffer in [100_000, 2] {
            any_sequence(event_buffer);
        }
    }

    fn any_sequence(event_buffer: usize) {
        let configs: [(MessageOverflow, Option<u64>); 6] = [
            (MessageOverflow::DropOldest, None),
            (MessageOverflow::DropOldest, Some(30)),
            (MessageOverflow::DropNewest, None),
            (MessageOverflow::DropNewest, Some(30)),
            (MessageOverflow::Unbounded, Some(30)),
            (MessageOverflow::Unbounded, None),
        ];
        for (seed, (overflow, max_age)) in configs.into_iter().enumerate() {
            let f = fixture_with(|b| {
                let b = b.message_buffer(5).event_buffer(event_buffer).message_overflow(overflow);
                match max_age {
                    Some(ms) => b.message_max_age(Duration::from_millis(ms)),
                    None => b,
                }
            });
            let mut rng = Lcg(seed as u64 + 1);
            let mut now = Instant::now();
            let (mut next_id, mut pushed, mut dropped, mut reported) = (0u32, 0u64, 0u64, 0u64);
            let mut received: Vec<u32> = Vec::new();
            let read = |f: &Fixture, reported: &mut u64, received: &mut Vec<u32>| {
                if let Ok(item) = f.rx.try_recv() {
                    match item {
                        StreamItem::Message(m) => received.push(m.id.unwrap_or_default().parse().unwrap()),
                        StreamItem::Event(ConnectionEvent::MessagesDropped { dropped, total }) => {
                            assert!(dropped <= total, "a report drops {dropped} of {total}");
                            *reported += dropped;
                        }
                        StreamItem::Event(_) => {}
                    }
                }
            };
            open(&f.tx);
            for _ in 0..5_000 {
                match rng.below(20) {
                    0..=10 => {
                        now += Duration::from_millis(rng.below(15));
                        f.tx.push_message_at(message(next_id), now);
                        next_id += 1;
                        pushed += 1;
                    }
                    11..=17 => read(&f, &mut reported, &mut received),
                    18 => f.tx.emit(ConnectionEvent::Connecting),
                    _ => {
                        f.tx.emit_disconnected(None, "lost".into(), DisconnectIntent::Network, true);
                        dropped += f.messages_dropped.load();
                        f.tx.start_connection();
                        f.tx.authenticated(serde_json::Value::Null, Vec::new());
                    }
                }
                assert_counts_match(&f);
                if let Some(capacity) = f.tx.shared.message_capacity {
                    assert!(f.tx.shared.lock().messages <= capacity);
                }
            }
            f.tx.emit_disconnected(None, "bye".into(), DisconnectIntent::Network, false);
            dropped += f.messages_dropped.load();
            while !f.tx.shared.lock().items.is_empty() {
                read(&f, &mut reported, &mut received);
            }
            let label = format!("{overflow:?} {max_age:?} event_buffer {event_buffer}");
            assert_eq!(received.len() as u64 + dropped, pushed, "{label}");
            if event_buffer == 100_000 {
                assert_eq!(reported, dropped, "{label}");
            } else {
                assert!(reported <= dropped, "{label}");
            }
            assert!(received.windows(2).all(|w| w[0] < w[1]), "{label}: in order");
            if overflow == MessageOverflow::Unbounded && max_age.is_none() {
                assert_eq!(dropped, 0);
            } else {
                assert!(dropped > 0, "{label}: the sequence drops");
            }
        }
    }

    /// The four events a consumer keeps its state from are queued past a
    /// full event allowance, in order; any other is still dropped (#406).
    #[test]
    fn connection_state_events_are_queued_past_a_full_allowance() {
        let f = fixture(8, 1);
        let connection = RwLock::new(ConnectionState::Connecting);
        f.tx.emit(ConnectionEvent::Connecting);
        f.tx.start_connection();
        f.tx.unauthenticated("no".into(), serde_json::Value::Null, Vec::new());
        f.tx.start_connection();
        f.tx.authenticated(serde_json::Value::Null, Vec::new());
        f.tx.emit(ConnectionEvent::Connected);
        f.tx.connection_lost(&connection, None, "lost".into(), DisconnectIntent::Network, true);
        f.tx.emit(ConnectionEvent::Reconnecting { attempt: 1 });
        f.tx.reconnect_failed(&connection, None, 1, "gave up".into(), DisconnectIntent::Network);
        assert_counts_match(&f);
        assert_eq!(f.events_dropped.load(), 2);

        let items = drain(&f.rx);
        let names: Vec<&str> = items
            .iter()
            .map(|item| item.split([' ', '(']).next().unwrap_or_default())
            .collect();
        assert_eq!(
            names,
            ["Connecting", "Unauthenticated", "Authenticated", "Disconnected", "ReconnectFailed"],
            "{items:?}"
        );
        assert_counts_match(&f);
    }

    /// With the events over their allowance, a `MessagesDropped` that would
    /// take an evicted message's place is still lost and counted (#406).
    #[test]
    fn a_report_is_lost_while_events_are_over_the_allowance() {
        let f = drop_oldest(1, 1);
        open(&f.tx);
        f.tx.emit_disconnected(None, "lost".into(), DisconnectIntent::Network, true);
        open(&f.tx);
        let start = Instant::now();
        f.tx.push_message_at(message(0), start);
        f.tx.push_message_at(message(1), start);
        assert_counts_match(&f);
        assert_eq!((f.messages_dropped.load(), f.events_dropped.load()), (1, 1));
        let items = drain(&f.rx);
        assert_eq!(items.len(), 4, "{items:?}");
        assert_eq!(items[3], "m1");
        assert_counts_match(&f);
    }

    #[test]
    fn without_a_final_event_it_ends_when_every_sender_is_gone() {
        let f = fixture(8, 8);
        let tx2 = f.tx.clone();
        f.tx.emit(ConnectionEvent::Connecting);
        drop(f.tx);
        assert!(f.rx.try_recv().is_ok());
        assert_eq!(f.rx.try_recv().err(), Some(TryRecvError::Empty));
        tx2.emit(ConnectionEvent::Connected);
        drop(tx2);
        assert!(f.rx.recv().is_some());
        assert!(f.rx.recv().is_none());
        assert_eq!(f.rx.try_recv().err(), Some(TryRecvError::Disconnected));
        assert_eq!(
            f.rx.recv_timeout(Duration::from_secs(5)).err(),
            Some(RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn nothing_is_queued_once_the_receiver_is_gone() {
        let f = fixture(1, 1);
        drop(f.rx);
        open(&f.tx);
        f.tx.push_message(message(0));
        f.tx.push_message(message(1));
        f.tx.emit(ConnectionEvent::Connecting);
        assert_eq!((f.messages_dropped.load(), f.events_dropped.load()), (0, 0));
    }

    #[test]
    fn blocking_recv_wakes_on_push_and_on_close() {
        let f = fixture(8, 8);
        let rx = Arc::new(f.rx);
        let reader = {
            let rx = Arc::clone(&rx);
            thread::spawn(move || (rx.recv().is_some(), rx.recv().is_none()))
        };
        thread::sleep(Duration::from_millis(50));
        f.tx.emit(ConnectionEvent::Connecting);
        thread::sleep(Duration::from_millis(50));
        drop(f.tx);
        assert_eq!(reader.join().unwrap(), (true, true));
    }

    #[test]
    fn recv_timeout_times_out_while_open() {
        let f = fixture(8, 8);
        assert_eq!(
            f.rx.recv_timeout(Duration::from_millis(20)).err(),
            Some(RecvTimeoutError::Timeout)
        );
    }

    #[test]
    fn poll_recv_wakes_the_latest_waker_on_push_and_close() {
        let f = fixture(8, 8);
        let first = Arc::new(CountingWaker(AtomicUsize::new(0)));
        let second = Arc::new(CountingWaker(AtomicUsize::new(0)));
        let first_waker = Waker::from(Arc::clone(&first));
        let second_waker = Waker::from(Arc::clone(&second));

        assert!(f.rx.poll_recv(&mut Context::from_waker(&first_waker)).is_pending());
        assert!(f.rx.poll_recv(&mut Context::from_waker(&second_waker)).is_pending());
        f.tx.emit(ConnectionEvent::Connecting);
        assert_eq!(first.0.load(Ordering::SeqCst), 0);
        assert_eq!(second.0.load(Ordering::SeqCst), 1);
        assert!(f.rx.poll_recv(&mut Context::from_waker(&second_waker)).is_ready());

        assert!(f.rx.poll_recv(&mut Context::from_waker(&second_waker)).is_pending());
        drop(f.tx);
        assert_eq!(second.0.load(Ordering::SeqCst), 2);
        assert!(matches!(
            f.rx.poll_recv(&mut Context::from_waker(&second_waker)),
            Poll::Ready(None)
        ));
    }
}
