//! WebSocket subscription state management with ordered preservation

use crate::models::SubscribeRequest;
use crate::websocket::protocol::{frame_resubscribe, Ack, ReplayRow, ResubscribeFrame};
use indexmap::map::Entry;
use indexmap::IndexMap;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::RwLock;

/// Manages WebSocket subscription state with insertion order preservation
///
/// Tracks active subscriptions and maintains their order for reconnection.
/// Also tracks server-returned subscription ids so unsubscribe can send the
/// correct id back to the server (Fugle's protocol requires the id it issued
/// in the `subscribed` ack, not a client-side composite key).
///
/// Thread-safe with RwLock for concurrent access.
pub struct SubscriptionManager {
    /// Maps subscription key (channel:symbol[:suffix]) to its row
    /// IndexMap preserves insertion order for ordered reconnection
    subscriptions: RwLock<IndexMap<String, Row>>,

    /// Server ids and cancels awaiting an ack, under one lock so an
    /// unsubscribe and the ack it waits for cannot miss each other (#136).
    ids: RwLock<ServerIds>,

    /// Test hook: the label of the resubscribe frame that cannot be built.
    #[cfg(test)]
    unbuildable: std::sync::Mutex<Option<String>>,

    /// Test hook: the async client read a `subscribed` message, and has yet
    /// to lock its write slot for it. Blocks the calling thread.
    #[cfg(test)]
    pub(crate) ack_read: crate::websocket::sync::owner_thread::TestPause,
    /// Test hook: the async client recorded an ack that calls for a cancel,
    /// and has yet to queue it. Blocks the calling thread.
    #[cfg(test)]
    pub(crate) cancel_due: crate::websocket::sync::owner_thread::TestPause,
}

struct Row {
    req: SubscribeRequest,
    /// The last `subscribed` ack for this key, `None` also when an unsubscribe
    /// may have ended what it acknowledged. Kept when the connection is
    /// lost, unlike `ServerIds::by_key`: a reconnect frames acknowledged rows
    /// apart from the others, which the server may have refused (#621).
    acked: Option<Ack>,
    /// Which [`SubscriptionManager::subscribe_call`] last subscribed the key.
    call: u64,
}

/// Most rows of unanswered subscribe frames kept track of. A server that does
/// not echo `requestId` never answers one as far as this is concerned.
const MAX_TRACKED_ROWS: usize = 16_384;

/// A subscribe frame not answered yet.
struct Request {
    /// Its `requestId`.
    id: String,
    /// The key of each row, with the row's `call` when the frame was made.
    rows: Vec<(String, u64)>,
}

/// What a refused subscribe frame left of its keys.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Refused {
    /// Removed: the server never acknowledged them.
    pub(crate) removed: Vec<String>,
    /// Still stored, and sent again on the next reconnect. They may or may not
    /// be streamed.
    pub(crate) kept: Vec<String>,
}

#[derive(Default)]
struct ServerIds {
    /// Local subscription key to the server-assigned id from the
    /// `subscribed` event. Empty until the server acks.
    by_key: HashMap<String, String>,
    /// Keys unsubscribed before their ack arrived. The server only accepts
    /// the id it issued, so the unsubscribe is sent when the ack brings it.
    ///
    /// An entry is dropped by the ack it waits for, by subscribing the key
    /// again, by the next [`SubscriptionManager::clear_server_ids`] (the
    /// connection it was waiting on is gone), or by
    /// [`SubscriptionManager::clear`].
    ///
    /// With `next_call` when it was unsubscribed.
    pending_cancels: HashMap<String, u64>,
    /// The ids an unsubscribe was sent for on this connection, with
    /// `next_call` at that time. It may have ended a subscription whose ack is
    /// still to come (#622).
    cancelled: HashMap<String, u64>,
    /// Keys removed on this connection because another key of their id was
    /// unsubscribed. Unsubscribing one of them has nothing left to send.
    cancelled_along: HashSet<String>,
    /// The number of the next `subscribe_call`.
    next_call: u64,
    /// Which connection acks are now of, counted by `clear_server_ids`.
    connection: u64,
    /// The subscribe frames of this connection not answered yet, oldest first.
    requests: BTreeMap<u64, Request>,
    /// The number of rows in `requests`.
    request_rows: usize,
    /// How many rows of `requests` have each key. No entry for none.
    unanswered: HashMap<String, usize>,
    /// Keys of a frame whose outcome is not known: answered with an error that
    /// does not say it was refused (the server may have subscribed it anyway),
    /// not named by the `subscribed` that answers it, or no longer tracked.
    /// They are not removed on this connection.
    unsure: HashSet<String>,
    /// The number of the next `requestId`.
    next_request: u64,
}

/// The number in a `requestId` of the SDK's, `fm:<connection>:<number>`.
fn request_number(id: &str) -> Option<u64> {
    id.strip_prefix("fm:")?.rsplit_once(':')?.1.parse().ok()
}

impl ServerIds {
    /// Keep track of a subscribe frame of `rows`, and return its `requestId`.
    fn track(&mut self, rows: Vec<(String, u64)>) -> String {
        let number = self.next_request;
        self.next_request += 1;
        let id = format!("fm:{}:{number}", self.connection);
        for (key, _) in &rows {
            *self.unanswered.entry(key.clone()).or_default() += 1;
        }
        self.request_rows += rows.len();
        self.requests.insert(number, Request { id: id.clone(), rows });
        while self.request_rows > MAX_TRACKED_ROWS {
            let Some((_, oldest)) = self.requests.pop_first() else { break };
            self.forget(&oldest.rows);
            self.unsure.extend(oldest.rows.into_iter().map(|(key, _)| key));
        }
        id
    }

    /// Take the frame whose `requestId` is exactly `id`, and return its rows.
    fn answered(&mut self, id: &str) -> Option<Vec<(String, u64)>> {
        let number = request_number(id)?;
        if self.requests.get(&number)?.id != id {
            return None;
        }
        let rows = self.requests.remove(&number)?.rows;
        self.forget(&rows);
        Some(rows)
    }

    /// Uncount `rows`, those of a frame just taken out of `requests`.
    fn forget(&mut self, rows: &[(String, u64)]) {
        self.request_rows -= rows.len();
        for (key, _) in rows {
            if let Some(count) = self.unanswered.get_mut(key) {
                *count -= 1;
                if *count == 0 {
                    self.unanswered.remove(key);
                }
            }
        }
    }
}

impl SubscriptionManager {
    /// Create a new subscription manager
    pub fn new() -> Self {
        Self {
            subscriptions: RwLock::new(IndexMap::new()),
            ids: RwLock::new(ServerIds::default()),
            #[cfg(test)]
            unbuildable: Default::default(),
            #[cfg(test)]
            ack_read: Default::default(),
            #[cfg(test)]
            cancel_due: Default::default(),
        }
    }

    /// Test hook: the resubscribe frame labelled `label` cannot be built from
    /// now on. No subscription a caller can make has that effect.
    #[cfg(test)]
    pub(crate) fn fail_resubscribe(&self, label: &str) {
        *self.unbuildable.lock().unwrap() = Some(label.to_string());
    }

    /// Test hook: `frames`, with the one named by
    /// [`fail_resubscribe`](Self::fail_resubscribe) failed.
    #[cfg(test)]
    pub(crate) fn with_unbuildable(
        &self,
        mut frames: Vec<ResubscribeFrame>,
    ) -> Vec<ResubscribeFrame> {
        let unbuildable = self.unbuildable.lock().unwrap();
        for frame in frames.iter_mut().filter(|frame| Some(&frame.label) == unbuildable.as_ref()) {
            frame.frame =
                Err(crate::MarketDataError::ConnectionError { msg: "injected".to_string() });
        }
        frames
    }

    /// Add a subscription to state
    ///
    /// From CONTEXT.md: "立即加入訂閱狀態" (immediately add to state)
    /// Subscriptions are stored even when disconnected, allowing restoration on reconnect.
    /// Subscribing again drops a cancel still waiting for this key's ack.
    pub fn subscribe(&self, req: SubscribeRequest) {
        self.store_call(&mut self.ids.write().unwrap(), vec![req]);
    }

    /// [`Self::subscribe`] the rows of one call, which a reconnect keeps in
    /// one frame until they are acknowledged (#621). A key subscribed already
    /// keeps its place and its ack. Returns the `requestId` of the frame the
    /// call is to send, which is tracked until answered (#624).
    pub(crate) fn subscribe_call(&self, rows: Vec<SubscribeRequest>) -> String {
        // Both in one critical section, so that a refusal in between cannot
        // remove a row before the frame that asks for it again is tracked.
        let mut ids = self.ids.write().unwrap();
        let rows = self.store_call(&mut ids, rows);
        ids.track(rows)
    }

    /// Store `rows` as one call, and return the key and `call` of each.
    fn store_call(&self, ids: &mut ServerIds, rows: Vec<SubscribeRequest>) -> Vec<(String, u64)> {
        // Lock order: `ids`, then `subscriptions`, and both in one critical
        // section so a `subscribed` ack in flight cannot see the cancel this
        // call drops and unsubscribe the subscription it just added (#136).
        let call = ids.next_call;
        ids.next_call += 1;
        let mut subs = self.subscriptions.write().unwrap();
        let mut stored = Vec::with_capacity(rows.len());
        for req in rows {
            let key = req.key();
            ids.pending_cancels.remove(&key);
            ids.cancelled_along.remove(&key);
            stored.push((key.clone(), call));
            match subs.entry(key) {
                Entry::Occupied(mut row) => {
                    let row = row.get_mut();
                    row.req = req;
                    row.call = call;
                }
                Entry::Vacant(row) => {
                    row.insert(Row { req, acked: None, call });
                }
            }
        }
        stored
    }

    /// The `subscribed` answer to the frame with this `requestId` arrived, and
    /// its acks are recorded. A key it did not confirm, in the form the SDK
    /// asked for it, may be subscribed all the same: as in
    /// [`Self::request_failed`], no later refusal removes it.
    pub(crate) fn request_answered(&self, id: &str) {
        // Lock order: `ids`, then `subscriptions`.
        let mut ids = self.ids.write().unwrap();
        let Some(rows) = ids.answered(id) else { return };
        let subs = self.subscriptions.read().unwrap();
        for (key, _) in rows {
            // Not one unsubscribed meanwhile, whose cancel this ack settled.
            let wanted = subs.contains_key(&key) || ids.pending_cancels.contains_key(&key);
            if wanted && !ids.by_key.contains_key(&key) {
                ids.unsure.insert(key);
            }
        }
    }

    /// The frame with this `requestId` was answered with an error other than
    /// a refusal. The server may have subscribed it, so nothing of it is
    /// removed, now or by a later refusal on this connection.
    pub(crate) fn request_failed(&self, id: &str) {
        let mut ids = self.ids.write().unwrap();
        if let Some(rows) = ids.answered(id) {
            ids.unsure.extend(rows.into_iter().map(|(key, _)| key));
        }
    }

    /// The server refused the frame with this `requestId`, whole. Removes the
    /// rows that nothing suggests are streamed: not subscribed again since,
    /// never acknowledged, without a server id on this connection, and in no
    /// other frame that is unanswered or of unknown outcome (#624). `None`
    /// when the frame is not tracked.
    pub(crate) fn request_refused(&self, id: &str) -> Option<Refused> {
        // Lock order: `ids`, then `subscriptions`.
        let mut ids = self.ids.write().unwrap();
        let rows = ids.answered(id)?;
        let mut subs = self.subscriptions.write().unwrap();
        let mut refused = Refused::default();
        let mut seen = HashSet::with_capacity(rows.len());
        for (key, call) in rows {
            if !seen.insert(key.clone()) {
                continue;
            }
            let alone = !ids.unanswered.contains_key(&key) && !ids.unsure.contains(&key);
            match subs.get(&key) {
                Some(row)
                    if alone
                        && row.call == call
                        && row.acked.is_none()
                        && !ids.by_key.contains_key(&key) =>
                {
                    refused.removed.push(key);
                }
                Some(_) => refused.kept.push(key),
                // Unsubscribed since: no ack is coming to send the cancel on.
                None if alone => {
                    ids.pending_cancels.remove(&key);
                }
                None => {}
            }
        }
        // Once for all of them: each `shift_remove` moves what follows.
        match refused.removed.as_slice() {
            [] => {}
            [key] => {
                subs.shift_remove(key);
            }
            keys => {
                let keys: HashSet<&String> = keys.iter().collect();
                subs.retain(|key, _| !keys.contains(key));
            }
        }
        // So that unsubscribing one sends nothing.
        ids.cancelled_along.extend(refused.removed.iter().cloned());
        Some(refused)
    }

    /// The frames a new connection is to be sent, each tracked like that of a
    /// `subscribe` call. Call [`Self::clear_server_ids`] first.
    pub(crate) fn replay_frames(&self) -> Vec<ResubscribeFrame> {
        // Lock order: `ids`, then `subscriptions`.
        let mut ids = self.ids.write().unwrap();
        frame_resubscribe(self.replay_rows(), |rows| ids.track(rows))
    }

    /// Remove a subscription from state (also drops any recorded server id)
    ///
    /// From CONTEXT.md: "unsubscribe() 在斷線期間立即從狀態移除"
    /// Removes immediately even if disconnected.
    pub fn unsubscribe(&self, key: &str) {
        let mut subs = self.subscriptions.write().unwrap();
        subs.shift_remove(key);
        // Keep id map coherent — unsub drops any server id for this key. Use
        // a separate write() to avoid holding both locks simultaneously.
        drop(subs);
        self.ids.write().unwrap().by_key.remove(key);
    }

    /// Record the server-assigned subscription id for a local key.
    ///
    /// The ack path uses [`Self::record_acks`] instead, which also answers a
    /// cancel that arrived before the ack; this one only records.
    ///
    /// Overwrites any previous id for the same key (which is correct
    /// behavior: a fresh server id replaces the old one, e.g. on reconnect).
    pub fn record_server_id(&self, key: String, server_id: String) {
        self.store_id(&mut self.ids.write().unwrap(), key, server_id);
    }

    /// Record `server_id` for `key`, and on its row if it has one. `ids` is
    /// held by the caller: lock order is `ids`, then `subscriptions`.
    fn store_id(&self, ids: &mut ServerIds, key: String, server_id: String) {
        if let Some(row) = self.subscriptions.write().unwrap().get_mut(&key) {
            row.acked = Some(Ack { id: server_id.clone(), connection: ids.connection });
        }
        ids.by_key.insert(key, server_id);
    }

    /// Remove every key `id` was issued for on this connection: a FutOpt alias
    /// and its contract share one, and the unsubscribe the caller sends for it
    /// ends both (#622). `target` is what the caller named. A key subscribed
    /// by a call from `before` on, which is after the cancel, is kept. `ids`
    /// is held by the caller, as in `store_id`.
    fn cancel_id(&self, ids: &mut ServerIds, id: &str, target: &str, before: u64) {
        let mut subs = self.subscriptions.write().unwrap();
        let ServerIds { by_key, cancelled_along, .. } = ids;
        by_key.retain(|key, issued| {
            if issued != id {
                return true;
            }
            if let Some(row) = subs.get_mut(key).filter(|row| row.call >= before) {
                row.acked = None;
                return true;
            }
            subs.shift_remove(key);
            if key != target {
                cancelled_along.insert(key.clone());
            }
            false
        });
        ids.cancelled.insert(id.to_string(), ids.next_call);
    }

    /// [`Self::record_acks`] for one key.
    #[cfg(test)]
    pub(crate) fn record_ack(&self, key: String, server_id: String) -> Option<String> {
        self.record_acks(vec![(key, server_id)]).pop()
    }

    /// Record the ids one `subscribed` message carries, as key and id. Returns
    /// those of keys unsubscribed before the ack: the caller sends the
    /// unsubscribe for them, and they are not kept, nor any other key they
    /// were issued for that was subscribed before the cancel.
    pub(crate) fn record_acks(&self, acks: Vec<(String, String)>) -> Vec<String> {
        let mut ids = self.ids.write().unwrap();
        // The cancels last: they are sent after all that the message acks.
        let (cancels, acks): (Vec<_>, Vec<_>) =
            acks.into_iter().partition(|(key, _)| ids.pending_cancels.contains_key(key));
        for (key, id) in acks {
            self.store_ack(&mut ids, key, id);
        }
        let mut sent = Vec::new();
        for (key, id) in cancels {
            if let Some(before) = ids.pending_cancels.remove(&key) {
                self.cancel_id(&mut ids, &id, &key, before);
                if !sent.contains(&id) {
                    sent.push(id);
                }
            }
        }
        sent
    }

    /// Record an ack, unless an unsubscribe sent for its id may have ended
    /// the subscription. Rows are recorded in one order and frames sent in
    /// another, so whether it did is not known for a key subscribed before
    /// that. Such a row is kept, as it may be streamed, but not as
    /// acknowledged, so that a reconnect sends it apart from the others.
    fn store_ack(&self, ids: &mut ServerIds, key: String, id: String) {
        if let Some(&cancelled) = ids.cancelled.get(&id) {
            let mut subs = self.subscriptions.write().unwrap();
            let row = subs.get_mut(&key);
            if row.as_ref().is_none_or(|row| row.call < cancelled) {
                if let Some(row) = row {
                    row.acked = None;
                }
                // Also without a row, so that the key can still be cancelled.
                ids.by_key.insert(key, id);
                return;
            }
        }
        self.store_id(ids, key, id);
    }

    /// Remove and return the recorded server id for a key.
    ///
    /// Returns `None` if the ack hasn't arrived yet. Unsubscribing uses
    /// [`Self::resolve_unsubscribe`] instead, which also accepts a server id
    /// and records a cancel when the ack is still outstanding.
    pub fn take_server_id(&self, key: &str) -> Option<String> {
        self.ids.write().unwrap().by_key.remove(key)
    }

    /// Remove what `target` names from state and return the id to send in
    /// the unsubscribe frame, if any. `target` is either:
    ///
    /// - a local key with a recorded server id, or that id: sends the id, and
    ///   removes every key it was issued for (a FutOpt alias and its contract
    ///   share one);
    /// - a local key whose ack has not arrived: nothing is sent now, the
    ///   unsubscribe goes out when the ack does (see [`Self::record_acks`]);
    /// - a key removed along with another of its id: nothing is left to send;
    /// - anything else: sent as is, as the server may know the id.
    pub(crate) fn resolve_unsubscribe(&self, target: &str) -> Option<String> {
        // Lock order: `ids`, then `subscriptions`.
        let mut ids = self.ids.write().unwrap();
        let issued = ids.by_key.get(target).cloned();
        let issued = issued.or_else(|| {
            ids.by_key.values().any(|id| id == target).then(|| target.to_string())
        });
        if let Some(id) = issued {
            let before = ids.next_call;
            self.cancel_id(&mut ids, &id, target, before);
            return Some(id);
        }
        if self.subscriptions.write().unwrap().shift_remove(target).is_some() {
            let before = ids.next_call;
            ids.pending_cancels.insert(target.to_string(), before);
            return None;
        }
        if ids.cancelled_along.remove(target) {
            return None;
        }
        Some(target.to_string())
    }

    /// Whether an unsubscribe is waiting for an ack to bring its id.
    #[cfg(feature = "tokio-comp")]
    pub(crate) fn has_pending_cancels(&self) -> bool {
        !self.ids.read().unwrap().pending_cancels.is_empty()
    }

    /// Clear the server id map.
    ///
    /// Called on reconnect, before the subscriptions to replay are read:
    /// every server id is now stale because the server will issue fresh ids
    /// on the new connection.
    ///
    /// Cancels awaiting an ack are dropped along with them unless the key is
    /// still subscribed: a key this call leaves unsubscribed is not replayed,
    /// so no ack for it can arrive and the cancel would sit there forever. A
    /// cancel recorded after this call — the unsubscribe that races a replay
    /// already under way — is kept, and the new connection's ack answers it.
    pub fn clear_server_ids(&self) {
        // Lock order: `ids`, then `subscriptions`.
        let mut ids = self.ids.write().unwrap();
        ids.by_key.clear();
        ids.cancelled.clear();
        ids.cancelled_along.clear();
        ids.requests.clear();
        ids.request_rows = 0;
        ids.unanswered.clear();
        ids.unsure.clear();
        ids.connection += 1;
        let subs = self.subscriptions.read().unwrap();
        ids.pending_cancels.retain(|key, _| subs.contains_key(key));
    }

    /// Remove subscription by channel and symbol
    ///
    /// Convenience method that constructs the key.
    pub fn unsubscribe_by_channel_symbol(&self, channel: &str, symbol: &str) {
        let key = format!("{}:{}", channel, symbol);
        self.unsubscribe(&key);
    }

    /// Get all subscriptions in insertion order
    ///
    /// Returns cloned subscriptions for reconnection.
    /// IndexMap preserves insertion order.
    pub fn get_all(&self) -> Vec<SubscribeRequest> {
        let subs = self.subscriptions.read().unwrap();
        subs.values().map(|row| row.req.clone()).collect()
    }

    /// What a new connection is to be subscribed to, in insertion order.
    pub(crate) fn replay_rows(&self) -> Vec<ReplayRow> {
        let subs = self.subscriptions.read().unwrap();
        subs.values()
            .map(|row| ReplayRow { req: row.req.clone(), acked: row.acked.clone(), call: row.call })
            .collect()
    }

    /// Check if subscription exists
    pub fn contains(&self, key: &str) -> bool {
        let subs = self.subscriptions.read().unwrap();
        subs.contains_key(key)
    }

    /// Get number of active subscriptions
    pub fn count(&self) -> usize {
        let subs = self.subscriptions.read().unwrap();
        subs.len()
    }

    /// Clear all subscriptions (and server id map)
    pub fn clear(&self) {
        let mut subs = self.subscriptions.write().unwrap();
        subs.clear();
        drop(subs);
        let mut ids = self.ids.write().unwrap();
        // The counters go on, so that no later call or connection is taken for
        // an earlier one.
        *ids = ServerIds {
            next_call: ids.next_call,
            connection: ids.connection,
            next_request: ids.next_request,
            ..Default::default()
        };
    }

    /// Get all subscription keys
    pub fn keys(&self) -> Vec<String> {
        let subs = self.subscriptions.read().unwrap();
        subs.keys().cloned().collect()
    }
}

impl Default for SubscriptionManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Channel;

    #[test]
    fn test_subscribe_adds_to_state() {
        let manager = SubscriptionManager::new();
        let req = SubscribeRequest::new(Channel::Trades, "2330");

        manager.subscribe(req.clone());

        assert_eq!(manager.count(), 1);
        assert!(manager.contains("trades:2330"));

        let all = manager.get_all();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0], req);
    }

    #[test]
    fn test_unsubscribe_removes_from_state() {
        let manager = SubscriptionManager::new();
        let req = SubscribeRequest::new(Channel::Trades, "2330");

        manager.subscribe(req.clone());
        assert_eq!(manager.count(), 1);

        manager.unsubscribe("trades:2330");
        assert_eq!(manager.count(), 0);
        assert!(!manager.contains("trades:2330"));
    }

    #[test]
    fn test_insertion_order_preserved() {
        let manager = SubscriptionManager::new();

        // Subscribe in specific order
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2330"));
        manager.subscribe(SubscribeRequest::new(Channel::Candles, "2317"));
        manager.subscribe(SubscribeRequest::new(Channel::Books, "2454"));

        // get_all should return in insertion order
        let all = manager.get_all();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].key(), "trades:2330");
        assert_eq!(all[1].key(), "candles:2317");
        assert_eq!(all[2].key(), "books:2454");
    }

    #[test]
    fn test_unsubscribe_during_disconnect_removes() {
        let manager = SubscriptionManager::new();

        // Simulate subscriptions during connection
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2330"));
        manager.subscribe(SubscribeRequest::new(Channel::Candles, "2317"));
        assert_eq!(manager.count(), 2);

        // Simulate disconnect (state remains)
        // User calls unsubscribe during disconnection
        manager.unsubscribe("trades:2330");

        // Subscription should be removed from state
        assert_eq!(manager.count(), 1);
        assert!(!manager.contains("trades:2330"));
        assert!(manager.contains("candles:2317"));

        // get_all should only return remaining subscription
        let all = manager.get_all();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].key(), "candles:2317");
    }

    #[test]
    fn test_get_all_returns_in_order() {
        let manager = SubscriptionManager::new();

        // Add multiple subscriptions
        manager.subscribe(SubscribeRequest::new(Channel::Aggregates, "2330"));
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2317"));
        manager.subscribe(SubscribeRequest::new(Channel::Books, "2454"));
        manager.subscribe(SubscribeRequest::new(Channel::Candles, "2886"));

        let all = manager.get_all();
        assert_eq!(all.len(), 4);

        // Verify exact order matches insertion
        assert_eq!(all[0].key(), "aggregates:2330");
        assert_eq!(all[1].key(), "trades:2317");
        assert_eq!(all[2].key(), "books:2454");
        assert_eq!(all[3].key(), "candles:2886");
    }

    #[test]
    fn test_unsubscribe_by_channel_symbol() {
        let manager = SubscriptionManager::new();
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2330"));

        assert!(manager.contains("trades:2330"));

        manager.unsubscribe_by_channel_symbol("trades", "2330");

        assert!(!manager.contains("trades:2330"));
        assert_eq!(manager.count(), 0);
    }

    #[test]
    fn test_clear_removes_all() {
        let manager = SubscriptionManager::new();

        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2330"));
        manager.subscribe(SubscribeRequest::new(Channel::Candles, "2317"));
        manager.subscribe(SubscribeRequest::new(Channel::Books, "2454"));

        assert_eq!(manager.count(), 3);

        manager.clear();

        assert_eq!(manager.count(), 0);
        assert!(manager.get_all().is_empty());
    }

    #[test]
    fn test_subscribe_updates_existing() {
        let manager = SubscriptionManager::new();

        let req1 = SubscribeRequest::new(Channel::Trades, "2330");
        manager.subscribe(req1);
        assert_eq!(manager.count(), 1);

        // Subscribe again with same key
        let req2 = SubscribeRequest::new(Channel::Trades, "2330");
        manager.subscribe(req2);

        // Count should still be 1 (update, not duplicate)
        assert_eq!(manager.count(), 1);
    }

    #[test]
    fn test_server_id_record_and_take() {
        let manager = SubscriptionManager::new();

        assert!(manager.take_server_id("trades:2330").is_none());

        manager.record_server_id("trades:2330".into(), "sub-xyz".into());
        assert_eq!(manager.take_server_id("trades:2330"), Some("sub-xyz".into()));

        // take consumes, second call is None
        assert!(manager.take_server_id("trades:2330").is_none());
    }

    #[test]
    fn test_server_id_overwrites_on_reconnect() {
        let manager = SubscriptionManager::new();

        manager.record_server_id("trades:2330".into(), "sub-old".into());
        // Reconnect scenario: server issues a fresh id for the same local key.
        manager.record_server_id("trades:2330".into(), "sub-new".into());

        assert_eq!(manager.take_server_id("trades:2330"), Some("sub-new".into()));
    }

    #[test]
    fn test_unsubscribe_drops_server_id() {
        let manager = SubscriptionManager::new();

        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2330"));
        manager.record_server_id("trades:2330".into(), "sub-xyz".into());

        manager.unsubscribe("trades:2330");

        // After unsubscribe the id is gone, so a stale unsub wouldn't pick it up.
        assert!(manager.take_server_id("trades:2330").is_none());
    }

    #[test]
    fn test_clear_server_ids() {
        let manager = SubscriptionManager::new();

        manager.record_server_id("trades:2330".into(), "sub-a".into());
        manager.record_server_id("books:2317".into(), "sub-b".into());

        manager.clear_server_ids();

        assert!(manager.take_server_id("trades:2330").is_none());
        assert!(manager.take_server_id("books:2317").is_none());
    }

    #[test]
    fn test_clear_also_clears_server_ids() {
        let manager = SubscriptionManager::new();

        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2330"));
        manager.record_server_id("trades:2330".into(), "sub-xyz".into());

        manager.clear();

        assert_eq!(manager.count(), 0);
        assert!(manager.take_server_id("trades:2330").is_none());
    }
    #[test]
    fn resolve_local_key_sends_recorded_id() {
        let manager = SubscriptionManager::new();
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2330"));
        assert_eq!(manager.record_ack("trades:2330".into(), "sub-a".into()), None);

        assert_eq!(manager.resolve_unsubscribe("trades:2330"), Some("sub-a".into()));
        assert_eq!(manager.count(), 0);
        assert!(manager.take_server_id("trades:2330").is_none());
    }

    #[test]
    fn resolve_server_id_removes_local_subscription() {
        let manager = SubscriptionManager::new();
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2330"));
        manager.subscribe(SubscribeRequest::new(Channel::Books, "2317"));
        manager.record_ack("trades:2330".into(), "sub-a".into());
        manager.record_ack("books:2317".into(), "sub-b".into());

        assert_eq!(manager.resolve_unsubscribe("sub-a"), Some("sub-a".into()));
        assert_eq!(manager.keys(), ["books:2317"]);
        assert!(manager.take_server_id("trades:2330").is_none());
    }

    #[test]
    fn resolve_server_id_removes_every_key_it_was_issued_for() {
        let manager = SubscriptionManager::new();
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "TXF1!"));
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "TXFK6"));
        manager.record_ack("trades:TXF1!".into(), "sub-a".into());
        manager.record_ack("trades:TXFK6".into(), "sub-a".into());

        assert_eq!(manager.resolve_unsubscribe("sub-a"), Some("sub-a".into()));
        assert_eq!(manager.count(), 0);
    }

    #[test]
    fn resolve_before_ack_sends_id_when_ack_arrives() {
        let manager = SubscriptionManager::new();
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2330"));

        assert_eq!(manager.resolve_unsubscribe("trades:2330"), None);
        assert_eq!(manager.count(), 0);

        assert_eq!(
            manager.record_ack("trades:2330".into(), "sub-a".into()),
            Some("sub-a".into())
        );
        assert!(manager.take_server_id("trades:2330").is_none());
        // Answered once: a later ack for the key is recorded again.
        assert_eq!(manager.record_ack("trades:2330".into(), "sub-b".into()), None);
    }

    #[test]
    fn subscribing_again_drops_pending_cancel() {
        let manager = SubscriptionManager::new();
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2330"));
        assert_eq!(manager.resolve_unsubscribe("trades:2330"), None);

        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2330"));

        assert_eq!(manager.record_ack("trades:2330".into(), "sub-a".into()), None);
        assert!(manager.contains("trades:2330"));
    }

    #[test]
    fn clear_server_ids_drops_a_cancel_whose_key_is_gone() {
        let manager = SubscriptionManager::new();
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2330"));
        assert_eq!(manager.resolve_unsubscribe("trades:2330"), None);

        // The key is not subscribed any more, so the replay leaves it out and
        // no ack for it can arrive: the cancel goes with the stale ids.
        manager.clear_server_ids();

        assert_eq!(manager.record_ack("trades:2330".into(), "sub-a".into()), None);
    }

    #[test]
    fn a_cancel_recorded_after_clear_server_ids_is_kept() {
        let manager = SubscriptionManager::new();
        manager.subscribe(SubscribeRequest::new(Channel::Trades, "2330"));

        // Reconnect: ids cleared, then the replay goes out. An unsubscribe
        // landing here is answered by the new connection's ack.
        manager.clear_server_ids();
        assert_eq!(manager.resolve_unsubscribe("trades:2330"), None);

        assert_eq!(
            manager.record_ack("trades:2330".into(), "sub-a".into()),
            Some("sub-a".into())
        );
    }

    fn acked_and_call(manager: &SubscriptionManager) -> Vec<(String, Option<String>, u64)> {
        manager
            .replay_rows()
            .into_iter()
            .map(|row| (row.req.key(), row.acked.map(|ack| ack.id), row.call))
            .collect()
    }

    fn trades(symbol: &str) -> SubscribeRequest {
        SubscribeRequest::new(Channel::Trades, symbol)
    }

    #[test]
    fn subscribing_again_keeps_the_place_and_the_ack() {
        let manager = SubscriptionManager::new();
        manager.subscribe(trades("2330"));
        manager.subscribe(trades("2317"));
        manager.record_ack("trades:2330".into(), "sub-a".into());

        manager.subscribe(trades("2330"));

        assert_eq!(
            acked_and_call(&manager),
            [
                ("trades:2330".into(), Some("sub-a".into()), 2),
                ("trades:2317".into(), None, 1),
            ]
        );
    }

    #[test]
    fn an_ack_outlives_the_server_ids_but_not_its_row() {
        let manager = SubscriptionManager::new();
        manager.subscribe(trades("2330"));
        manager.record_ack("trades:2330".into(), "sub-a".into());

        manager.clear_server_ids();
        assert_eq!(acked_and_call(&manager), [("trades:2330".into(), Some("sub-a".into()), 0)]);
        assert_eq!(manager.take_server_id("trades:2330"), None);

        manager.unsubscribe("trades:2330");
        manager.subscribe(trades("2330"));
        assert_eq!(acked_and_call(&manager), [("trades:2330".into(), None, 1)]);
    }

    #[test]
    fn the_rows_of_a_call_still_share_it_after_some_are_acked() {
        let manager = SubscriptionManager::new();
        manager.subscribe_call(vec![trades("2330"), trades("2317"), trades("2454")]);
        manager.record_ack("trades:2317".into(), "sub-b".into());

        assert_eq!(
            acked_and_call(&manager),
            [
                ("trades:2330".into(), None, 0),
                ("trades:2317".into(), Some("sub-b".into()), 0),
                ("trades:2454".into(), None, 0),
            ]
        );
    }

    #[test]
    fn an_ack_tells_which_connection_it_is_of() {
        let manager = SubscriptionManager::new();
        manager.subscribe(trades("2330"));
        manager.subscribe(trades("2317"));
        manager.record_ack("trades:2330".into(), "sub-a".into());
        manager.record_ack("trades:2317".into(), "sub-b".into());

        manager.clear_server_ids();
        manager.record_ack("trades:2317".into(), "sub-b".into());

        let rows = manager.replay_rows();
        let connection = |i: usize| rows[i].acked.as_ref().unwrap().connection;
        assert!(connection(0) < connection(1));
    }

    #[test]
    fn resolve_local_key_removes_every_key_its_id_was_issued_for() {
        let manager = SubscriptionManager::new();
        for (symbol, id) in [("TXF1!", "sub-a"), ("TXFA7", "sub-a"), ("MXFA7", "sub-b")] {
            manager.subscribe(trades(symbol));
            manager.record_ack(format!("trades:{symbol}"), id.into());
        }

        assert_eq!(manager.resolve_unsubscribe("trades:TXF1!"), Some("sub-a".into()));

        assert_eq!(manager.keys(), ["trades:MXFA7"]);
        assert_eq!(manager.take_server_id("trades:TXFA7"), None);
    }

    /// In whichever order the message lists the two.
    #[test]
    fn a_cancel_awaiting_its_ack_removes_every_key_of_the_id() {
        for order in [["TXF1!", "TXFA7"], ["TXFA7", "TXF1!"]] {
            let manager = SubscriptionManager::new();
            manager.subscribe_call(vec![trades("TXF1!"), trades("TXFA7")]);
            assert_eq!(manager.resolve_unsubscribe("trades:TXF1!"), None);

            let acks = order.map(|symbol| (format!("trades:{symbol}"), "sub-a".to_string()));
            assert_eq!(manager.record_acks(acks.into()), ["sub-a"], "{order:?}");

            assert_eq!(manager.count(), 0, "{order:?}");
        }
    }

    /// The cancel of `TXF1!`, sent when its ack arrives, may reach the server
    /// before the subscribe of `TXFA7` does, which is then streamed.
    #[test]
    fn a_key_subscribed_while_a_cancel_awaits_its_ack_is_kept() {
        let manager = SubscriptionManager::new();
        manager.subscribe(trades("TXF1!"));
        assert_eq!(manager.resolve_unsubscribe("trades:TXF1!"), None);
        manager.subscribe(trades("TXFA7"));
        assert_eq!(manager.record_ack("trades:TXF1!".into(), "sub-a".into()), Some("sub-a".into()));

        assert_eq!(manager.record_ack("trades:TXFA7".into(), "sub-a".into()), None);

        // Sent apart from the acknowledged on a reconnect: it may have ended.
        assert_eq!(acked_and_call(&manager), [("trades:TXFA7".into(), None, 1)]);
        assert_eq!(manager.resolve_unsubscribe("trades:TXFA7"), Some("sub-a".into()));
        assert_eq!(manager.count(), 0);
    }

    #[test]
    fn a_key_subscribed_again_while_a_cancel_awaits_its_ack_is_kept() {
        let manager = SubscriptionManager::new();
        manager.subscribe(trades("TXFA7"));
        manager.record_ack("trades:TXFA7".into(), "sub-a".into());
        manager.subscribe(trades("TXF1!"));
        assert_eq!(manager.resolve_unsubscribe("trades:TXF1!"), None);
        manager.subscribe(trades("TXFA7"));

        assert_eq!(manager.record_ack("trades:TXF1!".into(), "sub-a".into()), Some("sub-a".into()));

        assert_eq!(acked_and_call(&manager), [("trades:TXFA7".into(), None, 2)]);
        assert_eq!(manager.resolve_unsubscribe("trades:TXFA7"), Some("sub-a".into()));
    }

    #[test]
    fn a_key_subscribed_after_its_id_was_cancelled_is_acknowledged() {
        let manager = SubscriptionManager::new();
        manager.subscribe(trades("TXF1!"));
        manager.record_ack("trades:TXF1!".into(), "sub-a".into());
        assert_eq!(manager.resolve_unsubscribe("trades:TXF1!"), Some("sub-a".into()));
        manager.subscribe(trades("TXFA7"));

        assert_eq!(manager.record_ack("trades:TXFA7".into(), "sub-a".into()), None);

        assert_eq!(acked_and_call(&manager), [("trades:TXFA7".into(), Some("sub-a".into()), 1)]);
    }

    /// Subscribed twice, then cancelled: the unsubscribe may have reached the
    /// server between the two, so the key must still name the id.
    #[test]
    fn an_ack_of_a_cancelled_id_whose_key_is_gone_can_still_be_cancelled() {
        let manager = SubscriptionManager::new();
        manager.subscribe(trades("2330"));
        manager.record_ack("trades:2330".into(), "sub-a".into());
        manager.subscribe(trades("2330"));
        assert_eq!(manager.resolve_unsubscribe("trades:2330"), Some("sub-a".into()));

        assert_eq!(manager.record_ack("trades:2330".into(), "sub-a".into()), None);

        assert_eq!(manager.count(), 0);
        assert_eq!(manager.resolve_unsubscribe("trades:2330"), Some("sub-a".into()));
    }

    /// The second key was removed with the first: its key is not sent as if it
    /// were an id. Subscribed again, it is cancelled as any other.
    #[test]
    fn unsubscribing_both_keys_of_an_id_sends_it_once() {
        let manager = SubscriptionManager::new();
        for symbol in ["TXF1!", "TXFA7"] {
            manager.subscribe(trades(symbol));
            manager.record_ack(format!("trades:{symbol}"), "sub-a".into());
        }
        assert_eq!(manager.resolve_unsubscribe("trades:TXF1!"), Some("sub-a".into()));
        assert_eq!(manager.resolve_unsubscribe("trades:TXFA7"), None);

        manager.subscribe(trades("TXFA7"));
        manager.record_ack("trades:TXFA7".into(), "sub-a".into());
        assert_eq!(manager.resolve_unsubscribe("trades:TXFA7"), Some("sub-a".into()));
    }

    /// The contract month has rolled over: the ids of the earlier connection
    /// no longer tell that the two are one.
    #[test]
    fn an_id_shared_on_an_earlier_connection_only_does_not_remove_the_other_key() {
        let manager = SubscriptionManager::new();
        for symbol in ["TXF1!", "TXFA7"] {
            manager.subscribe(trades(symbol));
            manager.record_ack(format!("trades:{symbol}"), "sub-a".into());
        }
        manager.clear_server_ids();
        manager.record_ack("trades:TXF1!".into(), "sub-b".into());
        manager.record_ack("trades:TXFA7".into(), "sub-a".into());

        assert_eq!(manager.resolve_unsubscribe("trades:TXF1!"), Some("sub-b".into()));
        assert_eq!(manager.keys(), ["trades:TXFA7"]);
    }

    #[test]
    fn resolve_unknown_target_is_sent_as_is() {
        let manager = SubscriptionManager::new();
        assert_eq!(manager.resolve_unsubscribe("sub-x"), Some("sub-x".into()));
    }

    // Refused subscribes (#624).

    fn refused(removed: &[&str], kept: &[&str]) -> Option<Refused> {
        let keys = |symbols: &[&str]| symbols.iter().map(|s| format!("trades:{s}")).collect();
        Some(Refused { removed: keys(removed), kept: keys(kept) })
    }

    /// Subscribe `symbols` as one call, and return its `requestId`.
    fn call(manager: &SubscriptionManager, symbols: &[&str]) -> String {
        manager.subscribe_call(symbols.iter().map(|symbol| trades(symbol)).collect())
    }

    fn ack(manager: &SubscriptionManager, symbol: &str, id: &str) {
        manager.record_ack(format!("trades:{symbol}"), id.into());
    }

    #[test]
    fn a_refused_subscription_never_acknowledged_is_removed() {
        let manager = SubscriptionManager::new();
        call(&manager, &["2317"]);
        let id = call(&manager, &["2330"]);

        assert_eq!(manager.request_refused(&id), refused(&["2330"], &[]));

        assert_eq!(manager.keys(), ["trades:2317"]);
        // Nothing to send: not the key as though it were a server id.
        assert_eq!(manager.resolve_unsubscribe("trades:2330"), None);
        // Once only.
        assert_eq!(manager.request_refused(&id), None);
    }

    #[test]
    fn every_row_of_a_refused_frame_is_removed_and_the_others_keep_their_order() {
        let manager = SubscriptionManager::new();
        call(&manager, &["1101"]);
        let id = call(&manager, &["2330", "2317", "2330"]);
        call(&manager, &["2454"]);

        assert_eq!(manager.request_refused(&id), refused(&["2330", "2317"], &[]));

        assert_eq!(manager.keys(), ["trades:1101", "trades:2454"]);
    }

    /// Asked for again while streamed, and refused at the limit.
    #[test]
    fn a_refused_repeat_of_an_acknowledged_subscription_is_kept() {
        let manager = SubscriptionManager::new();
        let first = call(&manager, &["2330"]);
        ack(&manager, "2330", "a");
        manager.request_answered(&first);
        let again = call(&manager, &["2330"]);

        assert_eq!(manager.request_refused(&again), refused(&[], &["2330"]));

        assert_eq!(manager.keys(), ["trades:2330"]);
    }

    /// Answered `subscribed`, but for another key: it may be streamed.
    #[test]
    fn a_key_its_answer_does_not_name_is_not_removed_by_a_later_refusal() {
        let manager = SubscriptionManager::new();
        let first = call(&manager, &["2330", "2317"]);
        ack(&manager, "2330", "a");
        manager.request_answered(&first);
        let again = call(&manager, &["2317"]);

        assert_eq!(manager.request_refused(&again), refused(&[], &["2317"]));
        assert_eq!(manager.keys(), ["trades:2330", "trades:2317"]);
    }

    /// The same, unsubscribed before that answer and subscribed again after.
    #[test]
    fn a_cancelled_key_its_answer_does_not_name_is_not_removed_either() {
        let manager = SubscriptionManager::new();
        let first = call(&manager, &["2330"]);
        assert_eq!(manager.resolve_unsubscribe("trades:2330"), None);
        manager.request_answered(&first);
        let again = call(&manager, &["2330"]);

        assert_eq!(manager.request_refused(&again), refused(&[], &["2330"]));
    }

    /// Its cancel was sent on the ack, so the refused repeat is not streamed.
    #[test]
    fn a_key_cancelled_on_its_ack_is_removed_when_its_repeat_is_refused() {
        let manager = SubscriptionManager::new();
        let first = call(&manager, &["2330"]);
        assert_eq!(manager.resolve_unsubscribe("trades:2330"), None);
        ack(&manager, "2330", "a");
        manager.request_answered(&first);
        let again = call(&manager, &["2330"]);

        assert_eq!(manager.request_refused(&again), refused(&["2330"], &[]));
    }

    /// The `subscribed` of the first may have been dropped.
    #[test]
    fn a_refusal_keeps_a_key_another_frame_still_asks_for() {
        let manager = SubscriptionManager::new();
        call(&manager, &["2330"]);
        let second = call(&manager, &["2330"]);

        assert_eq!(manager.request_refused(&second), refused(&[], &["2330"]));

        assert_eq!(manager.keys(), ["trades:2330"]);
    }

    #[test]
    fn a_refusal_keeps_a_key_subscribed_again_since() {
        let manager = SubscriptionManager::new();
        let first = call(&manager, &["2330"]);
        call(&manager, &["2330"]);

        assert_eq!(manager.request_refused(&first), refused(&[], &["2330"]));
        assert_eq!(manager.keys(), ["trades:2330"]);
    }

    /// Also when the later frame has been answered, leaving no other: here by
    /// the refusal that keeps the key.
    #[test]
    fn a_refusal_of_an_earlier_call_keeps_the_row_of_a_later_one() {
        let manager = SubscriptionManager::new();
        let first = call(&manager, &["2330"]);
        let second = call(&manager, &["2330"]);
        manager.request_answered(&second);

        assert_eq!(manager.request_refused(&first), refused(&[], &["2330"]));
        assert_eq!(manager.keys(), ["trades:2330"]);
    }

    /// The order of a cancel and a subscribe is unknown: the row is stored
    /// without an ack, yet its id was recorded on this connection.
    #[test]
    fn a_refusal_keeps_a_key_with_a_server_id() {
        let manager = SubscriptionManager::new();
        manager.subscribe(trades("TXF1!"));
        assert_eq!(manager.resolve_unsubscribe("trades:TXF1!"), None);
        let id = call(&manager, &["TXFA7"]);
        ack(&manager, "TXF1!", "a");
        ack(&manager, "TXFA7", "a");
        assert_eq!(acked_and_call(&manager), [("trades:TXFA7".into(), None, 1)]);

        assert_eq!(manager.request_refused(&id), refused(&[], &["TXFA7"]));
        assert_eq!(manager.keys(), ["trades:TXFA7"]);
    }

    /// The batch of a reconnect refused since the limit was lowered.
    #[test]
    fn a_refused_reconnect_frame_removes_nothing_acknowledged_earlier() {
        let manager = SubscriptionManager::new();
        for symbol in ["2330", "2317"] {
            manager.subscribe(trades(symbol));
            ack(&manager, symbol, symbol);
        }
        manager.clear_server_ids();
        let frames = manager.replay_frames();
        assert_eq!(frames.len(), 1);
        let frame: serde_json::Value =
            serde_json::from_str(frames[0].frame.as_ref().unwrap()).unwrap();

        let got = manager.request_refused(frame["requestId"].as_str().unwrap());

        assert_eq!(got, refused(&[], &["2330", "2317"]));
        assert_eq!(manager.keys(), ["trades:2330", "trades:2317"]);
    }

    #[test]
    fn an_error_other_than_a_refusal_removes_nothing() {
        let manager = SubscriptionManager::new();
        let id = call(&manager, &["2330"]);

        manager.request_failed(&id);

        assert_eq!(manager.keys(), ["trades:2330"]);
        assert_eq!(manager.request_refused(&id), None);
    }

    /// Answered `1003`, and subscribed all the same: a server that counts every
    /// symbol refuses the repeat at the limit.
    #[test]
    fn a_key_of_unknown_outcome_is_not_removed_by_a_later_refusal() {
        let manager = SubscriptionManager::new();
        let first = call(&manager, &["2330"]);
        manager.request_failed(&first);
        let again = call(&manager, &["2330"]);

        assert_eq!(manager.request_refused(&again), refused(&[], &["2330"]));
        assert_eq!(manager.keys(), ["trades:2330"]);
    }

    #[test]
    fn a_new_connection_forgets_the_unknown_outcomes() {
        let manager = SubscriptionManager::new();
        let first = call(&manager, &["2330"]);
        manager.request_failed(&first);
        manager.clear_server_ids();
        let again = call(&manager, &["2330"]);

        assert_eq!(manager.request_refused(&again), refused(&["2330"], &[]));
    }

    #[test]
    fn a_refusal_drops_the_cancel_of_a_key_nothing_else_asks_for() {
        let manager = SubscriptionManager::new();
        let id = call(&manager, &["2330"]);
        assert_eq!(manager.resolve_unsubscribe("trades:2330"), None);

        assert_eq!(manager.request_refused(&id), refused(&[], &[]));

        assert!(manager.ids.read().unwrap().pending_cancels.is_empty());
    }

    /// Another frame, or one of unknown outcome, may still bring the ack the
    /// cancel waits for.
    #[test]
    fn a_refusal_keeps_the_cancel_of_a_key_that_may_be_acknowledged() {
        for failed in [false, true] {
            let manager = SubscriptionManager::new();
            let first = call(&manager, &["2330"]);
            let second = call(&manager, &["2330"]);
            if failed {
                manager.request_failed(&first);
            }
            assert_eq!(manager.resolve_unsubscribe("trades:2330"), None);

            assert_eq!(manager.request_refused(&second), refused(&[], &[]));

            assert_eq!(manager.record_ack("trades:2330".into(), "a".into()), Some("a".into()));
        }
    }

    /// Kept after a refusal, the cancel does no harm: subscribing again takes
    /// it back, and a new connection drops it.
    #[test]
    fn a_cancel_left_after_a_refusal_ends_with_a_new_subscribe_or_connection() {
        for reconnect in [false, true] {
            let manager = SubscriptionManager::new();
            let first = call(&manager, &["2330"]);
            manager.request_failed(&first);
            let second = call(&manager, &["2330"]);
            assert_eq!(manager.resolve_unsubscribe("trades:2330"), None);
            manager.request_refused(&second);

            if reconnect {
                manager.clear_server_ids();
                assert!(manager.ids.read().unwrap().pending_cancels.is_empty());
            }
            call(&manager, &["2330"]);

            assert_eq!(manager.record_ack("trades:2330".into(), "a".into()), None);
            assert_eq!(manager.keys(), ["trades:2330"]);
        }
    }

    #[test]
    fn a_new_connection_forgets_the_frames_of_the_one_before() {
        let manager = SubscriptionManager::new();
        let id = call(&manager, &["2330"]);

        manager.clear_server_ids();

        assert_eq!(manager.request_refused(&id), None);
        assert_eq!(manager.keys(), ["trades:2330"]);
    }

    #[test]
    fn a_request_id_is_never_reused() {
        let manager = SubscriptionManager::new();
        assert_eq!(call(&manager, &["2330"]), "fm:0:0");
        manager.clear_server_ids();
        assert_eq!(call(&manager, &["2330"]), "fm:1:1");
        manager.clear();
        assert_eq!(call(&manager, &["2330"]), "fm:1:2");
    }

    #[test]
    fn only_the_exact_request_id_is_taken_for_one() {
        let manager = SubscriptionManager::new();
        manager.clear_server_ids();
        assert_eq!(call(&manager, &["2330"]), "fm:1:0");

        for other in [
            "fm:1:00", "fm:01:0", "fm:1:+0", "fm:+1:0", "fm:1:-0", "fm:2:0", "fm:1:0 ", " fm:1:0",
            "FM:1:0", "fm:0", "fm::0", "fm:1:", "fm:1:0:0", "1:0", "0", "", "r-17",
        ] {
            assert_eq!(manager.request_refused(other), None, "{other:?}");
        }

        assert_eq!(manager.request_refused("fm:1:0"), refused(&["2330"], &[]));
    }

    /// Unanswered counts go with the frames, a key twice in one included.
    #[test]
    fn nothing_is_left_of_the_frames_answered() {
        let manager = SubscriptionManager::new();
        let first = call(&manager, &["2330", "2330", "2317"]);
        let second = call(&manager, &["2330"]);
        manager.request_answered(&first);
        manager.request_answered(&first);
        assert_eq!(manager.ids.read().unwrap().unanswered.get("trades:2330"), Some(&1));
        manager.request_answered(&second);

        let ids = manager.ids.read().unwrap();
        assert!(ids.unanswered.is_empty(), "{:?}", ids.unanswered);
        assert!(ids.requests.is_empty());
        assert_eq!(ids.request_rows, 0);
    }

    /// The oldest frames go first, and their keys are of unknown outcome from
    /// then on.
    #[test]
    fn frames_past_the_limit_are_forgotten_oldest_first() {
        let manager = SubscriptionManager::new();
        let oldest = call(&manager, &["2330"]);
        let next = call(&manager, &["2317"]);
        for i in 0..MAX_TRACKED_ROWS - 1 {
            call(&manager, &[&format!("s{i}")]);
        }
        assert_eq!(manager.ids.read().unwrap().request_rows, MAX_TRACKED_ROWS);

        assert_eq!(manager.request_refused(&oldest), None);
        assert!(manager.contains("trades:2330"));
        assert_eq!(manager.request_refused(&next), refused(&["2317"], &[]));

        // The forgotten one may have been subscribed: asked for again and
        // refused, it stays.
        let again = call(&manager, &["2330"]);
        assert_eq!(manager.request_refused(&again), refused(&[], &["2330"]));
    }

    #[test]
    fn a_frame_larger_than_the_limit_is_not_tracked() {
        let manager = SubscriptionManager::new();
        let rows = (0..=MAX_TRACKED_ROWS).map(|i| trades(&format!("s{i}"))).collect();
        let id = manager.subscribe_call(rows);

        assert_eq!(manager.request_refused(&id), None);
        assert_eq!(manager.count(), MAX_TRACKED_ROWS + 1);
        assert_eq!(manager.ids.read().unwrap().request_rows, 0);
    }
}
