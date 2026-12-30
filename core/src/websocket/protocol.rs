//! Wire-protocol framing and parsing helpers.
//!
//! Runtime-free pure functions. Shared by sync and async WebSocket clients.
//! Wraps the model-layer constructors (`WebSocketRequest::{auth, subscribe,
//! unsubscribe}` in `crate::models::subscription`) with `serde_json`
//! serialization, plus extracts subscription-ack bookkeeping that was
//! previously inlined in the async dispatch loop.

use crate::models::{
    AuthRequest, SubscribeRequest, Symbols, UnsubscribeRequest, WebSocketMessage,
    WebSocketRequest,
};
use crate::websocket::channels::{FutOptSubscription, StockSubscription};
use crate::websocket::SubscriptionManager;
use crate::MarketDataError;
use indexmap::IndexMap;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::time::Duration;
use tungstenite::protocol::CloseFrame;

/// The server's error code for rejected credentials
/// (`{"event":"error","code":1000,...}`). The only auth-phase error that
/// ends the handshake as a rejection; every other code is a failure the
/// reconnect loop retries (#201).
pub(crate) const AUTH_REJECTED_CODE: i32 = 1000;

/// The server's `error` code for a subscribe over the account's subscription
/// limit, refused whole.
pub(crate) const SUBSCRIPTION_REFUSED_CODE: i32 = 1001;

/// The server's auth-phase `error` code an account at its connection limit
/// is refused with, before the Close [`CONNECTION_LIMIT_CLOSE_CODE`]. The
/// server also uses `1003` for any failed request validation (an empty API
/// key, say), so only `1003` with the message
/// [`CONNECTION_LIMIT_MESSAGE`] is [`MarketDataError::ConnectionLimit`]
/// (#300).
const CONNECTION_LIMIT_ERROR_CODE: i32 = 1003;

/// The Close code (`1013`, Try Again Later) the server ends a connection
/// over the limit with, after `error{1003}`.
const CONNECTION_LIMIT_CLOSE_CODE: u16 = 1013;

/// The server's wording for the connection limit. The server may end such a
/// connection either way: `Close(1001)` with this text as the reason, or
/// `error{1003}` with this text as the message, then `Close(1013)`. Neither
/// code alone means the limit — `1003` is any
/// failed validation, `1001` also a restart or a missing auth request — so
/// this text is what tells them apart.
const CONNECTION_LIMIT_MESSAGE: &str = "Maximum number of connections reached";

/// How long a connection whose auth handshake failed or was rejected is
/// given to send its Close frame (the reply to the server's, or its own)
/// before it is dropped, so the server sees the close completed rather than
/// `1006` (#292).
pub(crate) const AUTH_FAILED_CLOSE_TIMEOUT: Duration = Duration::from_millis(500);

/// The error for a stream that closed before the auth handshake reached an
/// outcome. A Close frame's code and reason are part of the message (#292).
/// A connection refused for the account's connection limit — the server may
/// end it with either `Close(1001, "Maximum number of connections reached")`
/// or `error{1003}` then `Close(1013)` — is
/// [`MarketDataError::ConnectionLimit`] (#300); any other is
/// `ConnectionError`. Shared by the async and sync clients.
///
/// The reason comes from the server and ends up in logs, so each control
/// character in it (`\n`, `\r`, ESC, ...) is replaced with a space: it
/// cannot start a forged log line or an escape sequence.
///
/// The code is the one tungstenite reports, not always the one on the wire:
/// a code a peer may not send (`1005`, `1006`, an unassigned one, ...) is
/// reported as `1002` with the reason `Protocol violation`.
pub(crate) fn closed_during_auth(frame: Option<&CloseFrame>) -> MarketDataError {
    let msg = match frame {
        Some(frame) if frame.reason.is_empty() => {
            format!("Stream closed during authentication (close {})", u16::from(frame.code))
        }
        Some(frame) => format!(
            "Stream closed during authentication (close {}: {})",
            u16::from(frame.code),
            frame.reason.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>()
        ),
        None => "Stream closed during authentication".to_string(),
    };
    let at_limit = frame.is_some_and(|frame| {
        let code = u16::from(frame.code);
        code == CONNECTION_LIMIT_CLOSE_CODE
            || (code == 1001 && frame.reason.as_str() == CONNECTION_LIMIT_MESSAGE)
    });
    if at_limit {
        MarketDataError::ConnectionLimit { msg }
    } else {
        MarketDataError::ConnectionError { msg }
    }
}

/// Classification of the inbound auth response.
#[derive(Debug)]
pub(crate) enum AuthOutcome {
    /// Server accepted the credentials. Carries the frame's `data`
    /// (`Null` when absent). Caller should transition to `Connected`.
    Authenticated(serde_json::Value),
    /// Server rejected the credentials (`error` code
    /// [`AUTH_REJECTED_CODE`]). Caller should emit `Unauthenticated`.
    Rejected {
        /// Server-provided rejection message.
        message: String,
        /// The frame's `data` (`Null` when absent).
        data: serde_json::Value,
    },
    /// Server answered the auth frame with an `error` of any other code (or
    /// none): `1011` auth service unavailable, `1004` no auth request seen,
    /// an unknown code. Not a verdict on the credentials, so the caller
    /// should emit `Error` and treat the attempt as failed.
    Failed(MarketDataError),
    /// Frame is not an auth-related event. Caller should keep reading.
    Pending,
}

/// Result of a complete auth handshake. Shared by the async and sync clients
/// so both map it to the same lifecycle events.
#[derive(Debug)]
pub(crate) enum AuthHandshake {
    /// Server accepted the credentials; report `Authenticated { data }`
    /// followed by `frames`.
    Authenticated {
        /// The `authenticated` frame's `data` (`Null` when absent).
        data: serde_json::Value,
        /// Every frame read during the handshake, in order, so it can be
        /// queued after `Authenticated` rather than before it (#68).
        frames: Vec<WebSocketMessage>,
    },
    /// Server rejected the credentials; report
    /// `Unauthenticated { message, data }` followed by `frames`, and fail
    /// `connect()` with `AuthError`.
    Rejected {
        /// Server-provided rejection message.
        message: String,
        /// The rejection frame's `data` (`Null` when absent).
        data: serde_json::Value,
        /// Every frame read during the handshake, in order.
        frames: Vec<WebSocketMessage>,
    },
    /// Transport, timeout or protocol failure before a verdict; emit `Error`.
    Failed(MarketDataError),
}

/// Serialize an auth request frame.
pub(crate) fn frame_auth(auth: AuthRequest) -> Result<String, MarketDataError> {
    let msg = WebSocketRequest::auth(auth);
    serde_json::to_string(&msg).map_err(|e| MarketDataError::DeserializationError { source: e })
}

/// `InvalidParameter` when `symbols` is empty or all blank (#526): the frame
/// would name no symbol. Only checks, so that what is sent and stored still
/// matches the subscription's `keys()`.
fn require_symbol(symbols: &Symbols) -> Result<(), MarketDataError> {
    let named = match symbols {
        Symbols::Single(s) => !s.trim().is_empty(),
        Symbols::Many(v) => v.iter().any(|s| !s.trim().is_empty()),
    };
    if named {
        Ok(())
    } else {
        Err(MarketDataError::invalid_parameter(
            "symbols",
            "at least one symbol is required",
        ))
    }
}

/// A subscribe frame on the wire: a [`WebSocketRequest`] with the `requestId`
/// the server echoes in its answer (#624).
#[derive(Serialize)]
struct SubscribeFrame {
    event: String,
    data: Option<serde_json::Value>,
    #[serde(rename = "requestId")]
    request_id: String,
}

/// The frame that subscribes `req`, sent as `request_id`.
pub(crate) fn frame_subscribe_request(
    req: SubscribeRequest,
    request_id: String,
) -> Result<String, MarketDataError> {
    let WebSocketRequest { event, data } = WebSocketRequest::subscribe(req);
    serde_json::to_string(&SubscribeFrame { event, data, request_id })
        .map_err(|e| MarketDataError::DeserializationError { source: e })
}

/// Build the wire `SubscribeRequest` and the per-symbol expansion rows from a
/// `StockSubscription`. The wire request is sent as one frame (see
/// [`frame_subscribe_request`]); the expansion list is what
/// `SubscriptionManager` stores so each symbol gets its own local key.
pub(crate) fn frame_subscribe(
    sub: StockSubscription,
) -> Result<(SubscribeRequest, Vec<SubscribeRequest>), MarketDataError> {
    require_symbol(&sub.symbols)?;
    let mut wire_req = SubscribeRequest {
        channel: sub.channel.as_str().to_string(),
        ..Default::default()
    };
    match &sub.symbols {
        Symbols::Single(s) => wire_req.symbol = Some(s.clone()),
        Symbols::Many(v) => wire_req.symbols = Some(v.clone()),
    }
    if sub.intraday_odd_lot {
        wire_req.intraday_odd_lot = Some(true);
    }

    let expanded = wire_req.clone().expand();
    Ok((wire_req, expanded))
}

/// FutOpt counterpart of [`frame_subscribe`]. Same single/batch semantics; the
/// modifier is `after_hours` instead of `intraday_odd_lot`.
pub(crate) fn frame_subscribe_futopt(
    sub: FutOptSubscription,
) -> Result<(SubscribeRequest, Vec<SubscribeRequest>), MarketDataError> {
    require_symbol(&sub.symbols)?;
    let mut wire_req = SubscribeRequest {
        channel: sub.channel.as_str().to_string(),
        ..Default::default()
    };
    match &sub.symbols {
        Symbols::Single(s) => wire_req.symbol = Some(s.clone()),
        Symbols::Many(v) => wire_req.symbols = Some(v.clone()),
    }
    if sub.after_hours {
        wire_req.after_hours = Some(true);
    }

    let expanded = wire_req.clone().expand();
    Ok((wire_req, expanded))
}

/// One subscribe frame to re-send after a reconnect.
#[derive(Debug)]
pub(crate) struct ResubscribeFrame {
    /// Names what the frame subscribes, for the `Error` reported when it
    /// cannot be sent: the key for a single subscription, otherwise the
    /// channel, modifier and symbol count (`trades:oddlot (3 symbols)`).
    pub(crate) label: String,
    /// The serialized frame.
    pub(crate) frame: Result<String, MarketDataError>,
}

/// A `subscribed` ack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ack {
    /// The id the server issued.
    pub(crate) id: String,
    /// Which connection it came on: later ones have higher numbers.
    pub(crate) connection: u64,
}

/// A stored subscription, as [`frame_resubscribe`] needs it.
#[derive(Debug)]
pub(crate) struct ReplayRow {
    pub(crate) req: SubscribeRequest,
    /// Its last ack, on any connection. `None` also when an unsubscribe may
    /// have ended what it acknowledged.
    pub(crate) acked: Option<Ack>,
    /// Which `subscribe` call it is of.
    pub(crate) call: u64,
}

/// The subscribe frames for the stored per-symbol rows, batched so that a
/// reconnect re-sends a 1000-symbol batch as one frame rather than 1000
/// (#111), and so that a subscription the server refused does not cost the
/// others: the server refuses a frame whole when the symbols it streams and
/// those of the frame together exceed the account's limit (#621).
///
/// First come the rows acknowledged on the last connection that acknowledged
/// any, one frame per channel and modifier, in the order those first appear.
/// That connection had room for all of them. Rows acknowledged with one id (a
/// FutOpt alias and its contract) are streamed as one, yet each symbol of a
/// frame counts. So the first row of each id is its representative, the others are
/// sent one by one after the representatives, and one representative is held
/// back to be sent last: the last whose id no other row has, which leaves
/// room for each of the others until it is sent. When every id has another
/// row, a row is refused at the limit in any order (the one that brings the
/// last id fills it), so the last representative is held and the rows of its
/// id go last: every id is still subscribed. With a single id there is
/// nothing to hold back, and its representative goes first.
///
/// Then come the rows last acknowledged on an earlier connection. The server
/// may have refused them since: once `TXF1!` has moved on to the next contract
/// it takes a place of its own, and one row too many is stored. Last come the
/// rows without an ack to go by. Both are sent one frame per `subscribe` call, save
/// that a row whose id an earlier row has follows its call's frame on its own.
///
/// A frame of one row is sent with `symbol`, larger ones with `symbols`. A row
/// without a symbol is sent on its own, unchanged.
///
/// `request_id` is given the key and call of each row of a frame, and returns
/// the frame's `requestId`.
pub(crate) fn frame_resubscribe(
    rows: Vec<ReplayRow>,
    mut request_id: impl FnMut(Vec<(String, u64)>) -> String,
) -> Vec<ResubscribeFrame> {
    let last = rows.iter().filter_map(|row| row.acked.as_ref()).map(|ack| ack.connection).max();
    let (current, unsure): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .partition(|row| row.acked.as_ref().is_some_and(|ack| Some(ack.connection) == last));

    let mut ids: HashSet<String> = HashSet::new();
    let mut shared: HashSet<String> = HashSet::new();
    let (mut representatives, mut duplicates) = (Vec::new(), Vec::new());
    for row in current {
        match &row.acked {
            Some(ack) if !ids.insert(ack.id.clone()) => {
                shared.insert(ack.id.clone());
                duplicates.push(row);
            }
            _ => representatives.push(row),
        }
    }

    let mut frames = Vec::new();
    if duplicates.is_empty() {
        frames.extend(batches(representatives));
    } else if representatives.len() == 1 {
        frames.extend(representatives.into_iter().chain(duplicates).map(|row| vec![row]));
    } else {
        let held = representatives
            .iter()
            .rposition(|row| row.acked.as_ref().is_some_and(|ack| !shared.contains(&ack.id)))
            .unwrap_or(representatives.len() - 1);
        let held = representatives.remove(held);
        // Stable: only the rows of the held id move, to the end.
        duplicates.sort_by_key(|row| row.acked == held.acked);
        frames.extend(batches(representatives));
        frames.extend(duplicates.into_iter().map(|row| vec![row]));
        frames.push(vec![held]);
    }

    // Keyed by whether without an ack, then by call.
    let mut calls: BTreeMap<(bool, u64), Vec<ReplayRow>> = BTreeMap::new();
    for row in unsure {
        calls.entry((row.acked.is_none(), row.call)).or_default().push(row);
    }
    for call in calls.into_values() {
        let (duplicates, representatives): (Vec<_>, Vec<_>) = call
            .into_iter()
            .partition(|row| row.acked.as_ref().is_some_and(|ack| !ids.insert(ack.id.clone())));
        frames.extend(batches(representatives));
        frames.extend(duplicates.into_iter().map(|row| vec![row]));
    }

    frames
        .into_iter()
        .map(|rows| {
            let id = request_id(rows.iter().map(|row| (row.req.key(), row.call)).collect());
            resubscribe_frame(rows.into_iter().map(|row| row.req).collect(), id)
        })
        .collect()
}

/// `rows` grouped by channel and modifier. Groups keep the order in which
/// their channel/modifier first appears, and rows their order within a group.
/// A row without a symbol is a group of its own.
fn batches(rows: impl IntoIterator<Item = ReplayRow>) -> impl Iterator<Item = Vec<ReplayRow>> {
    #[derive(PartialEq, Eq, Hash)]
    enum Group {
        /// channel, after hours, intraday odd lot
        Batch(String, bool, bool),
        /// A symbol-less row, identified by its position.
        Alone(usize),
    }

    let mut groups: IndexMap<Group, Vec<ReplayRow>> = IndexMap::new();
    for (i, row) in rows.into_iter().enumerate() {
        let group = match row.req.symbol {
            Some(_) => Group::Batch(
                row.req.channel.clone(),
                row.req.after_hours == Some(true),
                row.req.intraday_odd_lot == Some(true),
            ),
            None => Group::Alone(i),
        };
        groups.entry(group).or_default().push(row);
    }
    groups.into_values()
}

/// One frame for `rows`: a group of [`batches`], or a single row.
fn resubscribe_frame(mut rows: Vec<SubscribeRequest>, request_id: String) -> ResubscribeFrame {
    let (label, req) = if rows.len() == 1 {
        let row = rows.remove(0);
        (row.key(), row)
    } else {
        let after_hours = rows[0].after_hours == Some(true);
        let odd_lot = rows[0].intraday_odd_lot == Some(true);
        // Same precedence as `SubscribeRequest::key()`: a row can only
        // carry both flags when built by hand, and then the label
        // names after-hours while the frame still sends both.
        let modifier = match (after_hours, odd_lot) {
            (true, _) => ":afterhours",
            (false, true) => ":oddlot",
            _ => "",
        };
        let channel = rows[0].channel.clone();
        let label = format!("{channel}{modifier} ({} symbols)", rows.len());
        let req = SubscribeRequest {
            channel,
            symbol: None,
            symbols: Some(rows.into_iter().filter_map(|row| row.symbol).collect()),
            after_hours: after_hours.then_some(true),
            intraday_odd_lot: odd_lot.then_some(true),
        };
        (label, req)
    };
    let frame = frame_subscribe_request(req, request_id);
    ResubscribeFrame { label, frame }
}

/// Build the unsubscribe frame from a list of server ids. Sends
/// `{data:{id:"..."}}` for a single id and `{data:{ids:[...]}}` for many —
/// both shapes accepted by the Fugle server.
pub(crate) fn frame_unsubscribe(wire_ids: Vec<String>) -> Result<String, MarketDataError> {
    let unsub_req = if wire_ids.len() == 1 {
        UnsubscribeRequest::by_id(wire_ids.into_iter().next().unwrap())
    } else {
        UnsubscribeRequest::by_ids(wire_ids)
    };
    let msg = WebSocketRequest::unsubscribe(unsub_req);
    serde_json::to_string(&msg).map_err(|e| MarketDataError::DeserializationError { source: e })
}

/// Remove what each of `targets` names from `subscriptions` and return the
/// server ids to send, without duplicates (see
/// [`SubscriptionManager::resolve_unsubscribe`]).
pub(crate) fn unsubscribe_wire_ids(
    subscriptions: &SubscriptionManager,
    targets: &[String],
) -> Vec<String> {
    let mut wire_ids: Vec<String> = Vec::with_capacity(targets.len());
    for target in targets {
        if let Some(id) = subscriptions.resolve_unsubscribe(target) {
            wire_ids.push(id);
        }
    }
    dedupe_in_place(&mut wire_ids);
    wire_ids
}

/// Drop repeated ids, keeping the first of each. Two keys can share one
/// server id (a FutOpt alias and the contract it resolves to), and a caller
/// may name the same subscription twice.
fn dedupe_in_place(ids: &mut Vec<String>) {
    if ids.len() < 2 {
        return;
    }
    let mut seen: HashSet<String> = HashSet::with_capacity(ids.len());
    ids.retain(|id| seen.insert(id.clone()));
}

/// Serialize any [`WebSocketRequest`] (used by the public `send()` API).
pub(crate) fn frame_request(req: &WebSocketRequest) -> Result<String, MarketDataError> {
    serde_json::to_string(req).map_err(|e| MarketDataError::DeserializationError { source: e })
}

/// Parse an inbound text frame into a typed `WebSocketMessage`.
pub(crate) fn parse_text_frame(text: &str) -> Result<WebSocketMessage, MarketDataError> {
    WebSocketMessage::parse(text)
}

/// Parse an inbound binary frame into a typed `WebSocketMessage`.
pub(crate) fn parse_binary_frame(data: &[u8]) -> Result<WebSocketMessage, MarketDataError> {
    let text = std::str::from_utf8(data).map_err(|e| MarketDataError::DeserializationError {
        source: serde::de::Error::custom(format_args!("frame is not valid UTF-8: {e}")),
    })?;
    WebSocketMessage::parse(text)
}

/// Classify a frame received during the auth handshake.
///
/// An `error` frame is a rejection only when its `code` is
/// [`AUTH_REJECTED_CODE`]; any other code, or none, is a failure of this
/// attempt, not of the credentials (#201): `ConnectionLimit` for
/// [`CONNECTION_LIMIT_ERROR_CODE`] with the message
/// [`CONNECTION_LIMIT_MESSAGE`] (#300), otherwise `ConnectionError`, each
/// naming the code and the server's message.
pub(crate) fn classify_auth_response(msg: &WebSocketMessage) -> AuthOutcome {
    let data = || msg.data().cloned().unwrap_or(serde_json::Value::Null);
    if msg.is_authenticated() {
        return AuthOutcome::Authenticated(data());
    }
    if !msg.is_error() {
        return AuthOutcome::Pending;
    }
    let message = msg.error_message().unwrap_or_else(|| "Unknown error".to_string());
    match msg.error_code() {
        Some(AUTH_REJECTED_CODE) => AuthOutcome::Rejected { message, data: data() },
        Some(CONNECTION_LIMIT_ERROR_CODE) if message == CONNECTION_LIMIT_MESSAGE => {
            AuthOutcome::Failed(MarketDataError::ConnectionLimit {
                msg: format!(
                    "Authentication failed (server error {CONNECTION_LIMIT_ERROR_CODE}): {message}"
                ),
            })
        }
        Some(code) => AuthOutcome::Failed(MarketDataError::ConnectionError {
            msg: format!("Authentication failed (server error {code}): {message}"),
        }),
        None => AuthOutcome::Failed(MarketDataError::ConnectionError {
            msg: format!("Authentication failed: {message}"),
        }),
    }
}

/// Build the subscription key used by `SubscriptionManager`, mirroring the
/// suffix rules in `SubscribeRequest::key()`. The suffix only appears when
/// the respective flag is explicitly true — matching server ack shapes that
/// may omit the field for regular sessions.
fn build_sub_key(channel: &str, symbol: &str, after_hours: bool, odd_lot: bool) -> String {
    let base = format!("{}:{}", channel, symbol);
    if after_hours {
        format!("{base}:afterhours")
    } else if odd_lot {
        format!("{base}:oddlot")
    } else {
        base
    }
}

/// If `msg` is a `subscribed` ack, record the server-assigned id in the
/// subscription manager. Supports two wire shapes observed in the Fugle
/// protocol:
///
/// - single: top-level `{event, id, channel, symbol, afterHours?, intradayOddLot?}`
/// - batched: `{event, data: [{id, channel, symbol, afterHours?, intradayOddLot?}, ...]}`
///
/// Any shape we can't parse is silently ignored.
///
/// Returns the ids of subscriptions unsubscribed before this ack arrived;
/// the caller sends the unsubscribe frame for them (#136).
pub(crate) fn handle_subscribed_event(
    subscriptions: &SubscriptionManager,
    msg: &WebSocketMessage,
) -> Vec<String> {
    if msg.event != "subscribed" {
        return Vec::new();
    }

    // Batched shape: data is an array of subscription entries.
    if let Some(arr) = msg.data().and_then(|d| d.as_array()) {
        let mut acks = Vec::new();
        for entry in arr {
            let Some(id) = entry.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(channel) = entry.get("channel").and_then(|v| v.as_str()) else {
                continue;
            };
            let Some(symbol) = entry.get("symbol").and_then(|v| v.as_str()) else {
                continue;
            };
            let after_hours = entry
                .get("afterHours")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let odd_lot = entry
                .get("intradayOddLot")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            acks.push((build_sub_key(channel, symbol, after_hours, odd_lot), id.to_string()));
        }
        return subscriptions.record_acks(acks);
    }

    // Single shape: pull fields from data object when present, falling back
    // to the WebSocketMessage top-level fields the model already exposes.
    let data_obj = msg.data().and_then(|d| d.as_object());
    let id = data_obj
        .and_then(|d| d.get("id"))
        .and_then(|v| v.as_str())
        .map(String::from)
        .or_else(|| msg.id.clone());
    let channel = data_obj
        .and_then(|d| d.get("channel"))
        .and_then(|v| v.as_str())
        .map(String::from)
        .or_else(|| msg.channel.clone());
    let symbol = data_obj
        .and_then(|d| d.get("symbol"))
        .and_then(|v| v.as_str())
        .map(String::from)
        .or_else(|| msg.symbol.clone());
    let after_hours = data_obj
        .and_then(|d| d.get("afterHours"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let odd_lot = data_obj
        .and_then(|d| d.get("intradayOddLot"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    if let (Some(id), Some(channel), Some(symbol)) = (id, channel, symbol) {
        let key = build_sub_key(&channel, &symbol, after_hours, odd_lot);
        return subscriptions.record_acks(vec![(key, id)]);
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Channel;
    use serde_json::json;

    fn parse_msg(json: &str) -> WebSocketMessage {
        WebSocketMessage::parse(json).unwrap()
    }

    #[test]
    fn binary_frame_parses_like_text() {
        let json = r#"{"event":"data","data":{"price":1},"channel":"trades"}"#;
        let msg = parse_binary_frame(json.as_bytes()).unwrap();
        assert_eq!(msg.raw, json);
        assert_eq!(msg.data_json().as_deref(), Some(r#"{"price":1}"#));
    }

    #[test]
    fn non_utf8_binary_frame_is_a_deserialization_error() {
        let err = parse_binary_frame(b"{\"event\":\"data\",\"channel\":\"\xff\"}").unwrap_err();
        assert!(matches!(err, MarketDataError::DeserializationError { .. }), "{err:?}");
    }

    fn close_frame(code: u16, reason: &str) -> CloseFrame {
        CloseFrame {
            code: tungstenite::protocol::frame::coding::CloseCode::from(code),
            reason: reason.into(),
        }
    }

    #[test]
    fn closed_during_auth_carries_close_code_and_reason() {
        let msg = |frame: Option<CloseFrame>| match closed_during_auth(frame.as_ref()) {
            MarketDataError::ConnectionError { msg } => msg,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            msg(Some(close_frame(1001, "Server restarting"))),
            "Stream closed during authentication (close 1001: Server restarting)"
        );
        assert_eq!(msg(Some(close_frame(1008, ""))), "Stream closed during authentication (close 1008)");
        assert_eq!(
            msg(Some(close_frame(1001, "full\r\nERROR forged\x1b[31m"))),
            "Stream closed during authentication (close 1001: full  ERROR forged [31m)"
        );
        assert_eq!(msg(None), "Stream closed during authentication");
    }

    /// The connection limit is `ConnectionLimit` (2012): a Close `1013`
    /// with any reason, or a Close `1001` with exactly the server's reason.
    /// `1001` with another reason is a restart or a missing auth request
    /// (#300).
    #[test]
    fn closed_during_auth_at_the_connection_limit() {
        let limit = |code: u16, reason: &str| match closed_during_auth(Some(&close_frame(code, reason))) {
            MarketDataError::ConnectionLimit { msg } => msg,
            other => panic!("close {code} {reason:?}: expected ConnectionLimit, got {other:?}"),
        };
        assert_eq!(
            limit(1001, "Maximum number of connections reached"),
            "Stream closed during authentication (close 1001: Maximum number of connections reached)"
        );
        assert_eq!(limit(1013, ""), "Stream closed during authentication (close 1013)");
        assert_eq!(
            limit(1013, "Try again later"),
            "Stream closed during authentication (close 1013: Try again later)"
        );
        for (code, reason) in [
            (1001, ""),
            (1001, "maximum number of connections reached"),
            (1001, "Maximum number of connections reached."),
            (1008, "Maximum number of connections reached"),
        ] {
            assert!(
                matches!(
                    closed_during_auth(Some(&close_frame(code, reason))),
                    MarketDataError::ConnectionError { .. }
                ),
                "close {code} {reason:?}"
            );
        }
        assert_eq!(
            MarketDataError::ConnectionLimit { msg: String::new() }.to_error_code(),
            crate::errors::error_code::CONNECTION_LIMIT
        );
    }

    #[test]
    fn classify_authenticated_with_data() {
        let msg = parse_msg(r#"{"event":"authenticated","data":{"message":"Authenticated successfully"}}"#);
        assert!(matches!(
            classify_auth_response(&msg),
            AuthOutcome::Authenticated(data)
                if data == serde_json::json!({"message":"Authenticated successfully"})
        ));
    }

    #[test]
    fn classify_authenticated_without_data_is_null() {
        let msg = parse_msg(r#"{"event":"authenticated"}"#);
        assert!(matches!(
            classify_auth_response(&msg),
            AuthOutcome::Authenticated(serde_json::Value::Null)
        ));
    }

    #[test]
    fn classify_error_1000_is_a_rejection() {
        let msg = parse_msg(r#"{"event":"error","code":1000,"data":{"message":"Invalid token"}}"#);
        assert!(matches!(
            classify_auth_response(&msg),
            AuthOutcome::Rejected { message, data }
                if message == "Invalid token" && data == serde_json::json!({"message":"Invalid token"})
        ));
    }

    #[test]
    fn classify_error_1000_without_data() {
        let msg = parse_msg(r#"{"event":"error","code":1000}"#);
        assert!(matches!(
            classify_auth_response(&msg),
            AuthOutcome::Rejected { message, data: serde_json::Value::Null }
                if message == "Unknown error"
        ));
    }

    /// `1011` (auth service unavailable), `1004` (no auth request seen) and
    /// any code the SDK does not know are failures of the attempt, reported
    /// as `ConnectionError`, never as a rejection (#201).
    #[test]
    fn classify_other_error_codes_are_failures() {
        for (code, message) in [
            (1011, "Auth service unavailable"),
            (1004, "No authentication request received"),
            (4242, "future code"),
        ] {
            let msg = parse_msg(&format!(
                r#"{{"event":"error","code":{code},"data":{{"message":"{message}"}}}}"#
            ));
            match classify_auth_response(&msg) {
                AuthOutcome::Failed(MarketDataError::ConnectionError { msg }) => {
                    assert_eq!(msg, format!("Authentication failed (server error {code}): {message}"));
                }
                other => panic!("{code}: expected Failed(ConnectionError), got {other:?}"),
            }
        }
    }

    /// `error{1003}` with the limit message is the server's connection-limit
    /// refusal: a failure of the attempt like the codes
    /// above, reported as `ConnectionLimit` (#300). `1003` with any other
    /// message is a failed validation, `ConnectionError`.
    #[test]
    fn classify_error_1003_is_the_connection_limit() {
        let msg = parse_msg(
            r#"{"event":"error","code":1003,"data":{"message":"Maximum number of connections reached"}}"#,
        );
        match classify_auth_response(&msg) {
            AuthOutcome::Failed(MarketDataError::ConnectionLimit { msg }) => assert_eq!(
                msg,
                "Authentication failed (server error 1003): Maximum number of connections reached"
            ),
            other => panic!("expected Failed(ConnectionLimit), got {other:?}"),
        }
        for message in [
            "apikey should not be empty",
            "maximum number of connections reached",
            "Maximum number of connections reached.",
        ] {
            let msg = parse_msg(&format!(
                r#"{{"event":"error","code":1003,"data":{{"message":"{message}"}}}}"#
            ));
            match classify_auth_response(&msg) {
                AuthOutcome::Failed(MarketDataError::ConnectionError { msg }) => {
                    assert_eq!(msg, format!("Authentication failed (server error 1003): {message}"));
                }
                other => panic!("{message:?}: expected Failed(ConnectionError), got {other:?}"),
            }
        }
    }

    /// An `error` without a code is not the server's rejection shape (a
    /// rejection always carries `code: 1000`), so it is a failure. The
    /// message is read from `data.message` or, for the server's code-less
    /// `{"event":"error","message":"…"}` shape, the top level (#209).
    #[test]
    fn classify_error_without_code_is_a_failure() {
        let msg = parse_msg(r#"{"event":"error","data":{"message":"Invalid token"}}"#);
        match classify_auth_response(&msg) {
            AuthOutcome::Failed(MarketDataError::ConnectionError { msg }) => {
                assert_eq!(msg, "Authentication failed: Invalid token");
            }
            other => panic!("expected Failed(ConnectionError), got {other:?}"),
        }
        let msg = parse_msg(r#"{"event":"error","message":"Unauthorized"}"#);
        match classify_auth_response(&msg) {
            AuthOutcome::Failed(MarketDataError::ConnectionError { msg }) => {
                assert_eq!(msg, "Authentication failed: Unauthorized");
            }
            other => panic!("expected Failed(ConnectionError), got {other:?}"),
        }
        let msg = parse_msg(r#"{"event":"error"}"#);
        match classify_auth_response(&msg) {
            AuthOutcome::Failed(MarketDataError::ConnectionError { msg }) => {
                assert_eq!(msg, "Authentication failed: Unknown error");
            }
            other => panic!("expected Failed(ConnectionError), got {other:?}"),
        }
    }

    #[test]
    fn classify_other_event_is_pending() {
        let msg = parse_msg(r#"{"event":"pong"}"#);
        assert!(matches!(classify_auth_response(&msg), AuthOutcome::Pending));
    }

    #[test]
    fn test_handle_subscribed_ignores_non_subscribed() {
        let manager = SubscriptionManager::new();
        let msg = parse_msg(
            r#"{"event":"data","id":"sub-1","channel":"trades","symbol":"2330"}"#,
        );
        handle_subscribed_event(&manager, &msg);
        assert!(manager.take_server_id("trades:2330").is_none());
    }

    #[test]
    fn test_handle_subscribed_single_top_level() {
        let manager = SubscriptionManager::new();
        let msg = parse_msg(
            r#"{"event":"subscribed","id":"sub-abc","channel":"trades","symbol":"2330"}"#,
        );
        handle_subscribed_event(&manager, &msg);
        assert_eq!(
            manager.take_server_id("trades:2330"),
            Some("sub-abc".to_string())
        );
    }

    #[test]
    fn test_handle_subscribed_single_with_after_hours() {
        let manager = SubscriptionManager::new();
        let msg = parse_msg(
            r#"{"event":"subscribed","data":{"id":"sub-ah","channel":"books","symbol":"TXFE6","afterHours":true}}"#,
        );
        handle_subscribed_event(&manager, &msg);
        assert_eq!(
            manager.take_server_id("books:TXFE6:afterhours"),
            Some("sub-ah".to_string())
        );
        // Without the suffix it's a different key — mustn't collide.
        assert!(manager.take_server_id("books:TXFE6").is_none());
    }

    #[test]
    fn test_handle_subscribed_single_with_odd_lot() {
        let manager = SubscriptionManager::new();
        let msg = parse_msg(
            r#"{"event":"subscribed","data":{"id":"sub-odd","channel":"trades","symbol":"2330","intradayOddLot":true}}"#,
        );
        handle_subscribed_event(&manager, &msg);
        assert_eq!(
            manager.take_server_id("trades:2330:oddlot"),
            Some("sub-odd".to_string())
        );
    }

    #[test]
    fn test_handle_subscribed_batched_array() {
        let manager = SubscriptionManager::new();
        let msg = parse_msg(
            r#"{"event":"subscribed","data":[
                {"id":"sub-1","channel":"trades","symbol":"2330"},
                {"id":"sub-2","channel":"books","symbol":"TXFE6","afterHours":true},
                {"id":"sub-3","channel":"trades","symbol":"2317","intradayOddLot":true}
            ]}"#,
        );
        handle_subscribed_event(&manager, &msg);
        assert_eq!(manager.take_server_id("trades:2330"), Some("sub-1".into()));
        assert_eq!(
            manager.take_server_id("books:TXFE6:afterhours"),
            Some("sub-2".into())
        );
        assert_eq!(
            manager.take_server_id("trades:2317:oddlot"),
            Some("sub-3".into())
        );
    }

    #[test]
    fn test_handle_subscribed_missing_fields_no_op() {
        let manager = SubscriptionManager::new();
        // No id, no channel — nothing to record.
        let msg = parse_msg(r#"{"event":"subscribed","symbol":"2330"}"#);
        handle_subscribed_event(&manager, &msg);
        assert!(manager.take_server_id("trades:2330").is_none());
    }

    #[test]
    fn handle_subscribed_returns_ids_unsubscribed_before_ack() {
        let manager = SubscriptionManager::new();
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2330"));
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2317"));
        assert_eq!(manager.resolve_unsubscribe("trades:2330"), None);

        let msg = parse_msg(
            r#"{"event":"subscribed","data":[
                {"id":"sub-1","channel":"trades","symbol":"2330"},
                {"id":"sub-2","channel":"trades","symbol":"2317"}
            ]}"#,
        );
        assert_eq!(handle_subscribed_event(&manager, &msg), ["sub-1"]);
        assert!(manager.take_server_id("trades:2330").is_none());
        assert_eq!(manager.take_server_id("trades:2317"), Some("sub-2".into()));
    }

    #[test]
    fn handle_subscribed_sends_one_cancel_per_shared_server_id() {
        let manager = SubscriptionManager::new();
        // A FutOpt alias and the contract it resolves to: the server issues
        // one id for both, so one unsubscribe covers them.
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "TXF1!"));
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "TXFK6"));
        assert_eq!(manager.resolve_unsubscribe("trades:TXF1!"), None);
        assert_eq!(manager.resolve_unsubscribe("trades:TXFK6"), None);

        let msg = parse_msg(
            r#"{"event":"subscribed","data":[
                {"id":"sub-1","channel":"trades","symbol":"TXF1!"},
                {"id":"sub-1","channel":"trades","symbol":"TXFK6"}
            ]}"#,
        );
        assert_eq!(handle_subscribed_event(&manager, &msg), ["sub-1"]);
    }

    /// Rows of one call, never acknowledged.
    fn one_call(rows: Vec<SubscribeRequest>) -> Vec<ReplayRow> {
        rows.into_iter().map(|req| ReplayRow { req, acked: None, call: 0 }).collect()
    }

    /// With an ack of the connection numbered 1.
    fn row(symbol: &str, acked: Option<&str>, call: u64) -> ReplayRow {
        ReplayRow {
            req: SubscribeRequest::new(Channel::Trades, symbol),
            acked: acked.map(|id| Ack { id: id.into(), connection: 1 }),
            call,
        }
    }

    /// The symbols of each frame, in order.
    fn framed(rows: Vec<ReplayRow>) -> Vec<Vec<String>> {
        resubscribe(rows)
            .into_iter()
            .map(|(_, frame)| {
                let data = &frame["data"];
                let many = data["symbols"].as_array().into_iter().flatten();
                many.chain([&data["symbol"]])
                    .filter_map(|symbol| symbol.as_str().map(String::from))
                    .collect()
            })
            .collect()
    }

    fn resubscribe(rows: Vec<ReplayRow>) -> Vec<(String, serde_json::Value)> {
        frame_resubscribe(rows, |_| "fm:0:0".to_string())
            .into_iter()
            .map(|f| {
                let mut frame: serde_json::Value =
                    serde_json::from_str(&f.frame.expect("frame serializes")).unwrap();
                let id = frame.as_object_mut().and_then(|frame| frame.remove("requestId"));
                assert_eq!(id, Some(json!("fm:0:0")));
                (f.label, frame)
            })
            .collect()
    }

    fn odd_lot(symbol: &str) -> SubscribeRequest {
        SubscribeRequest {
            intraday_odd_lot: Some(true),
            ..SubscribeRequest::new(Channel::Trades, symbol)
        }
    }

    /// Each frame is given the key and call of each of its rows, and ends
    /// with the `requestId` returned for them.
    #[test]
    fn resubscribe_frames_carry_the_request_id_of_their_rows() {
        let rows = vec![row("2330", None, 3), row("2317", None, 3), row("2454", Some("a"), 1)];
        let mut given = Vec::new();

        let frames = frame_resubscribe(rows, |rows| {
            given.push(rows);
            format!("fm:1:{}", given.len())
        });

        let frames: Vec<String> = frames.into_iter().map(|f| f.frame.unwrap()).collect();
        assert_eq!(
            frames,
            [
                r#"{"event":"subscribe","data":{"channel":"trades","symbol":"2454"},"requestId":"fm:1:1"}"#,
                r#"{"event":"subscribe","data":{"channel":"trades","symbols":["2330","2317"]},"requestId":"fm:1:2"}"#,
            ]
        );
        assert_eq!(
            given,
            [
                vec![("trades:2454".to_string(), 1)],
                vec![("trades:2330".to_string(), 3), ("trades:2317".to_string(), 3)],
            ]
        );
    }

    #[test]
    fn resubscribe_batches_by_channel_and_modifier_in_first_seen_order() {
        let frames = resubscribe(one_call(vec![
            SubscribeRequest::new(Channel::Trades, "2330"),
            SubscribeRequest::new(Channel::Books, "2317"),
            odd_lot("2330"),
            SubscribeRequest::new(Channel::Trades, "2454"),
            SubscribeRequest::new(Channel::Books, "0050"),
            odd_lot("2603"),
            SubscribeRequest::new(Channel::Trades, "2881"),
        ]));

        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0].0, "trades (3 symbols)");
        assert_eq!(
            frames[0].1,
            json!({"event":"subscribe","data":{"channel":"trades","symbols":["2330","2454","2881"]}})
        );
        assert_eq!(frames[1].0, "books (2 symbols)");
        assert_eq!(
            frames[1].1,
            json!({"event":"subscribe","data":{"channel":"books","symbols":["2317","0050"]}})
        );
        assert_eq!(frames[2].0, "trades:oddlot (2 symbols)");
        assert_eq!(
            frames[2].1,
            json!({"event":"subscribe","data":{"channel":"trades","symbols":["2330","2603"],"intradayOddLot":true}})
        );
    }

    #[test]
    fn resubscribe_single_symbol_group_keeps_symbol_field_and_key_label() {
        let after_hours = SubscribeRequest {
            channel: "books".into(),
            symbol: Some("TXFE6".into()),
            after_hours: Some(true),
            ..Default::default()
        };
        let frames = resubscribe(one_call(vec![after_hours]));

        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].0, "books:TXFE6:afterhours");
        assert_eq!(
            frames[0].1,
            json!({"event":"subscribe","data":{"channel":"books","symbol":"TXFE6","afterHours":true}})
        );
    }

    #[test]
    fn resubscribe_treats_explicit_false_modifier_as_regular_session() {
        let explicit_false = SubscribeRequest {
            after_hours: Some(false),
            intraday_odd_lot: Some(false),
            ..SubscribeRequest::new(Channel::Trades, "2454")
        };
        let frames = resubscribe(one_call(vec![SubscribeRequest::new(Channel::Trades, "2330"), explicit_false]));

        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].1,
            json!({"event":"subscribe","data":{"channel":"trades","symbols":["2330","2454"]}})
        );
    }

    #[test]
    fn resubscribe_sends_symbol_less_rows_on_their_own() {
        let channel_only = || SubscribeRequest {
            channel: "indices".into(),
            ..Default::default()
        };
        let frames = resubscribe(one_call(vec![channel_only(), channel_only()]));

        assert_eq!(frames.len(), 2);
        for (label, frame) in &frames {
            assert_eq!(label, "indices");
            assert_eq!(frame, &json!({"event":"subscribe","data":{"channel":"indices"}}));
        }
    }

    #[test]
    fn resubscribe_merges_acknowledged_rows_across_calls() {
        let rows = vec![row("2330", Some("a"), 0), row("2317", Some("b"), 1)];
        assert_eq!(framed(rows), [vec!["2330", "2317"]]);
    }

    #[test]
    fn resubscribe_sends_unacknowledged_rows_by_call_after_the_acknowledged() {
        let rows = vec![
            row("0050", None, 3),
            row("2330", None, 1),
            row("2317", Some("a"), 1),
            row("2454", None, 2),
            row("2603", None, 1),
        ];
        assert_eq!(framed(rows), [vec!["2317"], vec!["2330", "2603"], vec!["2454"], vec!["0050"]]);
    }

    #[test]
    fn resubscribe_sends_rows_of_an_earlier_ack_between_the_others() {
        let earlier = |symbol: &str, id: &str, call| ReplayRow {
            acked: Some(Ack { id: id.into(), connection: 0 }),
            ..row(symbol, None, call)
        };
        let rows = vec![
            row("0050", None, 0),
            earlier("2454", "d", 2),
            earlier("2603", "c", 1),
            row("2330", Some("a"), 3),
            row("2317", Some("b"), 4),
        ];
        assert_eq!(framed(rows), [vec!["2330", "2317"], vec!["2603"], vec!["2454"], vec!["0050"]]);

        // Two ids asked for as four symbols count as two.
        let rows = vec![
            earlier("TXF1!", "t", 1),
            earlier("TXFA7", "t", 1),
            earlier("MXF1!", "m", 1),
            earlier("MXFA7", "m", 1),
            row("2330", Some("a"), 0),
        ];
        assert_eq!(
            framed(rows),
            [vec!["2330"], vec!["TXF1!", "MXF1!"], vec!["TXFA7"], vec!["MXFA7"]]
        );
    }

    #[test]
    fn resubscribe_holds_back_a_representative_whose_id_is_not_shared() {
        let rows = vec![
            row("MXFA7", Some("m"), 0),
            row("TXF1!", Some("t"), 1),
            row("TXFA7", Some("t"), 2),
            row("2330", None, 3),
        ];
        assert_eq!(framed(rows), [vec!["TXF1!"], vec!["TXFA7"], vec!["MXFA7"], vec!["2330"]]);
    }

    #[test]
    fn resubscribe_sends_the_rows_of_a_single_id_representative_first() {
        let rows = vec![row("TXF1!", Some("t"), 0), row("TXFA7", Some("t"), 1)];
        assert_eq!(framed(rows), [vec!["TXF1!"], vec!["TXFA7"]]);
    }

    /// Every way up to five rows can share ids, at the limit: the server
    /// refuses a frame whole when what it streams and the frame's symbols
    /// exceed the limit. One that counts only the ids it does not stream yet
    /// has room for all of these, up to a frame of twice the limit.
    #[test]
    fn resubscribe_at_the_limit_restores_every_id() {
        for rows in 1..=5_u32 {
            for case in 0..rows.pow(rows) {
                let ids: Vec<u32> = (0..rows).map(|i| case / rows.pow(i) % rows).collect();
                let distinct: HashSet<u32> = ids.iter().copied().collect();
                let an_id_of_one_row =
                    ids.iter().any(|id| ids.iter().filter(|other| *other == id).count() == 1);
                let stored = ids
                    .iter()
                    .enumerate()
                    .map(|(i, id)| row(&i.to_string(), Some(&id.to_string()), 0))
                    .collect();

                let frames = framed(stored);
                assert!(frames.iter().all(|frame| frame.len() <= 2 * distinct.len()), "{ids:?}");
                let (mut streamed, mut refused) = (HashSet::new(), 0);
                for frame in frames {
                    if streamed.len() + frame.len() > distinct.len() {
                        refused += 1;
                    } else {
                        streamed.extend(frame.iter().map(|i| ids[i.parse::<usize>().unwrap()]));
                    }
                }

                assert_eq!(streamed, distinct, "{ids:?}");
                if an_id_of_one_row {
                    assert_eq!(refused, 0, "{ids:?}");
                }
            }
        }
    }

    #[test]
    fn resubscribe_nothing_stored_sends_nothing() {
        assert!(frame_resubscribe(Vec::new(), |_| String::new()).is_empty());
    }
}
