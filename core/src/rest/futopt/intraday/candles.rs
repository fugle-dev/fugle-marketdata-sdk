//! Candles endpoint - GET /futopt/intraday/candles/{symbol}

use crate::{
    errors::MarketDataError,
    rest::client::RestClient,
};

/// Request builder for FutOpt intraday candles endpoint
pub struct CandlesRequestBuilder<'a> {
    client: &'a RestClient,
    symbol: Option<String>,
    timeframe: Option<String>,
    session: Option<String>,
}

impl<'a> CandlesRequestBuilder<'a> {
    /// Create a new candles request builder
    pub(crate) fn new(client: &'a RestClient) -> Self {
        Self {
            client,
            symbol: None,
            timeframe: None,
            session: None,
        }
    }

    /// Set the contract symbol (required)
    pub fn symbol(mut self, symbol: &str) -> Self {
        self.symbol = Some(symbol.to_string());
        self
    }

    /// Set the timeframe (e.g., "1", "5", "10", "15", "30", "60")
    pub fn timeframe(mut self, timeframe: &str) -> Self {
        self.timeframe = Some(timeframe.to_string());
        self
    }

    /// Query after-hours session data
    ///
    /// `true` sets the `session=afterhours` query parameter; `false` (the
    /// default) sends no `session` and queries the regular session.
    pub fn after_hours(mut self, after_hours: bool) -> Self {
        self.session = after_hours.then(|| "afterhours".to_string());
        self
    }

    /// Execute the request and return the candles response
    ///
    /// # Errors
    /// Returns [`MarketDataError`] on transport, deserialization, validation,
    /// or non-2xx API failures.
    pub fn send(self) -> Result<serde_json::Value, MarketDataError> {
        let symbol = self.symbol.ok_or_else(|| MarketDataError::InvalidSymbol {
            symbol: "(not provided)".to_string(),
        })?;

        // Build URL
        let mut url = format!("{}/futopt/intraday/candles/{}", self.client.get_base_url(), crate::rest::encode_symbol(&symbol));

        // Add query parameters
        let mut query_params = Vec::new();
        if let Some(timeframe) = &self.timeframe {
            query_params.push(crate::rest::query_pair("timeframe", timeframe));
        }
        if let Some(session) = &self.session {
            query_params.push(crate::rest::query_pair("session", session));
        }

        if !query_params.is_empty() {
            url.push('?');
            url.push_str(&query_params.join("&"));
        }

        // Make request
        let body = self.client.get(&url)?;
        crate::rest::parse_json(&body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rest::Auth;

    #[test]
    fn test_candles_builder_requires_symbol() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let builder = CandlesRequestBuilder::new(&client);

        let result = builder.send();
        assert!(result.is_err());
        assert!(matches!(result.unwrap_err(), MarketDataError::InvalidSymbol { .. }));
    }

    #[test]
    fn test_candles_builder_with_params() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let builder = CandlesRequestBuilder::new(&client)
            .symbol("TXFC4")
            .timeframe("5")
            .after_hours(true);

        assert_eq!(builder.symbol, Some("TXFC4".to_string()));
        assert_eq!(builder.timeframe, Some("5".to_string()));
        assert_eq!(builder.session, Some("afterhours".to_string()));
    }

    #[test]
    fn test_candles_builder_timeframes() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));

        // Test all valid timeframes
        for tf in ["1", "5", "10", "15", "30", "60"] {
            let builder = CandlesRequestBuilder::new(&client)
                .symbol("TXFC4")
                .timeframe(tf);
            assert_eq!(builder.timeframe, Some(tf.to_string()));
        }
    }

    #[test]
    fn test_after_hours_false_leaves_session_unset() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let builder = CandlesRequestBuilder::new(&client)
            .symbol("TXFC4")
            .after_hours(false);
        assert_eq!(builder.session, None);
        let builder = builder.after_hours(true).after_hours(false);
        assert_eq!(builder.session, None);
    }
}
