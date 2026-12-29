//! Single-writer task that drains outbound JSON frames into the WS sink.

use crate::websocket::aio::socket::{WriteHalf, Writes};
use crate::websocket::aio::WsSink;
use crate::websocket::stream_queue::StreamSender;
use crate::websocket::ConnectionEvent;
use crate::MarketDataError;
use futures_util::SinkExt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, PoisonError};
use tokio::sync::mpsc as tokio_mpsc;
use tokio::sync::oneshot;
use tokio::sync::watch;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::{self, Message};

/// A failed write, handed from the writer task to its dispatch loop.
#[derive(Debug)]
pub(crate) struct WriteFailure {
    pub(crate) error: MarketDataError,
    pub(crate) message: String,
}

/// Outbound queue capacity. Generous for a ping-every-30s + occasional
/// sub/unsub workload while staying small enough to surface backpressure if
/// the sink stalls.
const WRITE_QUEUE_CAPACITY: usize = 64;

/// What a client's writer tasks, one per connection, share.
#[derive(Debug, Default)]
pub(crate) struct Writers {
    /// Generation of the connection whose writer is current. Each new writer
    /// takes the next generation; [`retire_writer`] moves past the current
    /// one once its connection is gone, so its writer stays silent (#105).
    pub(crate) generation: AtomicU64,
    /// Each writer task holds a receiver for as long as it exists: a graceful
    /// close waits for them to be gone, and the outbound queue with them
    /// written, before its Close frame (#478).
    pub(crate) running: watch::Sender<()>,
    /// Set when a close is given up: whatever is stopping the writer then
    /// leaves the sink to it, and the socket with it, while it is writing.
    pub(crate) abandoned: AtomicBool,
    /// Tells the current writer to finish; see [`finish`](Self::finish).
    finish: std::sync::Mutex<Option<oneshot::Sender<()>>>,
    /// Test hook: a connection being closed, its writer gone, before its
    /// write half is taken.
    #[cfg(test)]
    pub(crate) before_close: crate::websocket::aio::connect_wait::TestPause,
}

impl Writers {
    /// Have the current writer take nothing more, write what is queued and
    /// end. Callers waiting for room in the queue get an error at once, also
    /// while the writer is stuck in a write.
    pub(crate) fn finish(&self) {
        if let Some(finish) = self.finish.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ = finish.send(());
        }
    }
}

/// Clears an [`abandoned`](Writers::abandoned) sink as the writer task ends,
/// aborted in the middle of a write included.
struct ReleaseSink {
    ws_sink: Arc<Mutex<Option<WsSink>>>,
    writers: Arc<Writers>,
}

impl Drop for ReleaseSink {
    fn drop(&mut self) {
        if self.writers.abandoned.load(Ordering::SeqCst) {
            // Locked otherwise only by a close, which clears it itself.
            if let Ok(mut sink) = self.ws_sink.try_lock() {
                *sink = None;
            }
        }
    }
}

/// Make the current writer stale: a failed write it has yet to report is
/// dropped instead of reported as `Error`.
pub(crate) fn retire_writer(writers: &Writers) {
    writers.generation.fetch_add(1, Ordering::SeqCst);
}

/// [`start_writer_with`] on an empty channel.
#[cfg(test)]
pub(crate) async fn start_writer(
    write_half: WriteHalf,
    ws_sink: &Arc<Mutex<Option<WsSink>>>,
    write_tx: &Mutex<Option<tokio_mpsc::Sender<String>>>,
    writer_handle: &Mutex<Option<JoinHandle<()>>>,
    writers: &Arc<Writers>,
    stream: StreamSender,
    shutdown_requested: Option<&AtomicBool>,
) -> Option<(tokio_mpsc::Sender<String>, oneshot::Receiver<WriteFailure>)> {
    let queue = || {
        let (tx, rx) = write_queue(0);
        (tx, rx, ())
    };
    let stopping = || shutdown_requested.is_some_and(|flag| flag.load(Ordering::SeqCst));
    start_writer_with(write_half, ws_sink, write_tx, writer_handle, writers, stream, stopping, queue)
        .await
        .map(|(tx, write_failed, ())| (tx, write_failed))
}

/// An outbound channel with room for `queued` frames on top of the usual
/// capacity.
pub(crate) fn write_queue(queued: usize) -> (tokio_mpsc::Sender<String>, tokio_mpsc::Receiver<String>) {
    tokio_mpsc::channel(WRITE_QUEUE_CAPACITY + queued)
}

/// Install `write_half` as the connection's write half and spawn its writer.
///
/// The previous writer is stopped and awaited before it is installed, so none
/// of its queued frames can reach the new socket (#105). From here on a failed
/// write is reported by the new writer, whoever made it (#584). The new sender
/// goes into `write_tx`, the task into `writer_handle`. Returns the new
/// sender, the receiver of the new writer's failed write for its dispatch
/// loop, and what `queue` returned.
///
/// `queue` makes the outbound channel (see [`write_queue`]): it runs once
/// the previous writer is gone, before the sender is published and before
/// the writer is spawned, with nothing awaited in between. What it puts on
/// the channel is therefore written first, and only after it has returned.
///
/// Once `stopping` returns true, nothing is installed, `write_half` is dropped
/// and `None` is returned (#110). It is called while `write_tx` is held: a
/// shutdown or `reconnect()` sets its flag before clearing `write_tx`, so a
/// writer installed here is always the one it clears and closes.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn start_writer_with<T>(
    write_half: WriteHalf,
    ws_sink: &Arc<Mutex<Option<WsSink>>>,
    write_tx: &Mutex<Option<tokio_mpsc::Sender<String>>>,
    writer_handle: &Mutex<Option<JoinHandle<()>>>,
    writers: &Arc<Writers>,
    stream: StreamSender,
    stopping: impl Fn() -> bool,
    queue: impl FnOnce() -> (tokio_mpsc::Sender<String>, tokio_mpsc::Receiver<String>, T),
) -> Option<(tokio_mpsc::Sender<String>, oneshot::Receiver<WriteFailure>, T)> {
    // Both slots are held from here on, so nothing awaits once the writer is
    // spawned: a caller aborted inside this call cannot lose its handle.
    let mut write_tx = write_tx.lock().await;
    if stopping() {
        return None;
    }
    let mut writer_handle = writer_handle.lock().await;
    if let Some(previous) = writer_handle.take() {
        previous.abort();
        let _ = previous.await;
    }
    let WriteHalf { sink, writes } = write_half;
    *ws_sink.lock().await = Some(sink);

    let (tx, rx, queued) = queue();
    let (write_failed_tx, write_failed_rx) = oneshot::channel();
    let (finish_tx, finish_rx) = oneshot::channel();
    *writers.finish.lock().unwrap_or_else(PoisonError::into_inner) = Some(finish_tx);
    let current = writers.generation.fetch_add(1, Ordering::SeqCst) + 1;
    writes.keep_failure();
    let task = run_writer_task(
        writes,
        rx,
        finish_rx,
        Arc::clone(ws_sink),
        stream,
        write_failed_tx,
        Arc::clone(writers),
        current,
    );
    *writer_handle = Some(tokio::spawn(holding(task, writers.running.subscribe())));
    *write_tx = Some(tx.clone());
    Some((tx, write_failed_rx, queued))
}

/// Run `task`, dropping `_held` only once `task` is gone, aborted or not.
pub(crate) async fn holding(task: impl std::future::Future<Output = ()>, _held: watch::Receiver<()>) {
    task.await;
}

/// Single-writer task body. Drains pre-serialized JSON strings from `rx`
/// and writes them as text frames to the shared `ws_sink`. Exits when the
/// channel closes or when a write fails. `finish` closes the channel, with
/// what is queued still written (#573).
///
/// A failed write ends the connection, as it does on the sync client: the
/// error goes to this connection's dispatch loop through `write_failed`,
/// which reports `Error` then `Disconnected` and decides on reconnecting
/// (#97). With no dispatch loop left to take it, `Error` is reported here,
/// unless this writer's connection was retired or replaced (#105).
#[allow(clippy::too_many_arguments)]
async fn run_writer_task(
    writes: Arc<Writes>,
    mut rx: tokio_mpsc::Receiver<String>,
    mut finish: oneshot::Receiver<()>,
    ws_sink: Arc<Mutex<Option<WsSink>>>,
    stream: StreamSender,
    write_failed: oneshot::Sender<WriteFailure>,
    writers: Arc<Writers>,
    current: u64,
) {
    // Dropped after the guard of a write in progress.
    let _release = ReleaseSink { ws_sink: Arc::clone(&ws_sink), writers: Arc::clone(&writers) };
    let mut finishing = false;
    loop {
        let text = tokio::select! {
            biased;
            // First, as nothing after it is sent: of a frame written below, or
            // of the Pong for a Ping, which the dispatch loop's read writes
            // (#584). Either looked like a success there.
            e = writes.failure() => {
                report_failure(tungstenite::Error::Io(e), write_failed, &writers, current, &stream);
                return;
            }
            _ = &mut finish, if !finishing => {
                finishing = true;
                rx.close();
                continue;
            }
            text = rx.recv() => text,
        };
        let Some(text) = text else { break };
        let mut sink_guard = ws_sink.lock().await;
        let Some(sink) = sink_guard.as_mut() else {
            // Sink has been cleared (disconnect/force_close). Stop draining.
            break;
        };
        let mut write = sink.send(Message::Text(text.into()));
        let written = loop {
            tokio::select! {
                biased;
                // Whoever waits for room need not wait for this write.
                _ = &mut finish, if !finishing => {
                    finishing = true;
                    rx.close();
                }
                written = &mut write => break written,
            }
        };
        if let Err(e) = written {
            report_failure(e, write_failed, &writers, current, &stream);
            return;
        }
    }
}

/// Hand a failed write to the dispatch loop, or report it here if there is
/// none left to take it.
fn report_failure(
    e: tungstenite::Error,
    write_failed: oneshot::Sender<WriteFailure>,
    writers: &Writers,
    current: u64,
    stream: &StreamSender,
) {
    // Same wording as the sync client's write error.
    let failure = WriteFailure {
        message: format!("WebSocket write error: {e}"),
        error: MarketDataError::from_tungstenite(e),
    };
    if let Err(failure) = write_failed.send(failure) {
        // Not after the client's close has been reported (#159).
        // `force_close()` retires the writer before it reports the close, so
        // the generation check catches nearly all of it; what is left is the
        // few instructions between that load and the emit. No seam reproduces
        // that deterministically, so this gate has no test of its own: it is
        // covered by the `emit_unless_closed` tests only.
        if writers.generation.load(Ordering::SeqCst) == current {
            stream.emit_unless_closed(ConnectionEvent::error_with_message(
                &failure.error,
                failure.message,
            ));
        }
    }
}
