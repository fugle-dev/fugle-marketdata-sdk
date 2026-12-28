//! The FutOpt (futures and options) responses.

mod historical;
mod product;
mod quote;
mod ticker;

pub use product::ProductsResponse;
pub use quote::FutOptQuote;
pub use ticker::FutOptTicker;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_quote_and_ticker() {
        let quote_json = r#"{"date": "2024-01-15", "symbol": "TXFC4", "lastPrice": 17550.0}"#;
        let quote: FutOptQuote = serde_json::from_str(quote_json).unwrap();
        assert_eq!(quote.last_price, Some(17550.0));

        let ticker_json = r#"{
            "date": "2024-01-15",
            "symbol": "TXFC4",
            "type": "FUTURE",
            "startDate": "2023-12-20",
            "endDate": "2024-03-20"
        }"#;
        let ticker: FutOptTicker = serde_json::from_str(ticker_json).unwrap();
        assert!(ticker.is_future());
        assert!(ticker.has_contract_dates());
    }
}
