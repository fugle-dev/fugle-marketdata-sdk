//! What the handoff tests of both clients share: a reader of a client's
//! queue that tells which items were queued together (#570).

use crate::websocket::stream_queue::QueueReceiver;
use crate::websocket::{ConnectionEvent, ConnectionState, StreamItem};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(10);

/// The items one wake-up found on the queue, and the client's state then.
#[derive(Debug, Clone)]
pub(crate) struct Batch {
    pub(crate) items: Vec<StreamItem>,
    pub(crate) state: ConnectionState,
}

impl Batch {
    fn authenticated(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item, StreamItem::Event(ConnectionEvent::Authenticated { .. })))
    }
}

type Hook = Box<dyn FnOnce() + Send>;

/// Empties the queue whenever it is woken. The queue wakes its reader on the
/// thread that queued something, right after releasing its lock, so items
/// queued under one lock are one [`Batch`], and items queued under two are
/// two: no timing is involved, as long as one thread queues at a time. What
/// another one queues while this reads ends up in the same batch.
///
/// It takes the place of the client's consumer.
pub(crate) struct QueueReader {
    rx: QueueReceiver,
    state: Arc<RwLock<ConnectionState>>,
    batches: Mutex<Vec<Batch>>,
    read: Condvar,
    at_authenticated: Mutex<Option<Hook>>,
}

impl QueueReader {
    pub(crate) fn start(rx: QueueReceiver, state: Arc<RwLock<ConnectionState>>) -> Arc<Self> {
        let reader = Arc::new(Self {
            rx,
            state,
            batches: Mutex::default(),
            read: Condvar::new(),
            at_authenticated: Mutex::default(),
        });
        reader.read_all();
        reader
    }

    /// Run `hook` once the next `Authenticated` has been read, on the thread
    /// that queued it: before that thread does anything else.
    pub(crate) fn at_authenticated(&self, hook: impl FnOnce() + Send + 'static) {
        *self.at_authenticated.lock().unwrap() = Some(Box::new(hook));
    }

    fn read_all(self: &Arc<Self>) {
        let waker = Waker::from(Arc::clone(self));
        let mut cx = Context::from_waker(&waker);
        let authenticated = {
            // Held while reading, so that batches are kept in queue order.
            let mut batches = self.batches.lock().unwrap();
            let mut items = Vec::new();
            while let Poll::Ready(Some(item)) = self.rx.poll_recv(&mut cx) {
                items.push(item);
            }
            if items.is_empty() {
                return;
            }
            let batch = Batch { items, state: self.state.read().unwrap().clone() };
            let authenticated = batch.authenticated();
            batches.push(batch);
            self.read.notify_all();
            authenticated
        };
        if authenticated {
            let hook = self.at_authenticated.lock().unwrap().take();
            if let Some(hook) = hook {
                hook();
            }
        }
    }

    /// Everything queued so far. Reads the queue once more: a closed one
    /// wakes nobody, so whatever was queued after the close is still on it.
    pub(crate) fn batches(self: &Arc<Self>) -> Vec<Batch> {
        self.read_all();
        self.batches.lock().unwrap().clone()
    }

    /// Wait until `connections` connections have authenticated and `more`
    /// batches have been read after the last one's `Authenticated`. Returns
    /// the batches from that one on. Blocks the calling thread.
    pub(crate) fn since_authenticated(&self, connections: usize, more: usize) -> Vec<Batch> {
        let since = |batches: &[Batch]| {
            let (at, _) =
                batches.iter().enumerate().filter(|(_, b)| b.authenticated()).nth(connections - 1)?;
            (batches.len() > at + more).then(|| batches[at..].to_vec())
        };
        let (batches, _) = self
            .read
            .wait_timeout_while(self.batches.lock().unwrap(), WAIT, |b| since(b).is_none())
            .unwrap();
        since(&batches).unwrap_or_else(|| panic!("not read in time: {batches:#?}"))
    }
}

impl Wake for QueueReader {
    fn wake(self: Arc<Self>) {
        self.read_all();
    }
}

/// `Authenticated` and the frame the handshake read were queued under one
/// lock. The Python and Node.js bindings rely on it: one that reads
/// `Authenticated` and then finds the queue empty takes the frame for
/// dropped, and lets `connect()` return before the frame is delivered.
pub(crate) fn assert_authenticated_with_its_frame(batch: &Batch) {
    match batch.items.as_slice() {
        [StreamItem::Event(ConnectionEvent::Authenticated { .. }), StreamItem::Message(frame)]
            if frame.event == "authenticated" => {}
        _ => panic!("expected Authenticated and its frame in one batch: {batch:#?}"),
    }
    assert_eq!(batch.state, ConnectionState::Connected);
}

/// A subscription that could not be sent again is an `Error` right after
/// `Authenticated` and its frame, read in the state `Connected`.
pub(crate) fn assert_failed_replay(batches: &[Batch], label: &str) {
    assert_authenticated_with_its_frame(&batches[0]);
    match batches[1].items.as_slice() {
        [StreamItem::Event(ConnectionEvent::Error(info))]
            if info.message.contains(&format!("Failed to resubscribe {label}")) => {}
        _ => panic!("expected the Error for {label}: {batches:#?}"),
    }
    assert_eq!(batches[1].state, ConnectionState::Connected);
}

/// The last thing read is the caller's close, and it was read once.
pub(crate) fn assert_closed_last(batches: &[Batch]) {
    let closes = |item: &&StreamItem| {
        matches!(item, StreamItem::Event(ConnectionEvent::Disconnected { will_reconnect: false, .. }))
    };
    let items: Vec<_> = batches.iter().flat_map(|batch| &batch.items).collect();
    assert_eq!(items.iter().filter(|item| closes(item)).count(), 1, "{items:#?}");
    assert!(items.last().is_some_and(closes), "{items:#?}");
}

/// How many times `Authenticated` was read.
pub(crate) fn authentications(batches: &[Batch]) -> usize {
    batches.iter().filter(|batch| batch.authenticated()).count()
}
