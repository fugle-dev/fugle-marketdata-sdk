//! Tickers endpoint - GET /futopt/intraday/tickers

use crate::{
    errors::MarketDataError,
    models::futopt::{ContractType, FutOptType},
    rest::client::RestClient,
};

/// Request builder for FutOpt intraday tickers (batch) endpoint
pub struct TickersRequestBuilder<'a> {
    client: &'a RestClient,
    typ: Option<FutOptType>,
    exchange: Option<String>,
    session: Option<String>,
    product: Option<String>,
    contract_type: Option<ContractType>,
    is_spread: Option<bool>,
}

impl<'a> TickersRequestBuilder<'a> {
    /// Create a new tickers request builder
    pub(crate) fn new(client: &'a RestClient) -> Self {
        Self {
            client,
            typ: None,
            exchange: None,
            session: None,
            product: None,
            contract_type: None,
            is_spread: None,
        }
    }

    /// Set the contract type (FUTURE or OPTION) - required
    pub fn typ(mut self, typ: FutOptType) -> Self {
        self.typ = Some(typ);
        self
    }

    /// Set the exchange filter (e.g., "TAIFEX")
    pub fn exchange(mut self, exchange: &str) -> Self {
        self.exchange = Some(exchange.to_string());
        self
    }

    /// Query after-hours session data.
    ///
    /// `true` sets `session=AFTERHOURS`; `false` (the default) sends no
    /// `session` and queries the regular session. The `tickers` endpoint requires the
    /// **uppercase** value — lowercase `afterhours` is silently accepted but
    /// returns zero tickers. (Inconsistent with quote/candles/trades, which
    /// require lowercase — server-side quirk, not ours.)
    pub fn after_hours(mut self, after_hours: bool) -> Self {
        self.session = after_hours.then(|| "AFTERHOURS".to_string());
        self
    }

    /// Filter to contracts of one product (e.g. "TXF", "TXO")
    pub fn product(mut self, product: &str) -> Self {
        self.product = Some(product.to_string());
        self
    }

    /// Set the contract type filter (I, R, B, C, S, E)
    pub fn contract_type(mut self, contract_type: ContractType) -> Self {
        self.contract_type = Some(contract_type);
        self
    }

    /// Filter by whether the contract is a spread (價差) contract.
    ///
    /// Spread symbols carry a `/` (e.g. `TXFC4/TXFD4`); the SDK escapes it
    /// when the symbol goes into a path.
    pub fn is_spread(mut self, is_spread: bool) -> Self {
        self.is_spread = Some(is_spread);
        self
    }

    /// Execute the request and return the tickers
    ///
    /// # Errors
    /// Returns [`MarketDataError`] on transport, deserialization, validation,
    /// or non-2xx API failures.
    pub fn send(self) -> Result<serde_json::Value, MarketDataError> {
        let url = self.url()?;
        let body = self.client.get(&url)?;
        crate::rest::parse_json(&body)
    }

    /// Build the request URL, including query parameters.
    fn url(&self) -> Result<String, MarketDataError> {
        // type is required for tickers endpoint
        let typ = self.typ.ok_or_else(|| MarketDataError::ConfigError(
            "type parameter is required for tickers endpoint".to_string(),
        ))?;

        // Build URL with query parameters
        let mut query_params = Vec::new();
        query_params.push(crate::rest::query_pair("type", typ.as_str()));

        if let Some(exchange) = &self.exchange {
            query_params.push(crate::rest::query_pair("exchange", exchange));
        }
        if let Some(session) = &self.session {
            query_params.push(crate::rest::query_pair("session", session));
        }
        if let Some(product) = &self.product {
            query_params.push(crate::rest::query_pair("product", product));
        }
        if let Some(contract_type) = &self.contract_type {
            query_params.push(crate::rest::query_pair("contractType", contract_type.as_code()));
        }
        if let Some(is_spread) = self.is_spread {
            query_params.push(crate::rest::query_pair("isSpread", is_spread));
        }

        Ok(format!(
            "{}/futopt/intraday/tickers?{}",
            self.client.get_base_url(),
            query_params.join("&")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rest::Auth;

    #[test]
    fn test_tickers_builder_requires_type() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let builder = TickersRequestBuilder::new(&client);

        let result = builder.send();
        assert!(result.is_err());
        assert!(matches!(result.unwrap_err(), MarketDataError::ConfigError(_)));
    }

    #[test]
    fn test_tickers_builder_with_type() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let builder = TickersRequestBuilder::new(&client).typ(FutOptType::Future);

        assert_eq!(builder.typ, Some(FutOptType::Future));
    }

    #[test]
    fn test_tickers_builder_with_is_spread() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let builder = TickersRequestBuilder::new(&client)
            .typ(FutOptType::Future)
            .is_spread(true);

        assert_eq!(builder.is_spread, Some(true));
    }

    #[test]
    fn test_tickers_builder_is_spread_defaults_unset() {
        // Unset means "don't filter", which is not the same as isSpread=false.
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let builder = TickersRequestBuilder::new(&client).typ(FutOptType::Future);

        assert_eq!(builder.is_spread, None);
    }

    #[test]
    fn test_tickers_builder_full_params() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let builder = TickersRequestBuilder::new(&client)
            .typ(FutOptType::Option)
            .exchange("TAIFEX")
            .after_hours(true)
            .contract_type(ContractType::Index);

        assert_eq!(builder.typ, Some(FutOptType::Option));
        assert_eq!(builder.exchange, Some("TAIFEX".to_string()));
        assert_eq!(builder.session, Some("AFTERHOURS".to_string()));
        assert_eq!(builder.contract_type, Some(ContractType::Index));
    }

    #[test]
    fn test_tickers_envelope_is_passed_through() {
        // Response shape: object envelope, not a bare array. Earlier releases
        // unwrapped this to `Vec<FutOptTicker>`, which dropped the sibling
        // metadata and diverged from the official SDK. The envelope now
        // reaches the caller untouched.
        let body = r#"{"type":"FUTURE","exchange":"TAIFEX","session":"REGULAR",
            "data":[{"symbol":"TXFD6","date":"2026-04-16"}]}"#;
        let raw: serde_json::Value = serde_json::from_str(body).unwrap();

        assert_eq!(raw["type"], "FUTURE");
        assert_eq!(raw["session"], "REGULAR");
        assert_eq!(raw["data"].as_array().unwrap().len(), 1);
        assert_eq!(raw["data"][0]["symbol"], "TXFD6");
    }

    #[test]
    fn test_tickers_builder_chaining() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let builder = TickersRequestBuilder::new(&client)
            .typ(FutOptType::Future)
            .exchange("TAIFEX")
            .contract_type(ContractType::Stock);

        // Verify all fields are set
        assert!(builder.typ.is_some());
        assert!(builder.exchange.is_some());
        assert!(builder.contract_type.is_some());
    }

    #[test]
    fn test_tickers_url_includes_product() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let url = TickersRequestBuilder::new(&client)
            .typ(FutOptType::Future)
            .after_hours(true)
            .product("TXF")
            .url()
            .unwrap();
        assert_eq!(
            url,
            format!(
                "{}/futopt/intraday/tickers?type=FUTURE&session=AFTERHOURS&product=TXF",
                client.get_base_url()
            )
        );
    }

    #[test]
    fn test_after_hours_false_leaves_session_unset() {
        let client = RestClient::new(Auth::SdkToken("test".to_string()));
        let builder = TickersRequestBuilder::new(&client)
            .typ(FutOptType::Future)
            .after_hours(false);
        assert_eq!(builder.session, None);
        let builder = builder.after_hours(true).after_hours(false);
        assert_eq!(builder.session, None);
        let unset = TickersRequestBuilder::new(&client)
            .typ(FutOptType::Future)
            .url()
            .unwrap();
        assert_eq!(builder.url().unwrap(), unset);
    }
}
