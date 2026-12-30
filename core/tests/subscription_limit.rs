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
use marketdata_core::{error_code, ConnectionEvent, ErrorKind, StreamItem};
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

/// How the server answers: how it counts, and whether it echoes `requestId`.
#[derive(Debug, Clone, Copy)]
struct Behaviour {
    counting: Counting,
    echo: bool,
}

/// Run `scenario` with each client and each way of counting, at the same time,
/// against a server that echoes `requestId` if `echo`.
fn each_server(echo: bool, scenario: impl Fn(Kind, Behaviour) + Sync) {
    std::thread::scope(|scope| {
        for counting in [Counting::EverySymbol, Counting::NewIds] {
            let (scenario, server) = (&scenario, Behaviour { counting, echo });
            std::thread::Builder::new()
                .name(format!("{server:?}"))
                .spawn_scoped(scope, move || both(|kind| scenario(kind, server)))
                .expect("spawn");
        }
    });
}

/// [`each_server`], with and without the echo.
fn each(scenario: impl Fn(Kind, Behaviour) + Sync) {
    std::thread::scope(|scope| {
        for echo in [false, true] {
            let scenario = &scenario;
            scope.spawn(move || each_server(echo, scenario));
        }
    });
}

/// The server's side of one connection: the ids it streams.
struct Account {
    connection: Connection,
    /// The contract `TXF1!` resolves to.
    front: &'static str,
    limit: usize,
    server: Behaviour,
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
    fn accept(server: &Server, client: &Client, limit: usize, behaviour: Behaviour) -> Self {
        let mut connection = server.accept();
        connection.keep_request_ids = true;
        client.read_until_event(|event| matches!(event, ConnectionEvent::Authenticated { .. }));
        Self {
            connection,
            front: "TXFA7",
            limit,
            server: behaviour,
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
        let mut answer = self.act_on(frame);
        if let Some(id) = frame.get("requestId").filter(|_| self.server.echo) {
            answer["requestId"] = id.clone();
        }
        answer
    }

    fn act_on(&mut self, frame: &Value) -> Value {
        let data = &frame["data"];
        match frame["event"].as_str() {
            Some("subscribe") => {
                let symbols = strings(&data["symbol"], &data["symbols"]);
                let asked: BTreeSet<String> =
                    symbols.iter().map(|symbol| id_at(self.front, symbol)).collect();
                let accepted = match self.server.counting {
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
    each(|kind, behaviour| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().expect("connect");
        let mut before = Account::accept(&server, &client, limit, behaviour);
        for call in 0.. {
            if !subscribe(&client, call) {
                break;
            }
            before.serve(&client);
        }
        let expected: BTreeSet<String> = streamed.iter().map(|symbol| id_of(symbol)).collect();
        assert_eq!(before.streamed, expected, "before the loss: {:#?}", before.log);

        drop(before);
        let mut after = Account::accept(&server, &client, limit, behaviour);
        after.serve(&client);

        assert_eq!(
            after.streamed,
            expected,
            "{kind:?} {behaviour:?}: streamed after the reconnect (left), before it (right); \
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
    let (limit, front, behaviour) =
        (connection.limit, connection.front, connection.server);
    drop(connection);
    let mut next = Account::accept(server, client, limit, behaviour);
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
fn alias_at_the_limit(server: &Server, client: &Client, behaviour: Behaviour) -> Account {
    client.connect().expect("connect");
    let mut account = Account::accept(server, client, 2, behaviour);
    for symbol in ["TXF1!", "TXFA7", "MXFA7"] {
        subscribe_futopt(client, symbol);
        account.serve(client);
    }
    account
}

/// The same with `MXFA7` stored first: refused while the account was full, and
/// accepted once it was asked for again, it keeps its place. A server that
/// echoes `requestId` has had the refused one removed, so there it is last.
fn alias_stored_last_at_the_limit(server: &Server, client: &Client, behaviour: Behaviour) -> Account {
    client.connect().expect("connect");
    let mut account = Account::accept(server, client, 2, behaviour);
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
    let order = match behaviour.echo {
        false => ["trades:MXFA7", "trades:TXF1!", "trades:TXFA7"],
        true => ["trades:TXF1!", "trades:TXFA7", "trades:MXFA7"],
    };
    assert_eq!(client.subscription_keys(), order);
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
    let check = |hold: fn(&Server, &Client, Behaviour) -> Account, symbol: &str| {
        each(|kind, behaviour| {
            let server = Server::start([]);
            let client = kind.client(&server, quick());
            let before = hold(&server, &client, behaviour);
            assert_eq!(before.streamed, ids(&["TXFA7", "MXFA7"]), "{:?}", before.log);

            let mut after = reconnected(&server, &client, before);
            assert!(after.log.iter().all(|(_, accepted)| *accepted), "{:?}", after.log);
            assert_eq!(after.streamed, ids(&["TXFA7", "MXFA7"]), "{kind:?} {behaviour:?}");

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
    each(|kind, behaviour| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        let mut before = alias_at_the_limit(&server, &client, behaviour);
        client.unsubscribe(["trades:TXF1!"]);
        before.serve(&client);
        subscribe_futopt(&client, "TMFA7");
        before.serve(&client);
        assert_eq!(before.streamed, ids(&["MXFA7", "TMFA7"]), "{:?}", before.log);

        let after = reconnected(&server, &client, before);

        assert_eq!(after.streamed, ids(&["MXFA7", "TMFA7"]), "{kind:?} {behaviour:?}: {:?}", after.log);
    });
}

/// Once `TXF1!` is another contract than `TXFA7`, the account is one place
/// short. That costs one subscription, on every reconnect alike.
#[test]
fn a_contract_rollover_at_the_limit_costs_one_subscription() {
    each(|kind, behaviour| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        let mut connection = alias_at_the_limit(&server, &client, behaviour);
        connection.front = "TXFB7";

        for reconnect in 1..=3 {
            connection = reconnected(&server, &client, connection);
            assert_eq!(
                connection.streamed,
                BTreeSet::from(["id-TXFA7".to_string(), "id-TXFB7".to_string()]),
                "{kind:?} {behaviour:?} reconnect {reconnect}: {:?}",
                connection.log
            );
        }
    });
}

/// Lost when only the first of the frames sent on a reconnect has been
/// acknowledged: the next one still sends the rest, ahead of the refused.
#[test]
fn a_connection_lost_while_it_acknowledges_costs_nothing() {
    each(|kind, behaviour| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        let mut before = alias_at_the_limit(&server, &client, behaviour);
        subscribe_futopt(&client, "TMFA7");
        before.serve(&client);

        drop(before);
        let mut partial = Account::accept(&server, &client, 2, behaviour);
        let frames = client.frames_sent(&mut partial.connection);
        // The refused `TMFA7` is not sent again once it has been removed.
        assert_eq!(frames.len(), if behaviour.echo { 3 } else { 4 }, "{frames:?}");
        let Sent::Text(first) = &frames[0] else { panic!("{frames:?}") };
        let answer = partial.answer(first);
        partial.connection.send(answer);
        client.read_until_message("subscribed");

        let after = reconnected(&server, &client, partial);

        assert_eq!(after.streamed, ids(&["TXFA7", "MXFA7"]), "{kind:?} {behaviour:?}: {:?}", after.log);
    });
}

#[test]
fn a_second_reconnect_restores_what_the_first_did() {
    each(|kind, behaviour| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().expect("connect");
        let mut connection = Account::accept(&server, &client, 3, behaviour);
        for symbol in ["2330", "2317", "2454", "0050"] {
            client.subscribe(symbol);
            connection.serve(&client);
        }

        for reconnect in 1..=2 {
            connection = reconnected(&server, &client, connection);
            assert_eq!(
                connection.streamed,
                ids(&["2330", "2317", "2454"]),
                "{kind:?} {behaviour:?} reconnect {reconnect}: {:?}",
                connection.log
            );
        }
    });
}

#[test]
fn subscriptions_not_acknowledged_before_the_loss_are_all_sent_again() {
    each(|kind, behaviour| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().expect("connect");
        let mut first = Account::accept(&server, &client, 3, behaviour);
        client.subscribe("2330");
        client.subscribe(["2317", "2454"]);
        // Read, so that they were sent, and left unanswered.
        first.connection.read_subscribe();
        first.connection.read_subscribe();

        let after = reconnected(&server, &client, first);

        assert_eq!(after.streamed, ids(&["2330", "2317", "2454"]), "{kind:?} {behaviour:?}: {:?}", after.log);
        assert_eq!(after.log.len(), 2, "{kind:?} {behaviour:?}: one frame per call: {:?}", after.log);
    });
}

// A server that echoes `requestId` (#624).

/// The messages of the 3007 errors, and the events of the messages, in order.
fn refusals(items: &[StreamItem]) -> (Vec<String>, Vec<String>) {
    let (mut errors, mut order) = (Vec::new(), Vec::new());
    for item in items {
        match item {
            StreamItem::Event(ConnectionEvent::Error(info)) => {
                assert_eq!(info.code, error_code::SUBSCRIPTION_REFUSED, "{info:?}");
                assert_eq!(info.source_kind, ErrorKind::Client, "{info:?}");
                errors.push(info.message.clone());
                order.push("3007".to_string());
            }
            StreamItem::Message(m) => order.push(m.event.clone()),
            _ => {}
        }
    }
    (errors, order)
}

impl Account {
    /// Answer the next subscribe, and return what the client reports up to the
    /// answer.
    fn serve_one(&mut self, client: &Client) -> Vec<StreamItem> {
        let frame = self.next_subscribe();
        let answer = self.answer(&frame);
        self.connection.send(answer.clone());
        client.read_until(|item| {
            matches!(item, StreamItem::Message(m) if answer["event"] == *m.event)
        })
    }

    fn next_subscribe(&mut self) -> Value {
        match self.connection.read() {
            Sent::Text(frame) if frame["event"] == "subscribe" => frame,
            other => panic!("not a subscribe: {other:?}"),
        }
    }
}

/// An account limited to 3, holding three.
fn full_account(server: &Server, client: &Client, behaviour: Behaviour) -> Account {
    client.connect().expect("connect");
    let mut account = Account::accept(server, client, 3, behaviour);
    for symbol in ["2330", "2317", "2454"] {
        client.subscribe(symbol);
        account.serve(client);
    }
    account
}

const HELD: [&str; 3] = ["trades:2330", "trades:2317", "trades:2454"];

#[test]
fn a_refused_subscription_is_removed_and_reported_once() {
    each_server(true, |kind, behaviour| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        let mut account = full_account(&server, &client, behaviour);
        client.subscribe("0050");

        let (errors, order) = refusals(&account.serve_one(&client));

        // Ahead of the server's own message, which still arrives.
        assert_eq!(order, ["3007", "error"], "{kind:?} {behaviour:?}");
        assert_eq!(
            errors,
            ["The server refused a subscription (server error 1001: Subscription limit \
              exceeded). Removed, subscribe again to get them: trades:0050."]
        );
        assert_eq!(client.subscription_keys(), HELD);
        // Nothing left to send for it.
        client.unsubscribe(["trades:0050"]);
        assert_eq!(client.frames_sent(&mut account.connection), []);

        let after = reconnected(&server, &client, account);
        assert_eq!(after.log.len(), 1, "{:?}", after.log);
        assert_eq!(after.streamed, ids(&["2330", "2317", "2454"]));
    });
}

#[test]
fn a_removed_subscription_can_be_subscribed_again() {
    each_server(true, |kind, behaviour| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        let mut account = full_account(&server, &client, behaviour);
        client.subscribe("0050");
        account.serve(&client);

        client.unsubscribe(["trades:2330"]);
        account.serve(&client);
        client.subscribe("0050");
        account.serve(&client);

        assert_eq!(account.streamed, ids(&["2317", "2454", "0050"]), "{kind:?} {behaviour:?}");
        assert_eq!(client.subscription_keys(), ["trades:2317", "trades:2454", "trades:0050"]);
        client.unsubscribe(["trades:0050"]);
        account.serve(&client);
        assert_eq!(account.streamed, ids(&["2317", "2454"]));
    });
}

/// Counting every symbol, the server refuses to stream again what it streams.
#[test]
fn a_refused_repeat_of_a_streamed_subscription_is_kept() {
    let behaviour = Behaviour { counting: Counting::EverySymbol, echo: true };
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        let mut account = full_account(&server, &client, behaviour);
        client.subscribe("2330");

        let (errors, _) = refusals(&account.serve_one(&client));

        assert_eq!(client.subscription_keys(), HELD, "{kind:?}");
        assert_eq!(account.streamed, ids(&["2330", "2317", "2454"]));
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(
            errors[0].ends_with(
                "Kept and sent again on the next reconnect, they may or may not be streaming: \
                 trades:2330."
            ),
            "{errors:?}"
        );
    });
}

/// Subscribed, and answered `1003` all the same: its row is not removed when
/// the repeat is refused.
#[test]
fn a_subscription_answered_1003_is_kept_when_its_repeat_is_refused() {
    let behaviour = Behaviour { counting: Counting::EverySymbol, echo: true };
    both(|kind| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        client.connect().expect("connect");
        let mut account = Account::accept(&server, &client, 1, behaviour);
        client.subscribe("2330");
        let frame = account.next_subscribe();
        assert_eq!(account.answer(&frame)["event"], "subscribed");
        account.connection.send(json!({"event": "error", "code": 1003,
            "data": {"message": "not answered"}, "requestId": frame["requestId"]}));
        client.read_until_message("error");

        client.subscribe("2330");
        account.serve(&client);

        assert_eq!(client.subscription_keys(), ["trades:2330"], "{kind:?}");
        assert_eq!(account.streamed, ids(&["2330"]));
    });
}

/// The limit was lowered while the client was away.
#[test]
fn a_refused_reconnect_frame_keeps_every_subscription() {
    each_server(true, |kind, behaviour| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        let account = full_account(&server, &client, behaviour);
        drop(account);
        let mut after = Account::accept(&server, &client, 2, behaviour);

        let (errors, _) = refusals(&after.serve_one(&client));

        assert_eq!(client.subscription_keys(), HELD, "{kind:?} {behaviour:?}");
        assert_eq!(errors.len(), 1, "{errors:?}");
        for key in HELD {
            assert!(errors[0].contains(key), "{errors:?}");
        }
    });
}

/// One frame over the limit, sent when first connected: none of it was ever
/// acknowledged. The message names 20 of the keys.
#[test]
fn a_first_frame_over_the_limit_is_removed_whole() {
    each_server(true, |kind, behaviour| {
        let server = Server::start([]);
        let client = kind.client(&server, quick());
        let symbols: Vec<String> = (1000..1025).map(|i| i.to_string()).collect();
        client.subscribe(symbols);
        client.connect().expect("connect");
        let mut account = Account::accept(&server, &client, 3, behaviour);

        let (errors, _) = refusals(&account.serve_one(&client));

        assert_eq!(client.subscription_keys(), Vec::<String>::new(), "{kind:?} {behaviour:?}");
        assert!(errors[0].contains("trades:1000, trades:1001"), "{errors:?}");
        assert!(errors[0].ends_with("trades:1019 and 5 more."), "{errors:?}");
    });
}
