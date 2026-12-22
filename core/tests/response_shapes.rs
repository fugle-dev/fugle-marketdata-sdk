//! The typed models decode the sparse, index and warrant shapes of the REST
//! intraday responses. All payloads are made up.

use marketdata_core::models::futopt::{FutOptQuote, FutOptTicker};
use marketdata_core::{
    IntradayCandlesResponse, ProductsResponse, Quote, Ticker, TradesResponse, VolumesResponse,
};

/// Only basic data: no market data has arrived yet.
#[test]
fn basic_data_only() {
    let quote: Quote = serde_json::from_str(
        r#"{"date":"2030-01-02","type":"EQUITY","exchange":"TWSE","symbol":"9999",
            "change":0,"changePercent":0,"amplitude":0,"serial":null}"#,
    )
    .unwrap();
    assert!(quote.bids.is_empty() && quote.asks.is_empty());
    assert_eq!(quote.total, None);
    assert_eq!(quote.serial, None);
    assert_eq!(quote.last_price, None);

    let ticker: Ticker = serde_json::from_str(
        r#"{"date":"2030-01-02","type":"EQUITY","exchange":"TWSE","symbol":"9999"}"#,
    )
    .unwrap();
    assert_eq!(ticker.knock_in_price, None);
    assert!(!ticker.can_day_trade);

    let futopt: FutOptQuote = serde_json::from_str(
        r#"{"date":"2030-01-02","type":"FUTURE","exchange":"TAIFEX","symbol":"ZZFA0"}"#,
    )
    .unwrap();
    assert_eq!(futopt.total, None);

    let volumes: VolumesResponse = serde_json::from_str(
        r#"{"date":"2030-01-02","type":"EQUITY","exchange":"TWSE","symbol":"9999"}"#,
    )
    .unwrap();
    assert!(volumes.data.is_empty());
}

#[test]
fn index_responses() {
    let quote: Quote = serde_json::from_str(
        r#"{"date":"2030-01-02","type":"INDEX","exchange":"TWSE","symbol":"IX9999",
            "total":{"bidOrders":10,"askOrders":11,"bidVolume":12,"askVolume":13,
                     "tradeValue":1000.5,"time":1893546000000000},
            "tradingHalt":{"time":1893546000000000}}"#,
    )
    .unwrap();
    let total = quote.total.unwrap();
    assert_eq!(
        (total.bid_orders, total.ask_orders, total.bid_volume, total.ask_volume),
        (Some(10), Some(11), Some(12), Some(13))
    );
    assert_eq!(quote.trading_halt.unwrap().is_halted, None);

    let ticker: Ticker = serde_json::from_str(
        r#"{"date":"2030-01-02","type":"INDEX","exchange":"TWSE","symbol":"IX9999",
            "openTime":"09:00:00","closeTime":"undefined"}"#,
    )
    .unwrap();
    assert_eq!(ticker.close_time.as_deref(), Some("undefined"));

    let candles: IntradayCandlesResponse = serde_json::from_str(
        r#"{"date":"2030-01-02","type":"INDEX","exchange":"TWSE","symbol":"IX9999",
            "data":[{"date":"2030-01-02T09:00:00.000+08:00","volume":1234.5}]}"#,
    )
    .unwrap();
    assert_eq!(candles.data[0].open, None);
    assert_eq!(candles.data[0].range(), None);
    assert!(!candles.data[0].is_bullish());

    // No size; one record with only the traded value, one the server could not fill in.
    let trades: TradesResponse = serde_json::from_str(
        r#"{"date":"2030-01-02","type":"INDEX","exchange":"TWSE","symbol":"IX9999",
            "data":[{"price":100.5,"serial":2,"time":1893546000000000,"volume":2000.5},
                    {"serial":1,"time":1893545999000000,"volume":1000},
                    {}]}"#,
    )
    .unwrap();
    assert_eq!(trades.data[0].volume, Some(2000.5));
    assert_eq!(trades.data[1].price, None);
    assert_eq!(trades.data[2].time, 0);
    assert_eq!(trades.total_volume(), 0);
    assert_eq!(trades.vwap(), None);
}

#[test]
fn futopt_trade_serial_as_string_or_number() {
    let trades: TradesResponse = serde_json::from_str(
        r#"{"date":"2030-01-02","type":"FUTURE","exchange":"TAIFEX","symbol":"ZZFA0",
            "data":[{"price":100,"size":1,"time":1893546000000000,"serial":"00000042"},
                    {"price":101,"size":2,"time":1893545999000000,"serial":41}]}"#,
    )
    .unwrap();
    assert_eq!(trades.data[0].serial.as_deref(), Some("00000042"));
    assert_eq!(trades.data[1].serial.as_deref(), Some("41"));
}

#[test]
fn warrant_ticker() {
    let ticker: Ticker = serde_json::from_str(
        r#"{"date":"2030-01-02","type":"WARRANT","exchange":"TWSE","symbol":"099999",
            "exercisePrice":50,"exerciseRatio":0.1,"knockInPrice":80.5,"knockOutPrice":20.5,
            "maturityDate":"2030-06-30","remainingVolume":1000}"#,
    )
    .unwrap();
    assert_eq!(ticker.knock_in_price, Some(80.5));
    assert_eq!(ticker.knock_out_price, Some(20.5));
}

#[test]
fn futopt_ticker_and_products() {
    let ticker: FutOptTicker = serde_json::from_str(
        r#"{"date":"2030-01-02","type":"FUTURE","exchange":"TAIFEX","symbol":"ZZFA0",
            "openDatetime":"2030-01-02T08:45:00+08:00","limitUpLevel":1,
            "priceLimitLevels":[{"level":1,"limitUpPrice":110,"limitDownPrice":90}]}"#,
    )
    .unwrap();
    assert_eq!(ticker.limit_up_level, Some(1));
    assert_eq!(
        ticker.price_limit_levels.unwrap()[0].limit_down_price,
        Some(90.0)
    );

    let products: ProductsResponse = serde_json::from_str(
        r#"{"type":"FUTURE","exchange":"TAIFEX","session":"REGULAR",
            "data":[{"type":"FUTURE","symbol":"ZZF","endSession":"0"}]}"#,
    )
    .unwrap();
    assert_eq!(products.exchange.as_deref(), Some("TAIFEX"));
    assert_eq!(products.data[0].end_session, Some(0));
}
