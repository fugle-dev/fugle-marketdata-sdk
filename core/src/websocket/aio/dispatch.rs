//! Async dispatch loop: reads frames from the WS stream, parses, and pushes
//! messages onto the client's stream, and sends the health check's probe.

use crate::models::WebSocketMessage;
use crate::tracing_compat::debug;
use crate::websocket::aio::closing::Stop;
use crate::websocket::aio::writer::WriteFailure;
use crate::websocket::aio::{SharedState, WsStream};
use crate::websocket::inbound::{
    After, Data, End, Inbound, WRITE_FAILURE_DRAIN_LIMIT, WRITE_FAILURE_DRAIN_TIME,
};
use crate::websocket::liveness::{
    probe_frame, FailWaitersOnDrop, LatencyWaiters, Liveness, LivenessAction,
};
use crate::websocket::stream_queue::StreamSender;
use crate::websocket::protocol::frame_unsubscribe;
use crate::websocket::{HealthCheckConfig, ReconnectionManager, SubscriptionManager};
use crate::MarketDataError;
use futures_util::future::BoxFuture;
use futures_util::{FutureExt, StreamExt};
use std::sync::Arc;
use tokio::sync::mpsc::error::{SendError, TrySendError};
use tokio::sync::{mpsc as tokio_mpsc, oneshot, Mutex};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

/// How [`dispatch_messages`] ended.
pub(crate) enum Ended {
    /// The connection is over.
    Lost(After),
    /// `reconnect()` replaces the connection, which is still up. Nothing was
    /// reported.
    Replaced,
}

/// A failed write, held back while the frames received before it are read.
struct PendingWriteFailure {
    failure: WriteFailure,
    /// Frames read so far.
    read: usize,
    /// When reading them ends.
    until: Instant,
    /// Whether a frame had to be waited for. A read that fails from then on
    /// was not known of when the write failed, and is not reported instead.
    waited: bool,
}

/// What ended one wait of the dispatch loop.
enum Next {
    /// The client is being closed, or the connection replaced.
    Stop,
    Frame(Option<Result<Message, tokio_tungstenite::tungstenite::Error>>),
    /// The liveness deadline passed; poll the liveness state again.
    Deadline,
    /// A probe held back by a full write queue has been queued.
    ProbeQueued,
    /// The wait of a [`HeldAck`] ended: with room in the write queue, or
    /// without once its writer takes nothing more.
    Room(Option<tokio_mpsc::OwnedPermit<String>>),
    /// The writer failed; frames already received are read first.
    WriteFailed(WriteFailure),
    /// No more frames are read after a failed write: report it.
    ReportWriteFailure(WriteFailure),
    WriterGone,
}

/// A `subscribed` message waiting for room in a full write queue, to queue the
/// unsubscribe it may call for. Its ids are not recorded yet.
struct HeldAck {
    message: WebSocketMessage,
    /// The queue `room` is of.
    queue: tokio_mpsc::Sender<String>,
    room: BoxFuture<'static, Result<tokio_mpsc::OwnedPermit<String>, SendError<()>>>,
}

/// Record the ids of a `subscribed` message, and queue on `room` the
/// unsubscribe frame for subscriptions unsubscribed before this ack (#136).
/// Without room the frame is dropped: the connection is going away, and its
/// subscriptions with it. Nothing of a replaced connection is recorded.
///
/// The caller holds the write slot, so that a `subscribe()` made after the ids
/// were recorded cannot queue its frame ahead of the unsubscribe (#623).
fn record_ack(
    inbound: &Inbound<'_>,
    message: &WebSocketMessage,
    subscriptions: &SubscriptionManager,
    stop: &Stop,
    room: Option<tokio_mpsc::OwnedPermit<String>>,
) {
    if stop.replaced() {
        return;
    }
    let cancels = inbound.acks(message);
    if cancels.is_empty() {
        return;
    }
    #[cfg(test)]
    subscriptions.cancel_due.reached();
    #[cfg(not(test))]
    let _ = subscriptions;
    if let (Some(room), Ok(frame)) = (room, frame_unsubscribe(cancels)) {
        room.send(frame);
    }
}

/// Record and deliver a `subscribed` message. With the write queue full and
/// `may_wait`, it is returned instead, to be passed to [`release_ack`].
async fn take_ack(
    write_tx: &Mutex<Option<tokio_mpsc::Sender<String>>>,
    inbound: &Inbound<'_>,
    message: WebSocketMessage,
    subscriptions: &SubscriptionManager,
    stream: &StreamSender,
    stop: &Stop,
    may_wait: bool,
) -> Option<HeldAck> {
    #[cfg(test)]
    subscriptions.ack_read.reached();
    // Nothing is awaited while the slot is held.
    let slot = write_tx.lock().await;
    let mut room = None;
    // Cancels are added with the slot held, so there is none to miss.
    if !stop.replaced() && subscriptions.has_pending_cancels() {
        if let Some(queue) = slot.as_ref() {
            match queue.clone().try_reserve_owned() {
                Ok(permit) => room = Some(permit),
                Err(TrySendError::Full(queue)) if may_wait => {
                    return Some(HeldAck {
                        message,
                        room: queue.clone().reserve_owned().boxed(),
                        queue,
                    });
                }
                Err(_) => {}
            }
        }
    }
    record_ack(inbound, &message, subscriptions, stop, room);
    drop(slot);
    stream.push_message(message);
    None
}

/// Record and deliver a held `subscribed` message, with the room it was
/// waiting for, if it got any.
async fn release_ack(
    write_tx: &Mutex<Option<tokio_mpsc::Sender<String>>>,
    inbound: &Inbound<'_>,
    held: HeldAck,
    subscriptions: &SubscriptionManager,
    stream: &StreamSender,
    stop: &Stop,
    room: Option<tokio_mpsc::OwnedPermit<String>>,
) {
    let HeldAck { message, queue, room: waiting } = held;
    // Its place in line, and its sender, are given up before the lock is waited for.
    drop(waiting);
    let slot = write_tx.lock().await;
    let room = room.filter(|_| slot.as_ref().is_some_and(|current| current.same_channel(&queue)));
    record_ack(inbound, &message, subscriptions, stop, room);
    drop(slot);
    stream.push_message(message);
}

/// Queue a health-check probe. Returns the send still to finish when the
/// queue is full: the caller polls it alongside the read, under the same
/// deadline, so a write path that is stuck cannot hold the verdict back — a
/// probe that never gets out gets no answer and the connection is declared
/// dead on time. With no writer the probe is dropped, with the same result.
async fn send_probe(
    write_tx: &Mutex<Option<tokio_mpsc::Sender<String>>>,
) -> Option<BoxFuture<'static, ()>> {
    let sender = write_tx.lock().await.clone()?;
    match sender.try_send(probe_frame()) {
        Err(tokio_mpsc::error::TrySendError::Full(frame)) => Some(
            async move {
                let _ = sender.send(frame).await;
            }
            .boxed(),
        ),
        _ => None,
    }
}

/// Dispatch incoming WebSocket messages to appropriate channels
///
/// This task runs in the background after connect() succeeds.
/// It will terminate when:
/// 1. WebSocket connection closes
/// 2. Server sends Close frame
/// 3. WebSocket error occurs, reading or writing
/// 4. Task is aborted by disconnect() (task cancelled at .await point)
/// 5. `reconnect()` replaces the connection (returns [`Ended::Replaced`])
///
/// The function is cancellation-safe: aborting at any `.await` point
/// will not leave resources in an inconsistent state.
///
/// # Arguments
///
/// * `ws_read` - The read half of the WebSocket stream. Borrowed, as a
///   replaced connection is read further while it closes
/// * `stream` - The client's stream: parsed messages and connection events
/// * `health` - Liveness detection (see [`HealthCheckConfig`]): each read is
///   bounded by the next [`Liveness`] deadline, a probe is queued on
///   `write_tx` when it is due, and [`HeartbeatTimeout`](crate::websocket::ConnectionEvent::HeartbeatTimeout)
///   followed by `Disconnected { intent: Network }` is emitted when the
///   connection is declared dead. Disabled, reads block indefinitely.
/// * `latency` - Pending `measure_latency()` calls: the SDK's own pongs are
///   routed here instead of the stream, and the calls left waiting fail
///   when this connection ends
/// * `subscriptions` - Subscription manager for `subscribed` event handling
/// * `write_tx` - The client's outbound queue, for unsubscribing what was
///   unsubscribed before its `subscribed` ack arrived (#136)
/// * `stop` - Whether this task is to stop. Nothing is reported from then on
/// * `reconnection` - Reconnect policy, consulted once when the connection
///   ends: for its `Disconnected`'s `will_reconnect` and for what is returned
/// * `state` - The client's connection state, updated to match each
///   `Disconnected` before it is queued (#86)
/// * `write_failed` - Receives this connection's failed write from its
///   writer task; it is reported and ends the connection like a transport
///   error (#97). Borrowed, so the caller can retire the writer before the
///   receiver is dropped (#105)
///
/// # Returns
///
/// [`Ended::Lost`] with what follows, as it was reported, or
/// [`Ended::Replaced`].
#[allow(clippy::too_many_arguments)]
pub(crate) async fn dispatch_messages(
    ws_read: &mut WsStream,
    stream: StreamSender,
    health: &HealthCheckConfig,
    latency: &LatencyWaiters,
    subscriptions: Arc<SubscriptionManager>,
    write_tx: Arc<Mutex<Option<tokio_mpsc::Sender<String>>>>,
    stop: &Stop,
    reconnection: Arc<Mutex<ReconnectionManager>>,
    state: SharedState,
    write_failed: &mut oneshot::Receiver<WriteFailure>,
) -> Ended {
    let _fail_waiters = FailWaitersOnDrop(latency);
    let mut liveness = Liveness::new(health, Instant::now());
    // A probe waiting for room in a full write queue.
    let mut probe_send: Option<BoxFuture<'static, ()>> = None;
    // While set, no frame is read, so that messages keep their order. A server
    // that reads nothing until its own frames are read is then noticed by the
    // health check only.
    let mut held_ack: Option<HeldAck> = None;
    let mut write_failed = Some(write_failed);
    let mut pending_write_failure: Option<PendingWriteFailure> = None;
    let mut inbound = Inbound::new(&stream, &state, latency, &subscriptions);
    // Registered before the flag is first read, below.
    let stopped = stop.notify.notified();
    tokio::pin!(stopped);
    stopped.as_mut().enable();
    let mut notified = false;

    // Records and delivers the held `subscribed`, if there is one.
    macro_rules! release_held_ack {
        ($room:expr) => {
            if let Some(held) = held_ack.take() {
                release_ack(&write_tx, &inbound, held, &subscriptions, &stream, stop, $room).await;
            }
        };
    }

    let end = 'frames: loop {
        if stop.replaced() {
            release_held_ack!(None);
            return Ended::Replaced;
        }
        // A socket that always has data never returns `Pending`, and frames
        // decoded from tungstenite's buffer spend no coop budget, so without
        // this the loop would keep its worker until the socket drains. Tasks
        // it wakes — a `stream()` consumer on the same runtime — would
        // starve meanwhile while the queue fills and drops (#46).
        tokio::task::coop::consume_budget().await;

        // Read-site liveness: the next frame must arrive before the
        // liveness deadline. Past it, the state either calls for a probe
        // (queued here, one per silence) or declares the connection dead.
        // Disabled, the read blocks indefinitely.
        let mut deadline = None;
        if let Some(liveness) = liveness.as_mut() {
            loop {
                match liveness.poll(Instant::now()) {
                    LivenessAction::Wait(at) => {
                        deadline = Some(at);
                        break;
                    }
                    LivenessAction::SendProbe => {
                        debug!(target: "fugle_marketdata::ws", "liveness probe sent");
                        probe_send = send_probe(&write_tx).await;
                    }
                    LivenessAction::Dead(elapsed) => {
                        // Not while the caller closes the client: the queue
                        // may still be on its way to a server that has
                        // nothing to send, and can no longer be probed. The
                        // close has its own timeout (#478).
                        if stop.stopping() {
                            break;
                        }
                        break 'frames End::HeartbeatTimeout(elapsed);
                    }
                }
            }
        }

        // A failed write on this connection ends it as well (#97); every
        // branch is cancel-safe, so the losing one drops nothing. The failure
        // is polled before the read: of a server that keeps sending there may
        // always be a frame ready, and the failure would never be seen (#584).
        // What has arrived by then is still read first, up to a limit.
        let next = if let Some(mut pending) = pending_write_failure.take() {
            // Frames that arrived before the write failed come first: a
            // peer's Close among them decides the report and the reconnect,
            // not the write failure. The write failure can wake this task
            // before the I/O driver has seen them, so yield to it first.
            tokio::task::yield_now().await;
            let mut ready = None;
            if pending.read < WRITE_FAILURE_DRAIN_LIMIT && Instant::now() < pending.until {
                ready = ws_read.next().now_or_never();
                if ready.is_none() {
                    // Another worker may be running the driver, and yielding
                    // then does not wait for it: what is in the socket can
                    // still be unknown here (#574). A connection that is gone
                    // ends the wait as well.
                    pending.waited = true;
                    ready = tokio::select! {
                        biased;
                        () = stop.stopped() => None,
                        read = tokio::time::timeout_at(pending.until, ws_read.next()) => read.ok(),
                    };
                }
            }
            match ready {
                Some(frame) if !pending.waited || matches!(frame, Some(Ok(_))) => {
                    pending.read += 1;
                    pending_write_failure = Some(pending);
                    Next::Frame(frame)
                }
                _ => Next::ReportWriteFailure(pending.failure),
            }
        } else {
            let holding = held_ack.is_some();
            tokio::select! {
                biased;
                // Before the read, which may be ready every time. Of a client
                // being closed, the server's answer is still to be read.
                () = stopped.as_mut(), if !notified => Next::Stop,
                failure = async {
                    match write_failed.as_mut() {
                        Some(rx) => rx.await.ok(),
                        None => std::future::pending().await,
                    }
                } => match failure {
                    Some(failure) => Next::WriteFailed(failure),
                    None => Next::WriterGone,
                },
                room = async {
                    match held_ack.as_mut() {
                        Some(held) => (&mut held.room).await,
                        None => std::future::pending().await,
                    }
                } => Next::Room(room.ok()),
                read = async {
                    if holding {
                        // The liveness deadline still applies.
                        match deadline {
                            Some(at) => tokio::time::sleep_until(at).await,
                            None => std::future::pending().await,
                        }
                        return None;
                    }
                    match deadline {
                        Some(at) => tokio::time::timeout_at(at, ws_read.next()).await.ok(),
                        None => Some(ws_read.next().await),
                    }
                } => match read {
                    Some(frame) => Next::Frame(frame),
                    None => Next::Deadline,
                },
                () = async {
                    match probe_send.as_mut() {
                        Some(send) => send.await,
                        None => std::future::pending().await,
                    }
                } => Next::ProbeQueued,
            }
        };

        if let (Next::Frame(Some(Ok(_))), Some(liveness)) = (&next, liveness.as_mut()) {
            liveness.on_inbound(Instant::now());
        }

        let frame_result = match next {
            Next::Frame(frame) => frame,
            Next::Deadline => continue,
            Next::Stop => {
                // At once: its sender would hold the queue open, and a close
                // waits for the writer to have drained it.
                release_held_ack!(None);
                notified = true;
                continue;
            }
            Next::ProbeQueued => {
                probe_send = None;
                continue;
            }
            Next::Room(room) => {
                release_held_ack!(room);
                continue;
            }
            Next::WriteFailed(failure) => {
                release_held_ack!(None);
                write_failed = None;
                pending_write_failure = Some(PendingWriteFailure {
                    failure,
                    read: 0,
                    until: Instant::now() + WRITE_FAILURE_DRAIN_TIME,
                    waited: false,
                });
                continue;
            }
            Next::ReportWriteFailure(WriteFailure { error, message }) => {
                break End::Failed { error, message };
            }
            Next::WriterGone => {
                // The writer stopped without a failure (its queue or sink
                // was cleared); keep reading.
                write_failed = None;
                continue;
            }
        };

        let msg_result = match frame_result {
            Some(r) => r,
            None => {
                // Without a Close frame.
                break End::Dropped;
            }
        };

        match msg_result {
            Ok(data @ (Message::Text(_) | Message::Binary(_))) => {
                let message = match &data {
                    Message::Text(text) => inbound.parse(Data::Text(text)),
                    Message::Binary(bytes) => inbound.parse(Data::Binary(bytes)),
                    _ => None,
                };
                match message {
                    Some(message) if message.event == "subscribed" => {
                        // Not of a client being closed, or a writer that
                        // failed: no room is coming that is of any use.
                        let may_wait = !stop.closing() && pending_write_failure.is_none();
                        held_ack = take_ack(
                            &write_tx,
                            &inbound,
                            message,
                            &subscriptions,
                            &stream,
                            stop,
                            may_wait,
                        )
                        .await;
                    }
                    Some(message) => stream.push_message(message),
                    None => {}
                }
            }
            Ok(Message::Pong(_)) => {
                // RFC 6455 control-frame pong: counted as activity like any
                // frame. The SDK never sends control-frame pings (its probe
                // is the JSON `ping` event); this branch is defensive.
            }
            Ok(Message::Close(close_frame)) => {
                break End::Closed {
                    code: close_frame.as_ref().map(|cf| cf.code.into()),
                    reason: close_frame.as_ref().map(|cf| cf.reason.to_string()),
                };
            }
            Ok(Message::Ping(_)) => {
                // Server sent ping, tokio-tungstenite auto-responds with pong
                // No action needed
            }
            Err(e) => {
                // The connection broke, or this side closed the socket: the
                // latter is not reported, as the client was told to stop.
                let message = format!("WebSocket error: {e}");
                break End::Failed { error: MarketDataError::from_tungstenite(e), message };
            }
            Ok(Message::Frame(_)) => {
                // Raw frames shouldn't appear in normal usage
            }
        }
    };

    // Ahead of the report of how the connection ended.
    release_held_ack!(None);

    // Whether the task is to stop is read once the policy is locked: a
    // `disconnect()` or `reconnect()` that gets in while this waits for it is
    // seen. Not so for a heartbeat timeout, looked at above: that is reported,
    // and only whether a connection follows is read here.
    let policy = reconnection.lock().await;
    Ended::Lost(inbound.end(end, policy, || stop.stopping(), || stop.closing()))
}
