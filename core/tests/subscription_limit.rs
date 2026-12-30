//! A reconnect at the account's subscription limit: what was streamed before
//! the connection was lost is streamed after it, on both clients.
//!
//! The server counts as the real one does, before and after it changed how (see
//! [`Counting`]): a subscribe that would exceed the limit is refused whole, with
//! `error{1001}`, and the connection stays up.

#![cfg(feature = "tokio-comp")]

#[path = "common/pair.rs"]
mod pair;

use marketdata_core::models::futopt::FutOptChannel;
use marketdata_core::websocket::channels::FutOptSubscription;
use marketdata_core::{ConnectionEvent, StreamItem};
use pair::*;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// What of a subscribe counts towards the limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Counting {
    /// Each symbol asked for, also one already streamed.
    EverySymbol,
    /// The ids not streamed yet, each once.
    NewIds,
}

/// Run `scenario` with each client and each way of counting, at the same time.
fn each(scenario: impl Fn(Kind, Counting) + Sync) {
    std::thread::scope(|scope| {
        for counting in [Counting::EverySymbol, Counting::NewIds] {
            let scenario = &scenario;
            std::thread::Builder::new()
                .name(format!("{counting:?}"))
                .spawn_scoped(scope, move || both(|kind| scenario(kind, counting)))
                .expect("spawn");
        }
    });
}

/// The server's side of one connection: the ids it streams.
struct Account {
    connection: Connection,
    /// The contract `TXF1!` resolves to.
    front: &'static str,
    limit: usize,
    counting: Counting,
    streamed: BTreeSet<String>,
    /// Every subscribe, with whether it was accepted.
    log: Vec<(Value, bool)>,
}

/// The id encodes what is streamed, so a continuous-contract alias has that of
/// the contract it resolves to, `front`.
fn id_at(front: &str, symbol: &str) -> String {
    format!("id-{}", if symbol == "TXF1!" { front } else { symbol })
}

fn id_of(symbol: &str) -> String {
    id_at("TXFA7", symbol)
}

fn strings<'a>(one: &'a Value, many: &'a Value) -> Vec<&'a str> {
    many.as_array().into_iter().flatten().chain([one]).filter_map(Value::as_str).collect()
}

impl Account {
    fn accept(server: &Server, client: &Client, limit: usize, counting: Counting) -> Self {
        let connection = server.accept();
        client.read_until_event(|event| matches!(event, ConnectionEvent::Authenticated { .. }));
        Self {
            connection,
            front: "TXFA7",
            limit,
            counting,
            streamed: BTreeSet::new(),
            log: Vec::new(),
        }
    }

    /// Answer what the client sends, until it has nothing more to say to the
    /// answers.
    fn serve(&mut self, client: &Client) {
        loop {
            let frames = client.frames_sent(&mut self.connection);
            if frames.is_empty() {
                return;
            }
            for frame in frames {
                let Sent::Text(frame) = frame else { panic!("not a request: {frame:?}") };
                let answer = self.answer(&frame);
                self.connection.send(answer.clone());
                client.read_until(|item| {
                    matches!(item, StreamItem::Message(m) if answer["event"] == *m.event)
                });
            }
        }
    }

    fn answer(&mut self, frame: &Value) -> Value {
        let data = &frame["data"];
        match frame["event"].as_str() {
            Some("subscribe") => {
                let symbols = strings(&data["symbol"], &data["symbols"]);
                let asked: BTreeSet<String> =
                    symbols.iter().map(|symbol| id_at(self.front, symbol)).collect();
                let accepted = match self.counting {
                    Counting::EverySymbol => self.streamed.len() + symbols.len() <= self.limit,
                    // A frame of more than twice the limit is refused uncounted.
                    Counting::NewIds => {
                        symbols.len() <= 2 * self.limit
                            && self.streamed.union(&asked).count() <= self.limit
                    }
                };
                self.log.push((data.clone(), accepted));
                if !accepted {
                    return json!({"event": "error", "code": 1001,
                        "data": {"message": "Subscription limit exceeded"}});
                }
                self.streamed.extend(asked);
                let rows: Vec<_> = symbols
                    .iter()
                    .map(|symbol| acked(symbol, &id_at(self.front, symbol)))
                    .collect();
                json!({"event": "subscribed", "data": rows})
            }
            Some("unsubscribe") => {
                for id in strings(&data["id"], &data["ids"]) {
                    self.streamed.remove(id);
                }
                json!({"event": "unsubscribed", "data": {}})
            }
            _ => panic!("unexpected request: {frame}"),
        }
    }
}

/// Make each of `subscribe`'s calls on an account limited to `limit`, lose the
/// connection, and compare what is streamed before and after.
fn assert_restored(limit: usize, streamed: &[&str], subscribe: impl Fn(&Client, usize) -> bool + Sync) {
    each(|kind, counting| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().expect("connect");
        let mut before = Account::accept(&server, &client, limit, counting);
        for call in 0.. {
            if !subscribe(&client, call) {
                break;
            }
            before.serve(&client);
        }
        let expected: BTreeSet<String> = streamed.iter().map(|symbol| id_of(symbol)).collect();
        assert_eq!(before.streamed, expected, "before the loss: {:#?}", before.log);

        drop(before);
        let mut after = Account::accept(&server, &client, limit, counting);
        after.serve(&client);

        assert_eq!(
            after.streamed,
            expected,
            "{kind:?} {counting:?}: streamed after the reconnect (left), before it (right); \
             subscribes sent on the reconnect, and whether accepted: {:?}; stored: {:?}",
            after.log,
            client.subscription_keys()
        );
    });
}

fn subscribe_futopt(client: &Client, symbol: &str) {
    let subscription = FutOptSubscription::new(FutOptChannel::Trades, symbol);
    match client {
        Client::Sync(client) => client.subscribe_futopt(subscription),
        Client::Async(client, runtime) => runtime.block_on(client.subscribe_futopt(subscription)),
    }
    .expect("subscribe");
}

/// Lose `connection` and serve the one that replaces it.
fn reconnected(server: &Server, client: &Client, connection: Account) -> Account {
    let (limit, front, counting) =
        (connection.limit, connection.front, connection.counting);
    drop(connection);
    let mut next = Account::accept(server, client, limit, counting);
    next.front = front;
    next.serve(client);
    next
}

fn ids(symbols: &[&str]) -> BTreeSet<String> {
    symbols.iter().map(|symbol| id_of(symbol)).collect()
}

/// Exactly at the limit, everything comes back.
#[test]
fn a_reconnect_at_the_limit_restores_every_subscription() {
    let symbols = ["2330", "2317", "2454"];
    assert_restored(3, &symbols, |client, call| {
        symbols.get(call).map(|symbol| client.subscribe(*symbol)).is_some()
    });
}

/// The one the server refused must not cost the ones it accepted.
#[test]
fn a_refused_subscription_does_not_cost_the_others_on_reconnect() {
    let symbols = ["2330", "2317", "2454", "0050"];
    assert_restored(3, &symbols[..3], |client, call| {
        symbols.get(call).map(|symbol| client.subscribe(*symbol)).is_some()
    });
}

/// An alias and its contract are streamed as one, so they fit a limit that the
/// symbols of a single frame do not.
#[test]
fn an_alias_and_its_contract_at_the_limit_are_restored_on_reconnect() {
    let symbols = ["TXF1!", "TXFA7", "MXFA7"];
    assert_restored(2, &symbols, |client, call| {
        symbols.get(call).map(|symbol| subscribe_futopt(client, symbol)).is_some()
    });
}

/// Asking again for what is streamed is refused at the limit; the row is still
/// one the server acknowledged.
#[test]
fn a_refused_repeat_of_a_subscription_does_not_cost_the_others_on_reconnect() {
    let symbols = ["2330", "2317", "2454", "0050", "2330"];
    assert_restored(3, &symbols[..3], |client, call| {
        symbols.get(call).map(|symbol| client.subscribe(*symbol)).is_some()
    });
}

/// An account limited to 2 holding `TXF1!`, `TXFA7` and `MXFA7`, all
/// acknowledged.
fn alias_at_the_limit(server: &Server, client: &Client, counting: Counting) -> Account {
    client.connect().expect("connect");
    let mut account = Account::accept(server, client, 2, counting);
    for symbol in ["TXF1!", "TXFA7", "MXFA7"] {
        subscribe_futopt(client, symbol);
        account.serve(client);
    }
    account
}

/// The same with `MXFA7` stored first: refused while the account was full, and
/// accepted once it was asked for again, it keeps its place.
fn alias_stored_last_at_the_limit(server: &Server, client: &Client, counting: Counting) -> Account {
    client.connect().expect("connect");
    let mut account = Account::accept(server, client, 2, counting);
    for symbol in ["2330", "2317", "MXFA7"] {
        subscribe_futopt(client, symbol);
        account.serve(client);
    }
    for key in ["trades:2330", "trades:2317"] {
        client.unsubscribe([key]);
        account.serve(client);
    }
    for symbol in ["TXF1!", "TXFA7", "MXFA7"] {
        subscribe_futopt(client, symbol);
        account.serve(client);
    }
    assert_eq!(client.subscription_keys(), ["trades:MXFA7", "trades:TXF1!", "trades:TXFA7"]);
    account
}

/// The ids of what is stored.
fn stored(client: &Client) -> BTreeSet<String> {
    let keys = client.subscription_keys();
    keys.iter().map(|key| id_of(key.strip_prefix("trades:").expect("trades"))).collect()
}

/// No frame of the reconnect is refused, and each key has the id to cancel it
/// with. Cancelling either of the alias and its contract ends both, and leaves
/// neither stored (#622).
#[test]
fn an_alias_and_its_contract_can_each_be_cancelled_after_a_reconnect() {
    let check = |hold: fn(&Server, &Client, Counting) -> Account, symbol: &str| {
        each(|kind, counting| {
            let server = Server::start([]);
            let client = kind.client(&server, quick());
            let before = hold(&server, &client, counting);
            assert_eq!(before.streamed, ids(&["TXFA7", "MXFA7"]), "{:?}", before.log);

            let mut after = reconnected(&server, &client, before);
            assert!(after.log.iter().all(|(_, accepted)| *accepted), "{:?}", after.log);
            assert_eq!(after.streamed, ids(&["TXFA7", "MXFA7"]), "{kind:?} {counting:?}");

            client.unsubscribe([&format!("trades:{symbol}")]);
            after.serve(&client);
            assert!(!after.streamed.contains(&id_of(symbol)), "{symbol}");
            assert_eq!(stored(&client), after.streamed, "{symbol}");
        });
    };
    // At the same time: each waits for a reconnect.
    std::thread::scope(|scope| {
        for hold in [alias_at_the_limit, alias_stored_last_at_the_limit] {
            for symbol in ["TXF1!", "TXFA7", "MXFA7"] {
                scope.spawn(move || check(hold, symbol));
            }
        }
    });
}

/// The place freed by cancelling an alias is taken by another symbol: the
/// contract, no longer streamed, must not come back and cost the others.
#[test]
fn a_subscription_in_place_of_a_cancelled_alias_is_restored_on_reconnect() {
    each(|kind, counting| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        let mut before = alias_at_the_limit(&server, &client, counting);
        client.unsubscribe(["trades:TXF1!"]);
        before.serve(&client);
        subscribe_futopt(&client, "TMFA7");
        before.serve(&client);
        assert_eq!(before.streamed, ids(&["MXFA7", "TMFA7"]), "{:?}", before.log);

        let after = reconnected(&server, &client, before);

        assert_eq!(after.streamed, ids(&["MXFA7", "TMFA7"]), "{kind:?} {counting:?}: {:?}", after.log);
    });
}

/// Once `TXF1!` is another contract than `TXFA7`, the account is one place
/// short. That costs one subscription, on every reconnect alike.
#[test]
fn a_contract_rollover_at_the_limit_costs_one_subscription() {
    each(|kind, counting| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        let mut connection = alias_at_the_limit(&server, &client, counting);
        connection.front = "TXFB7";

        for reconnect in 1..=3 {
            connection = reconnected(&server, &client, connection);
            assert_eq!(
                connection.streamed,
                BTreeSet::from(["id-TXFA7".to_string(), "id-TXFB7".to_string()]),
                "{kind:?} {counting:?} reconnect {reconnect}: {:?}",
                connection.log
            );
        }
    });
}

/// Lost when only the first of the frames sent on a reconnect has been
/// acknowledged: the next one still sends the rest, ahead of the refused.
#[test]
fn a_connection_lost_while_it_acknowledges_costs_nothing() {
    each(|kind, counting| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        let mut before = alias_at_the_limit(&server, &client, counting);
        subscribe_futopt(&client, "TMFA7");
        before.serve(&client);

        drop(before);
        let mut partial = Account::accept(&server, &client, 2, counting);
        let frames = client.frames_sent(&mut partial.connection);
        assert_eq!(frames.len(), 4, "{frames:?}");
        let Sent::Text(first) = &frames[0] else { panic!("{frames:?}") };
        let answer = partial.answer(first);
        partial.connection.send(answer);
        client.read_until_message("subscribed");

        let after = reconnected(&server, &client, partial);

        assert_eq!(after.streamed, ids(&["TXFA7", "MXFA7"]), "{kind:?} {counting:?}: {:?}", after.log);
    });
}

#[test]
fn a_second_reconnect_restores_what_the_first_did() {
    each(|kind, counting| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().expect("connect");
        let mut connection = Account::accept(&server, &client, 3, counting);
        for symbol in ["2330", "2317", "2454", "0050"] {
            client.subscribe(symbol);
            connection.serve(&client);
        }

        for reconnect in 1..=2 {
            connection = reconnected(&server, &client, connection);
            assert_eq!(
                connection.streamed,
                ids(&["2330", "2317", "2454"]),
                "{kind:?} {counting:?} reconnect {reconnect}: {:?}",
                connection.log
            );
        }
    });
}

#[test]
fn subscriptions_not_acknowledged_before_the_loss_are_all_sent_again() {
    each(|kind, counting| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().expect("connect");
        let mut first = Account::accept(&server, &client, 3, counting);
        client.subscribe("2330");
        client.subscribe(["2317", "2454"]);
        // Read, so that they were sent, and left unanswered.
        first.connection.read_subscribe();
        first.connection.read_subscribe();

        let after = reconnected(&server, &client, first);

        assert_eq!(after.streamed, ids(&["2330", "2317", "2454"]), "{kind:?} {counting:?}: {:?}", after.log);
        assert_eq!(after.log.len(), 2, "{kind:?} {counting:?}: one frame per call: {:?}", after.log);
    });
}
