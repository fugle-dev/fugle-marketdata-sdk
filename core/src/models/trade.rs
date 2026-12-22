//! Trade data model - matches Fugle intraday/trades/{symbol} response

use serde::{Deserialize, Serialize};

/// A single trade execution
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[cfg_attr(feature = "python", pyo3::prelude::pyclass)]
#[cfg_attr(feature = "js", napi_derive::napi(object))]
pub struct Trade {
    /// Best bid price at trade time
    pub bid: Option<f64>,

    /// Best ask price at trade time
    pub ask: Option<f64>,

    /// Trade price (index value for indices; absent when an index record
    /// carries only the traded value)
    #[serde(default)]
    pub price: Option<f64>,

    /// Trade size (volume). Not sent for indices.
    #[serde(default)]
    pub size: Option<i64>,

    /// Trade timestamp (Unix microseconds). `0` for a record the server can no
    /// longer fill in, which it sends as an empty object.
    #[serde(default)]
    pub time: i64,

    /// Server-assigned monotonic sequence number (dedup / pagination anchor),
    /// normalised to a string: a number or a zero-padded string on the wire.
    #[serde(default, deserialize_with = "crate::models::common::deserialize_serial")]
    pub serial: Option<String>,

    /// Cumulative volume at this trade (session total so far). For indices this
    /// is the cumulative traded value. Not sent for trial trades.
    #[serde(default)]
    pub volume: Option<f64>,
}

impl Trade {
    /// Infer trade direction based on price vs bid/ask
    /// Returns "B" for buy (at ask), "S" for sell (at bid), "N" for neutral
    pub fn infer_direction(&self) -> &'static str {
        let Some(price) = self.price else {
            return "N";
        };
        match (self.bid, self.ask) {
            (Some(bid), _) if (price - bid).abs() < 0.0001 => "S",
            (_, Some(ask)) if (price - ask).abs() < 0.0001 => "B",
            _ => "N",
        }
    }

    /// Check if trade was at ask (buyer initiated)
    pub fn is_buyer_initiated(&self) -> bool {
        self.infer_direction() == "B"
    }

    /// Check if trade was at bid (seller initiated)
    pub fn is_seller_initiated(&self) -> bool {
        self.infer_direction() == "S"
    }
}

/// Trades response from Fugle API (intraday/trades/{symbol})
///
/// This matches the official SDK's RestStockIntradayTradesResponse
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[cfg_attr(feature = "python", pyo3::prelude::pyclass)]
#[cfg_attr(feature = "js", napi_derive::napi(object))]
pub struct TradesResponse {
    /// Trading date (YYYY-MM-DD)
    pub date: String,

    /// Security type (e.g., "EQUITY", "ODDLOT")
    #[serde(rename = "type")]
    pub data_type: Option<String>,

    /// Exchange code (e.g., "TWSE", "TPEx")
    pub exchange: Option<String>,

    /// Market (e.g., "TSE", "OTC")
    pub market: Option<String>,

    /// Stock symbol
    pub symbol: String,

    /// List of trades
    #[serde(default)]
    pub data: Vec<Trade>,
}

impl TradesResponse {
    /// Get total volume from all trades
    pub fn total_volume(&self) -> i64 {
        self.data.iter().filter_map(|t| t.size).sum()
    }

    /// Get total value from all trades
    pub fn total_value(&self) -> f64 {
        self.data
            .iter()
            .filter_map(|t| Some(t.price? * t.size? as f64))
            .sum()
    }

    /// Get VWAP (volume-weighted average price)
    pub fn vwap(&self) -> Option<f64> {
        // Only trades with both a price and a size take part.
        let total_volume: i64 = self
            .data
            .iter()
            .filter(|t| t.price.is_some())
            .filter_map(|t| t.size)
            .sum();
        if total_volume == 0 {
            return None;
        }
        Some(self.total_value() / total_volume as f64)
    }

    /// Get trades in a time range (Unix microseconds)
    pub fn trades_in_range(&self, start: i64, end: i64) -> Vec<&Trade> {
        self.data
            .iter()
            .filter(|t| t.time >= start && t.time <= end)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_trade_deserialization() {
        let json = r#"{
            "bid": 582.0,
            "ask": 583.0,
            "price": 583.0,
            "size": 1000,
            "time": 1705287000000
        }"#;
        let trade: Trade = serde_json::from_str(json).unwrap();
        assert_eq!(trade.price, Some(583.0));
        assert_eq!(trade.size, Some(1000));
        assert!(trade.is_buyer_initiated());
    }

    #[test]
    fn test_trade_direction() {
        // Trade at ask = buyer initiated
        let buy_trade = Trade {
            bid: Some(100.0),
            ask: Some(100.5),
            price: Some(100.5),
            size: Some(100),
            time: 0,
            ..Default::default()
        };
        assert_eq!(buy_trade.infer_direction(), "B");

        // Trade at bid = seller initiated
        let sell_trade = Trade {
            bid: Some(100.0),
            ask: Some(100.5),
            price: Some(100.0),
            size: Some(100),
            time: 0,
            ..Default::default()
        };
        assert_eq!(sell_trade.infer_direction(), "S");

        // Trade in between = neutral
        let neutral_trade = Trade {
            bid: Some(100.0),
            ask: Some(101.0),
            price: Some(100.5),
            size: Some(100),
            time: 0,
            ..Default::default()
        };
        assert_eq!(neutral_trade.infer_direction(), "N");
    }

    #[test]
    fn test_trades_response_deserialization() {
        let json = r#"{
            "date": "2024-01-15",
            "type": "EQUITY",
            "exchange": "TWSE",
            "market": "TSE",
            "symbol": "2330",
            "data": [
                {"bid": 582.0, "ask": 583.0, "price": 583.0, "size": 1000, "time": 1705287000000},
                {"bid": 582.0, "ask": 583.0, "price": 582.0, "size": 500, "time": 1705287001000}
            ]
        }"#;

        let response: TradesResponse = serde_json::from_str(json).unwrap();
        assert_eq!(response.symbol, "2330");
        assert_eq!(response.data.len(), 2);
        assert_eq!(response.total_volume(), 1500);
    }

    #[test]
    fn test_trades_vwap() {
        let response = TradesResponse {
            data: vec![
                Trade { price: Some(100.0), size: Some(1000), ..Default::default() },
                Trade { price: Some(101.0), size: Some(1000), ..Default::default() },
            ],
            ..Default::default()
        };
        // VWAP = (100*1000 + 101*1000) / 2000 = 100.5
        assert_eq!(response.vwap(), Some(100.5));
    }

    #[test]
    fn test_trades_empty() {
        let response = TradesResponse::default();
        assert_eq!(response.total_volume(), 0);
        assert_eq!(response.vwap(), None);
    }
}
