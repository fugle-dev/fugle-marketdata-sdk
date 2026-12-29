//! Ending a connection of the async client (#573): one that was lost, before
//! the next is opened, and one that `reconnect()` replaces.

use crate::websocket::aio::writer::Writers;
use crate::websocket::aio::{WsSink, WsStream, DEFAULT_SHUTDOWN_TIMEOUT};
use crate::websocket::sync::owner_thread::CLOSE_ACK_DEADLINE;
use futures_util::{SinkExt, StreamExt};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex, Notify};
use tokio::task::JoinHandle;
use tokio::time::{timeout, Duration};
use tokio_tungstenite::tungstenite::Message;

/// How long a lost connection gets to take its Close frame: the most it can
/// delay the reconnect. Only a server that is not reading uses it up.
const LOST_CLOSE_TIMEOUT: Duration = Duration::from_millis(500);

/// Whether a dispatch task is to stop: the client is being closed, or
/// `reconnect()` replaces the connection of this task.
#[derive(Debug)]
pub(crate) struct Stop {
    shutdown_requested: Arc<AtomicBool>,
    /// Of one task, and never cleared: a `reconnect()` given up halfway has
    /// nothing to take back.
    replaced: AtomicBool,
    /// The client's `shutdown_notify`, notified after either flag is set.
    pub(crate) notify: Arc<Notify>,
    /// Test hook: [`stopping`](Self::stopping) has read the flags, and is
    /// about to return. [`stopped`](Self::stopped) does not pass it.
    #[cfg(test)]
    pub(crate) flags_read: crate::websocket::sync::owner_thread::TestPause,
}

impl Stop {
    pub(crate) fn new(shutdown_requested: Arc<AtomicBool>, notify: Arc<Notify>) -> Self {
        Self {
            shutdown_requested,
            replaced: AtomicBool::new(false),
            notify,
            #[cfg(test)]
            flags_read: Default::default(),
        }
    }

    pub(crate) fn stopping(&self) -> bool {
        let stopping = self.flagged();
        #[cfg(test)]
        self.flags_read.reached();
        stopping
    }

    fn flagged(&self) -> bool {
        self.closing() || self.replaced()
    }

    /// Whether the client is being closed, so that no connection follows. Not
    /// so for a connection that is only [`replaced`](Self::replaced):
    /// `reconnect()` is about to open another.
    pub(crate) fn closing(&self) -> bool {
        self.shutdown_requested.load(Ordering::SeqCst)
    }

    pub(crate) fn replaced(&self) -> bool {
        self.replaced.load(Ordering::SeqCst)
    }

    /// The caller notifies [`notify`](Self::notify) next.
    pub(crate) fn replace(&self) {
        self.replaced.store(true, Ordering::SeqCst);
    }

    /// Wait until [`stopping`](Self::stopping).
    pub(crate) async fn stopped(&self) {
        notified_when(&self.notify, || self.flagged()).await;
    }
}

/// Wait until `flag` reads true. Whoever sets it notifies `notify` after.
pub(crate) async fn notified_when(notify: &Notify, flag: impl Fn() -> bool) {
    loop {
        // Registered before the flag is read, so the wake-up is not missed.
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if flag() {
            return;
        }
        notified.await;
    }
}

/// A dispatch task, as the client keeps it.
#[derive(Debug)]
pub(crate) struct DispatchTask {
    pub(crate) handle: JoinHandle<()>,
    pub(crate) stop: Arc<Stop>,
}

/// The write half of the client's connection, and its writer.
pub(crate) struct WriteSide<'a> {
    pub(crate) ws_sink: &'a Mutex<Option<WsSink>>,
    pub(crate) write_tx: &'a Mutex<Option<mpsc::Sender<String>>>,
    pub(crate) writer_handle: &'a Mutex<Option<JoinHandle<()>>>,
    pub(crate) writers: &'a Writers,
}

impl WriteSide<'_> {
    /// Stop the writer, dropping what is queued. Callers waiting for room in
    /// the queue get an error once it is gone.
    async fn stop_writer(&self) {
        *self.write_tx.lock().await = None;
        let writer = self.writer_handle.lock().await.take();
        if let Some(writer) = writer {
            writer.abort();
            let _ = writer.await;
        }
    }

    /// Stop the writer, dropping what is queued, and close the socket: with a
    /// Close frame, or the answer to the server's, if it is taken within
    /// [`LOST_CLOSE_TIMEOUT`]. Does nothing if there is no connection.
    ///
    /// One lock is held at a time, and none while waiting for the
    /// server. The write half is this future's once taken: dropped, it closes
    /// the socket.
    pub(crate) async fn close(&self) {
        self.stop_writer().await;
        #[cfg(test)]
        self.writers.before_close.reached().await;
        let close = async {
            let sink = self.ws_sink.lock().await.take();
            if let Some(mut sink) = sink {
                send_close(&mut sink).await;
            }
        };
        if timeout(LOST_CLOSE_TIMEOUT, close).await.is_err() {
            crate::tracing_compat::debug!(
                target: "fugle_marketdata::ws",
                "socket closed without a Close frame: the server is not reading"
            );
        }
    }
}

/// Send a Close frame, or the answer to the server's.
async fn send_close(sink: &mut WsSink) {
    // An aborted writer may have left a frame in the sink, which fails if the
    // server's Close has been read. It is gone then, and the answer is not.
    if sink.close().await.is_err() {
        let _ = sink.close().await;
    }
}

/// [`WriteSide::close`] for a connection that was lost, by its dispatch task.
/// Ends at once when the task is to stop; what is left is for whoever stops
/// it.
pub(crate) async fn close_lost(write_side: &WriteSide<'_>, stop: &Stop) {
    tokio::select! {
        // First, so that a Close that can be sent is.
        biased;
        () = write_side.close() => {}
        () = stop.stopped() => {}
    }
}

/// Close a connection that `reconnect()` replaces, by its dispatch task, once
/// the writer was told to finish ([`Writers::finish`]): what is queued is
/// written, then a Close frame, and the server is given
/// [`CLOSE_ACK_DEADLINE`] to answer, all within [`DEFAULT_SHUTDOWN_TIMEOUT`]
/// as on the sync client. This task ends it, also if the `reconnect()` was
/// given up.
///
/// Reads meanwhile, and drops what it reads: a socket closed with data unread
/// resets the connection, and the server may then lose what it had not read
/// yet (#478).
pub(crate) async fn close_replaced(mut ws_read: WsStream, write_side: &WriteSide<'_>) {
    let write = async {
        // Not before the writer is gone: it locks the sink for each frame,
        // and would find it taken with frames still queued.
        write_side.writers.running.closed().await;
        let mut sink = write_side.ws_sink.lock().await.take();
        if let Some(sink) = sink.as_mut() {
            send_close(sink).await;
        }
        sink
    };
    let read = async {
        while let Some(Ok(message)) = ws_read.next().await {
            if matches!(message, Message::Close(_)) {
                break;
            }
            // As in the dispatch loop: a busy server never lets this wait.
            tokio::task::coop::consume_budget().await;
        }
    };
    let close = async {
        tokio::pin!(write, read);
        tokio::select! {
            _sink = write.as_mut() => {
                let _ = timeout(CLOSE_ACK_DEADLINE, read).await;
            }
            // The server closed first; it is still answered.
            () = read.as_mut() => drop(write.await),
        }
    };
    if timeout(DEFAULT_SHUTDOWN_TIMEOUT, close).await.is_err() {
        // The server is not reading. A writer in the middle of a write holds
        // the sink.
        write_side.stop_writer().await;
        *write_side.ws_sink.lock().await = None;
    }
}
