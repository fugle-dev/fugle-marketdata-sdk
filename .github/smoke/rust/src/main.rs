//! Real-API smoke test for the published `fugle-marketdata` crate.
//!
//! Run by .github/workflows/smoke-real-api.yml against the public Fugle
//! MarketData API (https://developer.fugle.tw/docs/data/intro). Reads the key
//! from FUGLE_API_KEY and never prints it, nor any response body or error
//! message: the last stdout line is a JSON summary of pass/fail flags, field
//! presence and counts, prefixed with SMOKE_RESULT.
//!
//! REST: stock intraday ticker and quote for 2330; the quote's closePrice is
//! only there once the stock has traded, so it is reported, not required.
//! WebSocket: connect and authenticate, subscribe to 2330 aggregates, then wait
//! a little for the first snapshot/data frame. Outside trading hours the server
//! may send none, so "subscribed" is the pass line and data is reported on top.
//! A data frame that does arrive must carry the subscribed symbol (#437).

use std::process::ExitCode;
use std::time::{Duration, Instant};

use fugle_marketdata::websocket::{ConnectionConfig, ConnectionEvent, ReconnectionConfig};
use fugle_marketdata::{
    urls, Auth, AuthRequest, Channel, MarketDataError, RestClient, StockSubscription, StreamItem,
    WebSocketClient,
};
use serde_json::{Map, Value};

const SYMBOL: &str = "2330";
const SUBSCRIBE_TIMEOUT: Duration = Duration::from_secs(10);
const DATA_TIMEOUT: Duration = Duration::from_secs(20);

type Report = Map<String, Value>;

/// The error kind and numeric codes only: messages may echo response text.
fn describe(code: i32, status: Option<u16>) -> String {
    match status {
        Some(status) => format!("MarketDataError code={code} status={status}"),
        None => format!("MarketDataError code={code}"),
    }
}

fn describe_err(err: &MarketDataError) -> String {
    let info = err.info();
    describe(info.code, info.status)
}

fn set(r: &mut Report, key: &str, value: impl Into<Value>) {
    r.insert(key.to_string(), value.into());
}

fn flag(r: &Report, key: &str) -> bool {
    r.get(key) == Some(&Value::Bool(true))
}

/// The version Cargo resolved, read from the lock file of this build.
fn crate_version() -> &'static str {
    let mut lines = include_str!("../Cargo.lock").lines();
    lines
        .find(|line| *line == r#"name = "fugle-marketdata""#)
        .and_then(|_| lines.next())
        .and_then(|line| line.strip_prefix("version = "))
        .map_or("", |version| version.trim_matches('"'))
}

fn defaults(r: &mut Report) {
    for key in [
        "rest_ok",
        "ticker_ok",
        "ticker_name",
        "quote_ok",
        "quote_close",
    ] {
        set(r, key, false);
    }
    for key in ["ws_ok", "ws_auth", "ws_subscribed", "ws_data"] {
        set(r, key, false);
    }
    // ws_symbol stays null without data.
    for key in [
        "rest_error",
        "ws_error",
        "ws_first_event",
        "ws_data_ms",
        "ws_symbol",
    ] {
        set(r, key, Value::Null);
    }
}

fn rest(key: &str, r: &mut Report) {
    if let Err(err) = rest_calls(key, r) {
        set(r, "rest_error", describe_err(&err));
    }
    let ok = flag(r, "ticker_ok") && flag(r, "ticker_name") && flag(r, "quote_ok");
    set(r, "rest_ok", ok);
}

fn rest_calls(key: &str, r: &mut Report) -> Result<(), MarketDataError> {
    let client = RestClient::new(Auth::ApiKey(key.to_string()));
    let intraday = client.stock().intraday();

    let ticker = intraday.ticker().symbol(SYMBOL).send()?;
    set(r, "ticker_ok", ticker["symbol"] == SYMBOL);
    set(
        r,
        "ticker_name",
        ticker["name"].as_str().is_some_and(|name| !name.is_empty()),
    );

    let quote = client.stock().intraday().quote().symbol(SYMBOL).send()?;
    set(r, "quote_ok", quote["symbol"] == SYMBOL);
    set(r, "quote_close", quote["closePrice"].is_number());
    Ok(())
}

fn ws(key: &str, r: &mut Report) {
    if let Err(err) = ws_session(key, r) {
        set(r, "ws_error", describe_err(&err));
    }
    let ok = flag(r, "ws_auth")
        && flag(r, "ws_subscribed")
        && r.get("ws_symbol") != Some(&Value::Bool(false));
    set(r, "ws_ok", ok);
}

fn ws_session(key: &str, r: &mut Report) -> Result<(), MarketDataError> {
    let config = ConnectionConfig::builder(urls::STOCK_WS, AuthRequest::with_api_key(key))
        .auth_timeout(Duration::from_secs(15))
        .build();
    let client = WebSocketClient::with_reconnection_config(config, ReconnectionConfig::disabled());

    client.connect()?; // returns once authenticated
    set(r, "ws_auth", true);
    client.subscribe(StockSubscription::new(Channel::Aggregates, SYMBOL))?;

    let stream = client.stream_receiver();
    let mut client_err: Option<String> = None;
    let mut subscribed: Option<Instant> = None;
    let mut deadline = Instant::now() + SUBSCRIBE_TIMEOUT;
    loop {
        let item = match stream.receive_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            Ok(item) => item,
            Err(_) => {
                if subscribed.is_none() {
                    set(
                        r,
                        "ws_error",
                        client_err.unwrap_or("message channel closed".into()),
                    );
                }
                break;
            }
        };
        match item {
            Some(StreamItem::Message(msg)) => match msg.event.as_str() {
                "subscribed" if subscribed.is_none() => {
                    set(r, "ws_subscribed", true);
                    subscribed = Some(Instant::now());
                    deadline = Instant::now() + DATA_TIMEOUT;
                }
                event @ ("snapshot" | "data") => {
                    if let Some(started) = subscribed {
                        set(r, "ws_data", true);
                        set(r, "ws_first_event", event);
                        set(r, "ws_data_ms", started.elapsed().as_millis() as u64);
                        let matches = msg.symbol.as_deref() == Some(SYMBOL);
                        set(r, "ws_symbol", matches);
                        if !matches {
                            set(r, "ws_error", "data frame without the subscribed symbol");
                        }
                        break;
                    }
                }
                // After the subscription is confirmed a server error does not
                // undo it: ignored, as the other languages do.
                "error" if subscribed.is_none() => {
                    let code = msg.code.map_or("?".into(), |code| code.to_string());
                    set(r, "ws_error", format!("server error code={code}"));
                    break;
                }
                _ => {}
            },
            Some(StreamItem::Event(ConnectionEvent::Error(info))) => {
                client_err.get_or_insert_with(|| describe(info.code, info.status));
            }
            _ => {} // another event, or the wait elapsed
        }
        // Checked on every pass, so a steady stream of other frames cannot
        // push the wait past the deadline.
        if Instant::now() >= deadline {
            // Subscribed, no data in time: still a pass.
            if subscribed.is_none() {
                let timeout = format!("no subscribed frame within {SUBSCRIBE_TIMEOUT:?}");
                set(r, "ws_error", client_err.unwrap_or(timeout));
            }
            break;
        }
    }
    // The result is decided; a failed close does not change it.
    let _ = client.disconnect();
    Ok(())
}

fn main() -> ExitCode {
    let mut r = Report::new();
    set(&mut r, "lang", "rust");
    set(&mut r, "version", crate_version());
    defaults(&mut r);

    let key = std::env::var("FUGLE_API_KEY").unwrap_or_default();
    let missing = key.trim().is_empty();
    if missing {
        eprintln!("FUGLE_API_KEY is not set");
    } else {
        rest(&key, &mut r);
        ws(&key, &mut r);
    }

    let passed = flag(&r, "rest_ok") && flag(&r, "ws_ok");
    println!("SMOKE_RESULT {}", Value::Object(r));
    if missing {
        ExitCode::from(2)
    } else if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
