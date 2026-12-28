//! Python REST client wrapper
//!
//! Provides Python-friendly interface to marketdata-core RestClient.
//! Mirrors the official SDK's API: `client.stock.intraday.quote()` pattern.
//!
//! A method and its `_async` sibling share one function that turns the
//! arguments into a [`Request`] through core's parameter table; they differ
//! only in how it is sent, [`call`] or [`call_async`] (#565). The fields are
//! given in the order the typed builders of core send them.

use crate::exit_gate::{attach_or_err, coroutine};
use crate::interruptible::send_blocking;
use crate::kwargs::{BoolParam, DateParam, Kwargs};
use marketdata_core::rest::request::{parse_contract_type, parse_futopt_type, Request};
use pyo3::prelude::*;

use crate::errors;
use crate::types;

/// The `**_extra` of a REST method.
type Extra<'py> = Option<Bound<'py, pyo3::types::PyDict>>;

/// Turns the response into what the method returns: `types::value_to_dict`,
/// which refuses JSON that is not an object, or `types::json_value_to_py`.
type Convert<T> = fn(Python<'_>, &serde_json::Value) -> PyResult<T>;

/// Send `request`, blocking.
fn call<T>(
    py: Python<'_>,
    client: &marketdata_core::RestClient,
    request: Request,
    convert: Convert<T>,
) -> PyResult<T> {
    let client = client.clone();
    let response = send_blocking(py, move || request.send(&client))?;
    convert(py, &response)
}

/// The coroutine that sends `request`; it raises what `request` is an error
/// of when awaited. `name` is the coroutine's.
fn call_async<'py, T>(
    py: Python<'py>,
    name: &'static str,
    client: &marketdata_core::RestClient,
    request: PyResult<Request>,
    convert: Convert<T>,
) -> PyResult<Bound<'py, PyAny>>
where
    T: for<'a> IntoPyObject<'a> + Send + 'static,
{
    let client = client.clone();
    coroutine(py, name, async move {
        let request = request?;
        let response = tokio::task::spawn_blocking(move || request.send(&client))
            .await
            .map_err(|e| pyo3::exceptions::PyRuntimeError::new_err(format!("Task join error: {}", e)))?
            .map_err(errors::to_py_err)?;
        attach_or_err(|py| convert(py, &response))
    })
}

/// A symbol and `odd_lot`: `stock.intraday.quote`, `ticker` and `volumes`.
fn odd_lot_request(
    method: &'static str,
    symbol: String,
    odd_lot: Option<BoolParam>,
    extra: &Extra<'_>,
) -> PyResult<Request> {
    let mut kw = Kwargs::parse(method, extra)?;
    let odd_lot = kw.take_flag("odd_lot", odd_lot)?;
    Ok(kw.finish()?.path_param(symbol).field("odd_lot", odd_lot))
}

/// A symbol and `after_hours`: `futopt.intraday.quote`, `ticker` and `volumes`.
fn after_hours_request(
    method: &'static str,
    symbol: String,
    after_hours: Option<BoolParam>,
    extra: &Extra<'_>,
) -> PyResult<Request> {
    let mut kw = Kwargs::parse(method, extra)?;
    let after_hours = kw.take_flag("after_hours", after_hours)?;
    Ok(kw.finish()?.path_param(symbol).field("after_hours", after_hours))
}

/// Python REST client for Fugle market data API
///
/// # Example (Python)
///
/// ```python
/// from fugle_marketdata import RestClient
///
/// # Create client with API key
/// client = RestClient(api_key="your-api-key")
///
/// # Get stock quote
/// quote = client.stock.intraday.quote("2330")
/// print(quote["lastPrice"])
///
/// # Get futures quote
/// contract = "..."  # a `symbol` from client.futopt.intraday.tickers()
/// futopt_quote = client.futopt.intraday.quote(contract)
/// ```
#[pyclass]
pub struct RestClient {
    inner: marketdata_core::RestClient,
}

#[pymethods]
impl RestClient {
    /// Create a new REST client with authentication
    ///
    /// Provide exactly one authentication method (empty or whitespace-only
    /// values count as not provided):
    ///   - api_key: Your Fugle API key
    ///   - bearer_token: Bearer token for authentication
    ///   - sdk_token: SDK token for authentication
    ///
    /// Optional:
    ///   - base_url: Custom base URL for API endpoint
    ///   - request_timeout_ms: how long a request may take in all, in
    ///     milliseconds (default 30000)
    ///
    /// Returns:
    ///     A new RestClient instance
    ///
    /// Raises:
    ///     ConfigError: code 1004 if zero or multiple auth methods provided,
    ///         or if request_timeout_ms is not greater than 0
    ///
    /// Example:
    ///     ```python
    ///     # API key auth
    ///     client = RestClient(api_key="your-api-key")
    ///
    ///     # Bearer token auth
    ///     client = RestClient(bearer_token="your-token")
    ///
    ///     # With custom base URL
    ///     client = RestClient(api_key="key", base_url="https://custom.api")
    ///     ```
    #[new]
    #[pyo3(signature = (*, api_key=None, bearer_token=None, sdk_token=None, base_url=None, tls_ca_file=None, tls_root_cert_pem=None, tls_accept_invalid_certs=false, request_timeout_ms=None))]
    pub fn new(
        py: Python<'_>,
        api_key: Option<String>,
        bearer_token: Option<String>,
        sdk_token: Option<String>,
        base_url: Option<String>,
        tls_ca_file: Option<String>,
        tls_root_cert_pem: Option<Vec<u8>>,
        tls_accept_invalid_certs: bool,
        request_timeout_ms: Option<i64>,
    ) -> PyResult<Self> {
        // Core requires exactly one non-blank credential (ConfigError, 1004).
        let auth = marketdata_core::Auth::from_credentials(api_key, bearer_token, sdk_token)
            .map_err(errors::to_py_err)?;

        // Parse TLS kwargs; emits UserWarning if verification is disabled.
        let tls = crate::tls_kwargs::parse_tls_kwargs(
            py,
            tls_ca_file,
            tls_root_cert_pem,
            tls_accept_invalid_certs,
        )?;

        // Fails on a root certificate it cannot use: a `ConfigError` (1004).
        let mut inner =
            marketdata_core::RestClient::with_tls(auth, tls).map_err(errors::to_py_err)?;
        if let Some(url) = base_url {
            // `try_base_url` rather than `base_url`: a Python caller expects a
            // bad kwarg to raise at construction, matching the official SDK's
            // TypeError, not to surface later from an unrelated request.
            let wording = crate::websocket::BASE_URL_WORDING;
            inner = inner.try_base_url_worded(&url, wording).map_err(|e| {
                pyo3::exceptions::PyTypeError::new_err(format!("{e}"))
            })?;
        }
        if let Some(ms) = request_timeout_ms {
            let timeout = u64::try_from(ms).ok().filter(|ms| *ms > 0).ok_or_else(|| {
                errors::to_py_err(marketdata_core::MarketDataError::ConfigError(format!(
                    "request_timeout_ms must be greater than 0, got {ms}"
                )))
            })?;
            inner = inner
                .with_request_timeout(std::time::Duration::from_millis(timeout))
                .map_err(errors::to_py_err)?;
        }

        Ok(Self { inner })
    }

    /// The prefix every request from this client is built on, fully resolved —
    /// host, path prefix and version segment. Endpoints are appended to it.
    ///
    /// The version segment is chosen by the SDK rather than written by the
    /// caller, so this is the only way to see what a client resolved to.
    #[getter]
    pub fn base_url(&self) -> &str {
        self.inner.resolved_base_url()
    }

    /// Create a REST client with bearer token authentication
    ///
    /// Args:
    ///     token: Bearer token for authentication
    ///
    /// Returns:
    ///     A new RestClient instance
    ///
    /// Raises:
    ///     MarketDataError: code 1004 if the credential is empty or whitespace
    #[staticmethod]
    pub fn with_bearer_token(token: String) -> PyResult<Self> {
        let auth = marketdata_core::Auth::BearerToken(token);
        auth.validate().map_err(errors::to_py_err)?;
        Ok(Self { inner: marketdata_core::RestClient::new(auth) })
    }

    /// Create a REST client with SDK token authentication
    ///
    /// Args:
    ///     sdk_token: SDK token for authentication
    ///
    /// Returns:
    ///     A new RestClient instance
    ///
    /// Raises:
    ///     MarketDataError: code 1004 if the credential is empty or whitespace
    #[staticmethod]
    pub fn with_sdk_token(sdk_token: String) -> PyResult<Self> {
        let auth = marketdata_core::Auth::SdkToken(sdk_token);
        auth.validate().map_err(errors::to_py_err)?;
        Ok(Self { inner: marketdata_core::RestClient::new(auth) })
    }

    /// Replace the credential later requests send, with any of the three
    /// kinds. Product clients already taken from this one (`client.stock`,
    /// `client.stock.intraday`, ...) send it too; a request already sent
    /// keeps the credential it was sent with.
    ///
    /// Provide exactly one, as in the constructor (empty or whitespace-only
    /// values count as not provided): api_key, bearer_token or sdk_token.
    ///
    /// Raises:
    ///     ConfigError: code 1004 if zero or multiple credentials are
    ///         provided, or the credential cannot be sent in an HTTP header;
    ///         the current credential is then kept
    ///
    /// Example:
    ///     ```python
    ///     client.set_credentials(sdk_token=new_token)
    ///     ```
    #[pyo3(signature = (*, api_key=None, bearer_token=None, sdk_token=None))]
    pub fn set_credentials(
        &self,
        api_key: Option<String>,
        bearer_token: Option<String>,
        sdk_token: Option<String>,
    ) -> PyResult<()> {
        let auth = marketdata_core::Auth::from_credentials(api_key, bearer_token, sdk_token)
            .map_err(errors::to_py_err)?;
        self.inner.set_credentials(auth).map_err(errors::to_py_err)
    }

    /// Access stock market data endpoints
    ///
    /// Returns:
    ///     StockClient for accessing stock endpoints
    #[getter]
    pub fn stock(&self) -> StockClient {
        StockClient {
            inner: self.inner.clone(),
        }
    }

    /// Access futures and options market data endpoints
    ///
    /// Returns:
    ///     FutOptClient for accessing FutOpt endpoints
    #[getter]
    pub fn futopt(&self) -> FutOptClient {
        FutOptClient {
            inner: self.inner.clone(),
        }
    }
}

/// Stock market data client
///
/// Access via `client.stock`
#[pyclass]
pub struct StockClient {
    inner: marketdata_core::RestClient,
}

#[pymethods]
impl StockClient {
    /// Access intraday (real-time) stock endpoints
    ///
    /// Returns:
    ///     StockIntradayClient for accessing intraday endpoints
    #[getter]
    pub fn intraday(&self) -> StockIntradayClient {
        StockIntradayClient {
            inner: self.inner.clone(),
        }
    }

    /// Access historical stock data endpoints
    ///
    /// Returns:
    ///     StockHistoricalClient for accessing historical endpoints
    #[getter]
    pub fn historical(&self) -> StockHistoricalClient {
        StockHistoricalClient {
            inner: self.inner.clone(),
        }
    }

    /// Access snapshot endpoints for market-wide data
    ///
    /// Returns:
    ///     StockSnapshotClient for accessing snapshot endpoints
    #[getter]
    pub fn snapshot(&self) -> StockSnapshotClient {
        StockSnapshotClient {
            inner: self.inner.clone(),
        }
    }

    /// Access technical indicator endpoints
    ///
    /// Returns:
    ///     StockTechnicalClient for accessing technical endpoints
    #[getter]
    pub fn technical(&self) -> StockTechnicalClient {
        StockTechnicalClient {
            inner: self.inner.clone(),
        }
    }

    /// Access corporate actions endpoints
    ///
    /// Returns:
    ///     StockCorporateActionsClient for accessing corporate actions endpoints
    #[getter]
    pub fn corporate_actions(&self) -> StockCorporateActionsClient {
        StockCorporateActionsClient {
            inner: self.inner.clone(),
        }
    }

    /// Access ownership endpoints (ETF holdings, institutional trades,
    /// director holdings, TDCC distribution)
    ///
    /// Returns:
    ///     StockOwnershipClient for accessing ownership endpoints
    #[getter]
    pub fn ownership(&self) -> StockOwnershipClient {
        StockOwnershipClient {
            inner: self.inner.clone(),
        }
    }

    /// The prefix every request from this product client is built on, fully
    /// resolved — host, path prefix, version segment and product, e.g.
    /// `https://api.fugle.tw/marketdata/v1.0/stock`, as in 2.x. The value
    /// without the product segment is `RestClient.base_url`.
    #[getter]
    pub fn base_url(&self) -> String {
        self.inner.stock().resolved_base_url()
    }
}

/// Stock ownership endpoints client
///
/// Access via `client.stock.ownership`
#[pyclass]
pub struct StockOwnershipClient {
    inner: marketdata_core::RestClient,
}

#[pymethods]
impl StockOwnershipClient {
    /// Get the constituents an ETF held over a date range
    ///
    /// Args:
    ///     symbol: ETF symbol (e.g. "0050") — required
    ///     from_date: Start of the date range (YYYY-MM-DD, or a datetime.date). The official SDK's
    ///         `from_=` / `**{"from": ...}` spellings are accepted too.
    ///     to_date: End of the date range (YYYY-MM-DD, or a datetime.date). `to=` is accepted too.
    ///     sort: "asc" (oldest first) or "desc" (newest first)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: ETF holdings data
    ///
    /// Example:
    ///     ```python
    ///     data = await client.stock.ownership.etf_holdings_async(symbol="0050")
    ///     ```
    #[pyo3(signature = (symbol, *, from_date=None, to_date=None, sort=None, **_extra))]
    pub fn etf_holdings_async<'py>(
        &self,
        py: Python<'py>,
        symbol: String,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        sort: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = ownership_request("stock.ownership.etf_holdings", symbol, from_date, to_date, sort, &_extra)?;
        call_async(py, "StockOwnershipClient.etf_holdings_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `etf_holdings_async()`, matching the legacy fugle-marketdata call shape.
    #[pyo3(signature = (symbol, *, from_date=None, to_date=None, sort=None, **_extra))]
    pub fn etf_holdings(
        &self,
        py: Python<'_>,
        symbol: String,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        sort: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>,
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = ownership_request("stock.ownership.etf_holdings", symbol, from_date, to_date, sort, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Get daily trading by the three major institutional investors (foreign, investment trust, dealer)
    ///
    /// Args:
    ///     symbol: Stock symbol (e.g. "2330") — required
    ///     from_date: Start of the date range (YYYY-MM-DD, or a datetime.date). The official SDK's
    ///         `from_=` / `**{"from": ...}` spellings are accepted too.
    ///     to_date: End of the date range (YYYY-MM-DD, or a datetime.date). `to=` is accepted too.
    ///     sort: "asc" (oldest first) or "desc" (newest first)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: institutional trades data
    ///
    /// Example:
    ///     ```python
    ///     data = await client.stock.ownership.institutional_trades_async(symbol="2330")
    ///     ```
    #[pyo3(signature = (symbol, *, from_date=None, to_date=None, sort=None, **_extra))]
    pub fn institutional_trades_async<'py>(
        &self,
        py: Python<'py>,
        symbol: String,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        sort: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = ownership_request("stock.ownership.institutional_trades", symbol, from_date, to_date, sort, &_extra)?;
        call_async(py, "StockOwnershipClient.institutional_trades_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `institutional_trades_async()`, matching the legacy fugle-marketdata call shape.
    #[pyo3(signature = (symbol, *, from_date=None, to_date=None, sort=None, **_extra))]
    pub fn institutional_trades(
        &self,
        py: Python<'_>,
        symbol: String,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        sort: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>,
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = ownership_request("stock.ownership.institutional_trades", symbol, from_date, to_date, sort, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Get monthly holdings and pledges disclosed by directors and supervisors
    ///
    /// Args:
    ///     symbol: Stock symbol (e.g. "2330") — required
    ///     from_date: Start of the date range (YYYY-MM-DD, or a datetime.date). The official SDK's
    ///         `from_=` / `**{"from": ...}` spellings are accepted too.
    ///     to_date: End of the date range (YYYY-MM-DD, or a datetime.date). `to=` is accepted too.
    ///     sort: "asc" (oldest first) or "desc" (newest first)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: director holdings data
    ///
    /// Example:
    ///     ```python
    ///     data = await client.stock.ownership.director_holdings_async(symbol="2330")
    ///     ```
    #[pyo3(signature = (symbol, *, from_date=None, to_date=None, sort=None, **_extra))]
    pub fn director_holdings_async<'py>(
        &self,
        py: Python<'py>,
        symbol: String,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        sort: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = ownership_request("stock.ownership.director_holdings", symbol, from_date, to_date, sort, &_extra)?;
        call_async(py, "StockOwnershipClient.director_holdings_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `director_holdings_async()`, matching the legacy fugle-marketdata call shape.
    #[pyo3(signature = (symbol, *, from_date=None, to_date=None, sort=None, **_extra))]
    pub fn director_holdings(
        &self,
        py: Python<'_>,
        symbol: String,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        sort: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>,
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = ownership_request("stock.ownership.director_holdings", symbol, from_date, to_date, sort, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Get the weekly TDCC shareholder distribution by holding-size bracket
    ///
    /// Args:
    ///     symbol: Stock symbol (e.g. "2330") — required
    ///     from_date: Start of the date range (YYYY-MM-DD, or a datetime.date). The official SDK's
    ///         `from_=` / `**{"from": ...}` spellings are accepted too.
    ///     to_date: End of the date range (YYYY-MM-DD, or a datetime.date). `to=` is accepted too.
    ///     sort: "asc" (oldest first) or "desc" (newest first)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: TDCC distribution data
    ///
    /// Example:
    ///     ```python
    ///     data = await client.stock.ownership.tdcc_distribution_async(symbol="2330")
    ///     ```
    #[pyo3(signature = (symbol, *, from_date=None, to_date=None, sort=None, **_extra))]
    pub fn tdcc_distribution_async<'py>(
        &self,
        py: Python<'py>,
        symbol: String,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        sort: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = ownership_request("stock.ownership.tdcc_distribution", symbol, from_date, to_date, sort, &_extra)?;
        call_async(py, "StockOwnershipClient.tdcc_distribution_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `tdcc_distribution_async()`, matching the legacy fugle-marketdata call shape.
    #[pyo3(signature = (symbol, *, from_date=None, to_date=None, sort=None, **_extra))]
    pub fn tdcc_distribution(
        &self,
        py: Python<'_>,
        symbol: String,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        sort: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>,
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = ownership_request("stock.ownership.tdcc_distribution", symbol, from_date, to_date, sort, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }
}

/// `stock.ownership.*`.
fn ownership_request(
    method: &'static str,
    symbol: String,
    from_date: Option<DateParam>,
    to_date: Option<DateParam>,
    sort: Option<String>,
    extra: &Extra<'_>,
) -> PyResult<Request> {
    let mut kw = Kwargs::parse(method, extra)?;
    let from = kw.take_date("from", from_date)?;
    let to = kw.take_date("to", to_date)?;
    let sort = kw.take_string("sort", sort)?;
    Ok(kw
        .finish()?
        .path_param(symbol)
        .field("from", from)
        .field("to", to)
        .field("sort", sort))
}

/// Stock intraday (real-time) endpoints client
///
/// Access via `client.stock.intraday`
#[pyclass]
pub struct StockIntradayClient {
    inner: marketdata_core::RestClient,
}

impl StockIntradayClient {
    fn candles_request(
        symbol: String,
        timeframe: Option<String>,
        odd_lot: Option<BoolParam>,
        sort: Option<String>,
        extra: &Extra<'_>,
    ) -> PyResult<Request> {
        let mut kw = Kwargs::parse("stock.intraday.candles", extra)?;
        let odd_lot = kw.take_flag("odd_lot", odd_lot)?;
        let sort = kw.take_string("sort", sort)?;
        Ok(kw
            .finish()?
            .path_param(symbol)
            .field("timeframe", timeframe)
            .field("odd_lot", odd_lot)
            .field("sort", sort))
    }

    fn trades_request(
        symbol: String,
        odd_lot: Option<BoolParam>,
        offset: Option<u32>,
        limit: Option<u32>,
        sort: Option<String>,
        is_trial: Option<BoolParam>,
        extra: &Extra<'_>,
    ) -> PyResult<Request> {
        let mut kw = Kwargs::parse("stock.intraday.trades", extra)?;
        let odd_lot = kw.take_flag("odd_lot", odd_lot)?;
        let offset = kw.take("offset", offset)?;
        let limit = kw.take("limit", limit)?;
        let sort = kw.take_string("sort", sort)?;
        let is_trial = kw.take_bool("is_trial", is_trial)?;
        Ok(kw
            .finish()?
            .path_param(symbol)
            .field("odd_lot", odd_lot)
            .field("offset", offset)
            .field("limit", limit)
            .field("sort", sort)
            .field("is_trial", is_trial))
    }

    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    fn tickers_request(
        r#type: String,
        exchange: Option<String>,
        market: Option<String>,
        industry: Option<String>,
        is_normal: Option<BoolParam>,
        is_attention: Option<BoolParam>,
        is_disposition: Option<BoolParam>,
        is_halted: Option<BoolParam>,
        extra: &Extra<'_>,
    ) -> PyResult<Request> {
        let mut kw = Kwargs::parse("stock.intraday.tickers", extra)?;
        let exchange = kw.take_string("exchange", exchange)?;
        let industry = kw.take_string("industry", industry)?;
        let is_normal = kw.take_bool("is_normal", is_normal)?;
        let is_attention = kw.take_bool("is_attention", is_attention)?;
        let is_disposition = kw.take_bool("is_disposition", is_disposition)?;
        let is_halted = kw.take_bool("is_halted", is_halted)?;
        Ok(kw
            .finish()?
            .field("type", Some(r#type))
            .field("exchange", exchange)
            .field("market", market)
            .field("industry", industry)
            .field("is_normal", is_normal)
            .field("is_attention", is_attention)
            .field("is_disposition", is_disposition)
            .field("is_halted", is_halted))
    }
}

#[pymethods]
impl StockIntradayClient {
    /// Get intraday quote for a stock symbol
    ///
    /// Args:
    ///     symbol: Stock symbol (e.g., "2330" for TSMC)
    ///     odd_lot: Whether to query odd lot data (default: False)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Quote data including prices, order book, and trading info
    ///
    /// Raises:
    ///     MarketDataError: If the request fails
    ///
    /// Example:
    ///     ```python
    ///     quote = await client.stock.intraday.quote_async("2330")
    ///     print(f"Last price: {quote['lastPrice']}")
    ///     print(f"Change: {quote['change']}")
    ///     ```
    #[pyo3(signature = (symbol, *, odd_lot=None, **_extra))]
    pub fn quote_async<'py>(&self, py: Python<'py>, symbol: String, odd_lot: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>) -> PyResult<Bound<'py, PyAny>> {
        let request = odd_lot_request("stock.intraday.quote", symbol, odd_lot, &_extra)?;
        call_async(py, "StockIntradayClient.quote_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Get intraday quote for a stock symbol (synchronous, blocking).
    ///
    /// Sync sibling of `quote()` for callers migrating from the legacy
    /// fugle-marketdata Python SDK. Releases the GIL during the network call.
    #[pyo3(signature = (symbol, *, odd_lot=None, **_extra))]
    pub fn quote(&self, py: Python<'_>, symbol: String, odd_lot: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = odd_lot_request("stock.intraday.quote", symbol, odd_lot, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Get ticker information for a stock symbol
    ///
    /// Args:
    ///     symbol: Stock symbol (e.g., "2330" for TSMC)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Ticker data
    ///
    /// Raises:
    ///     MarketDataError: If the request fails
    ///
    /// Example:
    ///     ```python
    ///     ticker = await client.stock.intraday.ticker_async("2330")
    ///     ```
    #[pyo3(signature = (symbol, *, odd_lot=None, **_extra))]
    pub fn ticker_async<'py>(&self, py: Python<'py>, symbol: String, odd_lot: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = odd_lot_request("stock.intraday.ticker", symbol, odd_lot, &_extra)?;
        call_async(py, "StockIntradayClient.ticker_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `ticker()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, *, odd_lot=None, **_extra))]
    pub fn ticker(&self, py: Python<'_>, symbol: String, odd_lot: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = odd_lot_request("stock.intraday.ticker", symbol, odd_lot, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Get candlestick chart data
    ///
    /// Args:
    ///     symbol: Stock symbol (e.g., "2330" for TSMC)
    ///     timeframe: Timeframe in minutes (default: "1")
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Candlestick data
    ///
    /// Raises:
    ///     MarketDataError: If the request fails
    ///
    /// Example:
    ///     ```python
    ///     candles = await client.stock.intraday.candles_async("2330", timeframe="5")
    ///     ```
    #[pyo3(signature = (symbol, *, timeframe=None, odd_lot=None, sort=None, **_extra))]
    pub fn candles_async<'py>(&self, py: Python<'py>, symbol: String, timeframe: Option<String>, odd_lot: Option<BoolParam>, sort: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::candles_request(symbol, timeframe, odd_lot, sort, &_extra)?;
        call_async(py, "StockIntradayClient.candles_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `candles()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, *, timeframe=None, odd_lot=None, sort=None, **_extra))]
    pub fn candles(&self, py: Python<'_>, symbol: String, timeframe: Option<String>, odd_lot: Option<BoolParam>, sort: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = Self::candles_request(symbol, timeframe, odd_lot, sort, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Get trade ticks data
    ///
    /// Args:
    ///     symbol: Stock symbol (e.g., "2330" for TSMC)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Trade ticks data
    ///
    /// Raises:
    ///     MarketDataError: If the request fails
    ///
    /// Example:
    ///     ```python
    ///     trades = await client.stock.intraday.trades_async("2330")
    ///     ```
    #[pyo3(signature = (symbol, *, odd_lot=None, offset=None, limit=None, sort=None, is_trial=None, **_extra))]
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    pub fn trades_async<'py>(&self, py: Python<'py>, symbol: String, odd_lot: Option<BoolParam>, offset: Option<u32>, limit: Option<u32>, sort: Option<String>, is_trial: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::trades_request(symbol, odd_lot, offset, limit, sort, is_trial, &_extra)?;
        call_async(py, "StockIntradayClient.trades_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `trades()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, *, odd_lot=None, offset=None, limit=None, sort=None, is_trial=None, **_extra))]
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    pub fn trades(&self, py: Python<'_>, symbol: String, odd_lot: Option<BoolParam>, offset: Option<u32>, limit: Option<u32>, sort: Option<String>, is_trial: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = Self::trades_request(symbol, odd_lot, offset, limit, sort, is_trial, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Get volume data
    ///
    /// Args:
    ///     symbol: Stock symbol (e.g., "2330" for TSMC)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Volume data
    ///
    /// Raises:
    ///     MarketDataError: If the request fails
    ///
    /// Example:
    ///     ```python
    ///     volumes = await client.stock.intraday.volumes_async("2330")
    ///     ```
    #[pyo3(signature = (symbol, *, odd_lot=None, **_extra))]
    pub fn volumes_async<'py>(&self, py: Python<'py>, symbol: String, odd_lot: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = odd_lot_request("stock.intraday.volumes", symbol, odd_lot, &_extra)?;
        call_async(py, "StockIntradayClient.volumes_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `volumes()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, *, odd_lot=None, **_extra))]
    pub fn volumes(&self, py: Python<'_>, symbol: String, odd_lot: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = odd_lot_request("stock.intraday.volumes", symbol, odd_lot, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Get batch ticker list for a security type
    ///
    /// Args:
    ///     type: Security type (e.g., "EQUITY", "INDEX", "ETF")
    ///     exchange: Exchange filter (e.g., "TWSE", "TPEx")
    ///     market: Market filter (e.g., "TSE", "OTC")
    ///     industry: Industry code filter
    ///     is_normal: Filter to normal-status tickers only
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Response envelope with the ticker info dicts in `data`
    ///
    /// Example:
    ///     ```python
    ///     tickers = await client.stock.intraday.tickers_async(type="EQUITY")
    ///     ```
    #[pyo3(signature = (r#type, *, exchange=None, market=None, industry=None, is_normal=None, is_attention=None, is_disposition=None, is_halted=None, **_extra))]
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    pub fn tickers_async<'py>(
        &self,
        py: Python<'py>,
        r#type: String,
        exchange: Option<String>,
        market: Option<String>,
        industry: Option<String>,
        is_normal: Option<BoolParam>,is_attention: Option<BoolParam>, is_disposition: Option<BoolParam>, is_halted: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::tickers_request(r#type, exchange, market, industry, is_normal, is_attention, is_disposition, is_halted, &_extra)?;
        call_async(py, "StockIntradayClient.tickers_async", &self.inner, Ok(request), types::json_value_to_py)
    }

    /// Sync sibling of `tickers()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (r#type, *, exchange=None, market=None, industry=None, is_normal=None, is_attention=None, is_disposition=None, is_halted=None, **_extra))]
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    pub fn tickers(
        &self,
        py: Python<'_>,
        r#type: String,
        exchange: Option<String>,
        market: Option<String>,
        industry: Option<String>,
        is_normal: Option<BoolParam>,is_attention: Option<BoolParam>, is_disposition: Option<BoolParam>, is_halted: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<PyAny>> {
        let request = Self::tickers_request(r#type, exchange, market, industry, is_normal, is_attention, is_disposition, is_halted, &_extra)?;
        call(py, &self.inner, request, types::json_value_to_py)
    }
}

/// Stock historical data endpoints client
///
/// Access via `client.stock.historical`
#[pyclass]
pub struct StockHistoricalClient {
    inner: marketdata_core::RestClient,
}

impl StockHistoricalClient {
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    fn candles_request(
        symbol: String,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        fields: Option<String>,
        sort: Option<String>,
        adjusted: Option<BoolParam>,
        extra: &Extra<'_>,
    ) -> PyResult<Request> {
        let mut kw = Kwargs::parse("stock.historical.candles", extra)?;
        let from = kw.take_date("from", from_date)?;
        let to = kw.take_date("to", to_date)?;
        let timeframe = kw.take_string("timeframe", timeframe)?;
        let fields = kw.take_string("fields", fields)?;
        let sort = kw.take_string("sort", sort)?;
        let adjusted = kw.take_bool("adjusted", adjusted)?;
        Ok(kw
            .finish()?
            .path_param(symbol)
            .field("from", from)
            .field("to", to)
            .field("timeframe", timeframe)
            .field("fields", fields)
            .field("sort", sort)
            .field("adjusted", adjusted))
    }
}

#[pymethods]
impl StockHistoricalClient {
    /// Get historical candles for a stock symbol
    ///
    /// Args:
    ///     symbol: Stock symbol (e.g., "2330" for TSMC)
    ///     from_date: Start date (YYYY-MM-DD, or a datetime.date)
    ///     to_date: End date (YYYY-MM-DD, or a datetime.date)
    ///     timeframe: Timeframe ("D", "W", "M", "1", "5", "10", "15", "30", "60")
    ///     fields: Optional field selection
    ///     sort: Sort order ("asc" or "desc")
    ///     adjusted: Whether to adjust for splits/dividends
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Historical candles data
    ///
    /// Example:
    ///     ```python
    ///     candles = await client.stock.historical.candles_async(
    ///         "2330",
    ///         from_date="2024-01-01",
    ///         to_date="2024-01-31",
    ///         timeframe="D"
    ///     )
    ///     ```
    #[pyo3(signature = (symbol, *, from_date=None, to_date=None, timeframe=None, fields=None, sort=None, adjusted=None, **_extra))]
    pub fn candles_async<'py>(
        &self,
        py: Python<'py>,
        symbol: String,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        fields: Option<String>,
        sort: Option<String>,
        adjusted: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::candles_request(symbol, from_date, to_date, timeframe, fields, sort, adjusted, &_extra)?;
        call_async(py, "StockHistoricalClient.candles_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `candles()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, *, from_date=None, to_date=None, timeframe=None, fields=None, sort=None, adjusted=None, **_extra))]
    pub fn candles(
        &self,
        py: Python<'_>,
        symbol: String,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        fields: Option<String>,
        sort: Option<String>,
        adjusted: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = Self::candles_request(symbol, from_date, to_date, timeframe, fields, sort, adjusted, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Get historical stats for a stock symbol
    ///
    /// Args:
    ///     symbol: Stock symbol (e.g., "2330" for TSMC)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Historical stats data including 52-week high/low
    ///
    /// Example:
    ///     ```python
    ///     stats = await client.stock.historical.stats_async("2330")
    ///     print(f"52-week high: {stats['week52High']}")
    ///     ```
    #[pyo3(signature = (symbol, **_extra))]
    pub fn stats_async<'py>(&self, py: Python<'py>, symbol: String, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Kwargs::parse("stock.historical.stats", &_extra)?.finish()?.path_param(symbol);
        call_async(py, "StockHistoricalClient.stats_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `stats()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, **_extra))]
    pub fn stats(&self, py: Python<'_>, symbol: String, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = Kwargs::parse("stock.historical.stats", &_extra)?.finish()?.path_param(symbol);
        call(py, &self.inner, request, types::value_to_dict)
    }
}

/// Stock snapshot endpoints client
///
/// Access via `client.stock.snapshot`
#[pyclass]
pub struct StockSnapshotClient {
    inner: marketdata_core::RestClient,
}

impl StockSnapshotClient {
    fn quotes_request(market: String, type_filter: Option<String>, extra: &Extra<'_>) -> PyResult<Request> {
        let mut kw = Kwargs::parse("stock.snapshot.quotes", extra)?;
        let type_filter = kw.take_string("type", type_filter)?;
        Ok(kw.finish()?.path_param(market).field("type", type_filter))
    }

    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    fn movers_request(
        market: String,
        direction: Option<String>,
        change: Option<String>,
        type_filter: Option<String>,
        gt: Option<f64>,
        gte: Option<f64>,
        lt: Option<f64>,
        lte: Option<f64>,
        eq: Option<f64>,
        extra: &Extra<'_>,
    ) -> PyResult<Request> {
        let mut kw = Kwargs::parse("stock.snapshot.movers", extra)?;
        let direction = kw.take_string("direction", direction)?;
        let change = kw.take_string("change", change)?;
        let type_filter = kw.take_string("type", type_filter)?;
        let gt = kw.take("gt", gt)?;
        let gte = kw.take("gte", gte)?;
        let lt = kw.take("lt", lt)?;
        let lte = kw.take("lte", lte)?;
        let eq = kw.take("eq", eq)?;
        Ok(kw
            .finish()?
            .path_param(market)
            .field("direction", direction)
            .field("change", change)
            .field("type", type_filter)
            .field("gt", gt)
            .field("gte", gte)
            .field("lt", lt)
            .field("lte", lte)
            .field("eq", eq))
    }

    fn actives_request(
        market: String,
        trade: Option<String>,
        type_filter: Option<String>,
        extra: &Extra<'_>,
    ) -> PyResult<Request> {
        let mut kw = Kwargs::parse("stock.snapshot.actives", extra)?;
        let trade = kw.take_string("trade", trade)?;
        let type_filter = kw.take_string("type", type_filter)?;
        Ok(kw
            .finish()?
            .path_param(market)
            .field("trade", trade)
            .field("type", type_filter))
    }
}

#[pymethods]
impl StockSnapshotClient {
    /// Get snapshot quotes for a market
    ///
    /// Args:
    ///     market: Market code ("TSE", "OTC", "ESB", "TIB")
    ///     type_filter: Type filter ("ALLBUT0999", "COMMONSTOCK")
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Market-wide quotes snapshot
    ///
    /// Example:
    ///     ```python
    ///     quotes = await client.stock.snapshot.quotes_async("TSE", type_filter="COMMONSTOCK")
    ///     ```
    #[pyo3(signature = (market, *, type_filter=None, **_extra))]
    pub fn quotes_async<'py>(
        &self,
        py: Python<'py>,
        market: String,
        type_filter: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::quotes_request(market, type_filter, &_extra)?;
        call_async(py, "StockSnapshotClient.quotes_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Get top movers for a market
    ///
    /// Args:
    ///     market: Market code ("TSE", "OTC", "ESB", "TIB")
    ///     direction: Direction filter ("up" for gainers, "down" for losers)
    ///     change: Change type ("percent" or "value")
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Top movers data
    ///
    /// Example:
    ///     ```python
    ///     movers = await client.stock.snapshot.movers_async("TSE", direction="up", change="percent")
    ///     ```
    #[pyo3(signature = (market, direction=None, change=None, *, type_filter=None, gt=None, gte=None, lt=None, lte=None, eq=None, **_extra))]
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    pub fn movers_async<'py>(
        &self,
        py: Python<'py>,
        market: String,
        direction: Option<String>,
        change: Option<String>,type_filter: Option<String>, gt: Option<f64>, gte: Option<f64>, lt: Option<f64>, lte: Option<f64>, eq: Option<f64>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::movers_request(market, direction, change, type_filter, gt, gte, lt, lte, eq, &_extra)?;
        call_async(py, "StockSnapshotClient.movers_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Get most active stocks for a market
    ///
    /// Args:
    ///     market: Market code ("TSE", "OTC", "ESB", "TIB")
    ///     trade: Trade type ("volume" or "value")
    ///     type_filter: Stock type filter, "ALLBUT0999" or "COMMONSTOCK" (sent as `type`)
    ///     gt: Only changes greater than this
    ///     gte: Only changes greater than or equal to this
    ///     lt: Only changes less than this
    ///     lte: Only changes less than or equal to this
    ///     eq: Only changes equal to this
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Most active stocks data
    ///
    /// Example:
    ///     ```python
    ///     actives = await client.stock.snapshot.actives_async("TSE", trade="volume")
    ///     ```
    #[pyo3(signature = (market, trade=None, *, type_filter=None, **_extra))]
    pub fn actives_async<'py>(
        &self,
        py: Python<'py>,
        market: String,
        trade: Option<String>,type_filter: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::actives_request(market, trade, type_filter, &_extra)?;
        call_async(py, "StockSnapshotClient.actives_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `quotes()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (market, *, type_filter=None, **_extra))]
    pub fn quotes(
        &self,
        py: Python<'_>,
        market: String,
        type_filter: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = Self::quotes_request(market, type_filter, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Sync sibling of `movers()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (market, direction=None, change=None, *, type_filter=None, gt=None, gte=None, lt=None, lte=None, eq=None, **_extra))]
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    pub fn movers(
        &self,
        py: Python<'_>,
        market: String,
        direction: Option<String>,
        change: Option<String>,type_filter: Option<String>, gt: Option<f64>, gte: Option<f64>, lt: Option<f64>, lte: Option<f64>, eq: Option<f64>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = Self::movers_request(market, direction, change, type_filter, gt, gte, lt, lte, eq, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Sync sibling of `actives()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (market, trade=None, *, type_filter=None, **_extra))]
    pub fn actives(
        &self,
        py: Python<'_>,
        market: String,
        trade: Option<String>,type_filter: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = Self::actives_request(market, trade, type_filter, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }
}

/// Stock technical indicator endpoints client
///
/// Access via `client.stock.technical`
#[pyclass]
pub struct StockTechnicalClient {
    inner: marketdata_core::RestClient,
}

/// `stock.technical.*`: a date range and the indicator's own periods.
fn indicator_request<const N: usize>(
    method: &'static str,
    symbol: String,
    from_date: Option<DateParam>,
    to_date: Option<DateParam>,
    timeframe: Option<String>,
    periods: [(&'static str, Option<u32>); N],
    extra: &Extra<'_>,
) -> PyResult<Request> {
    let mut kw = Kwargs::parse(method, extra)?;
    let from = kw.take_date("from", from_date)?;
    let to = kw.take_date("to", to_date)?;
    let timeframe = kw.take_string("timeframe", timeframe)?;
    let mut fields = Vec::with_capacity(N);
    for (name, value) in periods {
        fields.extend(kw.take(name, value)?.map(|v| (name, v.into())));
    }
    Ok(kw
        .finish()?
        .path_param(symbol)
        .field("from", from)
        .field("to", to)
        .field("timeframe", timeframe)
        .fields(fields))
}

#[pymethods]
impl StockTechnicalClient {
    /// Get Simple Moving Average (SMA) data
    ///
    /// Args:
    ///     symbol: Stock symbol (e.g., "2330" for TSMC)
    ///     period: Moving average period
    ///     from_date: Start date (YYYY-MM-DD, or a datetime.date)
    ///     to_date: End date (YYYY-MM-DD, or a datetime.date)
    ///     timeframe: Timeframe ("D", "W", "M", "1", "5", etc.)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: SMA indicator data
    #[pyo3(signature = (symbol, period=None, *, from_date=None, to_date=None, timeframe=None, **_extra))]
    pub fn sma_async<'py>(
        &self,
        py: Python<'py>,
        symbol: String,
        period: Option<u32>,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = indicator_request("stock.technical.sma", symbol, from_date, to_date, timeframe, [("period", period)], &_extra)?;
        call_async(py, "StockTechnicalClient.sma_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Get Relative Strength Index (RSI) data
    ///
    /// Args:
    ///     symbol: Stock symbol (e.g., "2330" for TSMC)
    ///     period: RSI period (default 14)
    ///     from_date: Start date (YYYY-MM-DD, or a datetime.date)
    ///     to_date: End date (YYYY-MM-DD, or a datetime.date)
    ///     timeframe: Timeframe ("D", "W", "M", "1", "5", etc.)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: RSI indicator data
    #[pyo3(signature = (symbol, period=None, *, from_date=None, to_date=None, timeframe=None, **_extra))]
    pub fn rsi_async<'py>(
        &self,
        py: Python<'py>,
        symbol: String,
        period: Option<u32>,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = indicator_request("stock.technical.rsi", symbol, from_date, to_date, timeframe, [("period", period)], &_extra)?;
        call_async(py, "StockTechnicalClient.rsi_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Get KDJ (Stochastic Oscillator) data
    ///
    /// Args:
    ///     symbol: Stock symbol (e.g., "2330" for TSMC)
    ///     r_period: RSV period (e.g., 9)
    ///     k_period: K smoothing period (e.g., 3)
    ///     d_period: D smoothing period (e.g., 3)
    ///     from_date: Start date (YYYY-MM-DD, or a datetime.date)
    ///     to_date: End date (YYYY-MM-DD, or a datetime.date)
    ///     timeframe: Timeframe ("D", "W", "M", "1", "5", etc.)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: KDJ indicator data with K, D, J values
    #[pyo3(signature = (symbol, r_period=None, k_period=None, d_period=None, *, from_date=None, to_date=None, timeframe=None, **_extra))]
    pub fn kdj_async<'py>(
        &self,
        py: Python<'py>,
        symbol: String,
        r_period: Option<u32>,
        k_period: Option<u32>,
        d_period: Option<u32>,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = indicator_request("stock.technical.kdj", symbol, from_date, to_date, timeframe, [("r_period", r_period), ("k_period", k_period), ("d_period", d_period)], &_extra)?;
        call_async(py, "StockTechnicalClient.kdj_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Get MACD (Moving Average Convergence Divergence) data
    ///
    /// Args:
    ///     symbol: Stock symbol (e.g., "2330" for TSMC)
    ///     fast: Fast EMA period (default 12)
    ///     slow: Slow EMA period (default 26)
    ///     signal: Signal line period (default 9)
    ///     from_date: Start date (YYYY-MM-DD, or a datetime.date)
    ///     to_date: End date (YYYY-MM-DD, or a datetime.date)
    ///     timeframe: Timeframe ("D", "W", "M", "1", "5", etc.)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: MACD indicator data with MACD, signal, histogram
    #[pyo3(signature = (symbol, fast=None, slow=None, signal=None, *, from_date=None, to_date=None, timeframe=None, **_extra))]
    pub fn macd_async<'py>(
        &self,
        py: Python<'py>,
        symbol: String,
        fast: Option<u32>,
        slow: Option<u32>,
        signal: Option<u32>,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = indicator_request("stock.technical.macd", symbol, from_date, to_date, timeframe, [("fast", fast), ("slow", slow), ("signal", signal)], &_extra)?;
        call_async(py, "StockTechnicalClient.macd_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Get Bollinger Bands (BB) data
    ///
    /// Args:
    ///     symbol: Stock symbol (e.g., "2330" for TSMC)
    ///     period: Moving average period (default 20)
    ///     from_date: Start date (YYYY-MM-DD, or a datetime.date)
    ///     to_date: End date (YYYY-MM-DD, or a datetime.date)
    ///     timeframe: Timeframe ("D", "W", "M", "1", "5", etc.)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Bollinger Bands data with upper, middle, lower bands
    #[pyo3(signature = (symbol, period=None, *, from_date=None, to_date=None, timeframe=None, **_extra))]
    pub fn bb_async<'py>(
        &self,
        py: Python<'py>,
        symbol: String,
        period: Option<u32>,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = indicator_request("stock.technical.bb", symbol, from_date, to_date, timeframe, [("period", period)], &_extra)?;
        call_async(py, "StockTechnicalClient.bb_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `sma()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, period=None, *, from_date=None, to_date=None, timeframe=None, **_extra))]
    pub fn sma(
        &self,
        py: Python<'_>,
        symbol: String,
        period: Option<u32>,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = indicator_request("stock.technical.sma", symbol, from_date, to_date, timeframe, [("period", period)], &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Sync sibling of `rsi()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, period=None, *, from_date=None, to_date=None, timeframe=None, **_extra))]
    pub fn rsi(
        &self,
        py: Python<'_>,
        symbol: String,
        period: Option<u32>,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = indicator_request("stock.technical.rsi", symbol, from_date, to_date, timeframe, [("period", period)], &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Sync sibling of `kdj()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, r_period=None, k_period=None, d_period=None, *, from_date=None, to_date=None, timeframe=None, **_extra))]
    pub fn kdj(
        &self,
        py: Python<'_>,
        symbol: String,
        r_period: Option<u32>,
        k_period: Option<u32>,
        d_period: Option<u32>,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = indicator_request("stock.technical.kdj", symbol, from_date, to_date, timeframe, [("r_period", r_period), ("k_period", k_period), ("d_period", d_period)], &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Sync sibling of `macd()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, fast=None, slow=None, signal=None, *, from_date=None, to_date=None, timeframe=None, **_extra))]
    pub fn macd(
        &self,
        py: Python<'_>,
        symbol: String,
        fast: Option<u32>,
        slow: Option<u32>,
        signal: Option<u32>,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = indicator_request("stock.technical.macd", symbol, from_date, to_date, timeframe, [("fast", fast), ("slow", slow), ("signal", signal)], &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Sync sibling of `bb()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, period=None, *, from_date=None, to_date=None, timeframe=None, **_extra))]
    pub fn bb(
        &self,
        py: Python<'_>,
        symbol: String,
        period: Option<u32>,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = indicator_request("stock.technical.bb", symbol, from_date, to_date, timeframe, [("period", period)], &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }
}

/// Stock corporate actions endpoints client
///
/// Access via `client.stock.corporate_actions`
#[pyclass]
pub struct StockCorporateActionsClient {
    inner: marketdata_core::RestClient,
}

impl StockCorporateActionsClient {
    fn capital_changes_request(
        start_date: Option<DateParam>,
        end_date: Option<DateParam>,
        sort: Option<String>,
        extra: &Extra<'_>,
    ) -> PyResult<Request> {
        let mut kw = Kwargs::parse("stock.corporate_actions.capital_changes", extra)?;
        let start_date = kw.take_date("start_date", start_date)?;
        let end_date = kw.take_date("end_date", end_date)?;
        let sort = kw.take_string("sort", sort)?;
        Ok(kw
            .finish()?
            .field("start_date", start_date)
            .field("end_date", end_date)
            .field("sort", sort))
    }

    /// `dividends` and `listing_applicants`, which also take `exchange`.
    fn exchange_request(
        method: &'static str,
        start_date: Option<DateParam>,
        end_date: Option<DateParam>,
        exchange: Option<String>,
        sort: Option<String>,
        extra: &Extra<'_>,
    ) -> PyResult<Request> {
        let mut kw = Kwargs::parse(method, extra)?;
        let start_date = kw.take_date("start_date", start_date)?;
        let end_date = kw.take_date("end_date", end_date)?;
        let exchange = kw.take_string("exchange", exchange)?;
        let sort = kw.take_string("sort", sort)?;
        Ok(kw
            .finish()?
            .field("start_date", start_date)
            .field("end_date", end_date)
            .field("exchange", exchange)
            .field("sort", sort))
    }
}

#[pymethods]
impl StockCorporateActionsClient {
    /// Get capital changes (stock splits, rights issues, etc.)
    ///
    /// Args:
    ///     start_date: Start date for range query (YYYY-MM-DD, or a datetime.date)
    ///     end_date: End date for range query (YYYY-MM-DD, or a datetime.date)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Capital changes data
    ///
    /// Example:
    ///     ```python
    ///     changes = await client.stock.corporate_actions.capital_changes_async(
    ///         start_date="2024-01-01",
    ///         end_date="2024-01-31"
    ///     )
    ///     ```
    #[pyo3(signature = (*, start_date=None, end_date=None, sort=None, **_extra))]
    pub fn capital_changes_async<'py>(
        &self,
        py: Python<'py>,
        start_date: Option<DateParam>,
        end_date: Option<DateParam>,sort: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::capital_changes_request(start_date, end_date, sort, &_extra)?;
        call_async(py, "StockCorporateActionsClient.capital_changes_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Get dividend announcements
    ///
    /// Args:
    ///     start_date: Start date for range query (YYYY-MM-DD, or a datetime.date)
    ///     end_date: End date for range query (YYYY-MM-DD, or a datetime.date)
    ///     sort: Sort order, "asc" or "desc"
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Dividend data
    ///
    /// Example:
    ///     ```python
    ///     dividends = await client.stock.corporate_actions.dividends_async(
    ///         start_date="2024-01-01",
    ///         end_date="2024-12-31"
    ///     )
    ///     ```
    #[pyo3(signature = (*, start_date=None, end_date=None, exchange=None, sort=None, **_extra))]
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    pub fn dividends_async<'py>(
        &self,
        py: Python<'py>,
        start_date: Option<DateParam>,
        end_date: Option<DateParam>,exchange: Option<String>, sort: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::exchange_request("stock.corporate_actions.dividends", start_date, end_date, exchange, sort, &_extra)?;
        call_async(py, "StockCorporateActionsClient.dividends_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Get IPO listing applicants
    ///
    /// Args:
    ///     start_date: Start date for range query (YYYY-MM-DD, or a datetime.date)
    ///     end_date: End date for range query (YYYY-MM-DD, or a datetime.date)
    ///     exchange: Exchange filter, "TWSE" or "TPEx"
    ///     sort: Sort order, "asc" or "desc"
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Listing applicants data
    ///
    /// Example:
    ///     ```python
    ///     applicants = await client.stock.corporate_actions.listing_applicants_async()
    ///     ```
    #[pyo3(signature = (*, start_date=None, end_date=None, exchange=None, sort=None, **_extra))]
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    pub fn listing_applicants_async<'py>(
        &self,
        py: Python<'py>,
        start_date: Option<DateParam>,
        end_date: Option<DateParam>,exchange: Option<String>, sort: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::exchange_request("stock.corporate_actions.listing_applicants", start_date, end_date, exchange, sort, &_extra)?;
        call_async(py, "StockCorporateActionsClient.listing_applicants_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `capital_changes()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (*, start_date=None, end_date=None, sort=None, **_extra))]
    pub fn capital_changes(
        &self,
        py: Python<'_>,
        start_date: Option<DateParam>,
        end_date: Option<DateParam>,sort: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = Self::capital_changes_request(start_date, end_date, sort, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Sync sibling of `dividends()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (*, start_date=None, end_date=None, exchange=None, sort=None, **_extra))]
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    pub fn dividends(
        &self,
        py: Python<'_>,
        start_date: Option<DateParam>,
        end_date: Option<DateParam>,exchange: Option<String>, sort: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = Self::exchange_request("stock.corporate_actions.dividends", start_date, end_date, exchange, sort, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Sync sibling of `listing_applicants()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (*, start_date=None, end_date=None, exchange=None, sort=None, **_extra))]
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    pub fn listing_applicants(
        &self,
        py: Python<'_>,
        start_date: Option<DateParam>,
        end_date: Option<DateParam>,exchange: Option<String>, sort: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = Self::exchange_request("stock.corporate_actions.listing_applicants", start_date, end_date, exchange, sort, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }
}

/// Futures and options market data client
///
/// Access via `client.futopt`
#[pyclass]
pub struct FutOptClient {
    inner: marketdata_core::RestClient,
}

#[pymethods]
impl FutOptClient {
    /// Access intraday (real-time) FutOpt endpoints
    ///
    /// Returns:
    ///     FutOptIntradayClient for accessing intraday endpoints
    #[getter]
    pub fn intraday(&self) -> FutOptIntradayClient {
        FutOptIntradayClient {
            inner: self.inner.clone(),
        }
    }

    /// Access historical FutOpt data endpoints
    ///
    /// Returns:
    ///     FutOptHistoricalClient for accessing historical endpoints
    #[getter]
    pub fn historical(&self) -> FutOptHistoricalClient {
        FutOptHistoricalClient {
            inner: self.inner.clone(),
        }
    }
    /// The prefix every request from this product client is built on, fully
    /// resolved — host, path prefix, version segment and product, e.g.
    /// `https://api.fugle.tw/marketdata/v1.0/futopt`, as in 2.x. The value
    /// without the product segment is `RestClient.base_url`.
    #[getter]
    pub fn base_url(&self) -> String {
        self.inner.futopt().resolved_base_url()
    }
}

/// FutOpt intraday (real-time) endpoints client
///
/// Access via `client.futopt.intraday`
#[pyclass]
pub struct FutOptIntradayClient {
    inner: marketdata_core::RestClient,
}

impl FutOptIntradayClient {
    fn candles_request(
        symbol: String,
        timeframe: Option<String>,
        after_hours: Option<BoolParam>,
        extra: &Extra<'_>,
    ) -> PyResult<Request> {
        let mut kw = Kwargs::parse("futopt.intraday.candles", extra)?;
        let after_hours = kw.take_flag("after_hours", after_hours)?;
        Ok(kw
            .finish()?
            .path_param(symbol)
            .field("timeframe", timeframe)
            .field("after_hours", after_hours))
    }

    fn trades_request(
        symbol: String,
        after_hours: Option<BoolParam>,
        offset: Option<u32>,
        limit: Option<u32>,
        is_trial: Option<BoolParam>,
        extra: &Extra<'_>,
    ) -> PyResult<Request> {
        let mut kw = Kwargs::parse("futopt.intraday.trades", extra)?;
        let after_hours = kw.take_flag("after_hours", after_hours)?;
        let offset = kw.take("offset", offset)?;
        let limit = kw.take("limit", limit)?;
        let is_trial = kw.take_bool("is_trial", is_trial)?;
        Ok(kw
            .finish()?
            .path_param(symbol)
            .field("offset", offset)
            .field("limit", limit)
            .field("after_hours", after_hours)
            .field("is_trial", is_trial))
    }

    /// The inner error is about the value of `type` or `contract_type`; an
    /// `_async` method raises it when awaited, not when called.
    fn tickers_request(
        r#type: String,
        exchange: Option<String>,
        after_hours: Option<BoolParam>,
        contract_type: Option<String>,
        is_spread: Option<BoolParam>,
        product: Option<String>,
        extra: &Extra<'_>,
    ) -> PyResult<PyResult<Request>> {
        let mut kw = Kwargs::parse("futopt.intraday.tickers", extra)?;
        let exchange = kw.take_string("exchange", exchange)?;
        let after_hours = kw.take_flag("after_hours", after_hours)?;
        let contract_type = kw.take_string("contract_type", contract_type)?;
        let is_spread = kw.take_bool("is_spread", is_spread)?;
        let product = kw.take_string("product", product)?;
        let request = kw.finish()?;
        Ok(futopt_list_values(&r#type, contract_type).map(|(typ, contract_type)| {
            request
                .field("type", Some(typ))
                .field("exchange", exchange)
                .field("after_hours", after_hours)
                .field("product", product)
                .field("contract_type", contract_type)
                .field("is_spread", is_spread)
        }))
    }

    /// The inner error as for [`Self::tickers_request`].
    fn products_request(
        r#type: String,
        contract_type: Option<String>,
        exchange: Option<String>,
        after_hours: Option<BoolParam>,
        status: Option<String>,
        extra: &Extra<'_>,
    ) -> PyResult<PyResult<Request>> {
        let mut kw = Kwargs::parse("futopt.intraday.products", extra)?;
        let contract_type = kw.take_string("contract_type", contract_type)?;
        let exchange = kw.take_string("exchange", exchange)?;
        let after_hours = kw.take_flag("after_hours", after_hours)?;
        let status = kw.take_string("status", status)?;
        let request = kw.finish()?;
        Ok(futopt_list_values(&r#type, contract_type).map(|(typ, contract_type)| {
            request
                .field("type", Some(typ))
                .field("exchange", exchange)
                .field("after_hours", after_hours)
                .field("contract_type", contract_type)
                .field("status", status)
        }))
    }
}

#[pymethods]
impl FutOptIntradayClient {
    /// Get intraday quote for a futures/options contract
    ///
    /// Args:
    ///     symbol: Contract symbol, as listed by `tickers()` (contracts expire)
    ///     after_hours: Whether to query after-hours session data (default: False)
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Quote data including prices, order book, and trading info
    ///
    /// Raises:
    ///     MarketDataError: If the request fails
    ///
    /// Example:
    ///     ```python
    ///     contract = "..."  # a `symbol` from client.futopt.intraday.tickers()
    ///
    ///     # Regular session
    ///     quote = await client.futopt.intraday.quote_async(contract)
    ///
    ///     # After-hours session
    ///     ah_quote = await client.futopt.intraday.quote_async(contract, after_hours=True)
    ///     ```
    #[pyo3(signature = (symbol, *, after_hours=None, **_extra))]
    pub fn quote_async<'py>(&self, py: Python<'py>, symbol: String, after_hours: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = after_hours_request("futopt.intraday.quote", symbol, after_hours, &_extra)?;
        call_async(py, "FutOptIntradayClient.quote_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Get batch ticker list for a FutOpt contract type
    ///
    /// Args:
    ///     type: Contract type ("FUTURE" or "OPTION")
    ///     exchange: Exchange filter (e.g., "TAIFEX")
    ///     after_hours: Query after-hours session data
    ///     contract_type: Contract type code ("I", "R", "B", "C", "S", "E")
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Response envelope with the FutOpt ticker info dicts in `data`
    ///
    /// Example:
    ///     ```python
    ///     tickers = await client.futopt.intraday.tickers_async(type="FUTURE")
    ///     ```
    #[pyo3(signature = (r#type, *, exchange=None, after_hours=None, contract_type=None, is_spread=None, product=None, **_extra))]
    pub fn tickers_async<'py>(
        &self,
        py: Python<'py>,
        r#type: String,
        exchange: Option<String>,
        after_hours: Option<BoolParam>,
        contract_type: Option<String>,
        is_spread: Option<BoolParam>,product: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::tickers_request(r#type, exchange, after_hours, contract_type, is_spread, product, &_extra)?;
        call_async(py, "FutOptIntradayClient.tickers_async", &self.inner, request, types::json_value_to_py)
    }

    /// Get available FutOpt products list
    ///
    /// Args:
    ///     type: Contract type ("FUTURE" or "OPTION")
    ///     contract_type: Contract type code ("I", "R", "B", "C", "S", "E")
    ///     product: Only contracts of this product (e.g. "TXF")
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Response envelope with the product info dicts in `data`
    ///
    /// Example:
    ///     ```python
    ///     products = await client.futopt.intraday.products_async(type="FUTURE")
    ///     ```
    #[pyo3(signature = (r#type, *, contract_type=None, exchange=None, after_hours=None, status=None, **_extra))]
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    pub fn products_async<'py>(
        &self,
        py: Python<'py>,
        r#type: String,
        contract_type: Option<String>,exchange: Option<String>, after_hours: Option<BoolParam>, status: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::products_request(r#type, contract_type, exchange, after_hours, status, &_extra)?;
        call_async(py, "FutOptIntradayClient.products_async", &self.inner, request, types::json_value_to_py)
    }

    /// Sync sibling of `quote()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, *, after_hours=None, **_extra))]
    pub fn quote(&self, py: Python<'_>, symbol: String, after_hours: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = after_hours_request("futopt.intraday.quote", symbol, after_hours, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Sync sibling of `tickers()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (r#type, *, exchange=None, after_hours=None, contract_type=None, is_spread=None, product=None, **_extra))]
    pub fn tickers(
        &self,
        py: Python<'_>,
        r#type: String,
        exchange: Option<String>,
        after_hours: Option<BoolParam>,
        contract_type: Option<String>,
        is_spread: Option<BoolParam>,product: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<PyAny>> {
        let request = Self::tickers_request(r#type, exchange, after_hours, contract_type, is_spread, product, &_extra)??;
        call(py, &self.inner, request, types::json_value_to_py)
    }

    /// Sync sibling of `products()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (r#type, *, contract_type=None, exchange=None, after_hours=None, status=None, **_extra))]
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    pub fn products(
        &self,
        py: Python<'_>,
        r#type: String,
        contract_type: Option<String>,exchange: Option<String>, after_hours: Option<BoolParam>, status: Option<String>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<PyAny>> {
        let request = Self::products_request(r#type, contract_type, exchange, after_hours, status, &_extra)??;
        call(py, &self.inner, request, types::json_value_to_py)
    }

    // ============================================================
    // Methods B4 — drop-in parity with fugle-marketdata 2.4.1
    //
    // Official 2.4.1 exposes: futopt.intraday.{ticker, candles, trades, volumes}
    // via **params. We expose typed sync + async pairs; the **kwargs
    // forwarding layer (B2) will sit on top in a later commit.
    // ============================================================

    /// Get intraday ticker for a FutOpt contract
    #[pyo3(signature = (symbol, *, after_hours=None, **_extra))]
    pub fn ticker_async<'py>(
        &self,
        py: Python<'py>,
        symbol: String,
        after_hours: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = after_hours_request("futopt.intraday.ticker", symbol, after_hours, &_extra)?;
        call_async(py, "FutOptIntradayClient.ticker_async", &self.inner, Ok(request), types::json_value_to_py)
    }

    /// Sync sibling of `ticker()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, *, after_hours=None, **_extra))]
    pub fn ticker(
        &self,
        py: Python<'_>,
        symbol: String,
        after_hours: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<PyAny>> {
        let request = after_hours_request("futopt.intraday.ticker", symbol, after_hours, &_extra)?;
        call(py, &self.inner, request, types::json_value_to_py)
    }

    /// Get intraday candles for a FutOpt contract
    #[pyo3(signature = (symbol, *, timeframe=None, after_hours=None, **_extra))]
    pub fn candles_async<'py>(
        &self,
        py: Python<'py>,
        symbol: String,
        timeframe: Option<String>,
        after_hours: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::candles_request(symbol, timeframe, after_hours, &_extra)?;
        call_async(py, "FutOptIntradayClient.candles_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `candles()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, *, timeframe=None, after_hours=None, **_extra))]
    pub fn candles(
        &self,
        py: Python<'_>,
        symbol: String,
        timeframe: Option<String>,
        after_hours: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = Self::candles_request(symbol, timeframe, after_hours, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Get intraday trades for a FutOpt contract
    #[pyo3(signature = (symbol, *, after_hours=None, offset=None, limit=None, is_trial=None, **_extra))]
    pub fn trades_async<'py>(
        &self,
        py: Python<'py>,
        symbol: String,
        after_hours: Option<BoolParam>,
        offset: Option<u32>,
        limit: Option<u32>,
        is_trial: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::trades_request(symbol, after_hours, offset, limit, is_trial, &_extra)?;
        call_async(py, "FutOptIntradayClient.trades_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `trades()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, *, after_hours=None, offset=None, limit=None, is_trial=None, **_extra))]
    pub fn trades(
        &self,
        py: Python<'_>,
        symbol: String,
        after_hours: Option<BoolParam>,
        offset: Option<u32>,
        limit: Option<u32>,
        is_trial: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = Self::trades_request(symbol, after_hours, offset, limit, is_trial, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Get intraday volumes for a FutOpt contract
    #[pyo3(signature = (symbol, *, after_hours=None, **_extra))]
    pub fn volumes_async<'py>(
        &self,
        py: Python<'py>,
        symbol: String,
        after_hours: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = after_hours_request("futopt.intraday.volumes", symbol, after_hours, &_extra)?;
        call_async(py, "FutOptIntradayClient.volumes_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `volumes()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol, *, after_hours=None, **_extra))]
    pub fn volumes(
        &self,
        py: Python<'_>,
        symbol: String,
        after_hours: Option<BoolParam>, _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = after_hours_request("futopt.intraday.volumes", symbol, after_hours, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }
}

/// Check `type` and `contract_type` of the futopt lists, and give them as the
/// API spells them. Nothing else in the REST methods checks a value.
fn futopt_list_values(
    typ: &str,
    contract_type: Option<String>,
) -> PyResult<(&'static str, Option<&'static str>)> {
    let typ = parse_futopt_type(typ).ok_or_else(|| {
        pyo3::exceptions::PyValueError::new_err(format!(
            "type must be 'FUTURE' or 'OPTION', got '{}'",
            typ.to_ascii_uppercase()
        ))
    })?;
    let contract_type = contract_type
        .map(|value| {
            parse_contract_type(&value).ok_or_else(|| {
                pyo3::exceptions::PyValueError::new_err(format!(
                    "contract_type must be one of I/R/B/C/S/E, got '{}'",
                    value.to_ascii_uppercase()
                ))
            })
        })
        .transpose()?;
    Ok((typ.as_str(), contract_type.map(|c| c.as_code())))
}

/// FutOpt historical data endpoints client
///
/// Access via `client.futopt.historical`
#[pyclass]
pub struct FutOptHistoricalClient {
    inner: marketdata_core::RestClient,
}

impl FutOptHistoricalClient {
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    fn candles_request(
        symbol: Option<String>,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        after_hours: Option<BoolParam>,
        contract_month: Option<String>,
        fields: Option<String>,
        sort: Option<String>,
        strike_price: Option<f64>,
        call_put: Option<String>,
        extra: &Extra<'_>,
    ) -> PyResult<Request> {
        let mut kw = Kwargs::parse("futopt.historical.candles", extra)?;
        let symbol = kw.take_path(symbol)?;
        let from = kw.take_date("from", from_date)?;
        let to = kw.take_date("to", to_date)?;
        let timeframe = kw.take_string("timeframe", timeframe)?;
        let after_hours = kw.take_flag("after_hours", after_hours)?;
        let contract_month = kw.take_string("contract_month", contract_month)?;
        let fields = kw.take_string("fields", fields)?;
        let sort = kw.take_string("sort", sort)?;
        let strike_price = kw.take("strike_price", strike_price)?;
        let call_put = kw.take_string("call_put", call_put)?;
        Ok(kw
            .finish()?
            .path_param(symbol)
            .field("from", from)
            .field("to", to)
            .field("contract_month", contract_month)
            .field("fields", fields)
            .field("timeframe", timeframe)
            .field("sort", sort)
            .field("strike_price", strike_price)
            .field("call_put", call_put)
            .field("after_hours", after_hours))
    }

    fn daily_request(
        product: Option<String>,
        date: Option<DateParam>,
        after_hours: Option<BoolParam>,
        contract_month: Option<String>,
        extra: &Extra<'_>,
    ) -> PyResult<Request> {
        reject_daily_range_kwargs(extra)?;
        let mut kw = Kwargs::parse("futopt.historical.daily", extra)?;
        let product = kw.take_path(product)?;
        let date = kw.take_date("date", date)?;
        let after_hours = kw.take_flag("after_hours", after_hours)?;
        let contract_month = kw.take_string("contract_month", contract_month)?;
        Ok(kw
            .finish()?
            .path_param(product)
            .field("date", date)
            .field("contract_month", contract_month)
            .field("after_hours", after_hours))
    }
}

#[pymethods]
impl FutOptHistoricalClient {
    /// Get historical candles for a FutOpt product
    ///
    /// Args:
    ///     symbol: Product code (e.g., "TXF"); a contract symbol returns 400.
    ///         2.x's `product=` keyword is accepted in its place
    ///     from_date: Start date (YYYY-MM-DD, or a datetime.date)
    ///     to_date: End date (YYYY-MM-DD, or a datetime.date)
    ///     timeframe: Timeframe ("D", "W", "M", "1", "5", "10", "15", "30", "60")
    ///     after_hours: Query the after-hours session (default: False)
    ///     contract_month: "YYYYMM", or a continuous contract: "1!" (server default), "2!", "3!"
    ///     fields: Comma-separated fields, e.g. "open,high,low,close,volume"
    ///     sort: "asc" or "desc"
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Historical candles data
    ///
    /// Example:
    ///     ```python
    ///     candles = await client.futopt.historical.candles_async(
    ///         "TXF",
    ///         contract_month="202609",
    ///         from_date="2026-09-01",
    ///         to_date="2026-09-15",
    ///         timeframe="D"
    ///     )
    ///     ```
    #[pyo3(signature = (symbol=None, *, from_date=None, to_date=None, timeframe=None, after_hours=None, contract_month=None, fields=None, sort=None, strike_price=None, call_put=None, **_extra))]
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    pub fn candles_async<'py>(
        &self,
        py: Python<'py>,
        symbol: Option<String>,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        after_hours: Option<BoolParam>,
        contract_month: Option<String>,
        fields: Option<String>,
        sort: Option<String>,
        strike_price: Option<f64>,
        call_put: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::candles_request(symbol, from_date, to_date, timeframe, after_hours, contract_month, fields, sort, strike_price, call_put, &_extra)?;
        call_async(py, "FutOptHistoricalClient.candles_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `candles()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (symbol=None, *, from_date=None, to_date=None, timeframe=None, after_hours=None, contract_month=None, fields=None, sort=None, strike_price=None, call_put=None, **_extra))]
    #[allow(clippy::too_many_arguments, reason = "mirrors the Python keyword signature")]
    pub fn candles(
        &self,
        py: Python<'_>,
        symbol: Option<String>,
        from_date: Option<DateParam>,
        to_date: Option<DateParam>,
        timeframe: Option<String>,
        after_hours: Option<BoolParam>,
        contract_month: Option<String>,
        fields: Option<String>,
        sort: Option<String>,
        strike_price: Option<f64>,
        call_put: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = Self::candles_request(symbol, from_date, to_date, timeframe, after_hours, contract_month, fields, sort, strike_price, call_put, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }

    /// Get one trading day's daily quotes for every contract of a FutOpt product
    ///
    /// Args:
    ///     product: Product code (e.g., "TXF", "TXO"); a contract symbol
    ///         returns 400. `symbol=` is accepted in its place
    ///     date: Trading date (YYYY-MM-DD, or a datetime.date); the server defaults to today
    ///     after_hours: Query the after-hours session (default: False)
    ///     contract_month: One month only: "YYYYMM", "YYYYMMWn" / "YYYYMMFn", a futures
    ///         spread "YYYYMM/YYYYMM", or (futures only) "1!" / "2!" / "3!"; unset
    ///         returns every contract month
    ///
    /// Returns:
    ///     Coroutine[Any, Any, dict]: Daily quotes, one row per listed contract
    ///
    /// Raises:
    ///     TypeError: If `from_date` / `to_date` are passed — the endpoint takes a single `date`
    ///
    /// Example:
    ///     ```python
    ///     daily = await client.futopt.historical.daily_async("TXF", date="2026-09-15")
    ///     ```
    #[pyo3(signature = (product=None, *, date=None, after_hours=None, contract_month=None, **_extra))]
    pub fn daily_async<'py>(
        &self,
        py: Python<'py>,
        product: Option<String>,
        date: Option<DateParam>,
        after_hours: Option<BoolParam>,
        contract_month: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Bound<'py, PyAny>> {
        let request = Self::daily_request(product, date, after_hours, contract_month, &_extra)?;
        call_async(py, "FutOptHistoricalClient.daily_async", &self.inner, Ok(request), types::value_to_dict)
    }

    /// Sync sibling of `daily()` for legacy fugle-marketdata callers.
    #[pyo3(signature = (product=None, *, date=None, after_hours=None, contract_month=None, **_extra))]
    pub fn daily(
        &self,
        py: Python<'_>,
        product: Option<String>,
        date: Option<DateParam>,
        after_hours: Option<BoolParam>,
        contract_month: Option<String>,
        _extra: Option<Bound<'_, pyo3::types::PyDict>>
    ) -> PyResult<Py<pyo3::types::PyDict>> {
        let request = Self::daily_request(product, date, after_hours, contract_month, &_extra)?;
        call(py, &self.inner, request, types::value_to_dict)
    }
}

/// `futopt.historical.daily` used to take a date range. The endpoint returns a
/// single trading day, so a range cannot be translated; the generic
/// unknown-keyword error would only say the key is unknown, so this one says
/// what to pass instead. Runs before the generic check.
fn reject_daily_range_kwargs(extra: &Option<Bound<'_, pyo3::types::PyDict>>) -> PyResult<()> {
    let Some(extra) = extra else { return Ok(()) };
    for key in ["from_date", "to_date", "from_", "from", "to"] {
        if extra.contains(key)? {
            return Err(pyo3::exceptions::PyTypeError::new_err(format!(
                "futopt.historical.daily() no longer accepts `{key}`: the endpoint returns a single \
                 trading day. Pass `date=\"YYYY-MM-DD\"` instead."
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_rest_client_creation_with_api_key() {
        Python::attach(|py| {
            let _client = RestClient::new(
                py,
                Some("test-key".to_string()),
                None,  // bearer_token
                None,  // sdk_token
                None,  // base_url
                None,  // tls_ca_file
                None,  // tls_root_cert_pem
                false, // tls_accept_invalid_certs
                None,  // request_timeout_ms
            ).unwrap();
        });
    }

    #[test]
    fn test_rest_client_with_bearer_token() {
        let _client = RestClient::with_bearer_token("test-token".to_string());
        // Client should be created without error
    }

    #[test]
    fn test_rest_client_with_sdk_token() {
        let _client = RestClient::with_sdk_token("test-sdk-token".to_string());
        // Client should be created without error
    }

    #[test]
    fn test_rest_client_no_auth_fails() {
        Python::attach(|py| {
            let result = RestClient::new(py, None, None, None, None, None, None, false, None);
            assert!(result.is_err());
        });
    }

    #[test]
    fn test_rest_client_multiple_auth_fails() {
        Python::attach(|py| {
            let result = RestClient::new(
                py,
                Some("key".to_string()),
                Some("token".to_string()),
                None,  // sdk_token
                None,  // base_url
                None,  // tls_ca_file
                None,  // tls_root_cert_pem
                false, // tls_accept_invalid_certs
                None,  // request_timeout_ms
            );
            assert!(result.is_err());
        });
    }
}
