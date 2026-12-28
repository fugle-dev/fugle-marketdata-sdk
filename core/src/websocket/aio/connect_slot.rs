//! The connection of a client that opens each one on a new
//! [`WebSocketClient`], from the `connect()` that asks for it to the
//! `disconnect()` that takes it away (#568).
//!
//! For the language bindings. All of it is under one lock, so a
//! `disconnect()` finds a `connect()` wherever it is: there is no moment
//! where it is let in but cannot be aborted.
//!
//! # A `connect()`
//!
//! Each step takes the one before it, and dropping any of them gives the
//! connect up (an [`Attempt`] has nothing to give up yet):
//!
//! 1. [`ConnectSlot::begin`], on the thread that called `connect()` and
//!    before anything else: a `disconnect()` from here on ends this connect.
//! 2. [`Attempt::admit`]: refused, waits on the stored connection's automatic
//!    reconnect, or gives an [`Opening`]. No other connect is let in from
//!    then on, until this one is settled or a `disconnect()` takes it out.
//! 3. [`Opening::handshake`], with the new client: a `disconnect()` gets that
//!    client to abort.
//! 4. The client's own [`connect()`](WebSocketClient::connect).
//! 5. [`Handshake::settle`] with its result: stored, aborted or failed.
//!
//! # A `disconnect()`
//!
//! [`ConnectSlot::disconnect`] takes everything there is to close, and lets
//! the next connect in, in one step. Closing it, and waiting for its
//! callbacks, is the caller's.
//!
//! # The lock
//!
//! The closures given to the methods here, and [`SlotOwner::given_up`], run
//! under the slot's lock. They are to be short, and not to wait, call the
//! user's code, use the slot, or drop anything that might. What leaves the
//! slot is handed back to be dropped outside the lock.

use crate::websocket::aio::admission::{admit_with, Admission, Delivered, Gate, StoredConnection};
use crate::websocket::aio::WebSocketClient;
use crate::MarketDataError;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

/// What the owner of a [`ConnectSlot`] keeps in it.
pub trait SlotOwner: Send {
    /// Kept with the stored connection.
    type Stored: Send;
    /// Kept with a connect from [`Opening::handshake`] until it is settled,
    /// or, if it failed, until its [`FailedConnect`] is gone.
    type Handshake: Send;

    /// A connect's `handshake` leaves the slot with nobody to hand it to.
    ///
    /// Runs under the lock, and possibly while a panic unwinds: it must not
    /// panic, nor use the slot.
    fn given_up(&mut self, handshake: Self::Handshake, why: GivenUp);
}

/// Why [`SlotOwner::given_up`] is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GivenUp {
    /// The connect was dropped in its handshake: cancelled, or a panic.
    Dropped,
    /// The connect had failed, and the next one, let in by a `disconnect()`,
    /// takes its place.
    Superseded,
}

/// The stored connection.
pub struct Stored<S> {
    /// Its client.
    pub client: Arc<WebSocketClient>,
    /// What the callbacks have been handed of it.
    pub delivered: Delivered,
    /// What the owner keeps with it.
    pub own: S,
}

/// A connect let in, until it is settled.
struct Connecting<H> {
    id: u64,
    /// `None` until [`Opening::handshake`]. The client is weak, as whoever
    /// is connecting it keeps it.
    handshake: Option<(Weak<WebSocketClient>, H)>,
}

/// A connect that failed by itself, while its [`FailedConnect`] lasts.
struct Failed<H> {
    id: u64,
    handshake: H,
    /// Whether it keeps other connects out; not after a `disconnect()`.
    holds: bool,
}

struct State<O: SlotOwner> {
    owner: O,
    stored: Option<Stored<O::Stored>>,
    connecting: Option<Connecting<O::Handshake>>,
    failed: Option<Failed<O::Handshake>>,
    /// The connect last let in; the first is 1.
    last_id: u64,
    /// How many `disconnect()`s there have been.
    disconnects: u64,
    /// See [`ConnectSlot::closed`].
    closed: bool,
}

impl<O: SlotOwner> State<O> {
    /// Take the connect `id` out, unless a `disconnect()` has.
    fn take_connecting(&mut self, id: u64) -> Option<Connecting<O::Handshake>> {
        self.connecting.take_if(|connecting| connecting.id == id)
    }

    /// Take the failed connect `id` out, unless the next one has.
    fn take_failed(&mut self, id: u64) -> Option<O::Handshake> {
        self.failed.take_if(|failed| failed.id == id).map(|failed| failed.handshake)
    }
}

/// How far the connect let in has got; see [`ConnectSlot::phase`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// None is under way.
    Idle,
    /// Let in, with no client yet.
    Opening,
    /// Its client can be aborted.
    Handshaking,
}

/// See the [module documentation](self). Clones share the slot.
pub struct ConnectSlot<O: SlotOwner>(Arc<Mutex<State<O>>>);

impl<O: SlotOwner> Clone for ConnectSlot<O> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

/// A [`ConnectSlot`] that does not keep its connection alive.
pub struct WeakConnectSlot<O: SlotOwner>(Weak<Mutex<State<O>>>);

impl<O: SlotOwner> WeakConnectSlot<O> {
    /// The slot, if it is still there.
    pub fn upgrade(&self) -> Option<ConnectSlot<O>> {
        self.0.upgrade().map(ConnectSlot)
    }
}

impl<O: SlotOwner> ConnectSlot<O> {
    /// An empty slot.
    pub fn new(owner: O) -> Self {
        Self(Arc::new(Mutex::new(State {
            owner,
            stored: None,
            connecting: None,
            failed: None,
            last_id: 0,
            disconnects: 0,
            closed: false,
        })))
    }

    /// A panic in a closure leaves whole values behind: each step takes out
    /// what it changes before it calls one, and puts in what that returned.
    fn lock(&self) -> MutexGuard<'_, State<O>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The slot without a hold on its connection.
    pub fn downgrade(&self) -> WeakConnectSlot<O> {
        WeakConnectSlot(Arc::downgrade(&self.0))
    }

    /// Begin a `connect()`. Call it on the calling thread, before anything
    /// else: a `disconnect()` before this one does not count, one after it
    /// does.
    pub fn begin(&self) -> Attempt<O> {
        Attempt { slot: self.clone(), disconnects: self.lock().disconnects }
    }

    /// Take everything a `disconnect()` has to close, and let the next
    /// connect in.
    ///
    /// `under_lock` changes what a new connect would share, before there can
    /// be one; it gets what was found, which this then returns.
    ///
    /// A connect that failed is not something to close. It no longer keeps
    /// others out (#480).
    pub fn disconnect<R>(
        &self,
        under_lock: impl FnOnce(&mut O, &mut Found<O>) -> R,
    ) -> (Found<O>, R) {
        let mut guard = self.lock();
        let state = &mut *guard;
        state.disconnects += 1;
        let mut found = Found {
            stored: state.stored.take(),
            aborted: state.connecting.take().map(|connecting| match connecting.handshake {
                // Its `Handshake` has yet to go, and keeps the client.
                Some((client, own)) => Aborted { client: client.upgrade(), handshake: Some(own) },
                None => Aborted { client: None, handshake: None },
            }),
        };
        if let Some(failed) = state.failed.as_mut() {
            failed.holds = false;
        }
        if !found.is_empty() {
            state.closed = true;
        }
        let result = under_lock(&mut state.owner, &mut found);
        drop(guard);
        (found, result)
    }

    /// Read the stored connection.
    pub fn with_stored<R>(&self, read: impl FnOnce(Option<&Stored<O::Stored>>) -> R) -> R {
        read(self.lock().stored.as_ref())
    }

    /// The stored connection's client.
    pub fn client(&self) -> Option<Arc<WebSocketClient>> {
        self.with_stored(|stored| stored.map(|stored| Arc::clone(&stored.client)))
    }

    /// Whether a `disconnect()` closed or aborted something, and no
    /// connection has been stored since.
    pub fn closed(&self) -> bool {
        self.lock().closed
    }

    /// Run `then` if the client is [`closed`](Self::closed) and no connect has
    /// been let in since, so it cannot undo what a later one sets in
    /// [`Opening::publish`].
    pub fn if_closed(&self, then: impl FnOnce()) {
        let state = self.lock();
        if state.closed && state.stored.is_none() && state.connecting.is_none() {
            then();
        }
    }

    /// How far the connect let in has got.
    pub fn phase(&self) -> Phase {
        match &self.lock().connecting {
            None => Phase::Idle,
            Some(Connecting { handshake: None, .. }) => Phase::Opening,
            Some(Connecting { handshake: Some(_), .. }) => Phase::Handshaking,
        }
    }

    /// The stored connection, as [`admit_with`] reads it.
    fn current(&self) -> Option<StoredConnection> {
        self.with_stored(|stored| {
            stored.map(|s| StoredConnection::new(Arc::clone(&s.client), s.delivered.clone()))
        })
    }
}

/// What a `disconnect()` has to close: the stored connection, a connect under
/// way, or both, as a new one may run while a connection that was lost is
/// still stored.
#[must_use = "what a disconnect() found is no longer in the slot: close it"]
pub struct Found<O: SlotOwner> {
    /// The stored connection.
    pub stored: Option<Stored<O::Stored>>,
    /// The connect under way.
    pub aborted: Option<Aborted<O::Handshake>>,
}

impl<O: SlotOwner> Found<O> {
    /// Whether there was nothing to close.
    pub fn is_empty(&self) -> bool {
        self.stored.is_none() && self.aborted.is_none()
    }
}

/// A connect that a `disconnect()` took out. It can no longer store its
/// connection, and returns `ConnectionAborted` (2010).
pub struct Aborted<H> {
    /// To [`disconnect()`](WebSocketClient::disconnect), which ends its
    /// connect. `None` if it had none yet: then it ends by itself.
    pub client: Option<Arc<WebSocketClient>>,
    /// What came with that client.
    pub handshake: Option<H>,
}

/// A `connect()` that has begun; see [`ConnectSlot::begin`]. Dropping it does
/// nothing, and takes no lock.
#[must_use = "a connect goes on with `admit()`"]
pub struct Attempt<O: SlotOwner> {
    slot: ConnectSlot<O>,
    /// [`State::disconnects`] as it began.
    disconnects: u64,
}

impl<O: SlotOwner> Gate for Attempt<O> {
    type Claim = Opening<O>;

    fn claim(&self) -> Result<Opening<O>, MarketDataError> {
        let mut guard = self.slot.lock();
        let state = &mut *guard;
        self.not_disconnected(state)?;
        if state.connecting.is_some() || state.failed.as_ref().is_some_and(|failed| failed.holds) {
            return Err(MarketDataError::AlreadyConnected);
        }
        if let Some(failed) = state.failed.take() {
            state.owner.given_up(failed.handshake, GivenUp::Superseded);
        }
        state.last_id += 1;
        state.connecting = Some(Connecting { id: state.last_id, handshake: None });
        Ok(Opening {
            place: Place { slot: self.slot.clone(), id: state.last_id },
            delivered: Delivered::default(),
        })
    }

    fn check(&self) -> Result<(), MarketDataError> {
        self.not_disconnected(&mut self.slot.lock())
    }
}

impl<O: SlotOwner> Attempt<O> {
    /// `ConnectionAborted` if there was a `disconnect()` since this began.
    fn not_disconnected(&self, state: &mut State<O>) -> Result<(), MarketDataError> {
        if state.disconnects == self.disconnects {
            return Ok(());
        }
        // It found nothing of this connect. The last thing to have happened,
        // unless something came after it.
        if state.stored.is_none() && state.connecting.is_none() {
            state.closed = true;
        }
        Err(MarketDataError::ConnectionAborted)
    }

    /// Decide what this connect does, as
    /// [`admission`](crate::websocket::aio::admission) has it: open a new
    /// connection, or wait here on the automatic reconnect of the stored one.
    ///
    /// # Errors
    ///
    /// - `AlreadyConnected` (2011) while the stored connection was last
    ///   handed over as up, or while another connect is let in, one that
    ///   failed and still has its [`FailedConnect`] included.
    /// - `ConnectionAborted` (2010) if there was a `disconnect()` since this
    ///   connect began, whatever has been stored since.
    /// - What the wait on a reconnect ended in: `ConnectionAborted` (2010) on
    ///   `disconnect()`, `ReconnectFailed` (3005), `AuthError`.
    pub async fn admit(self) -> Result<Admission<Opening<O>>, MarketDataError> {
        self.admit_waiting(|client| async move { client.wait_connected().await }).await
    }

    /// [`admit`](Self::admit), waiting on a reconnect through `wait`.
    async fn admit_waiting<W, F>(self, wait: W) -> Result<Admission<Opening<O>>, MarketDataError>
    where
        W: FnMut(Arc<WebSocketClient>) -> F,
        F: Future<Output = Result<(), MarketDataError>>,
    {
        admit_with(&self, || self.slot.current(), wait).await
    }
}

/// The place of a connect in the slot, given back when dropped.
struct Place<O: SlotOwner> {
    slot: ConnectSlot<O>,
    id: u64,
}

impl<O: SlotOwner> Drop for Place<O> {
    fn drop(&mut self) {
        let mut state = self.slot.lock();
        if let Some(Connecting { handshake: Some((_, own)), .. }) = state.take_connecting(self.id) {
            state.owner.given_up(own, GivenUp::Dropped);
        }
    }
}

/// A connect let in, that has yet to make its client. No other is let in
/// while it lasts, unless a `disconnect()` takes it out.
#[must_use = "dropping it lets another connect open a connection"]
pub struct Opening<O: SlotOwner> {
    place: Place<O>,
    delivered: Delivered,
}

impl<O: SlotOwner> Opening<O> {
    /// For what hands the new connection's events to the callbacks, to
    /// [`observe`](Delivered::observe) each of them first.
    pub fn delivered(&self) -> Delivered {
        self.delivered.clone()
    }

    /// Run `set`, which makes something of the new client visible as the
    /// current connection's, unless a later connect has been let in: this one
    /// has been aborted then, and is not to replace what that one set.
    pub fn publish(&self, set: impl FnOnce()) {
        let state = self.place.slot.lock();
        if state.last_id == self.place.id {
            set();
        }
    }

    /// Let a `disconnect()` abort `client`, about to connect, and get `own`.
    ///
    /// # Errors
    ///
    /// `own` back, if a `disconnect()` has come already: do not connect.
    pub fn handshake(
        self,
        client: Arc<WebSocketClient>,
        own: O::Handshake,
    ) -> Result<Handshake<O>, O::Handshake> {
        let Self { place, delivered } = self;
        {
            let mut state = place.slot.lock();
            match state.connecting.as_mut().filter(|connecting| connecting.id == place.id) {
                Some(connecting) => connecting.handshake = Some((Arc::downgrade(&client), own)),
                None => return Err(own),
            }
        }
        Ok(Handshake { place, client, delivered })
    }
}

/// A connect whose client is connecting.
///
/// Dropped, it is given up: its client goes, and the next connect is let in.
#[must_use = "dropping it gives the connect up"]
pub struct Handshake<O: SlotOwner> {
    // Before the client: a `disconnect()` that finds this connect finds that.
    place: Place<O>,
    client: Arc<WebSocketClient>,
    delivered: Delivered,
}

impl<O: SlotOwner> Handshake<O> {
    /// Settle this connect with the `result` of its client's `connect()`.
    ///
    /// Stored, the connection is there for other calls, counts as delivered,
    /// and no longer keeps the next connect out, all at once (#452).
    ///
    /// `store` makes what is kept with the connection of what came with the
    /// handshake; it also gets the connection it replaces, a lost one.
    /// `failed` gets what stays in the slot of a connect that failed, to let
    /// go of what nothing may wait for any longer.
    pub fn settle(
        self,
        result: Result<(), MarketDataError>,
        store: impl FnOnce(
            &Arc<WebSocketClient>,
            O::Handshake,
            Option<&mut Stored<O::Stored>>,
        ) -> O::Stored,
        failed: impl FnOnce(&mut O::Handshake),
    ) -> Settled<O> {
        let Self { place, client, delivered } = self;
        let mut guard = place.slot.lock();
        let state = &mut *guard;
        let own = state.take_connecting(place.id).and_then(|connecting| connecting.handshake);
        let Some((_, mut own)) = own else {
            drop(guard);
            let connected = result.is_ok();
            let error = match result {
                // A connect it had not begun is `ClientClosed` to core.
                Ok(()) | Err(MarketDataError::ClientClosed) => MarketDataError::ConnectionAborted,
                Err(error) => error,
            };
            return Settled::Aborted { error, client, connected };
        };
        if let Err(error) = result {
            failed(&mut own);
            state.failed = Some(Failed { id: place.id, handshake: own, holds: true });
            drop(guard);
            let hold = FailedConnect { slot: place.slot.clone(), id: place.id };
            return Settled::Failed { error, hold };
        }
        let own = store(&client, own, state.stored.as_mut());
        delivered.connect_succeeded();
        let replaced = state.stored.replace(Stored { client, delivered, own });
        state.closed = false;
        drop(guard);
        Settled::Stored { replaced }
    }
}

/// How a connect ended; see [`Handshake::settle`].
#[must_use = "a failed connect keeps others out until its `hold` is dropped"]
pub enum Settled<O: SlotOwner> {
    /// The connection is stored.
    Stored {
        /// The lost connection it replaced.
        replaced: Option<Stored<O::Stored>>,
    },
    /// A `disconnect()` took the connect out, and closes the client.
    Aborted {
        /// `ConnectionAborted` (2010), or what the attempt had already failed
        /// with.
        error: MarketDataError,
        /// The client, to drop.
        client: Arc<WebSocketClient>,
        /// Whether it had connected all the same.
        connected: bool,
    },
    /// The attempt failed by itself.
    Failed {
        /// Why.
        error: MarketDataError,
        /// Keeps the connect's place while it waits for its callbacks.
        hold: FailedConnect<O>,
    },
}

/// Held by a connect that failed for as long as it waits for its callbacks:
/// a connect that one of them makes is refused, or each would wait for the
/// next without end. A `disconnect()` lets the next one in (#480).
///
/// Drop it at once to not keep others out.
#[must_use = "dropping it lets the next connect in"]
pub struct FailedConnect<O: SlotOwner> {
    slot: ConnectSlot<O>,
    id: u64,
}

impl<O: SlotOwner> FailedConnect<O> {
    /// Let the next connect in, and take back what came with the handshake;
    /// `None` once a next one has taken this one's place.
    pub fn reclaim(self) -> Option<O::Handshake> {
        let own = self.slot.lock().take_failed(self.id);
        own
    }
}

impl<O: SlotOwner> Drop for FailedConnect<O> {
    fn drop(&mut self) {
        let own = self.slot.lock().take_failed(self.id);
        // The lock is released by now.
        drop(own);
    }
}

#[cfg(test)]
mod tests;
