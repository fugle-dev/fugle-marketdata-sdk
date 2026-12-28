//! Messages handed from a connection's stream reader to `messages()`
//! iterators (#68).
//!
//! The reader is the only consumer of core's ordered stream, so messages no
//! `message` callback takes wait here for an iterator. The queue is bounded:
//! while it is full the reader stops taking items from core, whose own queue
//! then fills and drops (counted and reported by core). Lifecycle callbacks
//! queued behind those messages wait too, until an iterator reads or
//! `disconnect()` is called.

use marketdata_core::{ConnectionStateHandle, WebSocketMessage};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How often a reader blocked on a full queue re-checks its stop flag.
const STOP_POLL: Duration = Duration::from_millis(50);

struct State {
    items: VecDeque<WebSocketMessage>,
    closed: bool,
}

/// Bounded queue from the stream reader to the iterators.
pub(crate) struct Handoff {
    state: Mutex<State>,
    /// Signalled when an item is pushed or the queue closes.
    readable: Condvar,
    /// Signalled when an item is taken.
    writable: Condvar,
    /// `None`: unbounded.
    capacity: Option<usize>,
    /// The connection whose end lifts `capacity`.
    connection: Option<ConnectionStateHandle>,
    /// `messages()` iterators alive, each counted by [`Reader`].
    readers: AtomicUsize,
    /// Called while `push` waits on a closed connection.
    stalled_after_close: Option<Box<dyn Fn() + Send + Sync>>,
}

/// A `messages()` iterator's hold on the queue, counted while it is alive.
pub(crate) struct Reader(Arc<Handoff>);

impl Reader {
    pub(crate) fn new(handoff: Arc<Handoff>) -> Self {
        handoff.readers.fetch_add(1, Ordering::SeqCst);
        Self(handoff)
    }
}

impl std::ops::Deref for Reader {
    type Target = Arc<Handoff>;

    fn deref(&self) -> &Arc<Handoff> {
        &self.0
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.0.readers.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Handoff {
    pub(crate) fn new(capacity: Option<usize>) -> Self {
        Self {
            state: Mutex::new(State {
                items: VecDeque::new(),
                closed: false,
            }),
            readable: Condvar::new(),
            writable: Condvar::new(),
            capacity,
            connection: None,
            readers: AtomicUsize::new(0),
            stalled_after_close: None,
        }
    }

    /// No longer make `push` wait once `connection` is closed and no
    /// iterator is alive. What is left to push then is what core had queued,
    /// so it stays bounded.
    pub(crate) fn unbounded_once_closed(mut self, connection: ConnectionStateHandle) -> Self {
        self.connection = Some(connection);
        self
    }

    /// Call `hook` while an idle iterator keeps `push` waiting on a closed
    /// connection. It runs without the queue's lock, and more than once.
    pub(crate) fn when_stalled_after_close(mut self, hook: impl Fn() + Send + Sync + 'static) -> Self {
        self.stalled_after_close = Some(Box::new(hook));
        self
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queue `message`, waiting while the queue is full. Once `stop` is set a
    /// message that would wait is discarded instead, so `disconnect()` never
    /// waits on an iterator nobody reads.
    ///
    /// `before_wait` is called once before the first wait, if there is one,
    /// without the queue's lock: what keeps an iterator from being made has to
    /// go first (#586).
    pub(crate) fn push(&self, message: WebSocketMessage, stop: &AtomicBool, before_wait: impl FnOnce()) {
        let mut before_wait = Some(before_wait);
        let mut state = self.lock();
        while self.capacity.is_some_and(|capacity| state.items.len() >= capacity) {
            if stop.load(Ordering::SeqCst) || state.closed {
                return;
            }
            if self.connection.as_ref().is_some_and(ConnectionStateHandle::is_closed) {
                // Nobody is reading, and an iterator made later gets it all.
                if self.readers.load(Ordering::SeqCst) == 0 {
                    break;
                }
                if let Some(hook) = &self.stalled_after_close {
                    drop(state);
                    hook();
                    state = self.lock();
                }
            }
            if let Some(before_wait) = before_wait.take() {
                drop(state);
                before_wait();
                state = self.lock();
                // There may be room by now, or no more use in waiting.
                continue;
            }
            state = self
                .writable
                .wait_timeout(state, STOP_POLL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        state.items.push_back(message);
        drop(state);
        self.readable.notify_one();
    }

    /// No more messages will be pushed: iterators stop once they have read
    /// what is queued.
    pub(crate) fn close(&self) {
        self.lock().closed = true;
        self.readable.notify_all();
        self.writable.notify_all();
    }

    fn take(&self, state: &mut State) -> Option<WebSocketMessage> {
        let message = state.items.pop_front()?;
        self.writable.notify_one();
        Some(message)
    }

    /// Next message without waiting; `None` when none is queued.
    pub(crate) fn try_receive(&self) -> Option<WebSocketMessage> {
        let mut state = self.lock();
        self.take(&mut state)
    }

    /// Wait up to `timeout` for a message to be queued, without taking it.
    ///
    /// `Ok(true)` when one is queued, `Ok(false)` when the timeout elapsed
    /// first, `Err(())` once the queue is closed and drained. Another reader
    /// may take the message before the caller does.
    pub(crate) fn wait_readable(&self, timeout: Duration) -> Result<bool, ()> {
        let state = self.lock();
        let (state, _) = self
            .readable
            .wait_timeout_while(state, timeout, |state| state.items.is_empty() && !state.closed)
            .unwrap_or_else(PoisonError::into_inner);
        if !state.items.is_empty() {
            Ok(true)
        } else if state.closed {
            Err(())
        } else {
            Ok(false)
        }
    }

    /// Hand on a wake-up that `wait_readable` gave a caller which takes
    /// nothing: `push` wakes one reader per message, so another reader is
    /// woken if a message is still queued.
    pub(crate) fn pass_wakeup(&self) {
        if !self.lock().items.is_empty() {
            self.readable.notify_one();
        }
    }

    /// Closed and drained: no message will be readable again.
    pub(crate) fn is_finished(&self) -> bool {
        let state = self.lock();
        state.closed && state.items.is_empty()
    }

    /// Next message, waiting up to `timeout` (`None`: indefinitely).
    ///
    /// `Ok(None)` when the timeout elapsed first, `Err(())` once the queue is
    /// closed and drained.
    pub(crate) fn receive(&self, timeout: Option<Duration>) -> Result<Option<WebSocketMessage>, ()> {
        let deadline = timeout.map(|timeout| Instant::now() + timeout);
        let mut state = self.lock();
        loop {
            if let Some(message) = self.take(&mut state) {
                return Ok(Some(message));
            }
            if state.closed {
                return Err(());
            }
            state = match deadline {
                None => self.readable.wait(state).unwrap_or_else(PoisonError::into_inner),
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Ok(None);
                    }
                    self.readable
                        .wait_timeout(state, deadline - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    fn message(id: u32) -> WebSocketMessage {
        WebSocketMessage::parse(&format!(r#"{{"event":"data","id":"{id}"}}"#)).unwrap()
    }

    /// Once, before the wait, and not at all when there is room (#586).
    #[test]
    fn before_wait_is_called_only_when_push_waits() {
        let handoff = Arc::new(Handoff::new(Some(1)));
        let stop = AtomicBool::new(false);
        handoff.push(message(0), &stop, || panic!("there was room"));

        let calls = AtomicUsize::new(0);
        thread::scope(|scope| {
            let pushing = scope.spawn(|| {
                handoff.push(message(1), &stop, || {
                    calls.fetch_add(1, Ordering::SeqCst);
                })
            });
            // Long enough to wait more than once.
            thread::sleep(STOP_POLL * 3);
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            assert!(!pushing.is_finished());
            assert_eq!(handoff.try_receive().and_then(|m| m.id), Some("0".into()));
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(handoff.try_receive().and_then(|m| m.id), Some("1".into()));
    }

    /// The room `before_wait` makes is used without waiting.
    #[test]
    fn push_looks_again_after_before_wait() {
        let handoff = Handoff::new(Some(1));
        let stop = AtomicBool::new(false);
        handoff.push(message(0), &stop, || {});
        let mut taken = None;
        handoff.push(message(1), &stop, || taken = handoff.try_receive());
        assert_eq!(taken.and_then(|m| m.id), Some("0".into()));
        assert_eq!(handoff.try_receive().and_then(|m| m.id), Some("1".into()));
    }

    #[test]
    fn full_queue_holds_the_reader_until_an_iterator_reads() {
        let handoff = Arc::new(Handoff::new(Some(1)));
        let stop = Arc::new(AtomicBool::new(false));
        handoff.push(message(0), &stop, || {});
        let reader = {
            let (handoff, stop) = (Arc::clone(&handoff), Arc::clone(&stop));
            thread::spawn(move || handoff.push(message(1), &stop, || {}))
        };
        thread::sleep(Duration::from_millis(100));
        assert!(!reader.is_finished(), "push must wait while the queue is full");
        assert_eq!(handoff.try_receive().and_then(|m| m.id), Some("0".into()));
        reader.join().unwrap();
        assert_eq!(handoff.try_receive().and_then(|m| m.id), Some("1".into()));
    }

    #[test]
    fn stop_discards_a_message_that_would_wait() {
        let handoff = Arc::new(Handoff::new(Some(1)));
        let stop = Arc::new(AtomicBool::new(false));
        handoff.push(message(0), &stop, || {});
        let reader = {
            let (handoff, stop) = (Arc::clone(&handoff), Arc::clone(&stop));
            thread::spawn(move || handoff.push(message(1), &stop, || {}))
        };
        stop.store(true, Ordering::SeqCst);
        reader.join().unwrap();
        // What was already queued stays readable.
        assert_eq!(handoff.try_receive().and_then(|m| m.id), Some("0".into()));
        assert!(handoff.try_receive().is_none());
    }

    #[test]
    fn receive_times_out_then_ends_once_closed_and_drained() {
        let handoff = Handoff::new(None);
        let stop = AtomicBool::new(false);
        assert_eq!(handoff.receive(Some(Duration::from_millis(20))).map(|m| m.is_none()), Ok(true));
        handoff.push(message(0), &stop, || {});
        handoff.close();
        assert!(matches!(handoff.receive(None), Ok(Some(_))));
        assert!(handoff.receive(None).is_err());
    }

    #[test]
    fn wait_readable_reports_a_queued_message_and_leaves_it() {
        let handoff = Handoff::new(None);
        let stop = AtomicBool::new(false);
        assert_eq!(handoff.wait_readable(Duration::from_millis(20)), Ok(false));
        handoff.push(message(0), &stop, || {});
        assert_eq!(handoff.wait_readable(Duration::from_millis(20)), Ok(true));
        handoff.close();
        // Closed, not drained: the message is still there to take.
        assert_eq!(handoff.wait_readable(Duration::from_millis(20)), Ok(true));
        assert_eq!(handoff.try_receive().and_then(|m| m.id), Some("0".into()));
        assert_eq!(handoff.wait_readable(Duration::from_millis(20)), Err(()));
    }

    #[test]
    fn pass_wakeup_wakes_a_reader_only_while_a_message_is_queued() {
        let handoff = Arc::new(Handoff::new(None));
        let (woken_tx, woken_rx) = std::sync::mpsc::channel();
        let reader = {
            let handoff = Arc::clone(&handoff);
            thread::spawn(move || {
                let mut state = handoff.lock();
                // Queued without a notification, as when another waiter took it.
                state.items.push_back(message(0));
                state = handoff.readable.wait(state).unwrap();
                woken_tx.send(state.items.len()).unwrap();
            })
        };
        // The reader holds the lock until it waits, so this runs after.
        thread::sleep(Duration::from_millis(50));
        handoff.pass_wakeup();
        assert_eq!(woken_rx.recv_timeout(Duration::from_secs(5)), Ok(1));
        reader.join().unwrap();

        assert!(!handoff.is_finished());
        handoff.close();
        assert!(!handoff.is_finished(), "closed, but a message is still queued");
        assert!(handoff.try_receive().is_some());
        assert!(handoff.is_finished());
        handoff.pass_wakeup(); // nothing queued: no-op
    }

    #[test]
    fn close_wakes_a_waiting_iterator() {
        let handoff = Arc::new(Handoff::new(Some(4)));
        let iterator = {
            let handoff = Arc::clone(&handoff);
            thread::spawn(move || handoff.receive(None).is_err())
        };
        thread::sleep(Duration::from_millis(50));
        handoff.close();
        assert!(iterator.join().unwrap());
    }
}
