//! Historical FutOpt data endpoints
//!
//! Provides request builders for all FutOpt historical endpoints:
//! - `candles` - Historical OHLC candlestick data
//! - `daily` - Daily historical data with settlement prices

mod candles;
mod daily;

pub use candles::FutOptHistoricalCandlesRequestBuilder;
pub use daily::FutOptDailyRequestBuilder;

use super::FutOptHistoricalClient;

impl<'a> FutOptHistoricalClient<'a> {
    /// Get historical candles for a FutOpt product.
    ///
    /// The path takes a **product** code (`TXF`); the contract is chosen with
    /// `contract_month`, which the server defaults to the front month (`1!`).
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let candles = client.futopt().historical().candles()
    ///     .symbol("TXF")
    ///     .contract_month("202609")
    ///     .from("2026-09-01")
    ///     .to("2026-09-15")
    ///     .timeframe("D")
    ///     .send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn candles(&self) -> FutOptHistoricalCandlesRequestBuilder<'a> {
        FutOptHistoricalCandlesRequestBuilder::new(self.client)
    }

    /// Get one trading day's daily quotes for every contract of a FutOpt
    /// product.
    ///
    /// The path takes a **product** code (`TXF`); a contract code such as
    /// `TXFJ6` returns HTTP 400. Narrow to one month with `contract_month()`.
    ///
    /// # Example
    /// ```no_run
    /// # extern crate marketdata_core as fugle_marketdata;
    /// use fugle_marketdata::{RestClient, Auth};
    ///
    /// let client = RestClient::new(Auth::SdkToken("my-token".to_string()));
    /// let daily = client.futopt().historical().daily()
    ///     .product("TXF")
    ///     .date("2026-09-15")
    ///     .after_hours(true)
    ///     .send()?;
    /// # Ok::<(), fugle_marketdata::MarketDataError>(())
    /// ```
    pub fn daily(&self) -> FutOptDailyRequestBuilder<'a> {
        FutOptDailyRequestBuilder::new(self.client)
    }
}
