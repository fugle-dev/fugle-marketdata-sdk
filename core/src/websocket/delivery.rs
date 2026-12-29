//! What a language binding hands on from a client's stream (#569).
//!
//! [`StreamReceiver`] gives everything a client reports, in order. The
//! bindings hand on less, and need to know more:
//! - the frames of a rejected handshake, queued after its `Unauthenticated`,
//!   are for Rust callers only;
//! - a `connect()` that is to return once the server's `authenticated` frame
//!   has been delivered (#415, #381) has to tell that frame from the others,
//!   and to stop waiting for it if the queue dropped it.
//!
//! [`DeliveryReader`] keeps both rules. What a binding makes of each
//! [`Delivery`] is up to it.

use crate::models::WebSocketMessage;
use crate::websocket::{ConnectionEvent, StreamItem, StreamReceiver};
use std::sync::Arc;

/// One thing for a binding to hand on.
#[derive(Debug, Clone)]
pub enum Delivery {
    /// A lifecycle event or a diagnostic.
    Event(ConnectionEvent),
    /// A message of an authenticated connection.
    Message {
        /// The message.
        message: WebSocketMessage,
        /// It is the frame that authenticated the connection: the `frame` of
        /// the `Authenticated` before it.
        auth_frame: bool,
    },
    /// The frame that authenticated the connection is no longer to be waited
    /// for: as a rule the queue dropped it. It can still come, as a message
    /// without `auth_frame`: under `DropOldest`, a frame the handshake read
    /// before it may be the one dropped, and that is reported ahead of it.
    AuthFrameDropped,
}

/// Reads a client's stream as [`Delivery`]s, waiting for each, until the
/// stream ends.
///
/// - Messages come only between an `Authenticated` and the `Unauthenticated`
///   or `Disconnected` after it; others are left out.
/// - Each `Authenticated` is followed by exactly one of a message with
///   `auth_frame` set and [`Delivery::AuthFrameDropped`], before any other
///   event. The latter comes as soon as there is nothing else in the queue,
///   or right before the next event, even one queued ahead of the frame (see
///   there). There is neither if the `frame` of the `Authenticated` is empty.
///
/// Meant to be the stream's only reader: what another one takes is missing
/// here.
pub struct DeliveryReader {
    stream: Arc<StreamReceiver>,
    rules: Rules,
    /// Read, and to be given after [`Delivery::AuthFrameDropped`].
    next_event: Option<ConnectionEvent>,
}

impl DeliveryReader {
    /// Read `stream` from here on.
    pub fn new(stream: Arc<StreamReceiver>) -> Self {
        Self { stream, rules: Rules::default(), next_event: None }
    }
}

impl Iterator for DeliveryReader {
    type Item = Delivery;

    fn next(&mut self) -> Option<Delivery> {
        if let Some(event) = self.next_event.take() {
            return Some(self.rules.event(event));
        }
        loop {
            let item = if self.rules.awaits_auth_frame() {
                // Core queues the frame together with its `Authenticated`, so
                // with nothing queued it was dropped.
                match self.stream.try_receive() {
                    Some(item) => item,
                    None => return Some(self.rules.auth_frame_dropped()),
                }
            } else {
                self.stream.receive().ok()?
            };
            match item {
                StreamItem::Message(message) => {
                    if let Some(delivery) = self.rules.message(message) {
                        return Some(delivery);
                    }
                }
                StreamItem::Event(event) if self.rules.awaits_auth_frame() => {
                    self.next_event = Some(event);
                    return Some(self.rules.auth_frame_dropped());
                }
                StreamItem::Event(event) => return Some(self.rules.event(event)),
            }
        }
    }
}

/// What has been read so far says about the next item. Neither reads the
/// queue nor waits.
#[derive(Default)]
struct Rules {
    /// The last of `Authenticated`, `Unauthenticated` and `Disconnected` was
    /// the first of them.
    authenticated: bool,
    /// The `frame` of the last `Authenticated`, until its message has been
    /// given or is known to be dropped.
    auth_frame: Option<String>,
}

impl Rules {
    fn awaits_auth_frame(&self) -> bool {
        self.auth_frame.is_some()
    }

    fn auth_frame_dropped(&mut self) -> Delivery {
        self.auth_frame = None;
        Delivery::AuthFrameDropped
    }

    fn event(&mut self, event: ConnectionEvent) -> Delivery {
        match &event {
            ConnectionEvent::Authenticated { frame, .. } => {
                self.authenticated = true;
                self.auth_frame = (!frame.is_empty()).then(|| frame.clone());
            }
            ConnectionEvent::Unauthenticated { .. } | ConnectionEvent::Disconnected { .. } => {
                self.authenticated = false;
            }
            _ => {}
        }
        Delivery::Event(event)
    }

    /// `None` if `message` is not to be handed on.
    fn message(&mut self, message: WebSocketMessage) -> Option<Delivery> {
        if !self.authenticated {
            return None;
        }
        let auth_frame = self.auth_frame.as_deref() == Some(message.raw.as_str());
        if auth_frame {
            self.auth_frame = None;
        }
        Some(Delivery::Message { message, auth_frame })
    }
}
