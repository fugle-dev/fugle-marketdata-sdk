//! Python WebSocket client wrapper
//!
//! Provides Python-friendly interface to marketdata-core WebSocket streaming.
//! Supports callback-based event handling and iterator-based message consumption.
//!
//! # Example (Python)
//!
//! ```python
//! from fugle_marketdata import WebSocketClient
//!
//! # Create client with API key
//! ws = WebSocketClient("your-api-key")
//!
//! # Callback mode: ws.stock.on("message", handler)
//! def on_message(msg):
//!     print(f"Received: {msg}")
//!
//! ws.stock.on("message", on_message)
//! ws.stock.connect()
//! ws.stock.subscribe("trades", "2330")
//!
//! # Or iterator mode:
//! for msg in ws.stock.messages():
//!     print(msg)
//! ```

use marketdata_core::rest::fork_safe::PerProcess;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use pyo3::{PyTraverseError, PyVisit};
use std::convert::Infallible;
use std::mem::ManuallyDrop;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::Duration;

use marketdata_core::aio::admission::{Admission, Delivered};
use marketdata_core::aio::connect_slot::{
    self, Attempt, ConnectSlot, FailedConnect, GivenUp, Handshake, Phase, Settled, SlotOwner,
};

use crate::callback::CallbackRegistry;
use crate::errors;
use crate::client_runtime::{
    current_thread_runtime, IdleRuntime, RuntimeCell, RuntimeHold, RuntimeLease, RuntimeSlot,
    SharedRuntime, Stored,
};
use crate::exit_gate::{self, coroutine, coroutine_from, future_into_py, Held};
use crate::handoff::Handoff;
use crate::interruptible;

// ---------------------------------------------------------------------------
// Subscribe / unsubscribe parameter helpers
//
// Legacy fugle-marketdata-python's WebSocket client takes a single dict of
// arbitrary keys (`stock.subscribe({"channel": "trades", "symbol": "2330"})`).
// Our binding originally exposed only the positional shape; these helpers
// let the same methods accept dict OR string positional + kwargs without
// breaking either form.
// ---------------------------------------------------------------------------

/// The value given under a parameter's name or under its 2.x name (#415);
/// `TypeError` if both are.
fn either_name<T>(
    method: &str,
    name: &str,
    value: Option<T>,
    legacy_name: &str,
    legacy: Option<T>,
) -> PyResult<Option<T>> {
    if value.is_some() && legacy.is_some() {
        return Err(pyo3::exceptions::PyTypeError::new_err(format!(
            "{method}(): '{legacy_name}' and '{name}' are the same argument; give one"
        )));
    }
    Ok(value.or(legacy))
}

/// [`either_name`] for a required argument, with the error Python raises for
/// a missing one.
fn required_either_name<T>(
    method: &str,
    name: &str,
    value: Option<T>,
    legacy_name: &str,
    legacy: Option<T>,
) -> PyResult<T> {
    either_name(method, name, value, legacy_name, legacy)?.ok_or_else(|| {
        pyo3::exceptions::PyTypeError::new_err(format!(
            "{method}() missing 1 required positional argument: '{name}'"
        ))
    })
}

/// `symbols`, unless none is left after trimming (#521): core drops blank
/// ones, so the frame would name no symbol. `call` names the call in the
/// message.
fn refuse_all_blank(call: &str, symbols: Vec<String>) -> PyResult<Vec<String>> {
    if symbols.iter().all(|s| s.trim().is_empty()) {
        return Err(pyo3::exceptions::PyValueError::new_err(format!(
            "{call}: at least one symbol is required"
        )));
    }
    Ok(symbols)
}

/// Resolve `(symbol, symbols)` kwargs into a non-empty `Vec<String>`. `call`
/// names the method in error messages.
fn resolve_symbol_args(
    call: &str,
    symbol: Option<&str>,
    symbols: Option<Vec<String>>,
) -> PyResult<Vec<String>> {
    match (symbol, symbols) {
        (Some(s), None) => refuse_all_blank(&format!("{call}()"), vec![s.to_string()]),
        (None, Some(list)) if !list.is_empty() => refuse_all_blank(&format!("{call}()"), list),
        (None, Some(_)) => Err(pyo3::exceptions::PyValueError::new_err(format!(
            "{call}(symbols=[]) is empty - provide at least one symbol"
        ))),
        (Some(_), Some(_)) => Err(pyo3::exceptions::PyValueError::new_err(format!(
            "{call}() accepts either `symbol` or `symbols`, not both"
        ))),
        (None, None) => Err(pyo3::exceptions::PyValueError::new_err(format!(
            "{call}() requires either `symbol` or `symbols`"
        ))),
    }
}

/// The session modifier of a product: its dict key, its kwarg name, and the
/// server's spelling, which the dict also takes (#294).
#[derive(Clone, Copy)]
struct Modifier {
    key: &'static str,
    kwarg: &'static str,
    wire: &'static str,
    product: marketdata_core::websocket::StreamProduct,
}

impl Modifier {
    /// Every dict spelling, the documented one first.
    fn spellings(&self) -> Vec<&'static str> {
        let mut all = vec![self.key, self.kwarg];
        if !all.contains(&self.wire) {
            all.push(self.wire);
        }
        all
    }
}

/// Stock: odd lot. The dict takes `oddLot`, `odd_lot` and the server's
/// `intradayOddLot` (the Node and 1.x spelling).
const ODD_LOT: Modifier = Modifier {
    key: "oddLot",
    kwarg: "odd_lot",
    wire: "intradayOddLot",
    product: marketdata_core::websocket::StreamProduct::Stock,
};
/// FutOpt: after hours.
const AFTER_HOURS: Modifier = Modifier {
    key: "afterHours",
    kwarg: "after_hours",
    wire: "afterHours",
    product: marketdata_core::websocket::StreamProduct::FutOpt,
};

/// `d` without its `None` values: a key set to `None` counts as not given,
/// as `odd_lot=None` does and as `null` does in Node (#294).
/// A non-string key is refused first, whatever its value. `call` names the
/// method.
fn without_none<'py>(call: &str, d: &Bound<'py, PyDict>) -> PyResult<Bound<'py, PyDict>> {
    let given = PyDict::new(d.py());
    for (key, value) in d.iter() {
        if key.extract::<String>().is_err() {
            return Err(pyo3::exceptions::PyTypeError::new_err(format!("{call}(dict): keys must be strings")));
        }
        if !value.is_none() {
            given.set_item(key, value)?;
        }
    }
    Ok(given)
}

/// Refuse a dict key outside `accepted` (#294): the keys used to be read and
/// the rest dropped, so a FutOpt `afterHours` on the stock client subscribed
/// board-lot data. `call` names the method.
fn check_dict_keys(
    call: &str,
    d: &Bound<'_, PyDict>,
    accepted: &[&str],
    product: marketdata_core::websocket::StreamProduct,
) -> PyResult<()> {
    for key in d.keys() {
        let key: String = key.extract().map_err(|_| {
            pyo3::exceptions::PyTypeError::new_err(format!("{call}(dict): keys must be strings"))
        })?;
        if !accepted.contains(&key.as_str()) {
            return Err(pyo3::exceptions::PyTypeError::new_err(format!(
                "{call}(dict): {}",
                marketdata_core::websocket::subscribe_keys::unknown_key(product, &key, accepted)
            )));
        }
    }
    Ok(())
}

/// The modifier flag of a subscribe-shaped dict, under any one of its
/// spellings; `None` if absent.
fn dict_modifier(call: &str, d: &Bound<'_, PyDict>, modifier: Modifier) -> PyResult<Option<bool>> {
    let mut found: Option<(&str, bool)> = None;
    for key in modifier.spellings() {
        let Some(value) = d.get_item(key)? else { continue };
        if let Some((earlier, _)) = found {
            return Err(pyo3::exceptions::PyTypeError::new_err(format!(
                "{call}(dict): '{key}' and '{earlier}' are the same option; give one"
            )));
        }
        let flag = value.extract::<bool>().map_err(|_| {
            pyo3::exceptions::PyTypeError::new_err(format!(
                "{call}(dict): '{key}' must be a boolean, got {}",
                value.get_type().name().map(|n| n.to_string()).unwrap_or_else(|_| "?".into())
            ))
        })?;
        found = Some((key, flag));
    }
    Ok(found.map(|(_, flag)| flag))
}

/// Extract `(channel, symbols, modifier)` from a subscribe-shaped dict.
/// `call` names the method in error messages.
fn extract_subscribe_dict(
    call: &str,
    d: &Bound<'_, PyDict>,
    modifier: Modifier,
) -> PyResult<(String, Vec<String>, bool)> {
    let accepted: Vec<&str> = marketdata_core::websocket::subscribe_keys::SUBSCRIBE_KEYS
        .iter()
        .copied()
        .chain(modifier.spellings())
        .collect();
    check_dict_keys(call, d, &accepted, modifier.product)?;

    let channel = d
        .get_item("channel")?
        .ok_or_else(|| {
            pyo3::exceptions::PyValueError::new_err(format!("{call}(dict): missing 'channel'"))
        })?
        .extract::<String>()?;

    let symbols: Vec<String> = match (d.get_item("symbol")?, d.get_item("symbols")?) {
        (Some(s), None) => vec![s.extract::<String>()?],
        (None, Some(list)) => {
            let v: Vec<String> = list.extract()?;
            if v.is_empty() {
                return Err(pyo3::exceptions::PyValueError::new_err(format!(
                    "{call}(dict): 'symbols' is empty"
                )));
            }
            v
        }
        (Some(_), Some(_)) => {
            return Err(pyo3::exceptions::PyValueError::new_err(format!(
                "{call}(dict): provide either 'symbol' or 'symbols', not both"
            )));
        }
        (None, None) => {
            return Err(pyo3::exceptions::PyValueError::new_err(format!(
                "{call}(dict): missing 'symbol' or 'symbols'"
            )));
        }
    };
    let symbols = refuse_all_blank(&format!("{call}(dict)"), symbols)?;

    let flag = dict_modifier(call, d, modifier)?.unwrap_or(false);

    Ok((channel, symbols, flag))
}

/// Extract a list of subscription IDs from an unsubscribe dict.
/// Accepts `{"id": "..."}` or `{"ids": [...]}`.
fn extract_unsubscribe_dict(method: &str, d: &Bound<'_, PyDict>) -> PyResult<Vec<String>> {
    // Without `channel` the dict names server ids and takes nothing else.
    for key in d.keys() {
        let key: String = key.extract().map_err(|_| {
            pyo3::exceptions::PyTypeError::new_err(format!("{method}(dict): keys must be strings"))
        })?;
        if !marketdata_core::websocket::subscribe_keys::ID_KEYS.contains(&key.as_str()) {
            return Err(pyo3::exceptions::PyTypeError::new_err(format!(
                "{method}(dict): {}",
                marketdata_core::websocket::subscribe_keys::unknown_id_key(&key)
            )));
        }
    }
    match (d.get_item("id")?, d.get_item("ids")?) {
        (Some(s), None) => Ok(vec![s.extract::<String>()?]),
        (None, Some(list)) => {
            let v: Vec<String> = list.extract()?;
            if v.is_empty() {
                return Err(pyo3::exceptions::PyValueError::new_err(format!(
                    "{method}(dict): 'ids' is empty",
                )));
            }
            Ok(v)
        }
        (Some(_), Some(_)) => Err(pyo3::exceptions::PyValueError::new_err(format!(
            "{method}(dict): provide either 'id' or 'ids', not both",
        ))),
        (None, None) => Err(pyo3::exceptions::PyValueError::new_err(format!(
            "{method}(dict): missing 'id' or 'ids'",
        ))),
    }
}

/// Resolve `(subscription_id, ids)` kwargs into a non-empty `Vec<String>`.
fn resolve_unsubscribe_args(
    method: &str,
    subscription_id: Option<&str>,
    ids: Option<Vec<String>>,
) -> PyResult<Vec<String>> {
    match (subscription_id, ids) {
        (Some(id), None) => Ok(vec![id.to_string()]),
        (None, Some(list)) if !list.is_empty() => Ok(list),
        (None, Some(_)) => Err(pyo3::exceptions::PyValueError::new_err(format!(
            "{method}(ids=[]) is empty - provide at least one id",
        ))),
        (Some(_), Some(_)) => Err(pyo3::exceptions::PyValueError::new_err(format!(
            "{method}() accepts either `subscription_id` or `ids`, not both",
        ))),
        (None, None) => Err(pyo3::exceptions::PyValueError::new_err(format!(
            "{method}() requires either `subscription_id` or `ids`",
        ))),
    }
}

/// What `unsubscribe()` names.
enum UnsubscribeTarget {
    /// Server ids from the `subscribed` message.
    Ids(Vec<String>),
    /// The arguments given to `subscribe()`: channel, symbols, modifier.
    Channel(String, Vec<String>, bool),
}

impl UnsubscribeTarget {
    /// The ids to send for a stock connection; 1005 for an unknown channel.
    fn stock_ids(self) -> PyResult<Vec<String>> {
        match self {
            Self::Ids(ids) => Ok(ids),
            Self::Channel(channel, symbols, odd_lot) => {
                let ch = channel.parse::<marketdata_core::Channel>().map_err(errors::to_py_err)?;
                Ok(marketdata_core::StockSubscription::new(ch, symbols).with_odd_lot(odd_lot).keys())
            }
        }
    }

    /// [`Self::stock_ids`] for futopt.
    fn futopt_ids(self) -> PyResult<Vec<String>> {
        match self {
            Self::Ids(ids) => Ok(ids),
            Self::Channel(channel, symbols, after_hours) => {
                let ch =
                    channel.parse::<marketdata_core::FutOptChannel>().map_err(errors::to_py_err)?;
                Ok(marketdata_core::FutOptSubscription::new(ch, symbols)
                    .with_after_hours(after_hours)
                    .keys())
            }
        }
    }
}

/// The `unsubscribe()` arguments other than the server id forms.
struct ChannelArgs<'a> {
    channel: Option<String>,
    symbol: Option<&'a str>,
    symbols: Option<Vec<String>>,
    modifier: Option<bool>,
}

/// Resolve every `unsubscribe()` / `unsubscribe_async()` shape: a server id
/// (positional), `ids=`, `{"id"}` / `{"ids"}`, a subscribe-shaped dict, or
/// `channel=` with `symbol=` / `symbols=` and the modifier kwarg. Naming a
/// channel together with an id is 1005 `INVALID_PARAMETER`. `method` names the
/// caller in the other errors.
fn resolve_unsubscribe_target(
    method: &str,
    subscription_id: Option<&Bound<'_, PyAny>>,
    ids: Option<Vec<String>>,
    args: ChannelArgs<'_>,
    modifier: Modifier,
) -> PyResult<UnsubscribeTarget> {
    let channel_with_id = || {
        errors::to_py_err(marketdata_core::MarketDataError::invalid_parameter(
            "channel",
            "cannot be combined with 'id' or 'ids'",
        ))
    };

    if let Some(channel) = args.channel {
        if subscription_id.is_some() || ids.is_some() {
            return Err(channel_with_id());
        }
        let symbols = resolve_symbol_args(method, args.symbol, args.symbols)?;
        return Ok(UnsubscribeTarget::Channel(
            channel,
            symbols,
            args.modifier.unwrap_or(false),
        ));
    }
    if args.symbol.is_some() || args.symbols.is_some() || args.modifier.is_some() {
        return Err(pyo3::exceptions::PyValueError::new_err(format!(
            "{method}(): `symbol`, `symbols` and `{}` require `channel`",
            modifier.kwarg
        )));
    }

    let Some(arg) = subscription_id else {
        return resolve_unsubscribe_args(method, None, ids).map(UnsubscribeTarget::Ids);
    };
    if let Ok(d) = arg.cast::<PyDict>() {
        let d = &without_none(method, d)?;
        // The dict is the whole call, as in the 1.x `unsubscribe(params)`.
        if ids.is_some() {
            return Err(pyo3::exceptions::PyTypeError::new_err(format!(
                "{method}(): pass either a dict or ids=, not both",
            )));
        }
        if d.contains("channel")? {
            if d.contains("id")? || d.contains("ids")? {
                return Err(channel_with_id());
            }
            let (channel, symbols, flag) = extract_subscribe_dict(method, d, modifier)?;
            return Ok(UnsubscribeTarget::Channel(channel, symbols, flag));
        }
        extract_unsubscribe_dict(method, d).map(UnsubscribeTarget::Ids)
    } else if let Ok(s) = arg.extract::<String>() {
        resolve_unsubscribe_args(method, Some(s.as_str()), ids).map(UnsubscribeTarget::Ids)
    } else {
        Err(pyo3::exceptions::PyTypeError::new_err(format!(
            "{method}() first argument must be a dict or subscription id string",
        )))
    }
}

/// Auto-reconnect configuration
///
/// Controls automatic reconnection behavior when connection is lost.
///
/// # Example (Python)
///
/// ```python
/// from fugle_marketdata import ReconnectConfig
///
/// config = ReconnectConfig(
///     enabled=True,
///     max_attempts=10,
///     initial_delay_ms=1000,
///     max_delay_ms=30000
/// )
/// ```
#[pyclass(from_py_object)]
#[derive(Clone)]
pub struct ReconnectConfig {
    /// Whether auto-reconnect is enabled
    #[pyo3(get)]
    pub enabled: bool,
    /// Maximum number of reconnection attempts; 0 means unlimited
    #[pyo3(get)]
    pub max_attempts: u32,
    /// Initial delay in milliseconds for exponential backoff
    #[pyo3(get)]
    pub initial_delay_ms: u64,
    /// Maximum delay in milliseconds (caps exponential backoff)
    #[pyo3(get)]
    pub max_delay_ms: u64,
}

#[pymethods]
impl ReconnectConfig {
    /// Create a new reconnect configuration
    ///
    /// Args:
    ///     enabled: Whether auto-reconnect is enabled (default: True)
    ///     max_attempts: Maximum reconnection attempts; 0 means unlimited
    ///         (default: 0, so the client keeps retrying at most max_delay_ms apart)
    ///     initial_delay_ms: Initial delay for exponential backoff (default: 1000ms, min: 100ms)
    ///     max_delay_ms: Maximum delay cap (default: 60000ms = 60s)
    ///
    /// Raises:
    ///     ConfigError: code 1004 if initial_delay_ms < 100 or
    ///         max_delay_ms < initial_delay_ms
    #[new]
    #[pyo3(signature = (
        *,
        enabled=true,
        max_attempts=marketdata_core::DEFAULT_MAX_ATTEMPTS,
        initial_delay_ms=marketdata_core::DEFAULT_INITIAL_DELAY_MS,
        max_delay_ms=marketdata_core::DEFAULT_MAX_DELAY_MS
    ))]
    pub fn new(
        enabled: bool,
        max_attempts: u32,
        initial_delay_ms: u64,
        max_delay_ms: u64,
    ) -> PyResult<Self> {
        // Validate using core's validation logic (fail fast)
        let _ = marketdata_core::ReconnectionConfig::new(
            max_attempts,
            Duration::from_millis(initial_delay_ms),
            Duration::from_millis(max_delay_ms),
        )
        .map_err(errors::to_py_err)?;

        Ok(Self {
            enabled,
            max_attempts,
            initial_delay_ms,
            max_delay_ms,
        })
    }

    /// Create a default reconnect configuration (enabled, unlimited attempts)
    #[staticmethod]
    pub fn default_config() -> Self {
        Self::default()
    }

    /// Create a disabled reconnect configuration
    #[staticmethod]
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            ..Self::default()
        }
    }
}

impl ReconnectConfig {
    /// Convert to core ReconnectionConfig
    ///
    /// This should not fail since validation already happened in __new__
    pub fn to_core(&self) -> marketdata_core::ReconnectionConfig {
        let mut cfg = marketdata_core::ReconnectionConfig::new(
            self.max_attempts,
            Duration::from_millis(self.initial_delay_ms),
            Duration::from_millis(self.max_delay_ms),
        )
        .expect("Config already validated in constructor");
        // Honor the Python-level `enabled` flag. Without this, the binding
        // silently ignored `ReconnectConfig(enabled=False)`. Pre-0.4 the core
        // default was `enabled: false` so the bug was masked; in 0.4 the core
        // default flipped to `true`, making the leak observable.
        cfg.enabled = self.enabled;
        cfg
    }
}

impl Default for ReconnectConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            max_attempts: marketdata_core::DEFAULT_MAX_ATTEMPTS,
            initial_delay_ms: marketdata_core::DEFAULT_INITIAL_DELAY_MS,
            max_delay_ms: marketdata_core::DEFAULT_MAX_DELAY_MS,
        }
    }
}

/// Health check configuration for WebSocket connections
///
/// Configures liveness detection: the connection is declared dead when no
/// inbound frame arrives within `heartbeat_timeout_ms`. Enabled by default.
/// With `probe_enabled`, a silent connection is asked with a ping first (see
/// `HealthCheckConfig.__init__`).
///
/// # Example (Python)
///
/// ```python
/// from fugle_marketdata import HealthCheckConfig, WebSocketClient
///
/// # Longer timeout
/// health_check = HealthCheckConfig(heartbeat_timeout_ms=60000)
///
/// ws = WebSocketClient(
///     api_key="your-key",
///     health_check=health_check
/// )
/// ```
#[pyclass(from_py_object)]
#[derive(Clone)]
pub struct HealthCheckConfig {
    /// Whether liveness detection is active (default: True in 3.0)
    #[pyo3(get)]
    pub enabled: bool,
    /// Maximum allowed gap between inbound frames before declaring the
    /// connection dead, in milliseconds. Default 35 000. Does not apply
    /// when `probe_enabled` is true.
    #[pyo3(get)]
    pub heartbeat_timeout_ms: u64,
    /// Confirm a silent connection with a ping before declaring it dead
    /// (default: False).
    #[pyo3(get)]
    pub probe_enabled: bool,
    /// Silence before the probe, in milliseconds. Default 30 000.
    #[pyo3(get)]
    pub idle_probe_after_ms: u64,
    /// Wait for any inbound frame after the probe, in milliseconds.
    /// Default 5 000.
    #[pyo3(get)]
    pub probe_timeout_ms: u64,
}

#[pymethods]
impl HealthCheckConfig {
    /// Create a new health check configuration.
    ///
    /// Args:
    ///     enabled: Whether liveness detection is active (default: True).
    ///     heartbeat_timeout_ms: Max gap between inbound frames before
    ///         the connection is declared dead. Default 35 000 ms (Fugle
    ///         server's 30 s heartbeat + 5 s buffer). Floor is 5 000 ms;
    ///         values below the live server's heartbeat period (30 s)
    ///         will cause repeated false disconnects. **Does not apply
    ///         when `probe_enabled` is True.**
    ///     probe_enabled: Confirm a silent connection with a ping before
    ///         declaring it dead (default: False). After
    ///         `idle_probe_after_ms` of silence one ping is sent; if nothing
    ///         arrives within `probe_timeout_ms` the connection is declared
    ///         dead. With the defaults detection stays at 35 s and no ping
    ///         is sent while the server's heartbeat is on time. Does not
    ///         detect a connection whose writes no longer reach the server
    ///         while the server still sends.
    ///     idle_probe_after_ms: Silence before the probe. Default 30 000 ms
    ///         (the server's heartbeat period); floor 5 000 ms. Below 30 000
    ///         a ping is sent in every gap between heartbeats while no data
    ///         flows.
    ///     probe_timeout_ms: Wait for any inbound frame after the probe.
    ///         Default 5 000 ms; floor 1 000 ms.
    ///     ping_interval, max_missed_pongs: the 2.x fields. They do not
    ///         exist in 3.0: a value other than None is ignored, with a
    ///         `FugleHealthCheckWarning` (#304). They are the 2nd and 3rd
    ///         positional parameters, as in 2.x.
    ///
    /// Raises:
    ///     ConfigError: code 1004 if `heartbeat_timeout_ms` < 5 000,
    ///         `idle_probe_after_ms` < 5 000 or `probe_timeout_ms` < 1 000.
    ///
    /// Example:
    ///     ```python
    ///     # Default (enabled, 35s timeout)
    ///     config = HealthCheckConfig()
    ///
    ///     # Tighter detection (only safe once server side supports
    ///     # negotiated heartbeat interval)
    ///     config = HealthCheckConfig(heartbeat_timeout_ms=10000)
    ///
    ///     # Opt out of liveness detection
    ///     config = HealthCheckConfig(enabled=False)
    ///
    ///     # Confirm with a ping before disconnecting; know within 10 s
    ///     config = HealthCheckConfig(probe_enabled=True,
    ///                                idle_probe_after_ms=5000,
    ///                                probe_timeout_ms=5000)
    ///     ```
    #[new]
    #[pyo3(signature = (
        enabled=true,
        ping_interval=None,
        max_missed_pongs=None,
        *,
        heartbeat_timeout_ms=marketdata_core::DEFAULT_HEARTBEAT_TIMEOUT_MS,
        probe_enabled=false,
        idle_probe_after_ms=marketdata_core::DEFAULT_IDLE_PROBE_AFTER_MS,
        probe_timeout_ms=marketdata_core::DEFAULT_PROBE_TIMEOUT_MS,
    ))]
    pub fn new(
        py: Python<'_>,
        enabled: bool,
        ping_interval: Option<&Bound<'_, PyAny>>,
        max_missed_pongs: Option<&Bound<'_, PyAny>>,
        heartbeat_timeout_ms: u64,
        probe_enabled: bool,
        idle_probe_after_ms: u64,
        probe_timeout_ms: u64,
    ) -> PyResult<Self> {
        let config = Self {
            enabled,
            heartbeat_timeout_ms,
            probe_enabled,
            idle_probe_after_ms,
            probe_timeout_ms,
        };
        // Validate via core even when disabled, for early feedback on bad input.
        config
            .try_to_core()
            .map_err(errors::to_py_err)?;
        let legacy: Vec<&str> = [("ping_interval", ping_interval), ("max_missed_pongs", max_missed_pongs)]
            .into_iter()
            .filter(|(_, value)| value.is_some_and(|value| !value.is_none()))
            .map(|(name, _)| name)
            .collect();
        errors::warn_legacy_health_check_fields(py, &legacy)?;
        Ok(config)
    }
}

impl HealthCheckConfig {
    /// Convert to core HealthCheckConfig
    ///
    /// This should not fail since validation already happened in __new__
    pub fn to_core(&self) -> marketdata_core::HealthCheckConfig {
        self.try_to_core().expect("Config already validated in constructor")
    }

    fn try_to_core(&self) -> Result<marketdata_core::HealthCheckConfig, marketdata_core::MarketDataError> {
        marketdata_core::HealthCheckConfig::from_parts(
            self.enabled,
            Some(Duration::from_millis(self.heartbeat_timeout_ms)),
            self.probe_enabled,
            Some(Duration::from_millis(self.idle_probe_after_ms)),
            Some(Duration::from_millis(self.probe_timeout_ms)),
        )
    }
}

impl Default for HealthCheckConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            heartbeat_timeout_ms: marketdata_core::DEFAULT_HEARTBEAT_TIMEOUT_MS,
            probe_enabled: false,
            idle_probe_after_ms: marketdata_core::DEFAULT_IDLE_PROBE_AFTER_MS,
            probe_timeout_ms: marketdata_core::DEFAULT_PROBE_TIMEOUT_MS,
        }
    }
}

/// The last disconnect of a stream client: who closed the connection and
/// whether a reconnect follows (#293). Read it from `last_disconnect`.
///
/// Attributes:
///     code: WebSocket close code, or None when the connection ended without
///         one (transport error, EOF, heartbeat timeout, or a server Close
///         frame without a code)
///     reason: Close reason (may be empty)
///     intent: "client" (your disconnect()), "server" (the server's Close
///         frame, any code) or "network" (transport error, EOF without a
///         Close frame, heartbeat timeout)
///     will_reconnect: True if a `reconnect` event follows (unless
///         disconnect() is called first); False if this connection is over
#[pyclass(frozen, eq, hash, get_all, skip_from_py_object)]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DisconnectInfo {
    code: Option<u16>,
    reason: String,
    intent: &'static str,
    will_reconnect: bool,
}

#[pymethods]
impl DisconnectInfo {
    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        let code = self.code.map_or_else(|| "None".to_string(), |code| code.to_string());
        let reason = pyo3::types::PyString::new(py, &self.reason).repr()?;
        let will_reconnect = if self.will_reconnect { "True" } else { "False" };
        Ok(format!(
            "DisconnectInfo(code={code}, reason={reason}, intent='{}', will_reconnect={will_reconnect})",
            self.intent
        ))
    }
}

/// The last `DisconnectInfo`, written by the stream reader before the
/// `disconnect` callbacks run, read by `last_disconnect` from any thread.
type LastDisconnect = Arc<Mutex<Option<DisconnectInfo>>>;

/// Python WebSocket client for Fugle market data streaming
///
/// # Example (Python)
///
/// ```python
/// from fugle_marketdata import WebSocketClient, ReconnectConfig, HealthCheckConfig
///
/// # Create client with API key
/// ws = WebSocketClient(api_key="your-api-key")
///
/// # With custom reconnect config
/// rc = ReconnectConfig(max_attempts=10)
/// ws = WebSocketClient(api_key="your-key", reconnect=rc)
///
/// # Access stock streaming
/// ws.stock.connect()
/// ws.stock.subscribe("trades", "2330")
/// ```
#[pyclass]
pub struct WebSocketClient {
    auth: marketdata_core::AuthRequest,
    base_url: Option<String>,
    stock_version: marketdata_core::websocket::StockVersion,
    futopt_version: marketdata_core::websocket::FutOptVersion,
    reconnect_config: ReconnectConfig,
    health_check_config: HealthCheckConfig,
    tls: marketdata_core::TlsConfig,
    message_queue: MessageQueueSettings,
    /// `auth_timeout_ms`, validated in the constructor (#199).
    auth_timeout: Duration,
    /// `ws.stock` / `ws.futopt`, built on first read and returned on every
    /// read after, as 2.x's factory did (#306): `ws.stock.on(...)` then
    /// `ws.stock.connect()` must reach the same client.
    /// A `std` cell, not `PyOnceLock`: `__traverse__` reads them without a
    /// `Python` token (#313).
    stock: OnceLock<Py<StockWebSocketClient>>,
    futopt: OnceLock<Py<FutOptWebSocketClient>>,
    /// What `ws.stock` / `ws.futopt` authenticate with, made here so
    /// `set_credentials()` reaches a product client not built yet (#322).
    stock_credentials: marketdata_core::CredentialsHandle,
    futopt_credentials: marketdata_core::CredentialsHandle,
}

#[pymethods]
impl WebSocketClient {
    /// Create a new WebSocket client with authentication
    ///
    /// Provide exactly one authentication method (empty or whitespace-only
    /// values count as not provided):
    ///   - api_key: Your Fugle API key
    ///   - bearer_token: Bearer token for authentication
    ///   - sdk_token: SDK token for authentication
    ///
    /// Optional configuration:
    ///   - base_url: Custom base URL for WebSocket endpoint
    ///   - reconnect: ReconnectConfig for auto-reconnection behavior
    ///   - health_check: HealthCheckConfig for connection monitoring
    ///   - message_overflow: "drop_newest" (default) keeps at most
    ///     `message_buffer` unread messages and drops new ones meanwhile,
    ///     reporting them through the `messages_dropped` callback;
    ///     "drop_oldest" drops the oldest unread message instead, so the
    ///     newest ones are kept; "unbounded" never drops, and memory grows
    ///     while you lag
    ///   - message_buffer: unread messages held (default 4096)
    ///   - message_max_age_ms: longest an unread message may wait, in
    ///     milliseconds. When the next message arrives, unread ones older
    ///     than this are dropped and reported through `messages_dropped`.
    ///     None (default) means no limit. Must be > 0.
    ///   - auth_timeout_ms: how long the auth handshake may take once the
    ///     WebSocket is open, in milliseconds (default 10000). Applies to
    ///     the first connect and to every reconnect; elapsing it fails the
    ///     attempt with TimeoutError (code 3001). Must be > 0.
    ///
    /// Returns:
    ///     A new WebSocketClient instance
    ///
    /// Raises:
    ///     ConfigError: code 1004 if zero or multiple auth methods provided,
    ///         or if auth_timeout_ms or message_max_age_ms is not greater
    ///         than 0
    ///     ValueError: an unknown message_overflow or a message_buffer below 1
    ///
    /// Example:
    ///     ```python
    ///     # Simple usage
    ///     ws = WebSocketClient(api_key="your-key")
    ///
    ///     # With custom reconnect
    ///     rc = ReconnectConfig(max_attempts=10)
    ///     ws = WebSocketClient(api_key="key", reconnect=rc)
    ///
    ///     # With a longer health check timeout
    ///     hc = HealthCheckConfig(heartbeat_timeout_ms=60000)
    ///     ws = WebSocketClient(api_key="key", health_check=hc)
    ///     ```
    #[new]
    #[pyo3(signature = (*, api_key=None, bearer_token=None, sdk_token=None, base_url=None, version=None, reconnect=None, health_check=None, tls_ca_file=None, tls_root_cert_pem=None, tls_accept_invalid_certs=false, message_overflow=None, message_buffer=None, auth_timeout_ms=None, message_max_age_ms=None))]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        py: Python<'_>,
        api_key: Option<String>,
        bearer_token: Option<String>,
        sdk_token: Option<String>,
        base_url: Option<String>,
        version: Option<&Bound<'_, PyAny>>,
        reconnect: Option<&Bound<'_, ReconnectConfig>>,
        health_check: Option<&Bound<'_, HealthCheckConfig>>,
        tls_ca_file: Option<String>,
        tls_root_cert_pem: Option<Vec<u8>>,
        tls_accept_invalid_certs: bool,
        message_overflow: Option<String>,
        message_buffer: Option<i64>,
        auth_timeout_ms: Option<i64>,
        message_max_age_ms: Option<i64>,
    ) -> PyResult<Self> {
        // Core requires exactly one non-blank credential (ConfigError, 1004)
        // and sends it in the auth frame field matching its kind (#91).
        let auth = marketdata_core::AuthRequest::from(
            marketdata_core::Auth::from_credentials(api_key, bearer_token, sdk_token)
                .map_err(crate::errors::to_py_err)?,
        );

        // Extract configs with defaults (clone from Bound to avoid lifetime issues)
        let reconnect_config = if let Some(cfg) = reconnect {
            cfg.borrow().clone()
        } else {
            ReconnectConfig::default()
        };

        let health_check_config = if let Some(cfg) = health_check {
            cfg.borrow().clone()
        } else {
            HealthCheckConfig::default()
        };

        let tls = crate::tls_kwargs::parse_tls_kwargs(
            py,
            tls_ca_file,
            tls_root_cert_pem,
            tls_accept_invalid_certs,
        )?;

        let (stock_version, futopt_version) = parse_ws_versions(version)?;
        let message_queue = MessageQueueSettings::parse(message_overflow.as_deref(), message_buffer, message_max_age_ms)?;
        // Core validates it (ConfigError, 1004): 0 or negative is refused.
        let auth_timeout = match auth_timeout_ms {
            None => marketdata_core::websocket::DEFAULT_AUTH_TIMEOUT,
            Some(ms) => marketdata_core::websocket::auth_timeout_from_millis(
                u64::try_from(ms).unwrap_or(0),
            )
            .map_err(crate::errors::to_py_err)?,
        };

        // Resolve both endpoints now so a bad `base_url` raises here rather
        // than from `.stock.connect()` much later. Matches the official SDK,
        // which rejects a versioned baseUrl at construction.
        for product in [WsProduct::Stock, WsProduct::FutOpt] {
            build_stream_config(
                &auth,
                base_url.as_deref(),
                product,
                stock_version,
                futopt_version,
            )
            .map_err(|e| pyo3::exceptions::PyTypeError::new_err(format!("{e}")))?;
        }

        let stock_credentials =
            marketdata_core::CredentialsHandle::new(auth.clone()).map_err(crate::errors::to_py_err)?;
        let futopt_credentials =
            marketdata_core::CredentialsHandle::new(auth.clone()).map_err(crate::errors::to_py_err)?;

        // Load the system root certificates here rather than in the first
        // `connect()`, which runs without the GIL, as `RestClient` does: no
        // `fork` falls inside this. A child forked in the middle of the load
        // hangs on macOS, in the Security framework (#424). An error here, a
        // root CA that does not parse, say, is still `connect()`'s to report.
        let _ = marketdata_core::tls::build_rustls_config(&tls);

        Ok(Self {
            base_url,
            stock_version,
            futopt_version,
            reconnect_config,
            health_check_config,
            tls,
            message_queue,
            auth_timeout,
            stock: OnceLock::new(),
            futopt: OnceLock::new(),
            stock_credentials,
            futopt_credentials,
            auth,
        })
    }

    /// Replace the credential both product clients authenticate with from
    /// their next connection attempt on: the next `connect()` or automatic
    /// reconnect. Any of the three kinds may replace any other. A connection
    /// already authenticated is not authenticated again.
    /// `ws.stock.set_credentials()` changes the stock client's alone.
    ///
    /// Call it before a token expires. Rejected credentials still end
    /// automatic reconnection; set a new credential, then `connect()`.
    ///
    /// Provide exactly one, as in the constructor (empty or whitespace-only
    /// values count as not provided):
    ///   - api_key: Your Fugle API key
    ///   - bearer_token: Bearer token for authentication
    ///   - sdk_token: SDK token for authentication
    ///
    /// Raises:
    ///     ConfigError: code 1004 if zero or multiple credentials are
    ///         provided; the current credential is then kept
    ///
    /// Example:
    ///     ```python
    ///     ws.set_credentials(sdk_token=new_token)
    ///     ```
    #[pyo3(signature = (*, api_key=None, bearer_token=None, sdk_token=None))]
    pub fn set_credentials(
        &self,
        api_key: Option<String>,
        bearer_token: Option<String>,
        sdk_token: Option<String>,
    ) -> PyResult<()> {
        let auth = marketdata_core::Auth::from_credentials(api_key, bearer_token, sdk_token)
            .map_err(crate::errors::to_py_err)?;
        for handle in [&self.stock_credentials, &self.futopt_credentials] {
            handle.set(auth.clone()).map_err(crate::errors::to_py_err)?;
        }
        Ok(())
    }

    /// Access stock market data WebSocket streaming
    ///
    /// Built on first access; every later access returns the same client.
    ///
    /// Returns:
    ///     StockWebSocketClient for stock streaming with inherited config
    #[getter]
    pub fn stock(&self, py: Python<'_>) -> PyResult<Py<StockWebSocketClient>> {
        if let Some(client) = self.stock.get() {
            return Ok(client.clone_ref(py));
        }
        // Built outside the cell rather than in `get_or_try_init`: `Py::new`
        // allocates, which can run the cyclic GC, and a finalizer that reads
        // `ws.stock` would then initialize the cell re-entrantly — which
        // `OnceLock` leaves unspecified (a deadlock or a panic). Racing
        // builders each make one; the first `set` wins and every caller
        // returns it.
        let client = Py::new(
            py,
            StockWebSocketClient::new(
                self.auth.clone(),
                self.base_url.clone(),
                self.stock_version,
                self.futopt_version,
                self.reconnect_config.clone(),
                self.health_check_config.clone(),
                self.tls.clone(),
                self.message_queue,
                self.auth_timeout,
                self.stock_credentials.clone(),
            ),
        )?;
        let _ = self.stock.set(client);
        Ok(self.stock.get().expect("set above").clone_ref(py))
    }

    /// Access futures and options WebSocket streaming
    ///
    /// Built on first access; every later access returns the same client.
    ///
    /// Returns:
    ///     FutOptWebSocketClient for FutOpt streaming with inherited config
    #[getter]
    pub fn futopt(&self, py: Python<'_>) -> PyResult<Py<FutOptWebSocketClient>> {
        if let Some(client) = self.futopt.get() {
            return Ok(client.clone_ref(py));
        }
        // Built outside the cell rather than in `get_or_try_init`: `Py::new`
        // allocates, which can run the cyclic GC, and a finalizer that reads
        // `ws.futopt` would then initialize the cell re-entrantly — which
        // `OnceLock` leaves unspecified (a deadlock or a panic). Racing
        // builders each make one; the first `set` wins and every caller
        // returns it.
        let client = Py::new(
            py,
            FutOptWebSocketClient::new(
                self.auth.clone(),
                self.base_url.clone(),
                self.stock_version,
                self.futopt_version,
                self.reconnect_config.clone(),
                self.health_check_config.clone(),
                self.tls.clone(),
                self.message_queue,
                self.auth_timeout,
                self.futopt_credentials.clone(),
            ),
        )?;
        let _ = self.futopt.set(client);
        Ok(self.futopt.get().expect("set above").clone_ref(py))
    }

    // A callback closing over this client makes a cycle through `ws.stock`
    // or `ws.futopt`; the GC collects it once it sees these (#313).

    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        visit.call(self.stock.get())?;
        visit.call(self.futopt.get())
    }

    fn __clear__(&mut self) {
        self.stock.take();
        self.futopt.take();
    }
}

/// Resolve the `version` kwarg into the two per-product enums.
///
/// The official SDK takes a per-product mapping (`{'futopt': 'v1.1'}`) and
/// validates it at runtime. Core models the same thing as one enum per product
/// so an unsupported pairing cannot be built at all — but a Python caller
/// hands us untyped strings, so the validation has to happen here, with the
/// same error text the official SDK raises.
/// `message_overflow` / `message_buffer` of a `WebSocketClient` (#46).
#[derive(Clone, Copy)]
struct MessageQueueSettings {
    overflow: marketdata_core::MessageOverflow,
    buffer: usize,
    max_age: Option<Duration>,
}

impl MessageQueueSettings {
    fn parse(overflow: Option<&str>, buffer: Option<i64>, max_age_ms: Option<i64>) -> PyResult<Self> {
        let overflow = match overflow {
            None | Some("drop_newest") => marketdata_core::MessageOverflow::DropNewest,
            Some("drop_oldest") => marketdata_core::MessageOverflow::DropOldest,
            Some("unbounded") => marketdata_core::MessageOverflow::Unbounded,
            Some(other) => {
                return Err(pyo3::exceptions::PyValueError::new_err(format!(
                    "message_overflow must be \"drop_newest\", \"drop_oldest\" or \"unbounded\", got {other:?}"
                )))
            }
        };
        let buffer = match buffer {
            None => marketdata_core::websocket::DEFAULT_MESSAGE_BUFFER,
            Some(n) if n > 0 => usize::try_from(n).map_err(|_| {
                pyo3::exceptions::PyValueError::new_err(format!("message_buffer is too large: {n}"))
            })?,
            Some(n) => {
                return Err(pyo3::exceptions::PyValueError::new_err(format!(
                    "message_buffer must be a positive integer, got {n}"
                )))
            }
        };
        let max_age = match max_age_ms {
            None => None,
            Some(ms) if ms > 0 => Some(Duration::from_millis(ms as u64)),
            Some(ms) => {
                // Same path as auth_timeout_ms: ConfigError, code 1004.
                return Err(crate::errors::to_py_err(marketdata_core::MarketDataError::ConfigError(
                    format!("message_max_age_ms must be greater than 0, got {ms}"),
                )))
            }
        };
        Ok(Self { overflow, buffer, max_age })
    }

    fn apply(self, config: &mut marketdata_core::ConnectionConfig) {
        config.message_overflow = self.overflow;
        config.message_buffer = self.buffer;
        config.message_max_age = self.max_age;
    }
}

/// The `version` option: `None`, or a dict from product name to version
/// string. Products and versions are resolved by core (#294); this checks the
/// Python shape and words the errors in dict syntax. Every refusal is a
/// `TypeError`.
fn parse_ws_versions(
    version: Option<&Bound<'_, PyAny>>,
) -> PyResult<(marketdata_core::websocket::StockVersion, marketdata_core::websocket::FutOptVersion)> {
    use marketdata_core::websocket::version::option::{self, VersionOptionError};
    use pyo3::exceptions::PyTypeError;
    use pyo3::types::PyAnyMethods;

    let Some(version) = version.filter(|v| !v.is_none()) else {
        return Ok(Default::default());
    };
    let Ok(map) = version.cast::<pyo3::types::PyDict>() else {
        return Err(PyTypeError::new_err(match version.extract::<String>() {
            Ok(bare) => bare_version_message(&bare),
            Err(_) => format!(
                "version must be a per-product dict like {{'futopt': 'v1.0'}}, got {}",
                version.get_type().name().map(|n| n.to_string()).unwrap_or_else(|_| "?".into())
            ),
        }));
    };

    let mut entries: Vec<(String, String)> = Vec::new();
    for (key, value) in map.iter() {
        let product: String = key.extract().map_err(|_| {
            PyTypeError::new_err("version keys must be product names: 'stock' or 'futopt'")
        })?;
        // `None` counts as not given, like the option itself.
        if value.is_none() {
            continue;
        }
        let requested: String = value.extract().map_err(|_| {
            // An unknown product is the clearer error, whatever its value.
            if !option::product_names().contains(&product.as_str()) {
                return PyTypeError::new_err(format!(
                    "unknown product '{product}' in version mapping (known: {})",
                    option::product_names().join(", ")
                ));
            }
            PyTypeError::new_err(format!(
                "version['{product}'] must be a version string, e.g. 'v1.1', got {}",
                value.get_type().name().map(|n| n.to_string()).unwrap_or_else(|_| "?".into())
            ))
        })?;
        entries.push((product, requested));
    }

    option::resolve(entries.iter().map(|(p, v)| (p.as_str(), v.as_str()))).map_err(|err| {
        PyTypeError::new_err(match &err {
            VersionOptionError::UnknownProduct(key) => format!(
                "unknown product '{key}' in version mapping (known: {})",
                option::product_names().join(", ")
            ),
            VersionOptionError::Unsupported { product, .. } => format!(
                "{} Remove it from the version mapping to use {}.",
                err.describe(),
                option::default_for(product).unwrap_or("the default")
            ),
        })
    })
}

/// The error for `version="v1.0"`: the option is per product, so name the
/// dict that would ask for this version on every product serving it (#294).
fn bare_version_message(bare: &str) -> String {
    let products = marketdata_core::websocket::version::option::products_serving(bare);
    let fix = if products.is_empty() {
        format!("No product serves {bare}.")
    } else {
        let pairs: Vec<String> = products.iter().map(|p| format!("'{p}': '{bare}'")).collect();
        format!("Use version={{{}}}.", pairs.join(", "))
    };
    format!("version must be a per-product dict, not the bare string '{bare}'. {fix}")
}

use marketdata_core::websocket::StreamProduct as WsProduct;

/// Words a `base_url` rejection in Python's terms: the version option in
/// Python syntax, not the Rust builder call (#316). REST ignores `version_hint`.
pub(crate) const BASE_URL_WORDING: marketdata_core::urls::BaseUrlWording<'static> =
    marketdata_core::urls::BaseUrlWording {
        option: "base_url",
        version_hint: "The version comes from the version option, e.g. version={'futopt': 'v1.1'}.",
    };

/// Forwards to [`marketdata_core::websocket::stream_config_worded`], which owns the
/// endpoint rules (#252).
fn build_stream_config(
    auth: &marketdata_core::AuthRequest,
    base_url: Option<&str>,
    product: WsProduct,
    stock_version: marketdata_core::websocket::StockVersion,
    futopt_version: marketdata_core::websocket::FutOptVersion,
) -> Result<marketdata_core::ConnectionConfig, marketdata_core::MarketDataError> {
    marketdata_core::websocket::stream_config_worded(
        auth,
        base_url,
        product,
        stock_version,
        futopt_version,
        BASE_URL_WORDING,
    )
}

/// What a client's [`ConnectSlot`] keeps with its stored connection, besides
/// the core client.
///
/// It may hold what needs the GIL to drop ([`CloseOnDrop`]), so it is only
/// dropped with the slot's lock released.
struct WebSocketState {
    /// Messages no `message` callback took, for `messages()` iterators.
    handoff: Arc<Handoff>,
    /// Set by `disconnect()`: the stream reader stops waiting on a full
    /// `handoff`.
    stop: Arc<AtomicBool>,
    /// This connection's stream reader, for the `disconnect()` that closes
    /// it to wait for (#277).
    reader: Option<std::thread::JoinHandle<()>>,
    /// What keeps the interpreter from exiting while a blocking `connect()`'s
    /// connection lasts (#383); `None` after `connect_async()`.
    keepalive: Option<Latch>,
    /// The reference to the client that the keepalive thread holds, for
    /// `disconnect()` to let go of before it returns (#416). `Weak`, so the
    /// client does not hold itself.
    held: std::sync::Weak<HeldClient>,
    /// Closes the connection if this state is dropped without a disconnect
    /// (#388); `None` after the blocking `connect()`, whose connection ends
    /// with the client's own runtime.
    close_on_drop: Option<CloseOnDrop>,
}

impl WebSocketState {
    /// The connection is being closed, or is gone: dropping this state no
    /// longer has anything to close.
    fn disarm(&mut self) {
        if let Some(guard) = self.close_on_drop.as_mut() {
            guard.client = None;
        }
    }
}

/// Closes an async connection whose client was dropped — garbage-collected,
/// or let go before `connect_async()` finished — and warns about it (#388).
///
/// Its tasks run on pyo3-async-runtimes' runtime, which outlives every
/// client, and hold no reference to the core client: without this they would
/// keep the connection open, reconnect included. The close runs on that
/// runtime, needing neither the GIL nor an event loop, and is not waited for.
struct CloseOnDrop {
    /// `None` once disarmed. Taken rather than flagged, so a disarmed guard
    /// does not keep the core client, and with it its stream, alive.
    client: Option<Arc<marketdata_core::aio::WebSocketClient>>,
    stop: Arc<AtomicBool>,
    /// Tells the stream reader to run no more callbacks.
    abandoned: Arc<AtomicBool>,
}

/// Whether an installed connection in `state` is over for good. `Disconnected`
/// is not: it is the state around the attempts of an automatic reconnect.
fn has_ended(state: &marketdata_core::websocket::ConnectionState) -> bool {
    matches!(state, marketdata_core::websocket::ConnectionState::Closed { .. })
}

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        let Some(client) = self.client.take() else { return };
        let ended = has_ended(&client.state());
        self.abandoned.store(true, Ordering::SeqCst);
        self.stop.store(true, Ordering::SeqCst);
        pyo3_async_runtimes::tokio::get_runtime().spawn(async move {
            let _ = client.disconnect().await;
        });
        if !ended {
            // Usually on the thread that frees the client, which is attached;
            // on a runtime thread if an awaitable held the state last.
            // Once the program is exiting it is issued only on the thread that
            // runs the `atexit` handlers or in a running callback (#395, #563).
            let _ = exit_gate::attach(|py| exit_gate::while_inside(|| warn_unclosed(py)));
        }
    }
}

/// Issue the `ResourceWarning` of [`CloseOnDrop`]. It may run in a
/// deallocator, so an exception being raised is kept, and one the warning
/// turns into (`-W error`) goes to `sys.unraisablehook`.
fn warn_unclosed(py: Python<'_>) {
    use pyo3::ffi;

    // Not `PyErr::take`, which resumes a Rust panic passing through Python as
    // `PanicException`: that would unwind out of a `Drop`.
    let mut raised = [std::ptr::null_mut::<ffi::PyObject>(); 3];
    let [kind, value, traceback] = &mut raised;
    // SAFETY: attached to the interpreter; the pointers are valid for writes.
    unsafe { ffi::PyErr_Fetch(kind, value, traceback) };

    let category = py.get_type::<pyo3::exceptions::PyResourceWarning>();
    let message = c"unclosed WebSocket connection: its client was dropped without disconnect_async(); \
        keep a reference to the client, and use `async with` or `await client.disconnect_async()`";
    if let Err(e) = PyErr::warn(py, &category, message, 1) {
        e.write_unraisable(py, None);
    }

    let [kind, value, traceback] = raised;
    // SAFETY: attached; gives back the references `PyErr_Fetch` handed over.
    // All null, when nothing was being raised, clears the indicator.
    unsafe { ffi::PyErr_Restore(kind, value, traceback) };
}

/// A flag raised once, for a Python thread to wait for without the GIL.
///
/// A `Condvar` and not a `std` channel: what waits for one parks, on macOS,
/// on a semaphore that a forked child does not inherit, so the next such wait
/// of the thread that forked crashes the child (#414).
///
/// As a connection's keepalive it keeps the program running, and the client
/// alive, while a connection made by the blocking `connect()` lasts, as 2.x's
/// non-daemon `run_forever` thread did (#383, #416). The stream reader is a
/// Rust thread, which CPython does not wait for at exit; so each such
/// connection gets a non-daemon `threading.Thread` waiting here, which
/// `threading._shutdown()` joins. That thread also holds a reference to the
/// product client, so the connection outlasts the last reference of the
/// user's. Released — once, the rest are no-ops — when the stream reader has
/// forwarded the connection's end (`Disconnected` with
/// `will_reconnect=False`, or `ReconnectFailed`) or stops, and when a
/// `connect()` replaces the connection. Releasing needs neither the GIL nor a
/// join, so it can run anywhere, under any lock.
#[derive(Clone, Default)]
struct Latch(Arc<(Mutex<bool>, std::sync::Condvar)>);

impl Latch {
    fn release(&self) {
        let (released, cond) = &*self.0;
        *released.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        cond.notify_all();
    }

    /// Whether it was released, waiting at most `timeout`.
    fn wait_timeout(&self, timeout: Duration) -> bool {
        let (released, cond) = &*self.0;
        let guard = released.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        *cond
            .wait_timeout_while(guard, timeout, |released| !*released)
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .0
    }

    fn wait(&self) {
        let (released, cond) = &*self.0;
        let mut guard = released.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*guard {
            guard = cond.wait(guard).unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

/// The product client a keepalive thread holds, until its connection ends.
type HeldClient = Mutex<Option<Held<Py<PyAny>>>>;

/// Let go of the client in `held`, if a keepalive thread still holds it.
fn release_client(_attached: Python<'_>, held: &std::sync::Weak<HeldClient>) {
    let Some(held) = held.upgrade() else { return };
    // Dropped after the lock: freeing the client runs finalizers.
    let client = held.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
    drop(client);
}

/// The target of a keepalive thread; internal, not exported.
#[pyclass(frozen, name = "_WebSocketKeepalive", module = "fugle_marketdata")]
struct KeepaliveWaiter {
    signal: Latch,
    /// The product client, until its connection has ended. A root to the GC,
    /// which is not shown it.
    client: Arc<HeldClient>,
}

#[pymethods]
impl KeepaliveWaiter {
    /// Return once the connection has ended, waiting without the GIL. Never
    /// returns once the program is exiting: nobody joins this thread any more
    /// (Ctrl+C interrupted the join), and it is not to take the GIL back while
    /// the interpreter is finalized (#395).
    fn wait(&self, py: Python<'_>) {
        let signal = self.signal.clone();
        let _inside = py.detach(move || {
            signal.wait();
            exit_gate::pass_or_park()
        });
        release_client(py, &Arc::downgrade(&self.client));
    }
}

/// Start the non-daemon thread that waits on `signal`, holding `client`.
/// `Thread.start()` raising `RuntimeError` — `connect()` called while the
/// interpreter shuts down, say — is let go: the connection works all the
/// same, it just does not keep the program running or the client alive. Any
/// other error is raised.
///
/// Not started on the main thread: a signal handler that raises within
/// `Thread.start()` can leave a lock of `threading` held, on which the new
/// thread then waits forever, and the program with it (#498). Handlers run on
/// the main thread only.
///
/// `pid`: the process that connected. One that a signal handler forked gets an
/// error and no thread, which would wait for good.
fn start_keepalive(
    py: Python<'_>,
    pid: u32,
    signal: &Latch,
    name: &'static str,
    client: Arc<HeldClient>,
) -> PyResult<()> {
    let signal = signal.clone();
    let start = move |py: Python<'_>| -> PyResult<()> {
        let waiter = Py::new(
            py,
            KeepaliveWaiter { signal: signal.clone(), client: Arc::clone(&client) },
        )?;
        let kwargs = PyDict::new(py);
        kwargs.set_item("target", waiter.bind(py).getattr("wait")?)?;
        kwargs.set_item("name", name)?;
        kwargs.set_item("daemon", false)?;
        py.import("threading")?
            .getattr("Thread")?
            .call((), Some(&kwargs))?
            .call_method0("start")?;
        Ok(())
    };
    let on_main_thread = interruptible::on_main_thread(py)?;
    still_in(pid)?;
    let started = if on_main_thread {
        let start = start.clone();
        py.detach(move || {
            let starter = std::thread::Builder::new()
                .name("fugle-ws-connect".into())
                .spawn(move || exit_gate::attach(start));
            starter.ok()?.join().ok()?
        })
    } else {
        None
    };
    // Here if no thread could do it: also once the program is exiting.
    let start = || exit_gate::while_inside(|| start(py)).unwrap_or(Ok(()));
    match started.unwrap_or_else(start) {
        Err(e) if !e.is_instance_of::<pyo3::exceptions::PyRuntimeError>(py) => Err(e),
        _ => Ok(()),
    }
}

const CONNECT: interruptible::Work = interruptible::Work {
    thread_name: "fugle-ws-connect",
    forked: "a signal handler forked during connect(); this child process has to connect itself",
};

/// Fail in a child process that a signal handler forked during the `connect()`
/// of process `pid`. It has none of the threads that connect, so it is to wait
/// for none, start none, and touch no lock or socket of the parent (#510).
///
/// Call it after whatever may run a handler, which on the main thread is any
/// Python code, before going on.
fn still_in(pid: u32) -> PyResult<()> {
    if std::process::id() == pid {
        return Ok(());
    }
    Err(forked())
}

fn forked() -> PyErr {
    errors::to_py_err(marketdata_core::MarketDataError::connection_error(CONNECT.forked))
}

/// What a blocking `connect()` holds while signal handlers may run. In a child
/// process that one of them forked it is leaked: it stands for threads, locks
/// and sockets of the parent (#424). Each step of a connect in the
/// [`ConnectSlot`] locks it when dropped, for one, and a thread of the parent
/// may have held that lock.
struct OwnProcess<T> {
    value: ManuallyDrop<T>,
    pid: u32,
}

impl<T> OwnProcess<T> {
    fn new(value: T) -> Self {
        Self { value: ManuallyDrop::new(value), pid: std::process::id() }
    }

    /// The value, or `None` in a forked child, where it is leaked.
    fn into_own(self) -> Option<T> {
        let mut this = ManuallyDrop::new(self);
        // SAFETY: taken only here; `this` is not dropped nor used afterwards.
        (std::process::id() == this.pid).then(|| unsafe { ManuallyDrop::take(&mut this.value) })
    }

    /// [`into_own`](Self::into_own), or the error of a forked child.
    fn own(self) -> PyResult<T> {
        self.into_own().ok_or_else(forked)
    }
}

impl<T> Drop for OwnProcess<T> {
    fn drop(&mut self) {
        if std::process::id() == self.pid {
            // SAFETY: dropped only here, and not used afterwards.
            unsafe { ManuallyDrop::drop(&mut self.value) };
        }
    }
}

fn runtime_err(e: std::io::Error) -> PyErr {
    pyo3::exceptions::PyRuntimeError::new_err(format!("Failed to create tokio runtime: {e}"))
}

fn lock_err<T>(e: std::sync::PoisonError<T>) -> PyErr {
    pyo3::exceptions::PyRuntimeError::new_err(format!("Lock error: {}", e))
}

/// What a client's [`ConnectSlot`] keeps with a connect from the moment a
/// `disconnect()` can abort it: its stream reader (#143). If the connect
/// fails, until its callbacks have run.
///
/// Whoever takes it out owns the reader: the connect when it finishes, or a
/// `disconnect()` that aborts it. Holds nothing of Python's, as it may be
/// dropped under the slot's lock.
struct ConnectingReader {
    thread: std::thread::JoinHandle<()>,
    /// The reader's stop flag, for a `disconnect()` that aborts the connect.
    stop: Arc<AtomicBool>,
    /// Here rather than with the connect: a `disconnect()` called by a signal
    /// handler waits for the reader while the connect waits for the handler
    /// (#498). `None` once the connect has failed, where it waits for the
    /// reader itself.
    release: Option<ReleaseAuthenticated>,
    /// Released when the reader ends, or when the connect that failed is not
    /// to wait for it any longer.
    ended: Latch,
}

impl ConnectingReader {
    /// Let the reader of a connect that is given up run to its end, without
    /// waiting for an iterator, as none reads its messages.
    fn abandon(self) -> std::thread::JoinHandle<()> {
        self.stop.store(true, Ordering::SeqCst);
        drop(self.release);
        self.thread
    }
}

/// The owner's part in a client's [`ConnectSlot`].
struct Readers {
    parked: Arc<ParkedReaders>,
}

impl SlotOwner for Readers {
    type Stored = WebSocketState;
    type Handshake = ConnectingReader;

    fn given_up(&mut self, reader: ConnectingReader, why: GivenUp) {
        match why {
            // A `connect_async()` cancelled, a panic: its reader ends with the
            // client, and nobody waits for it.
            GivenUp::Dropped => {}
            // The failed connect returns now, so that a callback that
            // disconnects and connects again on every failure does not pile
            // them up; the next `disconnect()` waits for the callbacks (#480).
            GivenUp::Superseded => {
                park_reader_thread(&self.parked, reader.thread, None);
                reader.ended.release();
            }
        }
    }
}

type Slot = ConnectSlot<Readers>;
type StoredState = connect_slot::Stored<WebSocketState>;

/// What a `disconnect()` has to close: the stored connection, a connect in
/// progress, or both (a new connect may run while the slot still holds a
/// connection that was lost).
struct CloseTarget {
    /// Whether there was anything.
    found: bool,
    live: Option<StoredState>,
    /// The client of a connect in progress, if it had one.
    connecting: Option<Arc<marketdata_core::aio::WebSocketClient>>,
    /// The readers to wait for, once closed: of the stored connection, and of
    /// the connect in progress. None from a callback.
    readers: [Option<std::thread::JoinHandle<()>>; 2],
    /// The client's runtime.
    runtime: Option<SharedRuntime>,
}

impl CloseTarget {
    /// Take what there is to close out of `slot`.
    ///
    /// The next connect is let in as this returns (#461, #480), and a
    /// `disconnect` callback may make one. So what it would share with the
    /// connection closed here changes in the same step, under the slot's
    /// lock: `is_closed()`, which the slot keeps, the readers' stop flags,
    /// the parked readers, and the client's runtime, taken if `runtime` is
    /// given.
    ///
    /// Lock order: the client's runtime before the slot, as in
    /// [`IdleRuntime`], and the slot before the parked readers.
    fn take(slot: &Slot, from_callback: bool, runtime: Option<&mut RuntimeSlot>) -> Self {
        let (found, (readers, runtime)) = slot.disconnect(|owner, found| {
            let live = found.stored.as_mut().and_then(|live| {
                // Messages before `Disconnected` still reach the callbacks,
                // but the reader no longer waits for an iterator to make room.
                live.own.stop.store(true, Ordering::SeqCst);
                let stop = Arc::clone(&live.own.stop);
                // Only this connection's reader: one a `connect()` installs
                // while this call closes is not waited for (#277).
                park_reader_if_from_callback(
                    from_callback,
                    live.own.reader.take(),
                    Some(stop),
                    &owner.parked,
                )
            });
            let aborted = found.aborted.as_mut().and_then(|connect| {
                let reader = connect.handshake.take()?;
                let stop = Arc::clone(&reader.stop);
                let thread = Some(reader.abandon());
                park_reader_if_from_callback(from_callback, thread, Some(stop), &owner.parked)
            });
            let runtime =
                runtime.filter(|_| !found.is_empty()).and_then(|runtime| runtime.runtime.take());
            ([live, aborted], runtime)
        });
        let is_found = !found.is_empty();
        let mut live = found.stored;
        if let Some(live) = live.as_mut() {
            live.own.disarm();
        }
        let connecting = found.aborted.and_then(|connect| connect.client);
        Self { found: is_found, live, connecting, readers, runtime }
    }

    /// Core's `disconnect()` on each: a connect in progress returns
    /// `ConnectionAborted` (code 2010) and closes its socket (#121).
    async fn disconnect(&self) {
        if let Some(live) = &self.live {
            let _ = live.client.disconnect().await;
        }
        if let Some(client) = &self.connecting {
            let _ = client.disconnect().await;
        }
    }
}

/// How a `connect()` ended, once it is settled.
enum ConnectOutcome {
    /// The connection is stored, with its reader. Carries the keepalive of
    /// the lost connection it replaced, for the caller to release once its
    /// own keepalive runs (#383).
    Installed(Option<Latch>),
    /// The connect failed on its own. The caller waits for the latch, its
    /// callbacks, before it raises, and keeps other connects out meanwhile;
    /// then it takes its reader back, unless a new connect has taken its
    /// place.
    Failed(marketdata_core::MarketDataError, Latch, FailedConnect<Readers>),
    /// A `disconnect()` took the connect out and closes the connection; it
    /// also joins the reader.
    Aborted(marketdata_core::MarketDataError),
}

/// Settle a finished connect. Once installed, or given up, the reader may run
/// the callbacks: they find the connection (#405), and may connect again
/// (#452).
///
/// A connection it replaces was lost: its client is dropped here, and its
/// reader parked for the next `disconnect()` to wait for (#277).
fn settle_connect(
    handshake: Handshake<Readers>,
    parked: &ParkedReaders,
    result: Result<(), marketdata_core::MarketDataError>,
    make_state: impl FnOnce(
        &Arc<marketdata_core::aio::WebSocketClient>,
        std::thread::JoinHandle<()>,
    ) -> WebSocketState,
) -> ConnectOutcome {
    let mut returns = Latch::default();
    let settled = handshake.settle(
        result,
        |client, reader, lost| {
            if let Some(lost) = lost {
                // Its stop is left unset: until a `disconnect()` waits for the
                // reader, iterators still get what core queued for them.
                if let Some(reader) = lost.own.reader.take() {
                    park_reader_thread(parked, reader, Some(Arc::clone(&lost.own.stop)));
                }
            }
            // The lock is held until the connection is stored, so letting go
            // of `release` here is not too early.
            make_state(client, reader.thread)
        },
        |reader| {
            reader.release = None;
            returns = reader.ended.clone();
        },
    );
    match settled {
        Settled::Stored { replaced } => ConnectOutcome::Installed(replaced.and_then(|mut lost| {
            lost.own.disarm();
            // Not released here: a `connect()` from the lost connection's
            // `disconnect` callback, after the main module ended, would let
            // the program exit before its own keepalive starts (#383).
            lost.own.keepalive.take()
        })),
        Settled::Failed { error, hold } => ConnectOutcome::Failed(error, returns, hold),
        Settled::Aborted { error, .. } => ConnectOutcome::Aborted(error),
    }
}

// Blocking calls wait with the GIL released (#39), so they must not hold a
// client lock either: a thread that holds the GIL could be queued on that lock
// while the blocked call needs the GIL back to return. Locks are therefore
// only taken briefly, to clone handles out, and never across `py.detach`.

/// Clone the connected client and its runtime out of their locks. A
/// connection that has ended may have no runtime left; the call gets one of
/// its own, to fail on as core has it.
fn live_handles(
    slot: &Slot,
    runtime: &Mutex<RuntimeSlot>,
) -> PyResult<(Arc<marketdata_core::aio::WebSocketClient>, SharedRuntime)> {
    let inner = slot.client().ok_or_else(not_connected)?;
    let runtime = runtime.lock().map_err(lock_err)?.runtime.clone();
    let runtime = match runtime {
        Some(runtime) => runtime,
        None => current_thread_runtime().map_err(runtime_err)?,
    };
    Ok((inner, runtime))
}

/// [`live_handles`] for `measure_latency`, which reports a missing
/// connection as `ClientClosed` like core does.
fn latency_handles(
    slot: &Slot,
    runtime: &Mutex<RuntimeSlot>,
) -> PyResult<(Arc<marketdata_core::aio::WebSocketClient>, SharedRuntime)> {
    live_handles(slot, runtime)
        .map_err(|_| errors::to_py_err(marketdata_core::MarketDataError::ClientClosed))
}

fn not_connected() -> PyErr {
    pyo3::exceptions::PyRuntimeError::new_err("Not connected. Call connect() first.")
}

/// Run `fut` to completion on `runtime` with the GIL released.
fn block_on_detached<F>(py: Python<'_>, runtime: SharedRuntime, fut: F) -> F::Output
where
    F: std::future::Future + Send,
    F::Output: Send,
{
    py.detach(move || runtime.block_on(fut))
}

/// `messages(timeout_ms=...)` no longer changes iteration (#68): warn when it
/// is passed.
fn warn_timeout_ms_deprecated(py: Python<'_>, timeout_ms: Option<u64>) -> PyResult<()> {
    if timeout_ms.is_none() {
        return Ok(());
    }
    PyErr::warn(
        py,
        &py.get_type::<pyo3::exceptions::PyDeprecationWarning>(),
        c"messages(timeout_ms=...) is deprecated and ignored: iteration yields messages only and stops once the connection is gone",
        1,
    )
}

/// Cap on the handoff to `messages()` iterators when delivery must stay
/// fresh (`message_overflow="drop_oldest"` or `message_max_age_ms` set). A
/// deep second layer of waiting messages would add its own wait on top of the
/// latency bound core's queue enforces, so it is kept shallow.
const FRESH_HANDOFF_CAPACITY: usize = 256;

/// `messages()` iterators hold as many unread messages as core's queue,
/// except where freshness is the point (see [`FRESH_HANDOFF_CAPACITY`]).
fn handoff_capacity(config: &marketdata_core::ConnectionConfig) -> Option<usize> {
    let fresh = config.message_max_age.is_some()
        || config.message_overflow == marketdata_core::MessageOverflow::DropOldest;
    let unbounded = config.message_overflow == marketdata_core::MessageOverflow::Unbounded;
    match (fresh, unbounded) {
        (false, true) => None,
        (false, false) => Some(config.message_buffer),
        // `message_buffer` does not bound an unbounded queue, so it says
        // nothing about how deep the second layer may be.
        (true, true) => Some(FRESH_HANDOFF_CAPACITY),
        (true, false) => Some(config.message_buffer.min(FRESH_HANDOFF_CAPACITY)),
    }
}

/// Held by a [`ConnectingReader`] until its connection is stored or given up;
/// dropping it lets the stream reader hand `authenticated` to the callbacks,
/// so those find the connection (#405). Nothing is ever sent: however the
/// connect is left, a cancellation or a panic included, the drop releases.
/// Drop it before anything that waits for the reader.
type ReleaseAuthenticated = mpsc::Sender<Infallible>;

/// The stream reader's end of a [`ReleaseAuthenticated`].
type AuthenticatedReleased = mpsc::Receiver<Infallible>;

fn hold_authenticated() -> (ReleaseAuthenticated, AuthenticatedReleased) {
    mpsc::channel()
}

/// Held by the stream reader until the callbacks of the first `authenticated`
/// have returned and the server's `authenticated` message has been delivered;
/// dropping it lets the blocking `connect()` return, as 2.x did (#415). A
/// reader that ends or panics drops it too, and so does one about to wait for
/// an iterator to make room: whoever reads it may be waiting for that
/// `connect()` (#586).
struct AuthenticatedDelivered(Latch);

impl Drop for AuthenticatedDelivered {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// How often a `connect()` waiting for `authenticated` handles signals.
const SIGNAL_INTERVAL: Duration = Duration::from_millis(100);

/// Wait, without the GIL, until the reader drops its [`AuthenticatedDelivered`].
///
/// Hold no lock and no step of a connect here: the callbacks waited for may call
/// `disconnect()` or `connect()`. A `disconnect()` elsewhere needs no
/// signal of its own, since the reader goes on once the running callback
/// returns. A `connect()` from a callback does not wait for itself: the
/// reader waited for is the new connection's.
///
/// `pid`: the process that connected. A child that a signal handler forked
/// does not have the reader, and gets an error.
fn wait_for_authenticated(py: Python<'_>, delivered: &Latch, pid: u32) -> PyResult<()> {
    while !py.detach(|| delivered.wait_timeout(SIGNAL_INTERVAL)) {
        py.check_signals()?;
        still_in(pid)?;
    }
    Ok(())
}

/// Start the thread that forwards a connection's core stream — its events
/// and messages, in the order core produced them (#68) — to the callbacks.
///
/// Started before `connect()`: core queues `Connected` and the
/// `Authenticated` / `Unauthenticated` outcome while `connect()` runs, and a
/// rejected connect still has to reach `unauthenticated`. The thread exits
/// once the stream ends: the client is closed for good, or dropped (#441).
///
/// Core's `DeliveryReader` leaves out the frames of a rejected authentication
/// and marks the server's `authenticated` message (#569). Whether a `message` or
/// `raw_message` callback is registered is checked for each message: if one
/// is, the callbacks get the message — `raw_message` first, with the frame's
/// text, then `message`, with the dict built only when one is registered
/// (#246); otherwise the message waits in `handoff` for a `messages()`
/// iterator. A message in flight while `off()` removes the last callback may
/// reach neither. Once `abandoned` is set no callback runs; iterators still
/// get the messages left. Nor does one run once the program is exiting (#395).
///
/// The first `Authenticated` waits, without the GIL, for `released`: the
/// `connect()` that started this thread has stored the connection by then, or
/// given it up (#405). Later ones, of reconnects, do not wait. `delivered_first`
/// is dropped once that first one and its message are delivered (#415), and
/// `ended` when the thread ends.
fn spawn_stream_reader(
    name: &str,
    stream: Arc<marketdata_core::StreamReceiver>,
    callbacks: Arc<CallbackRegistry>,
    handoff: Arc<Handoff>,
    stop: Arc<AtomicBool>,
    delivered: Delivered,
    last_disconnect: LastDisconnect,
    keepalive: Option<Latch>,
    abandoned: Arc<AtomicBool>,
    test_panic: Option<String>,
    released: AuthenticatedReleased,
    delivered_first: Option<AuthenticatedDelivered>,
    idle: IdleRuntime,
    ended: InFlight,
) -> PyResult<std::thread::JoinHandle<()>> {
    use crate::callback::EventType;
    use marketdata_core::websocket::delivery::{Delivery, DeliveryReader};
    use marketdata_core::websocket::ConnectionEvent;

    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(move || {
            // Moved in: dropped once all below is over, a panic included.
            let _ended = ended;
            ON_STREAM_READER.with(|flag| flag.set(std::process::id()));
            // The kind of item being handled, to name the thread in a panic
            // report (#25).
            let handling = std::cell::Cell::new("event");
            let mut deliveries = DeliveryReader::new(stream);
            let run = || {
                let mut released = Some(released);
                // Moved in, so a panic drops it too.
                let mut delivered_first = delivered_first;
                for delivery in deliveries.by_ref() {
                    match delivery {
                        Delivery::Event(event) => {
                            handling.set("event");
                            inject_test_panic(test_panic.as_deref(), "ws_events");
                            delivered.observe(&event);
                            // Dropped on every way out of here, after the
                            // callbacks.
                            let mut _connect_returns = None;
                            if let ConnectionEvent::Authenticated { frame, .. } = &event {
                                if let Some(released) = released.take() {
                                    // Only ever the sender's drop.
                                    let _ = released.recv();
                                }
                                // No message to wait for.
                                if frame.is_empty() {
                                    _connect_returns = delivered_first.take();
                                }
                            }
                            let ended = matches!(
                                event,
                                ConnectionEvent::Disconnected { will_reconnect: false, .. }
                                    | ConnectionEvent::ReconnectFailed { .. }
                            );
                            if abandoned.load(Ordering::SeqCst) {
                                continue;
                            }
                            exit_gate::attach(|py| {
                                forward_event(py, &callbacks, &last_disconnect, event)
                            });
                            // After the callbacks: the program may exit
                            // once released, and they are to run first (#383).
                            if ended {
                                if let Some(keepalive) = &keepalive {
                                    keepalive.release();
                                }
                            }
                        }
                        Delivery::AuthFrameDropped => drop(delivered_first.take()),
                        Delivery::Message { message: msg, auth_frame } => {
                            handling.set("message");
                            inject_test_panic(test_panic.as_deref(), "ws_messages");
                            // The auth frame comes once, so this is dropped on
                            // every way out of here, after the callbacks.
                            let mut connect_returns = if auth_frame { delivered_first.take() } else { None };
                            let wants_raw = callbacks.count(EventType::RawMessage) > 0;
                            let wants_dict = callbacks.count(EventType::Message) > 0;
                            if !wants_raw && !wants_dict {
                                // Who is to make room may be waiting for
                                // `connect()` to return (#586).
                                handoff.push(msg, &stop, || {
                                    connect_returns.take();
                                    delivered_first.take();
                                });
                                hold_for_test(test_panic.as_deref(), "ws_hold_handoff");
                                continue;
                            }
                            if abandoned.load(Ordering::SeqCst) {
                                continue;
                            }
                            exit_gate::attach(|py| {
                                if wants_raw {
                                    let args = pyo3::types::PyTuple::new(py, [msg.raw.as_str()])
                                        .expect("Failed to create tuple");
                                    callbacks.invoke(py, EventType::RawMessage, &args);
                                }
                                if wants_dict {
                                    inject_test_panic(test_panic.as_deref(), "ws_message_dict");
                                    if let Ok(dict) = message_to_dict(py, &msg) {
                                        let args = pyo3::types::PyTuple::new(py, [dict.into_any()])
                                            .expect("Failed to create tuple");
                                        callbacks.invoke(py, EventType::Message, &args);
                                    }
                                }
                            });
                        }
                    }
                }
            };
            // Later items are lost, but the panic is not silent (#25).
            let result = std::panic::catch_unwind(AssertUnwindSafe(run));
            // Iterators end once they have read what is queued.
            handoff.close();
            if let Some(keepalive) = &keepalive {
                keepalive.release();
            }
            if let Err(payload) = result {
                report_thread_panic(&callbacks, handling.get(), &*payload);
            }
            // Before the client's runtime goes: a connection that ended by
            // itself leaves it nothing to do.
            idle.release();
        })
        .map_err(|e| {
            pyo3::exceptions::PyRuntimeError::new_err(format!(
                "Failed to spawn WebSocket stream reader thread: {e}"
            ))
        })
}

/// Report a panic on a WebSocket `thread` through the `error` callbacks, so
/// it does not go unnoticed (#25).
fn report_thread_panic(
    callbacks: &CallbackRegistry,
    thread: &str,
    payload: &(dyn std::any::Any + Send),
) {
    let detail = payload
        .downcast_ref::<&str>()
        .map(|message| message.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".to_string());
    let message = format!("WebSocket {thread} thread panicked: {detail}");
    let info = marketdata_core::ErrorInfo::new(
        marketdata_core::error_code::THREAD_PANIC,
        marketdata_core::ErrorKind::Protocol,
        message,
    );
    exit_gate::attach(|py| callbacks.invoke_error(py, &info));
}

/// `FUGLE_MARKETDATA_TEST_PANIC`, naming where a test wants a WebSocket
/// thread to panic (#25). Read when connecting. Debug builds only.
#[cfg(debug_assertions)]
fn test_panic_site() -> Option<String> {
    std::env::var("FUGLE_MARKETDATA_TEST_PANIC").ok()
}

#[cfg(not(debug_assertions))]
fn test_panic_site() -> Option<String> {
    None
}

/// Panic if the test asked for one at `here` (`ws_events`, `ws_messages`,
/// `ws_message_dict`: about to build the dict for `message` callbacks).
#[cfg(debug_assertions)]
fn inject_test_panic(site: Option<&str>, here: &str) {
    if site == Some(here) {
        panic!("injected test panic at {here}");
    }
}

#[cfg(not(debug_assertions))]
#[inline(always)]
fn inject_test_panic(_site: Option<&str>, _here: &str) {}

/// Sleep if the test asked for it at `here`, to widen a race window
/// (`ws_slow_settle`: core has connected, the connection is not stored yet;
/// `ws_slow_release`: stored, and the callbacks have been let run).
#[cfg(debug_assertions)]
fn inject_test_delay(site: Option<&str>, here: &str) {
    if site == Some(here) {
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
}

#[cfg(not(debug_assertions))]
#[inline(always)]
fn inject_test_delay(_site: Option<&str>, _here: &str) {}

/// [`inject_test_delay`] without blocking the runtime, which a `disconnect()`
/// in a callback needs meanwhile.
#[cfg(debug_assertions)]
async fn inject_test_delay_async(site: Option<&str>, here: &str) {
    if site == Some(here) {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
}

#[cfg(not(debug_assertions))]
#[inline(always)]
async fn inject_test_delay_async(_site: Option<&str>, _here: &str) {}

/// Hold a `connect()` at `here` if the test asked for `<here>:<directory>`:
/// creates `reached` in the directory, then waits for the test to create
/// `go`. Once per directory, so the connects after the first pass.
/// `ws_hold_run`: called, and not admitted yet; `ws_hold_open`: admitted, with
/// no connection to abort yet; `ws_hold_failed`: failed, about to wait for its
/// callbacks. `ws_hold_handoff` holds the stream reader instead: it has queued
/// a message for the iterators, and not looked for the next one yet.
#[cfg(debug_assertions)]
fn hold_for_test(site: Option<&str>, here: &str) {
    let Some(dir) = site.and_then(|s| s.strip_prefix(here)?.strip_prefix(':')) else { return };
    let dir = std::path::Path::new(dir);
    if std::fs::File::create_new(dir.join("reached")).is_ok() {
        wait_for_file(&dir.join("go"));
    }
}

/// Gives up after a while, so a failed test does not hang.
#[cfg(debug_assertions)]
fn wait_for_file(path: &std::path::Path) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !path.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Hold the worker of a blocking `connect()` with the result of `step` in
/// hand, if the test asked for `ws_hold_outcome_<step>:<directory>`, until a
/// signal handler runs on the main thread and creates `go`. Then the result
/// goes to where that thread will find it, and the worker ends; `done` tells.
///
/// Meanwhile another thread holds the slot's lock, from `locked` until the
/// test creates `unlock`. Once per directory.
#[cfg(debug_assertions)]
fn hold_outcome_for_test(step: &str, slot: &Slot) {
    struct Done(std::path::PathBuf);
    impl Drop for Done {
        fn drop(&mut self) {
            let _ = std::fs::File::create(&self.0);
        }
    }
    thread_local! {
        // Dropped as the thread ends, after everything it did.
        static DONE: std::cell::RefCell<Option<Done>> = const { std::cell::RefCell::new(None) };
    }

    let Some(site) = test_panic_site() else { return };
    let Some((name, dir)) = site.split_once(':') else { return };
    if name.strip_prefix("ws_hold_outcome_") != Some(step) {
        return;
    }
    let dir = std::path::PathBuf::from(dir);
    if std::fs::File::create_new(dir.join("reached")).is_err() {
        return;
    }
    std::thread::spawn({
        let (slot, dir) = (slot.clone(), dir.clone());
        move || {
            slot.with_stored(|_| {
                let _ = std::fs::File::create(dir.join("locked"));
                wait_for_file(&dir.join("unlock"));
            })
        }
    });
    DONE.set(Some(Done(dir.join("done"))));
    wait_for_file(&dir.join("go"));
}

#[cfg(not(debug_assertions))]
#[inline(always)]
fn hold_for_test(_site: Option<&str>, _here: &str) {}

/// Map one core connection event onto the Python callback it stands for.
fn forward_event(
    py: Python<'_>,
    callbacks: &CallbackRegistry,
    last_disconnect: &Mutex<Option<DisconnectInfo>>,
    event: marketdata_core::websocket::ConnectionEvent,
) {
    use marketdata_core::websocket::ConnectionEvent;
    match event {
        ConnectionEvent::Connected => callbacks.invoke_connect(py),
        ConnectionEvent::Authenticated { data, frame, .. } => {
            callbacks.invoke_authenticated(py, &frame, data)
        }
        ConnectionEvent::Unauthenticated { data, frame, .. } => {
            callbacks.invoke_unauthenticated(py, &frame, data)
        }
        ConnectionEvent::Disconnected { code, reason, intent, will_reconnect, .. } => {
            // Before the callbacks, so one reading `last_disconnect` sees the
            // disconnect it is handling. The lock is released before any
            // Python code runs.
            *last_disconnect.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(DisconnectInfo { code, reason: reason.clone(), intent: intent.as_str(), will_reconnect });
            callbacks.invoke_disconnect(py, code, &reason)
        }
        ConnectionEvent::Reconnecting { attempt, .. } => callbacks.invoke_reconnect(py, attempt),
        ConnectionEvent::ReconnectFailed { attempts, .. } => callbacks.invoke_error(
            py,
            &marketdata_core::ErrorInfo::new(
                marketdata_core::error_code::RECONNECT_FAILED,
                marketdata_core::ErrorKind::Network,
                format!("Reconnection failed after {} attempts", attempts),
            ),
        ),
        ConnectionEvent::Error(info) if info.code == marketdata_core::error_code::RECONNECT_CONFLICT => {
            callbacks.warn_reconnect_conflict(py, &info)
        }
        ConnectionEvent::Error(info) => callbacks.invoke_error(py, &info),
        ConnectionEvent::MessagesDropped { dropped, total, .. } => {
            callbacks.invoke_messages_dropped(py, dropped, total)
        }
        _ => {}
    }
}

/// Wait for the stream reader with the GIL released, so every event core
/// queued before the stream closed has reached its callback (#54).
///
/// Call only once the client is closed for good or dropped: until then the
/// stream does not end (#441), and neither does the thread.
fn join_reader_thread(py: Python<'_>, handle: std::thread::JoinHandle<()>) {
    py.detach(move || {
        let _ = handle.join();
    });
}

thread_local! {
    /// Set on stream reader threads, where callbacks run.
    /// Holds the process, which a child forked from a callback is not.
    static ON_STREAM_READER: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// Whether this thread is a stream reader: a `disconnect()` called here runs
/// from a callback.
fn on_stream_reader() -> bool {
    ON_STREAM_READER.with(|flag| flag.get() == std::process::id())
}

/// A stream reader no one could wait for when its connection went, and the
/// connection's stop flag, if it has one.
struct ParkedReader {
    handle: std::thread::JoinHandle<()>,
    stop: Option<Arc<AtomicBool>>,
}

/// Stream readers no one could wait for when their connection went: those of
/// the connection a `disconnect()` or `disconnect_async()` from a callback
/// closed and of the connect it aborted — a `connect` callback during the
/// handshake, say — and that of a lost connection a `connect()` replaced.
/// Each connection is closed or gone, so waiting for them always ends once
/// their stop flag is set; the next `disconnect()` or `disconnect_async()`
/// from outside a callback does both (#277, #280).
type ParkedReaders = Mutex<Vec<ParkedReader>>;

/// Park `handle` for the next `disconnect()`. Those parked earlier that have
/// ended are let go without a join: one may still be running its thread-local
/// destructors, and this can run under the connection locks.
fn park_reader_thread(
    parked: &ParkedReaders,
    handle: std::thread::JoinHandle<()>,
    stop: Option<Arc<AtomicBool>>,
) {
    let Ok(mut guard) = parked.lock() else { return };
    guard.retain(|reader| !reader.handle.is_finished());
    guard.push(ParkedReader { handle, stop });
}

/// Give up a connect that a `disconnect()` ended before it could abort it.
///
/// It never began to connect, so the callbacks are told nothing, and
/// `last_disconnect` stays: a `disconnect` would pass for the end of a
/// connection made since. Dropped rather than disconnected, the client ends
/// its stream, and with it the reader, without one. That takes no callback to
/// return, so only the next `disconnect()` waits for the reader.
fn give_up_unopened(
    client: Arc<marketdata_core::aio::WebSocketClient>,
    reader: ConnectingReader,
    parked: &ParkedReaders,
) {
    drop(client);
    park_reader_thread(parked, reader.abandon(), None);
}

/// Take the parked readers to wait for, setting their stop flags: from here
/// they no longer wait for an iterator to make room, as after `disconnect()`.
fn take_parked_readers(parked: &ParkedReaders) -> Vec<std::thread::JoinHandle<()>> {
    let readers = parked.lock().map(|mut guard| std::mem::take(&mut *guard)).unwrap_or_default();
    readers
        .into_iter()
        .map(|reader| {
            if let Some(stop) = &reader.stop {
                stop.store(true, Ordering::SeqCst);
            }
            reader.handle
        })
        .collect()
}

/// [`join_reader_thread`] on the parked readers.
///
/// Not from a callback: a `disconnect()` or `disconnect_async()` there waits
/// for no stream reader, since two readers disconnecting from callbacks would
/// wait for each other. The readers stay parked for the next `disconnect()`
/// or `disconnect_async()` from another thread, which waits for the remaining
/// callbacks.
fn join_parked_reader_threads(py: Python<'_>, parked: &ParkedReaders) {
    let handles = take_parked_readers(parked);
    if handles.is_empty() {
        return;
    }
    py.detach(move || {
        for handle in handles {
            let _ = handle.join();
        }
    });
}

/// What a disconnect does with the reader of the connection it closes, or
/// of a connect it aborts (#143).
///
/// From a callback — which runs on a stream reader — the handle is parked for
/// a later `disconnect()` to wait on, not joined: the reader may be this
/// thread, or another one waiting for this thread, such as one whose
/// `connect()` failed and waits for this connection's reader before it
/// raises. Call before the close wakes the connect, so the handle is there
/// once `connect()` raises.
///
/// Returns the handle to join after the close.
fn park_reader_if_from_callback(
    from_callback: bool,
    handle: Option<std::thread::JoinHandle<()>>,
    stop: Option<Arc<AtomicBool>>,
    parked: &ParkedReaders,
) -> Option<std::thread::JoinHandle<()>> {
    match handle {
        Some(handle) if from_callback => {
            park_reader_thread(parked, handle, stop);
            None
        }
        other => other,
    }
}

/// Async counterpart of [`join_reader_thread`]: joins on the blocking pool so
/// the awaiting task does not stall a runtime worker. The task runs on a
/// runtime thread, not on its caller's, so whether that caller was a stream
/// reader is decided before the task starts (#280).
async fn join_reader_thread_async(handle: Option<std::thread::JoinHandle<()>>) {
    let Some(handle) = handle else { return };
    let _ = tokio::task::spawn_blocking(move || handle.join()).await;
}

/// Async counterpart of [`join_parked_reader_threads`].
async fn join_parked_reader_threads_async(parked: &ParkedReaders) {
    for handle in take_parked_readers(parked) {
        join_reader_thread_async(Some(handle)).await;
    }
}

// ---------------------------------------------------------------------------
// Async methods shared by the stock and futopt clients (#272)
//
// Each client's `*_async` method only gathers its own handles; what it awaits
// is built here, so both products join a reconnect (#230), admit concurrent
// connects together (#268), wait only for their own reader (#277) and admit
// through core (#271) in the same code.
// ---------------------------------------------------------------------------

/// What `connect_async()` takes from a product client, owned so its
/// awaitable can outlive the call.
struct AsyncConnect {
    /// The same config `connect()` uses, TLS settings included. Should
    /// `build_config()` fail, it falls back to the production endpoint as for
    /// `connect()`; `connect_async()` used to raise `TypeError` on await
    /// instead.
    config: marketdata_core::ConnectionConfig,
    reconnect_config: marketdata_core::ReconnectionConfig,
    health_check_config: marketdata_core::HealthCheckConfig,
    reader_name: &'static str,
    callbacks: Arc<CallbackRegistry>,
    /// Begun as `connect_async()` was run, not as its task was: a
    /// `disconnect()` in between ends it (#568).
    attempt: Attempt<Readers>,
    parked_readers: Arc<ParkedReaders>,
    messages_dropped: Arc<Mutex<Option<marketdata_core::MessagesDroppedHandle>>>,
    last_disconnect: LastDisconnect,
    reconnect_conflict: marketdata_core::ReconnectConflictHandle,
    credentials: marketdata_core::CredentialsHandle,
    test_panic: Option<String>,
    /// For the sync methods called on the connection, which run on the
    /// client's own runtime.
    lease: RuntimeLease,
    idle: IdleRuntime,
}

impl AsyncConnect {
    async fn run(self) -> PyResult<()> {
        let Self {
            config,
            reconnect_config,
            health_check_config,
            reader_name,
            callbacks,
            attempt,
            parked_readers,
            messages_dropped,
            last_disconnect,
            reconnect_conflict,
            credentials,
            test_panic,
            lease: _lease,
            idle,
        } = self;
        hold_for_test(test_panic.as_deref(), "ws_hold_run");
        let opening = match attempt.admit().await.map_err(errors::to_py_err)? {
            Admission::Open(opening) => opening,
            // It has joined the stored connection's reconnect.
            Admission::Joined => return Ok(()),
        };
        let capacity = handoff_capacity(&config);
        let ws_client = Arc::new(marketdata_core::aio::WebSocketClient::with_full_config(
            config,
            reconnect_config,
            health_check_config,
        ));
        opening.publish(|| {
            *messages_dropped.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(ws_client.messages_dropped_handle());
        });
        // Before connect(): it warns about the previous connection's close.
        ws_client.use_reconnect_conflict_handle(&reconnect_conflict);
        ws_client.use_credentials_handle(&credentials);

        let handoff = connection_handoff(capacity, &ws_client, &idle);
        let stop = Arc::new(AtomicBool::new(false));
        let abandoned = Arc::new(AtomicBool::new(false));
        let (release_authenticated, released) = hold_authenticated();
        let reader_ended = Latch::default();
        let reader_thread = spawn_stream_reader(
            reader_name,
            ws_client.stream_receiver(),
            callbacks,
            Arc::clone(&handoff),
            Arc::clone(&stop),
            opening.delivered(),
            last_disconnect,
            // The event loop decides how long the program runs (#383).
            None,
            Arc::clone(&abandoned),
            test_panic.clone(),
            released,
            None,
            idle,
            InFlight(reader_ended.clone()),
        )?;

        hold_for_test(test_panic.as_deref(), "ws_hold_open");
        let reader = ConnectingReader {
            thread: reader_thread,
            stop: Arc::clone(&stop),
            release: Some(release_authenticated),
            ended: reader_ended,
        };
        // From here a `disconnect()` gets the client to abort (#143).
        let handshake = match opening.handshake(Arc::clone(&ws_client), reader) {
            Ok(handshake) => handshake,
            Err(reader) => {
                give_up_unopened(ws_client, reader, &parked_readers);
                return Err(errors::to_py_err(marketdata_core::MarketDataError::ConnectionAborted));
            }
        };
        let stop_on_drop = Arc::clone(&stop);

        // Connect without holding GIL
        let result = ws_client.connect().await;
        // Should the connect have failed, its stream is to end.
        drop(ws_client);
        inject_test_delay(test_panic.as_deref(), "ws_slow_settle");
        let outcome = settle_connect(handshake, &parked_readers, result, |client, reader| {
            WebSocketState {
                handoff,
                stop,
                reader: Some(reader),
                keepalive: None,
                held: std::sync::Weak::new(),
                close_on_drop: Some(CloseOnDrop {
                    client: Some(Arc::clone(client)),
                    stop: stop_on_drop,
                    abandoned,
                }),
            }
        });
        inject_test_delay_async(test_panic.as_deref(), "ws_slow_release").await;
        match outcome {
            ConnectOutcome::Installed(lost_keepalive) => {
                // No keepalive of its own to wait for (#383).
                if let Some(lost) = lost_keepalive {
                    lost.release();
                }
                Ok(())
            }
            ConnectOutcome::Failed(e, returns, hold) => {
                // See `connect`: callbacks for the failure fire before we raise.
                // Not a join: a new connect may end the wait.
                let _ = tokio::task::spawn_blocking(move || returns.wait()).await;
                join_reader_thread_async(hold.reclaim().map(|reader| reader.thread)).await;
                Err(errors::to_py_err(e))
            }
            ConnectOutcome::Aborted(e) => Err(errors::to_py_err(e)),
        }
    }
}

/// A connection's queue for `messages()`. Once the connection is over for
/// good the reader no longer waits for an iterator while none is alive: it has
/// to reach the end, to let the program exit (#416) and the runtime go. With
/// an idle iterator alive, the runtime goes without waiting for the reader.
fn connection_handoff(
    capacity: Option<usize>,
    client: &marketdata_core::aio::WebSocketClient,
    idle: &IdleRuntime,
) -> Arc<Handoff> {
    let idle = idle.clone();
    Arc::new(
        Handoff::new(capacity)
            .unbounded_once_closed(client.state_handle())
            .when_stalled_after_close(move || idle.release()),
    )
}

/// The awaitable of `__aenter__`: connects, then resolves to the client, so
/// `async with ws.stock as client` binds the client rather than `None`.
fn aenter_awaitable<'py>(
    py: Python<'py>,
    connect: AsyncConnect,
    client: Py<PyAny>,
) -> PyResult<Bound<'py, PyAny>> {
    let client = Held::new(client);
    future_into_py(py, async move {
        connect.run().await?;
        Ok(client.into_inner())
    })
}

/// What `disconnect_async()` waits for, once it is run.
///
/// `from_callback`: whether it was created in a callback.
///
/// The close runs as a task of its own: cancelling the awaitable — with
/// `asyncio.wait_for()`, say — only stops waiting for it.
fn disconnect_async_awaitable<'py>(
    py: Python<'py>,
    slot: Slot,
    parked_readers: Arc<ParkedReaders>,
    closing: Closing,
    hold: RuntimeHold,
    from_callback: bool,
) -> PyResult<Bound<'py, PyAny>> {
    // Here, not in the task: the task runs on a runtime thread, while a
    // callback awaiting it — with `asyncio.run()`, say — holds its stream
    // reader until it completes (#280). It may be run in another callback than
    // the one, if any, that created it.
    let from_callback = from_callback || on_stream_reader();
    let (done, finished) = tokio::sync::oneshot::channel::<Result<(), Held<PyErr>>>();
    // First, as it fails without an event loop.
    let awaitable = future_into_py(py, async move {
        finished
            .await
            .map_err(|_| {
                pyo3::exceptions::PyRuntimeError::new_err("disconnect_async() did not finish")
            })?
            .map_err(Held::into_inner)?;
        Ok(exit_gate::NONE)
    })?;
    // Before this returns, so a `disconnect()` that follows waits for it.
    let (in_flight, earlier) = closing.start();
    // Here too: a `connect_async()` run after this one is not to be found, and
    // aborted, by it (#568).
    let target = CloseTarget::take(&slot, from_callback, None);
    let close = close_connection(target, parked_readers, from_callback);
    exit_gate::spawn(&awaitable, async move {
        // Nobody may be waiting for it any more.
        let result = close.await.map_err(Held::new);
        // A connection made by `connect()` runs on the client's runtime, which
        // a connect that fails meanwhile is not to free.
        drop(hold);
        // A close that found nothing to do still returns only once the one
        // that did has.
        if !from_callback && !earlier.is_empty() {
            let _ = tokio::task::spawn_blocking(move || {
                earlier.iter().for_each(Latch::wait);
            })
            .await;
        }
        drop(in_flight);
        let _ = done.send(result);
    })?;
    Ok(awaitable)
}

/// What `disconnect_async()` does; see `ProductClient::disconnect`.
async fn close_connection(
    mut target: CloseTarget,
    parked_readers: Arc<ParkedReaders>,
    from_callback: bool,
) -> PyResult<()> {
    let held = target.live.as_ref().map(|live| live.own.held.clone());
    let readers = std::mem::take(&mut target.readers);

    if target.found {
        target.disconnect().await;
        // Note: do NOT manually invoke_disconnect — core's disconnect()
        // emits ConnectionEvent::Disconnected on its stream and the
        // stream reader fires the user callback.
        //
        // Nothing else to release: this path runs on
        // pyo3-async-runtimes' runtime, not the client's, and
        // core's disconnect() has already stopped the dispatch and
        // writer tasks, so dropping the client closes its stream
        // (#54).
    }
    drop(target);

    for reader in readers {
        join_reader_thread_async(reader).await;
    }
    // See `join_parked_reader_threads`.
    if !from_callback {
        join_parked_reader_threads_async(&parked_readers).await;
        if let Some(held) = held {
            exit_gate::attach(|py| release_client(py, &held));
        }
    }

    Ok(())
}

/// The `disconnect_async()` closes still running, for a later disconnect to
/// wait for.
#[derive(Clone, Default)]
struct Closing(Arc<Mutex<Vec<(u32, Latch)>>>);

/// Releases the latch of a close, or of a stream reader, when it is over,
/// however it ends.
struct InFlight(Latch);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl Closing {
    /// Register a close; returns the ones already running too.
    fn start(&self) -> (InFlight, Vec<Latch>) {
        let mut closes = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let earlier = Self::running(&mut closes);
        let latch = Latch::default();
        closes.push((std::process::id(), latch.clone()));
        (InFlight(latch), earlier)
    }

    fn in_flight(&self) -> Vec<Latch> {
        let mut closes = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::running(&mut closes)
    }

    fn running(closes: &mut Vec<(u32, Latch)>) -> Vec<Latch> {
        // A forked child does not have the threads running its parent's.
        let pid = std::process::id();
        closes.retain(|(owner, latch)| *owner == pid && !latch.wait_timeout(Duration::ZERO));
        closes.iter().map(|(_, latch)| latch.clone()).collect()
    }
}

/// Resolve `subscribe()` / `subscribe_async()`'s dual-shape input into
/// owned, Send-safe data: `(channel, symbols, modifier)`. `method` names the
/// caller in the error for a first argument of the wrong type.
fn resolve_subscribe_args(
    method: &str,
    channel: &Bound<'_, PyAny>,
    symbol: Option<&str>,
    symbols: Option<Vec<String>>,
    flag: Option<bool>,
    modifier: Modifier,
) -> PyResult<(String, Vec<String>, bool)> {
    if let Ok(d) = channel.cast::<PyDict>() {
        let d = &without_none(method, d)?;
        // The dict is the whole call, as in the 1.x `subscribe(params)`;
        // arguments next to it used to be dropped (#294).
        if symbol.is_some() || symbols.is_some() || flag.is_some() {
            return Err(pyo3::exceptions::PyTypeError::new_err(format!(
                "{method}(): pass either a dict or the channel with symbol / symbols / {}, not both",
                modifier.kwarg
            )));
        }
        extract_subscribe_dict(method, d, modifier)
    } else if let Ok(s) = channel.extract::<String>() {
        let syms = resolve_symbol_args("subscribe", symbol, symbols)?;
        Ok((s, syms, flag.unwrap_or(false)))
    } else {
        Err(pyo3::exceptions::PyTypeError::new_err(
            format!("{method}() first argument must be a dict or channel string"),
        ))
    }
}

/// The connected core client for `subscribe_async()` / `unsubscribe_async()`.
fn subscribe_async_client(slot: &Slot) -> PyResult<Arc<marketdata_core::aio::WebSocketClient>> {
    slot.client().ok_or_else(not_connected)
}

/// The coroutine of `measure_latency_async()`.
fn measure_latency_coroutine<'py>(
    py: Python<'py>,
    name: &'static str,
    slot: Slot,
    timeout_ms: Option<u64>,
) -> PyResult<Bound<'py, PyAny>> {
    let timeout = timeout_ms.map(Duration::from_millis);
    coroutine(py, name, async move {
        let ws_client = slot
            .client()
            .ok_or_else(|| errors::to_py_err(marketdata_core::MarketDataError::ClientClosed))?;
        ws_client
            .measure_latency(timeout)
            .await
            .map(|rtt| rtt.as_secs_f64() * 1000.0)
            .map_err(errors::to_py_err)
    })
}

/// What sets one product's client apart from the other's.
struct ProductSpec {
    stream: WsProduct,
    /// Name of the thread that reads the stream.
    reader_name: &'static str,
    /// Name of the thread that keeps the program running while a blocking
    /// `connect()`'s connection lasts (#383).
    keepalive_name: &'static str,
    /// The production endpoint, for a client built with a bad `base_url`.
    fallback_config: fn(marketdata_core::AuthRequest) -> marketdata_core::ConnectionConfig,
}

static STOCK: ProductSpec = ProductSpec {
    stream: WsProduct::Stock,
    reader_name: "stock_ws_stream",
    keepalive_name: "fugle_marketdata-stock-keepalive",
    fallback_config: marketdata_core::ConnectionConfig::fugle_stock,
};

static FUTOPT: ProductSpec = ProductSpec {
    stream: WsProduct::FutOpt,
    reader_name: "futopt_ws_stream",
    keepalive_name: "fugle_marketdata-futopt-keepalive",
    fallback_config: marketdata_core::ConnectionConfig::fugle_futopt,
};

/// What `StockWebSocketClient` and `FutOptWebSocketClient` share: the
/// connection state and the implementation of every sync method (#281). The
/// two pyclasses deref to it, so their `#[pymethods]` keep only the Python
/// signatures, docstrings and each product's channel and subscription types.
/// `pub` only because the pyclasses' `Deref` names it; the module is private.
pub struct ProductClient {
    product: &'static ProductSpec,
    auth: marketdata_core::AuthRequest,
    base_url: Option<String>,
    stock_version: marketdata_core::websocket::StockVersion,
    futopt_version: marketdata_core::websocket::FutOptVersion,
    reconnect_config: ReconnectConfig,
    health_check_config: HealthCheckConfig,
    tls: marketdata_core::TlsConfig,
    message_queue: MessageQueueSettings,
    auth_timeout: Duration,
    /// The credential every core client this one builds authenticates with,
    /// for `set_credentials()` to change between and during connections
    /// (#322).
    credentials: marketdata_core::CredentialsHandle,
    /// What the connections of this process are made of; see [`Session`].
    session: PerProcess<Session>,
}

/// What `__exit__` raises, given how the disconnect went. Raising would replace
/// the block's own exception, so with one a failed disconnect is only reported,
/// to `sys.unraisablehook`.
fn exit_result(
    closed: PyResult<()>,
    exc_type: &Bound<'_, PyAny>,
    client: &Bound<'_, PyAny>,
) -> PyResult<()> {
    match closed {
        Err(e) if !exc_type.is_none() => {
            e.write_unraisable(exc_type.py(), Some(client));
            Ok(())
        }
        closed => closed,
    }
}

/// What a product client's connections are made of, one for each process
/// that uses the client (#424).
///
/// A forked child has its parent's memory but not the threads running the
/// connection, and shares the parent's socket and, on Linux, its epoll
/// instance: closing or dropping any of it there would end the parent's
/// connection, and a lock a vanished thread held is never released. So the
/// child starts over with a new `Session`, unconnected, and leaves the
/// inherited one as it is: never locked, apart from the callbacks, and never
/// dropped.
struct Session {
    callbacks: Arc<CallbackRegistry>,
    /// The connection, and the connect in progress for `disconnect()` to
    /// abort (#143). Locked after `runtime`, if that is locked too.
    slot: Slot,
    runtime: RuntimeCell,
    // Background thread control
    parked_readers: Arc<ParkedReaders>,
    /// Dropped-message count of the current or last connection; outlives the
    /// core client, which `disconnect()` drops.
    messages_dropped: Arc<Mutex<Option<marketdata_core::MessagesDroppedHandle>>>,
    /// The last disconnect of any of this client's connections; never
    /// cleared, so it outlives `disconnect()` and a reconnect (#293).
    last_disconnect: LastDisconnect,
    /// Carries a close made soon after an automatic reconnect to the next
    /// `connect()`, whose core client is a new one, for the 3006 warning
    /// (#226, #242).
    reconnect_conflict: marketdata_core::ReconnectConflictHandle,
    closing: Closing,
    /// Made by a forked child, to replace its parent's.
    forked: bool,
}

impl Session {
    fn new(callbacks: CallbackRegistry, forked: bool) -> Self {
        let parked_readers = Arc::new(ParkedReaders::default());
        Self {
            callbacks: Arc::new(callbacks),
            slot: Slot::new(Readers { parked: Arc::clone(&parked_readers) }),
            runtime: RuntimeCell::default(),
            parked_readers,
            messages_dropped: Arc::new(Mutex::new(None)),
            last_disconnect: Arc::new(Mutex::new(None)),
            reconnect_conflict: marketdata_core::ReconnectConflictHandle::default(),
            closing: Closing::default(),
            forked,
        }
    }
}

/// A blocking connection keeps its client until it ends (#416), so a client
/// freed while one is still up is one whose `connect()` could not start its
/// keepalive thread. Its connection closes with it: the reader is no longer to
/// wait for a `messages()` iterator to make room.
/// Only the session of the dropping process is dropped (#424).
impl Drop for Session {
    fn drop(&mut self) {
        self.slot.with_stored(|live| {
            if let Some(live) = live {
                if live.own.keepalive.is_some() && !has_ended(&live.client.state()) {
                    live.own.stop.store(true, Ordering::SeqCst);
                }
            }
        });
    }
}

impl ProductClient {
    #[allow(clippy::too_many_arguments)]
    fn new(
        product: &'static ProductSpec,
        auth: marketdata_core::AuthRequest,
        base_url: Option<String>,
        stock_version: marketdata_core::websocket::StockVersion,
        futopt_version: marketdata_core::websocket::FutOptVersion,
        reconnect_config: ReconnectConfig,
        health_check_config: HealthCheckConfig,
        tls: marketdata_core::TlsConfig,
        message_queue: MessageQueueSettings,
        auth_timeout: Duration,
        credentials: marketdata_core::CredentialsHandle,
    ) -> Self {
        Self {
            product,
            auth,
            base_url,
            stock_version,
            futopt_version,
            reconnect_config,
            health_check_config,
            tls,
            message_queue,
            auth_timeout,
            credentials,
            session: PerProcess::new(Session::new(CallbackRegistry::new(), false)),
        }
    }

    /// This process's [`Session`], made on the first use in a forked child,
    /// with the callbacks registered on the parent's. Call attached.
    fn session(&self) -> &Session {
        self.session.get(|inherited| {
            Python::attach(|py| Session::new(inherited.callbacks.fork_copy(py), true))
        })
    }

    /// Whether the GC may see, and clear, the callbacks (#313): only while
    /// nothing else holds them. A stream reader or a connect in progress does
    /// — it calls them, so they stay alive as long as the connection does,
    /// as with no cycle. Only Python code (`connect()`) adds a holder, which
    /// a client the GC found unreachable cannot run — but for a finalizer,
    /// between `traverse` and `clear`: `clear` then leaves the callbacks.
    ///
    /// That holds as long as `Session::callbacks` is cloned only on a thread
    /// attached to Python (now `async_connect` and `connect`), and no Python
    /// code runs while its write lock is held. Otherwise the count, or a
    /// `try_read`, could change between the passes of one collection, and
    /// callbacks still in use could be cleared without a word.
    fn callbacks_unshared(session: &Session) -> bool {
        Arc::strong_count(&session.callbacks) == 1
    }

    // The GC is not to make a session: a forked child that has not used the
    // client yet shows it nothing, and so keeps the inherited callbacks.

    fn traverse(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
        if let Some(session) = self.session.current().filter(|s| Self::callbacks_unshared(s)) {
            session.callbacks.traverse(visit)?;
        }
        Ok(())
    }

    fn clear(&self) {
        if let Some(session) = self.session.current().filter(|s| Self::callbacks_unshared(s)) {
            session.callbacks.clear();
        }
    }

    fn set_credentials(
        &self,
        api_key: Option<String>,
        bearer_token: Option<String>,
        sdk_token: Option<String>,
    ) -> PyResult<()> {
        let auth = marketdata_core::Auth::from_credentials(api_key, bearer_token, sdk_token)
            .map_err(crate::errors::to_py_err)?;
        self.credentials.set(auth).map_err(crate::errors::to_py_err)
    }

    fn build_config(&self) -> marketdata_core::ConnectionConfig {
        // `base_url` was already validated in `WebSocketClient::new`, so the
        // only way this can fail is a caller constructing the product client
        // directly — fall back to the production endpoint rather than panic.
        let mut config = build_stream_config(
            &self.auth,
            self.base_url.as_deref(),
            self.product.stream,
            self.stock_version,
            self.futopt_version,
        )
        .unwrap_or_else(|_| (self.product.fallback_config)(self.auth.clone()));
        config.tls = self.tls.clone();
        self.message_queue.apply(&mut config);
        config.auth_timeout = self.auth_timeout;
        config
    }

    /// Frees the runtime once no connection of this client needs it.
    fn idle_runtime(&self) -> IdleRuntime {
        let session = self.session();
        let slot = session.slot.downgrade();
        IdleRuntime::new(&session.runtime, move || {
            let Some(slot) = slot.upgrade() else { return Stored::Empty };
            match slot.client() {
                Some(client) if has_ended(&client.state()) => Stored::Ended(client),
                Some(_) => Stored::InUse,
                None => Stored::Empty,
            }
        })
    }

    fn lease_runtime(&self) -> PyResult<RuntimeLease> {
        RuntimeLease::new(&self.session().runtime, self.idle_runtime()).map_err(runtime_err)
    }

    /// What `connect_async()` / `__aenter__` take from this client.
    fn async_connect(&self) -> PyResult<AsyncConnect> {
        let session = self.session();
        let attempt = session.slot.begin();
        Ok(AsyncConnect {
            config: self.build_config(),
            reconnect_config: self.reconnect_config.to_core(),
            health_check_config: self.health_check_config.to_core(),
            reader_name: self.product.reader_name,
            callbacks: Arc::clone(&session.callbacks),
            attempt,
            parked_readers: Arc::clone(&session.parked_readers),
            messages_dropped: Arc::clone(&session.messages_dropped),
            last_disconnect: Arc::clone(&session.last_disconnect),
            reconnect_conflict: session.reconnect_conflict.clone(),
            credentials: self.credentials.clone(),
            test_panic: test_panic_site(),
            lease: self.lease_runtime()?,
            idle: self.idle_runtime(),
        })
    }

    /// Run `f` on the live core client with the GIL released; raises if not
    /// connected.
    fn block_on_live<F, Fut, T>(&self, py: Python<'_>, f: F) -> PyResult<T>
    where
        F: FnOnce(Arc<marketdata_core::aio::WebSocketClient>) -> Fut,
        Fut: std::future::Future<Output = Result<T, marketdata_core::MarketDataError>> + Send,
        T: Send,
    {
        let session = self.session();
        let (inner, runtime) = live_handles(&session.slot, &session.runtime)?;
        block_on_detached(py, runtime, f(inner)).map_err(errors::to_py_err)
    }

    /// Close what a `connect()` that a signal handler ended may leave: the
    /// connection it was making, had just made, or whose reconnect it was
    /// waiting for.
    ///
    /// Without waiting for the callbacks: one of them may be what the handler
    /// interrupted the wait for.
    ///
    /// `pid`: the process that called `connect()`. A child that the handler
    /// forked has nothing of that connect, and what it may have connected
    /// itself is not to be closed.
    fn close_interrupted(&self, py: Python<'_>, pid: u32) {
        if std::process::id() != pid {
            return;
        }
        if let Err(e) = self.close(py, true) {
            e.write_unraisable(py, None);
        }
    }

    /// Run `fut`, a part of a blocking `connect()`, on `runtime` with the GIL
    /// released. If a signal handler raises meanwhile, everything is closed
    /// before this returns: `fut` has ended, its result dropped (#498).
    ///
    /// `pid`: the process that called `connect()`. One that a signal handler
    /// forked gets an error, whatever the result.
    ///
    /// `step` names it to a test.
    fn connect_step<F>(
        &self,
        py: Python<'_>,
        step: &'static str,
        pid: u32,
        runtime: SharedRuntime,
        fut: F,
    ) -> PyResult<F::Output>
    where
        F: std::future::Future + Send + 'static,
        F::Output: Send + 'static,
    {
        // The caller's lease keeps another reference to the runtime, so the
        // worker does not shut it down.
        let work = OwnProcess::new((runtime, fut));
        #[cfg(debug_assertions)]
        let slot = self.session().slot.clone();
        let work = move || {
            // Forked before the work began: the runtime's threads are not here.
            let (runtime, fut) = work.into_own()?;
            // Wrapped on this thread already: should a handler fork once the
            // result is in, the child drops it where it waits, before anything
            // here gets to see it.
            let result = OwnProcess::new(runtime.block_on(fut));
            #[cfg(debug_assertions)]
            hold_outcome_for_test(step, &slot);
            Some(result)
        };
        #[cfg(not(debug_assertions))]
        let _ = step;
        let result = interruptible::run(py, &CONNECT, work).map_err(|interrupted| {
            self.close_interrupted(py, pid);
            if let Some(worker) = interrupted.worker {
                // The close ended what it was waiting for.
                let _ = py.detach(|| worker.join());
            }
            interrupted.error
        })?;
        still_in(pid)?;
        result.ok_or_else(forked)?.own()
    }

    /// The blocking `connect()`, and `__enter__`. `owner` is the Python object
    /// holding this client.
    ///
    /// Raising what a signal handler raised, it leaves no connection (#498).
    fn connect(&self, py: Python<'_>, owner: Py<PyAny>) -> PyResult<()> {
        let pid = std::process::id();
        let connected = self.open(py, pid, owner)?.map_err(errors::to_py_err);
        // Last of all: a signal that came since the last look would otherwise
        // be raised just after this returned, connected. What a handler raises
        // goes before the error of a failed attempt, which has nothing to
        // close: what is connected now, a callback or another thread made.
        py.check_signals().inspect_err(|_| {
            if connected.is_ok() {
                self.close_interrupted(py, pid);
            }
        })?;
        still_in(pid)?;
        connected
    }

    /// The inner result is that of the attempt; the outer error is what a
    /// signal handler raised, or tells that one forked and this is the child.
    ///
    /// `pid`: this process, as `connect()` was called.
    fn open(
        &self,
        py: Python<'_>,
        pid: u32,
        owner: Py<PyAny>,
    ) -> PyResult<Result<(), marketdata_core::MarketDataError>> {
        let session = self.session();
        // Before anything else: a `disconnect()` from here on ends it (#568).
        let attempt = session.slot.begin();
        #[cfg(debug_assertions)]
        py.detach(|| hold_for_test(test_panic_site().as_deref(), "ws_hold_run"));
        // Before the admission: it runs on this runtime.
        let mut lease = OwnProcess::new(self.lease_runtime()?);
        let runtime = lease.value.current().map_err(runtime_err)?;
        let admission = self.connect_step(py, "admission", pid, runtime, attempt.admit())?;
        let opening = match admission {
            Ok(Admission::Open(opening)) => OwnProcess::new(opening),
            // It has joined the stored connection's reconnect.
            Ok(Admission::Joined) => return Ok(Ok(())),
            Err(e) => return Ok(Err(e)),
        };
        // Again: the admission ran with the GIL released, where a
        // `disconnect()` may have taken the runtime.
        let runtime = lease.value.current().map_err(runtime_err)?;
        let test_panic = test_panic_site();

        // Create WebSocket client with full config
        let config = self.build_config();
        let capacity = handoff_capacity(&config);
        let ws_client = Arc::new(marketdata_core::aio::WebSocketClient::with_full_config(
            config,
            self.reconnect_config.to_core(),
            self.health_check_config.to_core(),
        ));
        opening.value.publish(|| {
            *session.messages_dropped.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(ws_client.messages_dropped_handle());
        });
        // Before connect(): it warns about the previous connection's close.
        ws_client.use_reconnect_conflict_handle(&session.reconnect_conflict);
        ws_client.use_credentials_handle(&self.credentials);

        // Once the connection is over for good the reader no longer waits for
        // an iterator: nobody may ever read, and it has to reach the end to
        // let the program exit (#416).
        let idle = self.idle_runtime();
        let handoff = connection_handoff(capacity, &ws_client, &idle);
        let stop = Arc::new(AtomicBool::new(false));
        // Given to the reader before the connect: should the connection end
        // before its thread starts, that thread returns at once (#383).
        let keepalive = Latch::default();
        let (release_authenticated, released) = hold_authenticated();
        let reader_ended = Latch::default();
        let await_authenticated = Latch::default();
        let delivered_first = AuthenticatedDelivered(await_authenticated.clone());
        let reader_thread = spawn_stream_reader(
            self.product.reader_name,
            ws_client.stream_receiver(),
            Arc::clone(&session.callbacks),
            Arc::clone(&handoff),
            Arc::clone(&stop),
            opening.value.delivered(),
            Arc::clone(&session.last_disconnect),
            Some(keepalive.clone()),
            Arc::default(),
            test_panic.clone(),
            released,
            Some(delivered_first),
            idle,
            InFlight(reader_ended.clone()),
        )?;

        py.detach(|| hold_for_test(test_panic.as_deref(), "ws_hold_open"));
        let reader = ConnectingReader {
            thread: reader_thread,
            stop: Arc::clone(&stop),
            release: Some(release_authenticated),
            ended: reader_ended,
        };
        // From here a `disconnect()` gets the client to abort (#143).
        let handshake = match opening.own()?.handshake(Arc::clone(&ws_client), reader) {
            Ok(handshake) => OwnProcess::new(handshake),
            Err(reader) => {
                give_up_unopened(ws_client, reader, &session.parked_readers);
                return Ok(Err(marketdata_core::MarketDataError::ConnectionAborted));
            }
        };

        // Handed to the keepalive thread once connected.
        let held: Arc<HeldClient> = Arc::new(Mutex::new(Some(Held::new(owner))));

        // Connect with the GIL released: the handshake and auth ack may come
        // from a server that needs this interpreter to run (#39).
        let delay = test_panic.clone();
        let result = self.connect_step(py, "connect", pid, runtime, async move {
            let result = ws_client.connect().await;
            inject_test_delay(delay.as_deref(), "ws_slow_settle");
            result
        })?;

        let outcome =
            settle_connect(handshake.own()?, &session.parked_readers, result, |_, reader| {
                WebSocketState {
                    handoff,
                    stop,
                    reader: Some(reader),
                    keepalive: Some(keepalive.clone()),
                    held: Arc::downgrade(&held),
                    close_on_drop: None,
                }
            });
        #[cfg(debug_assertions)]
        py.detach(|| inject_test_delay(test_panic.as_deref(), "ws_slow_release"));
        match outcome {
            ConnectOutcome::Installed(lost_keepalive) => {
                // The lost connection's keepalive goes only once this one's
                // thread has started, so the program never stands without
                // one (#383).
                let started = start_keepalive(py, pid, &keepalive, self.product.keepalive_name, held);
                // Before the latches: a thread of the parent may have held
                // their locks as it forked.
                if std::process::id() != pid {
                    return started.and_then(|()| still_in(pid)).map(Ok);
                }
                if let Some(lost) = lost_keepalive {
                    lost.release();
                }
                started
                    .and_then(|()| wait_for_authenticated(py, &await_authenticated, pid))
                    .inspect_err(|_| {
                        if std::process::id() == pid {
                            keepalive.release();
                        }
                        self.close_interrupted(py, pid);
                    })
                    .map(Ok)
            }
            ConnectOutcome::Failed(e, returns, hold) => {
                // The client is gone, which ends the stream; the reader first
                // delivers `unauthenticated` / `error`, so they fire before
                // we raise, unless a new connect meanwhile ends the wait.
                py.detach(|| {
                    hold_for_test(test_panic.as_deref(), "ws_hold_failed");
                    returns.wait()
                });
                if let Some(reader) = hold.reclaim() {
                    join_reader_thread(py, reader.thread);
                }
                Ok(Err(e))
            }
            // The `disconnect()` that aborted this connect waits for the
            // reader, whose stream ended when it closed the client (#441).
            ConnectOutcome::Aborted(e) => Ok(Err(e)),
        }
    }

    fn disconnect(&self, py: Python<'_>) -> PyResult<()> {
        self.close(py, on_stream_reader())
    }

    /// `from_callback`: whether to close as from a callback, without waiting
    /// for the callbacks. Their threads are left to the next `disconnect()`.
    fn close(&self, py: Python<'_>, from_callback: bool) -> PyResult<()> {
        let session = self.session();
        // Take ownership of the runtime so dropping it aborts every
        // spawned task (dispatch, writer, health check). Without this,
        // those tasks keep their Arc<WebSocketClient> clones alive, the
        // stream never closes, and the stream reader blocks forever on
        // receive() — preventing Python from shutting down. A connect in
        // progress holds its own clone, so the runtime outlives this call
        // until core aborts that connect (#143).
        let mut target = {
            let mut runtime = session.runtime.lock().map_err(lock_err)?;
            CloseTarget::take(&session.slot, from_callback, Some(&mut runtime))
        };
        let held = target.live.as_ref().map(|live| live.own.held.clone());
        let readers = std::mem::take(&mut target.readers);

        if target.found {
            // None is left once the connection has ended by itself.
            let rt = match target.runtime.take() {
                Some(rt) => rt,
                None => current_thread_runtime().map_err(runtime_err)?,
            };
            // The close handshake waits on the server, so release the GIL (#39).
            py.detach(move || {
                rt.block_on(target.disconnect());
                // `rt` drops first. The runtime shuts down once every
                // clone is gone — a connect racing this call holds its
                // own until it returns — which aborts all spawned tasks
                // and drops their futures, releasing every
                // Arc<WebSocketClient> clone they held. `target` drops
                // next → core's WebSocketClient drops → its stream
                // closes → the stream reader drains it and exits cleanly.
                drop(rt);
                drop(target);
            });

            // Note: do NOT manually invoke_disconnect here. Core's
            // disconnect() emits a ConnectionEvent::Disconnected on its
            // stream, and the stream reader dispatches it to the user
            // callback. Calling it explicitly fires the
            // callback twice.
        }

        // The client is gone, so the stream reader drains and exits: the
        // `disconnect` callback has fired by the time this returns (#54).
        for reader in readers.into_iter().flatten() {
            join_reader_thread(py, reader);
        }
        // See `join_parked_reader_threads`.
        if !from_callback {
            join_parked_reader_threads(py, &session.parked_readers);
        }
        // Not left to the keepalive thread, which may not have woken yet. A
        // callback keeps the client until its reader has forwarded the end.
        if let Some(held) = held.filter(|_| !from_callback) {
            release_client(py, &held);
        }
        // A `disconnect_async()` whose caller stopped waiting may still be
        // closing. Not waited for from a callback, which that close waits
        // for, nor from a runtime thread, which may be running it.
        let closing = session.closing.in_flight();
        if !closing.is_empty()
            && !from_callback
            && tokio::runtime::Handle::try_current().is_err()
        {
            py.detach(move || closing.iter().for_each(Latch::wait));
        }

        Ok(())
    }

    /// `from_callback`: see `disconnect_async_awaitable`.
    fn disconnect_async<'py>(
        &self,
        py: Python<'py>,
        from_callback: bool,
    ) -> PyResult<Bound<'py, PyAny>> {
        let session = self.session();
        if self.nothing_since_fork()? {
            // Without the runtime the awaitables run on, which does not work
            // in a child of a parent that has used it (#424).
            // Nothing to close, but a failed connect may keep others out.
            drop(CloseTarget::take(&session.slot, from_callback, None));
            let event_loop = pyo3_async_runtimes::tokio::get_current_locals(py)?.event_loop(py);
            let done = event_loop.call_method0("create_future")?;
            done.call_method1("set_result", (py.None(),))?;
            return Ok(done);
        }
        disconnect_async_awaitable(
            py,
            session.slot.clone(),
            Arc::clone(&session.parked_readers),
            session.closing.clone(),
            RuntimeHold::new(&session.runtime, self.idle_runtime()),
            from_callback,
        )
    }

    /// In a forked child, with no connection of its own to close or wait for.
    /// A connect that failed there counts as none, and so does a stream reader
    /// that has ended.
    fn nothing_since_fork(&self) -> PyResult<bool> {
        let session = self.session();
        Ok(session.forked
            && session.slot.phase() == Phase::Idle
            && session.slot.client().is_none()
            && session
                .parked_readers
                .lock()
                .map_err(lock_err)?
                .iter()
                .all(|reader| reader.handle.is_finished())
            && session.closing.in_flight().is_empty())
    }

    fn is_connected(&self, py: Python<'_>) -> bool {
        let session = self.session();
        match live_handles(&session.slot, &session.runtime) {
            Ok((inner, runtime)) => {
                block_on_detached(py, runtime, async move { inner.is_connected().await })
            }
            Err(_) => false,
        }
    }

    fn is_closed(&self, py: Python<'_>) -> bool {
        let session = self.session();
        // `disconnect()` takes the connection out of the slot, so ask this
        // first: without it a closed client reports `False` here,
        // contradicting the `is_closed()` docstring on the pyclasses (#146).
        if session.slot.closed() {
            return true;
        }

        // None stored and never disconnected: never connected, not closed.
        let Some(inner) = session.slot.client() else { return false };

        let runtime = match session.runtime.lock() {
            Ok(g) => g.runtime.clone(),
            Err(_) => return false,
        };

        match runtime {
            Some(runtime) => block_on_detached(py, runtime, async move { inner.is_closed().await }),
            // If no runtime, use sync version
            None => inner.is_closed_sync(),
        }
    }

    fn url(&self) -> PyResult<String> {
        // `base_url` and `version` were validated in `WebSocketClient::new`,
        // so this cannot fail for a client built through it; no fallback to
        // the production endpoint (#245).
        build_stream_config(
            &self.auth,
            self.base_url.as_deref(),
            self.product.stream,
            self.stock_version,
            self.futopt_version,
        )
        .map(|config| config.url)
        .map_err(errors::to_py_err)
    }

    fn messages_dropped_total(&self) -> u64 {
        self.session().messages_dropped
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|handle| handle.total()))
            .unwrap_or(0)
    }

    fn last_disconnect(&self) -> Option<DisconnectInfo> {
        self.session().last_disconnect.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    fn messages(
        &self,
        py: Python<'_>,
        timeout_ms: Option<u64>,
        raw: bool,
    ) -> PyResult<crate::iterator::MessageIterator> {
        warn_timeout_ms_deprecated(py, timeout_ms)?;
        let handoff = self
            .session()
            .slot
            .with_stored(|live| live.map(|live| Arc::clone(&live.own.handoff)))
            .ok_or_else(not_connected)?;
        Ok(crate::iterator::MessageIterator::new(handoff, raw))
    }

    fn local_subscriptions(&self) -> Vec<String> {
        self.session().slot.client().map(|client| client.subscription_keys()).unwrap_or_default()
    }

    fn subscriptions(&self, py: Python<'_>) -> PyResult<()> {
        let request = marketdata_core::WebSocketRequest::subscriptions();
        self.block_on_live(py, move |inner| async move { inner.send(request).await })
    }

    fn ping(&self, py: Python<'_>, state: Option<String>) -> PyResult<()> {
        let request = marketdata_core::WebSocketRequest::ping(state);
        self.block_on_live(py, move |inner| async move { inner.send(request).await })
    }

    fn measure_latency(&self, py: Python<'_>, timeout_ms: Option<u64>) -> PyResult<f64> {
        let session = self.session();
        let (inner, runtime) = latency_handles(&session.slot, &session.runtime)?;
        let timeout = timeout_ms.map(Duration::from_millis);
        block_on_detached(py, runtime, async move { inner.measure_latency(timeout).await })
            .map(|rtt| rtt.as_secs_f64() * 1000.0)
            .map_err(errors::to_py_err)
    }
}

/// Stock market WebSocket client
///
/// Access via `ws.stock`
///
/// Supports both iterator-based and callback-based message consumption.
/// A background thread delivers the connection's events and messages in
/// order: each message goes to the `message` callbacks if any are registered
/// when it arrives, otherwise to `messages()` iterators.
#[pyclass]
pub struct StockWebSocketClient {
    client: ProductClient,
}

impl StockWebSocketClient {
    #[allow(clippy::too_many_arguments)]
    fn new(
        auth: marketdata_core::AuthRequest,
        base_url: Option<String>,
        stock_version: marketdata_core::websocket::StockVersion,
        futopt_version: marketdata_core::websocket::FutOptVersion,
        reconnect_config: ReconnectConfig,
        health_check_config: HealthCheckConfig,
        tls: marketdata_core::TlsConfig,
        message_queue: MessageQueueSettings,
        auth_timeout: Duration,
        credentials: marketdata_core::CredentialsHandle,
    ) -> Self {
        Self {
            client: ProductClient::new(
                &STOCK,
                auth,
                base_url,
                stock_version,
                futopt_version,
                reconnect_config,
                health_check_config,
                tls,
                message_queue,
                auth_timeout,
                credentials,
            ),
        }
    }
}

/// The async methods and tests reach the shared state through this. The
/// `#[pymethods]` call `self.client.<method>` by name: a same-named method on
/// this type would otherwise call itself.
impl std::ops::Deref for StockWebSocketClient {
    type Target = ProductClient;

    fn deref(&self) -> &ProductClient {
        &self.client
    }
}

#[pymethods]
impl StockWebSocketClient {
    /// Replace the credential this client authenticates with from its next
    /// connection attempt on: the next `connect()` or automatic reconnect.
    /// Any of the three kinds may replace any other. A connection already
    /// authenticated is not authenticated again.
    /// `ws.set_credentials()` changes both product clients'.
    ///
    /// Call it before a token expires. Rejected credentials still end
    /// automatic reconnection; set a new credential, then `connect()`.
    ///
    /// Provide exactly one, as in the constructor (empty or whitespace-only
    /// values count as not provided): api_key, bearer_token or sdk_token.
    ///
    /// Raises:
    ///     ConfigError: code 1004 if zero or multiple credentials are
    ///         provided; the current credential is then kept
    #[pyo3(signature = (*, api_key=None, bearer_token=None, sdk_token=None))]
    pub fn set_credentials(
        &self,
        api_key: Option<String>,
        bearer_token: Option<String>,
        sdk_token: Option<String>,
    ) -> PyResult<()> {
        self.client.set_credentials(api_key, bearer_token, sdk_token)
    }

    // See `ProductClient::traverse` (#313).

    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        self.client.traverse(&visit)
    }

    fn __clear__(&self) {
        self.client.clear();
    }

    /// Register a callback for an event type
    ///
    /// Supported events:
    ///   - "message" / "data": Called with message dict when data received
    ///   - "raw_message": Called with the message as the str the server sent, no dict built
    ///   - "connect" / "connected": Called when the WebSocket opens, before authentication
    ///   - "authenticated": Called with the server's `authenticated` frame (dict: `event`, `data`)
    ///     when it accepts credentials, as in 2.x
    ///   - "unauthenticated": Called with the server's rejection frame (dict: `event` "error",
    ///     `code`, `data`) when it refuses credentials, as in 2.x
    ///   - "disconnect" / "disconnected" / "close": Called with (code, reason) when connection
    ///     closed; who closed it and whether a reconnect follows are in `last_disconnect`
    ///   - "reconnect" / "reconnecting": Called when reconnecting
    ///   - "error": Called with a single `err` argument (WebSocketError instance) when error occurs
    ///
    /// A callback `==` to one already registered for the event is not added
    /// again, as in 2.x: it runs once per event.
    ///
    /// Args:
    ///     event: Event type string
    ///     callback: Python callable to invoke
    ///     listener: The 2.x name of `callback`; give one of the two
    ///
    /// Example:
    ///     ```python
    ///     def on_message(msg):
    ///         print(f"Symbol: {msg.get('symbol')}, Price: {msg.get('price')}")
    ///
    ///     ws.stock.on("message", on_message)
    ///     ```
    #[pyo3(signature = (event, callback=None, *, listener=None))]
    pub fn on(
        &self,
        event: &str,
        callback: Option<&Bound<'_, PyAny>>,
        listener: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let method = "StockWebSocketClient.on";
        let callback = required_either_name(method, "callback", callback, "listener", listener)?;
        self.session().callbacks.register(event, callback)
    }

    /// Remove callbacks for an event type
    ///
    /// Args:
    ///     event: Event type string
    ///     listener: The callback to remove (compared with `==`); one that is
    ///         not registered is ignored. Omitted or None removes every
    ///         callback for `event`. 2.x documented `off(event, listener)`
    ///         but it raised `AttributeError`.
    #[pyo3(signature = (event, listener=None))]
    pub fn off(&self, event: &str, listener: Option<&Bound<'_, PyAny>>) -> PyResult<()> {
        self.session().callbacks.unregister(event, listener)
    }

    /// Connect to WebSocket server
    ///
    /// Returns once the "authenticated" callbacks have returned and the
    /// server's `authenticated` message has reached "message" /
    /// "raw_message", as in 2.x. connect_async() does not wait for them.
    ///
    /// The connection stays up, and keeps the program running, until
    /// disconnect(), or until it closes with no reconnect to follow, whether
    /// or not the client is still referenced, as in 2.x.
    ///
    /// A background thread delivers the connection's events and messages in
    /// order: each message goes to the `message` callbacks if any are
    /// registered when it arrives, otherwise to `messages()` iterators.
    ///
    /// During an automatic reconnect it opens no connection of its own: it
    /// waits for that reconnect and returns once the connection is back and the
    /// subscriptions are re-sent, so a subscribe() afterwards follows them.
    /// Called from a callback, it holds up the callbacks until the reconnect
    /// ends.
    ///
    /// Raises:
    ///     MarketDataError: If connection fails
    ///     WebSocketError: Code 2011 if already connected or another connect is
    ///         in progress. While waiting on a reconnect: code 2010 if
    ///         disconnect() is called, code 3005 if the reconnect runs out of
    ///         attempts
    ///     AuthError: While waiting on a reconnect, if its credentials are
    ///         rejected
    ///     KeyboardInterrupt: On Ctrl+C, or whatever a signal handler raises;
    ///         the connection is then closed
    pub fn connect(slf: &Bound<'_, Self>) -> PyResult<()> {
        let owner = slf.clone().into_any().unbind();
        slf.try_borrow()?.client.connect(slf.py(), owner)
    }

    /// Disconnect from WebSocket server
    #[pyo3(signature = ())]
    pub fn disconnect(&self, py: Python<'_>) -> PyResult<()> {
        self.client.disconnect(py)
    }

    /// Check if currently connected
    #[pyo3(signature = ())]
    pub fn is_connected(&self, py: Python<'_>) -> bool {
        self.client.is_connected(py)
    }

    /// Check if client has been closed
    ///
    /// Returns True once disconnect() has closed a live connection or aborted
    /// a connect() in progress, and False again once a later connect()
    /// succeeds. This client builds a fresh core client per connect(), so it
    /// *can* be reused — see
    /// `test_connect_after_disconnect_succeeds`. Calling disconnect() on a
    /// client that was never connected closes nothing and leaves this False.
    #[pyo3(signature = ())]
    pub fn is_closed(&self, py: Python<'_>) -> bool {
        self.client.is_closed(py)
    }

    /// Subscribe to a channel for one or more symbols.
    ///
    /// Two call shapes are supported (legacy fugle-marketdata parity):
    ///
    /// **Dict shape** (matches the legacy SDK README):
    /// ```python
    /// ws.stock.subscribe({"channel": "trades", "symbol": "2330"})
    /// ws.stock.subscribe({"channel": "trades", "symbols": ["2330", "2317"]})
    /// ws.stock.subscribe({"channel": "candles", "symbol": "2330", "oddLot": True})
    /// ```
    ///
    /// **Positional shape**:
    /// ```python
    /// ws.stock.subscribe("trades", "2330")
    /// ws.stock.subscribe("trades", symbols=["2330", "2317"])
    /// ws.stock.subscribe("candles", "2330", odd_lot=True)
    /// ```
    ///
    /// The dict is the whole call, as in the legacy SDK's
    /// `def subscribe(self, params)`: `symbol` / `symbols` / `odd_lot` next
    /// to it, a key it does not take, or a non-boolean flag is a `TypeError`
    /// (#294). The flag may be spelled `oddLot`, `odd_lot` or
    /// `intradayOddLot`.
    ///
    /// `params` is the 2.x name of the first argument; give one of the two.
    #[pyo3(signature = (channel=None, symbol=None, *, symbols=None, odd_lot=None, params=None))]
    pub fn subscribe(
        &self,
        py: Python<'_>,
        channel: Option<&Bound<'_, PyAny>>,
        symbol: Option<&str>,
        symbols: Option<Vec<String>>,
        odd_lot: Option<bool>,
        params: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let channel =
            required_either_name("StockWebSocketClient.subscribe", "channel", channel, "params", params)?;
        let (channel_str, target_symbols, effective_odd_lot) =
            resolve_subscribe_args("subscribe", channel, symbol, symbols, odd_lot, ODD_LOT)?;

        // Checked before the connection, so an unknown channel is 1005 either way.
        let ch = channel_str
            .parse::<marketdata_core::Channel>()
            .map_err(errors::to_py_err)?;

        let sub = marketdata_core::StockSubscription::new(ch, target_symbols)
            .with_odd_lot(effective_odd_lot);
        self.client.block_on_live(py, move |inner| async move { inner.subscribe(sub).await })
    }

    /// Unsubscribe from a channel.
    ///
    /// By the server id from the `subscribed` message (legacy
    /// fugle-marketdata parity):
    ///
    /// ```python
    /// ws.stock.unsubscribe({"id": "abc123"})
    /// ws.stock.unsubscribe({"ids": ["abc123", "def456"]})
    /// ws.stock.unsubscribe("abc123")
    /// ws.stock.unsubscribe(ids=["abc123", "def456"])
    /// ```
    ///
    /// Or by the arguments given to `subscribe()`; `channel` is keyword-only:
    ///
    /// ```python
    /// ws.stock.unsubscribe({"channel": "trades", "symbol": "2330"})
    /// ws.stock.unsubscribe({"channel": "candles", "symbols": ["2330"], "oddLot": True})
    /// ws.stock.unsubscribe(channel="trades", symbol="2330")
    /// ws.stock.unsubscribe(channel="candles", symbols=["2330"], odd_lot=True)
    /// ```
    ///
    /// Naming a channel together with an id is 1005 `INVALID_PARAMETER`.
    ///
    /// `params` is the 2.x name of `subscription_id`; give one of the two.
    #[pyo3(signature = (subscription_id=None, *, ids=None, channel=None, symbol=None, symbols=None, odd_lot=None, params=None))]
    #[allow(clippy::too_many_arguments)]
    pub fn unsubscribe(
        &self,
        py: Python<'_>,
        subscription_id: Option<&Bound<'_, PyAny>>,
        ids: Option<Vec<String>>,
        channel: Option<String>,
        symbol: Option<&str>,
        symbols: Option<Vec<String>>,
        odd_lot: Option<bool>,
        params: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let subscription_id =
            either_name("unsubscribe", "subscription_id", subscription_id, "params", params)?;
        let args = ChannelArgs { channel, symbol, symbols, modifier: odd_lot };
        // Checked before the connection, as in `subscribe()`.
        let target_ids =
            resolve_unsubscribe_target("unsubscribe", subscription_id, ids, args, ODD_LOT)?.stock_ids()?;

        self.client
            .block_on_live(py, move |inner| async move { inner.unsubscribe(target_ids).await })
    }

    /// The endpoint this client connects to, e.g.
    /// `wss://api.fugle.tw/marketdata/v1.0/stock/streaming`: `base_url`
    /// (host and path prefix), the version segment picked by `version`, then
    /// the product path. Readable before `connect()`.
    #[getter]
    pub fn url(&self) -> PyResult<String> {
        self.client.url()
    }

    /// Messages dropped because `message_buffer` unread messages were already
    /// held (`"drop_newest"` drops the new one, `"drop_oldest"` the oldest)
    /// or because they waited longer than `message_max_age_ms`.
    ///
    /// Counted from the start of the current connection (every `connect()`
    /// or reconnect restarts it); after `disconnect()` it still reads the
    /// last connection's count. 0 before the first `connect()`.
    #[pyo3(signature = ())]
    pub fn messages_dropped_total(&self) -> u64 {
        self.client.messages_dropped_total()
    }

    /// The last disconnect: who closed the connection and whether a reconnect
    /// follows, as a `DisconnectInfo` (#293). None before the first one.
    ///
    /// Written before the `disconnect` callbacks run, so a callback reads the
    /// disconnect it is handling. Never cleared: `connect()`, a reconnect and
    /// `disconnect()` returning keep it, so it is a record of the last
    /// disconnect, not the connection state — ask `is_connected()` for that.
    /// A reconnect given up (error 3005) leaves it at the drop that started
    /// the reconnect. After a `messages()` iterator ends, this is where to
    /// find why. Should two connections overlap (a `disconnect()` from a
    /// callback, then `connect()` from another thread before that callback
    /// returns), it is the disconnect handed to the callbacks last.
    #[getter]
    pub fn last_disconnect(&self) -> Option<DisconnectInfo> {
        self.client.last_disconnect()
    }

    /// Get message iterator for consuming streaming data
    ///
    /// Returns:
    ///     MessageIterator for iterating over messages
    ///
    /// Example:
    ///     ```python
    ///     for msg in ws.stock.messages():
    ///         print(msg)
    ///     ```
    ///
    /// Iteration yields messages only: it waits while none arrive and stops
    /// once the connection is gone. `timeout_ms` is deprecated and ignored.
    ///
    /// With `raw=True` the iterator yields each message as the str the
    /// server sent instead of a dict, and no dict is built from it (#246).
    ///
    /// Callbacks and the iterator do not share messages: while a `message`
    /// or `raw_message` callback is registered, every message goes to the
    /// callbacks and the iterator receives none. Use one or the other.
    #[pyo3(signature = (timeout_ms=None, *, raw=false))]
    pub fn messages(
        &self,
        py: Python<'_>,
        timeout_ms: Option<u64>,
        raw: bool,
    ) -> PyResult<crate::iterator::MessageIterator> {
        self.client.messages(py, timeout_ms, raw)
    }

    /// Get the locally cached list of active subscription keys.
    ///
    /// Note: this is the *local* cache maintained by core's SubscriptionManager.
    /// To request the authoritative list from the server (matches the old
    /// fugle-marketdata SDK), call `subscriptions()` instead — the server's
    /// response will arrive via the registered `message` callback.
    #[pyo3(signature = ())]
    pub fn local_subscriptions(&self) -> Vec<String> {
        self.client.local_subscriptions()
    }

    /// Ask the server for its current subscription list.
    ///
    /// Sends `{"event": "subscriptions"}` to the server. The server replies
    /// asynchronously and the response is delivered via the `message` callback,
    /// matching the old `fugle-marketdata` SDK's `subscriptions()` semantics.
    ///
    /// Raises:
    ///     RuntimeError: If not connected
    #[pyo3(signature = ())]
    pub fn subscriptions(&self, py: Python<'_>) -> PyResult<()> {
        self.client.subscriptions(py)
    }

    /// Send a `ping` frame to the server (matches the old fugle-marketdata SDK).
    ///
    /// Fire and forget: the server's `pong` reply is delivered to the message
    /// handlers. To wait for it and get the round trip, use `measure_latency()`.
    ///
    /// Args:
    ///     state: Optional state string echoed back in the server's `pong` reply
    ///
    /// Raises:
    ///     RuntimeError: If not connected
    #[pyo3(signature = (state=None, *, message=None))]
    pub fn ping(&self, py: Python<'_>, state: Option<String>, message: Option<String>) -> PyResult<()> {
        let state = either_name("ping", "state", state, "message", message)?;
        self.client.ping(py, state)
    }

    /// Measure the round trip to the server: send a ping, wait for its pong,
    /// and return the time between the two in milliseconds.
    ///
    /// Works whether or not `probe_enabled` is set, and sends nothing in the
    /// background. Its pong is not delivered to the message handlers. Blocks
    /// with the GIL released.
    ///
    /// Args:
    ///     timeout_ms: How long to wait for the pong (default: 5000)
    ///
    /// Raises:
    ///     WebSocketError: Code 2010 (ClientClosed) if not connected
    ///     ConnectionError: Code 2001 if the connection closes before the pong
    ///     TimeoutError: Code 3001 if no pong arrives within `timeout_ms`
    ///     MarketDataError: Code 1005 for a `timeout_ms` of 0
    #[pyo3(signature = (timeout_ms=None))]
    pub fn measure_latency(&self, py: Python<'_>, timeout_ms: Option<u64>) -> PyResult<f64> {
        self.client.measure_latency(py, timeout_ms)
    }

    /// Connect to WebSocket server (async version)
    ///
    /// Returns a coroutine that completes when connection is established.
    /// Releases GIL during connection, enabling concurrent Python tasks.
    ///
    /// During an automatic reconnect it opens no connection of its own: it
    /// waits for that reconnect and returns once the connection is back and the
    /// subscriptions are re-sent, so a subscribe() afterwards follows them.
    /// Called from a callback, it holds up the callbacks until the reconnect
    /// ends.
    ///
    /// Keep a reference to the client while connected: once it is
    /// garbage-collected the connection is closed, with a ResourceWarning.
    ///
    /// Raises:
    ///     MarketDataError: If connection fails
    ///     WebSocketError: Code 2011 if already connected or another connect is
    ///         in progress. While waiting on a reconnect: code 2010 if
    ///         disconnect() is called, code 3005 if the reconnect runs out of
    ///         attempts
    ///     AuthError: While waiting on a reconnect, if its credentials are
    ///         rejected
    ///
    /// Example:
    ///     ```python
    ///     await ws.stock.connect_async()
    ///     ```
    pub fn connect_async<'py>(slf: Py<Self>, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        coroutine_from(py, "StockWebSocketClient.connect_async", move |py| {
            let connect = slf.borrow(py).client.async_connect()?;
            future_into_py(py, async move {
                connect.run().await?;
                Ok(exit_gate::NONE)
            })
        })
    }

    /// Disconnect from WebSocket server (async version)
    ///
    /// Returns a coroutine that completes when disconnection finishes.
    ///
    /// Example:
    ///     ```python
    ///     await ws.stock.disconnect_async()
    ///     ```
    pub fn disconnect_async<'py>(slf: Py<Self>, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        // Now, not once it runs: a callback may wait for it to run on an event
        // loop of another thread.
        let from_callback = on_stream_reader();
        coroutine_from(py, "StockWebSocketClient.disconnect_async", move |py| {
            slf.borrow(py).client.disconnect_async(py, from_callback)
        })
    }

    /// Subscribe to a channel (async version)
    ///
    /// Args:
    ///     channel: Channel name (trades, candles, books, aggregates, indices)
    ///     symbol: Stock symbol (e.g., "2330")
    ///     odd_lot: Whether to subscribe to odd lot data (default: False)
    ///
    /// Returns:
    ///     Coroutine that completes when the request is queued, without
    ///     waiting for the server's answer, a "subscribed" or "error" message.
    ///     Once it has started, cancelling it (`asyncio.wait_for()`, say) does
    ///     not take it back; do not repeat it after a timeout
    ///
    /// Example:
    ///     ```python
    ///     await ws.stock.subscribe_async("trades", "2330")
    ///     await ws.stock.subscribe_async({"channel": "trades", "symbol": "2330"})
    ///     ```
    #[pyo3(signature = (channel, symbol=None, *, symbols=None, odd_lot=None))]
    pub fn subscribe_async<'py>(
        &self,
        py: Python<'py>,
        channel: &Bound<'py, PyAny>,
        symbol: Option<&str>,
        symbols: Option<Vec<String>>,
        odd_lot: Option<bool>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let (channel_str, target_symbols, effective_odd_lot) =
            resolve_subscribe_args("subscribe_async", channel, symbol, symbols, odd_lot, ODD_LOT)?;
        let slot = self.session().slot.clone();

        coroutine(py, "StockWebSocketClient.subscribe_async", async move {
            // Parsed before the connection check; raised on await.
            let ch = channel_str
                .parse::<marketdata_core::Channel>()
                .map_err(errors::to_py_err)?;
            let ws_client = subscribe_async_client(&slot)?;
            let sub = marketdata_core::StockSubscription::new(ch, target_symbols)
                .with_odd_lot(effective_odd_lot);
            ws_client.subscribe(sub).await.map_err(errors::to_py_err)?;
            Ok(exit_gate::NONE)
        })
    }

    /// Unsubscribe from a channel (async version)
    ///
    /// Takes what `unsubscribe()` takes, but for the 2.x name `params`: the
    /// server id or `ids=`, `channel=` with `symbol=` / `symbols=` and
    /// `odd_lot=`, or a dict of either.
    ///
    /// Returns:
    ///     Coroutine that completes when the request is queued.
    ///     Once it has started, cancelling it (`asyncio.wait_for()`, say) does
    ///     not take it back; do not repeat it after a timeout
    ///
    /// Example:
    ///     ```python
    ///     await ws.stock.unsubscribe_async(channel="trades", symbol="2330")
    ///     await ws.stock.unsubscribe_async({"channel": "trades", "symbol": "2330"})
    ///     ```
    #[pyo3(signature = (subscription_id=None, *, ids=None, channel=None, symbol=None, symbols=None, odd_lot=None))]
    #[allow(clippy::too_many_arguments)]
    pub fn unsubscribe_async<'py>(
        &self,
        py: Python<'py>,
        subscription_id: Option<&Bound<'py, PyAny>>,
        ids: Option<Vec<String>>,
        channel: Option<String>,
        symbol: Option<&str>,
        symbols: Option<Vec<String>>,
        odd_lot: Option<bool>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let args = ChannelArgs { channel, symbol, symbols, modifier: odd_lot };
        let target =
            resolve_unsubscribe_target("unsubscribe_async", subscription_id, ids, args, ODD_LOT)?;
        let slot = self.session().slot.clone();

        coroutine(py, "StockWebSocketClient.unsubscribe_async", async move {
            // Before the connection check; raised on await, as in `subscribe_async()`.
            let target_ids = target.stock_ids()?;
            let ws_client = subscribe_async_client(&slot)?;
            ws_client.unsubscribe(target_ids).await.map_err(errors::to_py_err)?;
            Ok(exit_gate::NONE)
        })
    }

    /// Measure the round trip to the server (async version of
    /// `measure_latency()`); resolves to milliseconds.
    ///
    /// Args:
    ///     timeout_ms: How long to wait for the pong (default: 5000)
    #[pyo3(signature = (timeout_ms=None))]
    pub fn measure_latency_async<'py>(
        &self,
        py: Python<'py>,
        timeout_ms: Option<u64>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let slot = self.session().slot.clone();
        measure_latency_coroutine(py, "StockWebSocketClient.measure_latency_async", slot, timeout_ms)
    }

    /// Context manager support: enter
    ///
    /// Connects as `connect()` does, then gives the client itself to `as`.
    /// Interrupted by Ctrl+C, it closes the connection.
    ///
    /// Example:
    ///     ```python
    ///     with ws.stock as client:
    ///         client.subscribe("trades", "2330")
    ///         for msg in client.messages():
    ///             print(msg)
    ///     ```
    fn __enter__<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, Self>> {
        let owner = slf.clone().into_any().unbind();
        slf.try_borrow()?.client.connect(slf.py(), owner)?;
        Ok(slf.clone())
    }

    /// Context manager support: exit
    ///
    /// Disconnects as `disconnect()` does. An exception raised in the block
    /// goes on.
    fn __exit__(
        slf: &Bound<'_, Self>,
        exc_type: &Bound<'_, PyAny>,
        _exc_value: &Bound<'_, PyAny>,
        _traceback: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        let closed = slf.try_borrow()?.client.disconnect(slf.py());
        exit_result(closed, exc_type, slf.as_any())
    }

    /// Async context manager support: enter
    ///
    /// Connects, then gives the client itself to `as`.
    ///
    /// Example:
    ///     ```python
    ///     async with ws.stock as client:
    ///         await client.subscribe_async("trades", "2330")
    ///     ```
    fn __aenter__<'py>(slf: PyRef<'py, Self>, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let connect = slf.async_connect()?;
        let client: Py<StockWebSocketClient> = slf.into();
        aenter_awaitable(py, connect, client.into_any())
    }

    /// Async context manager support: exit
    ///
    /// Automatically disconnects when exiting async with block.
    fn __aexit__<'py>(
        &self,
        py: Python<'py>,
        _exc_type: &Bound<'py, PyAny>,
        _exc_value: &Bound<'py, PyAny>,
        _traceback: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        self.client.disconnect_async(py, false)
    }
}

/// FutOpt (futures and options) WebSocket client
///
/// Access via `ws.futopt`
#[pyclass]
pub struct FutOptWebSocketClient {
    client: ProductClient,
}

impl FutOptWebSocketClient {
    #[allow(clippy::too_many_arguments)]
    fn new(
        auth: marketdata_core::AuthRequest,
        base_url: Option<String>,
        stock_version: marketdata_core::websocket::StockVersion,
        futopt_version: marketdata_core::websocket::FutOptVersion,
        reconnect_config: ReconnectConfig,
        health_check_config: HealthCheckConfig,
        tls: marketdata_core::TlsConfig,
        message_queue: MessageQueueSettings,
        auth_timeout: Duration,
        credentials: marketdata_core::CredentialsHandle,
    ) -> Self {
        Self {
            client: ProductClient::new(
                &FUTOPT,
                auth,
                base_url,
                stock_version,
                futopt_version,
                reconnect_config,
                health_check_config,
                tls,
                message_queue,
                auth_timeout,
                credentials,
            ),
        }
    }
}

/// The async methods and tests reach the shared state through this. The
/// `#[pymethods]` call `self.client.<method>` by name: a same-named method on
/// this type would otherwise call itself.
impl std::ops::Deref for FutOptWebSocketClient {
    type Target = ProductClient;

    fn deref(&self) -> &ProductClient {
        &self.client
    }
}

#[pymethods]
impl FutOptWebSocketClient {
    /// Replace the credential this client authenticates with from its next
    /// connection attempt on: the next `connect()` or automatic reconnect.
    /// Any of the three kinds may replace any other. A connection already
    /// authenticated is not authenticated again.
    /// `ws.set_credentials()` changes both product clients'.
    ///
    /// Call it before a token expires. Rejected credentials still end
    /// automatic reconnection; set a new credential, then `connect()`.
    ///
    /// Provide exactly one, as in the constructor (empty or whitespace-only
    /// values count as not provided): api_key, bearer_token or sdk_token.
    ///
    /// Raises:
    ///     ConfigError: code 1004 if zero or multiple credentials are
    ///         provided; the current credential is then kept
    #[pyo3(signature = (*, api_key=None, bearer_token=None, sdk_token=None))]
    pub fn set_credentials(
        &self,
        api_key: Option<String>,
        bearer_token: Option<String>,
        sdk_token: Option<String>,
    ) -> PyResult<()> {
        self.client.set_credentials(api_key, bearer_token, sdk_token)
    }

    // See `ProductClient::traverse` (#313).

    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        self.client.traverse(&visit)
    }

    fn __clear__(&self) {
        self.client.clear();
    }

    /// Register a callback for an event type
    ///
    /// Supported events:
    ///   - "message" / "data": Called with message dict when data received
    ///   - "raw_message": Called with the message as the str the server sent, no dict built
    ///   - "connect" / "connected": Called when the WebSocket opens, before authentication
    ///   - "authenticated": Called with the server's `authenticated` frame (dict: `event`, `data`)
    ///     when it accepts credentials, as in 2.x
    ///   - "unauthenticated": Called with the server's rejection frame (dict: `event` "error",
    ///     `code`, `data`) when it refuses credentials, as in 2.x
    ///   - "disconnect" / "disconnected" / "close": Called with (code, reason) when connection
    ///     closed; who closed it and whether a reconnect follows are in `last_disconnect`
    ///   - "reconnect" / "reconnecting": Called when reconnecting
    ///   - "error": Called with a single `err` argument (WebSocketError instance) when error occurs
    ///
    /// A callback `==` to one already registered for the event is not added
    /// again, as in 2.x: it runs once per event.
    ///
    /// Args:
    ///     event: Event type string
    ///     callback: Python callable to invoke
    ///     listener: The 2.x name of `callback`; give one of the two
    #[pyo3(signature = (event, callback=None, *, listener=None))]
    pub fn on(
        &self,
        event: &str,
        callback: Option<&Bound<'_, PyAny>>,
        listener: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let method = "FutOptWebSocketClient.on";
        let callback = required_either_name(method, "callback", callback, "listener", listener)?;
        self.session().callbacks.register(event, callback)
    }

    /// Remove callbacks for an event type
    ///
    /// Args:
    ///     event: Event type string
    ///     listener: The callback to remove (compared with `==`); one that is
    ///         not registered is ignored. Omitted or None removes every
    ///         callback for `event`. 2.x documented `off(event, listener)`
    ///         but it raised `AttributeError`.
    #[pyo3(signature = (event, listener=None))]
    pub fn off(&self, event: &str, listener: Option<&Bound<'_, PyAny>>) -> PyResult<()> {
        self.session().callbacks.unregister(event, listener)
    }

    /// Connect to WebSocket server
    ///
    /// Returns once the "authenticated" callbacks have returned and the
    /// server's `authenticated` message has reached "message" /
    /// "raw_message", as in 2.x. connect_async() does not wait for them.
    ///
    /// The connection stays up, and keeps the program running, until
    /// disconnect(), or until it closes with no reconnect to follow, whether
    /// or not the client is still referenced, as in 2.x.
    ///
    /// During an automatic reconnect it opens no connection of its own: it
    /// waits for that reconnect and returns once the connection is back and the
    /// subscriptions are re-sent, so a subscribe() afterwards follows them.
    /// Called from a callback, it holds up the callbacks until the reconnect
    /// ends.
    ///
    /// Raises:
    ///     MarketDataError: If connection fails
    ///     WebSocketError: Code 2011 if already connected or another connect is
    ///         in progress. While waiting on a reconnect: code 2010 if
    ///         disconnect() is called, code 3005 if the reconnect runs out of
    ///         attempts
    ///     AuthError: While waiting on a reconnect, if its credentials are
    ///         rejected
    ///     KeyboardInterrupt: On Ctrl+C, or whatever a signal handler raises;
    ///         the connection is then closed
    #[pyo3(signature = ())]
    pub fn connect(slf: &Bound<'_, Self>) -> PyResult<()> {
        let owner = slf.clone().into_any().unbind();
        slf.try_borrow()?.client.connect(slf.py(), owner)
    }

    /// Disconnect from WebSocket server
    #[pyo3(signature = ())]
    pub fn disconnect(&self, py: Python<'_>) -> PyResult<()> {
        self.client.disconnect(py)
    }

    /// Check if currently connected
    #[pyo3(signature = ())]
    pub fn is_connected(&self, py: Python<'_>) -> bool {
        self.client.is_connected(py)
    }

    /// Check if client has been closed
    ///
    /// Returns True once disconnect() has closed a live connection or aborted
    /// a connect() in progress, and False again once a later connect()
    /// succeeds. This client builds a fresh core client per connect(), so it
    /// *can* be reused — see
    /// `test_connect_after_disconnect_succeeds`. Calling disconnect() on a
    /// client that was never connected closes nothing and leaves this False.
    #[pyo3(signature = ())]
    pub fn is_closed(&self, py: Python<'_>) -> bool {
        self.client.is_closed(py)
    }

    /// Subscribe to a channel for one or more FutOpt symbols.
    ///
    /// Two call shapes are supported (legacy fugle-marketdata parity):
    ///
    /// **Dict shape**:
    /// ```python
    /// contract = "..."  # a `symbol` from RestClient's futopt.intraday.tickers()
    /// ws.futopt.subscribe({"channel": "trades", "symbol": contract})
    /// ws.futopt.subscribe({"channel": "books", "symbol": contract, "afterHours": True})
    /// ```
    ///
    /// **Positional shape**:
    /// ```python
    /// ws.futopt.subscribe("trades", contract)
    /// ws.futopt.subscribe("books", contract, after_hours=True)
    /// ```
    ///
    /// `params` is the 2.x name of the first argument; give one of the two.
    #[pyo3(signature = (channel=None, symbol=None, *, symbols=None, after_hours=None, params=None))]
    pub fn subscribe(
        &self,
        py: Python<'_>,
        channel: Option<&Bound<'_, PyAny>>,
        symbol: Option<&str>,
        symbols: Option<Vec<String>>,
        after_hours: Option<bool>,
        params: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let channel =
            required_either_name("FutOptWebSocketClient.subscribe", "channel", channel, "params", params)?;
        let (channel_str, target_symbols, effective_after_hours) =
            resolve_subscribe_args("subscribe", channel, symbol, symbols, after_hours, AFTER_HOURS)?;

        // Checked before the connection; FutOpt has no `indices` channel.
        let ch = channel_str
            .parse::<marketdata_core::FutOptChannel>()
            .map_err(errors::to_py_err)?;

        let sub = marketdata_core::FutOptSubscription::new(ch, target_symbols)
            .with_after_hours(effective_after_hours);
        self.client.block_on_live(py, move |inner| async move { inner.subscribe_futopt(sub).await })
    }

    /// Unsubscribe from a channel.
    ///
    /// By the server id: dict shape (`{"id": "..."}` / `{"ids": [...]}`) or
    /// positional/kwargs shape (`subscription_id` / `ids=`). Or by the
    /// arguments given to `subscribe()`: `{"channel", "symbol" | "symbols",
    /// "afterHours"?}`, or `channel=` with `symbol=` / `symbols=` and
    /// `after_hours=`. Naming a channel together with an id is 1005
    /// `INVALID_PARAMETER`.
    ///
    /// `params` is the 2.x name of `subscription_id`; give one of the two.
    #[pyo3(signature = (subscription_id=None, *, ids=None, channel=None, symbol=None, symbols=None, after_hours=None, params=None))]
    #[allow(clippy::too_many_arguments)]
    pub fn unsubscribe(
        &self,
        py: Python<'_>,
        subscription_id: Option<&Bound<'_, PyAny>>,
        ids: Option<Vec<String>>,
        channel: Option<String>,
        symbol: Option<&str>,
        symbols: Option<Vec<String>>,
        after_hours: Option<bool>,
        params: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let subscription_id =
            either_name("unsubscribe", "subscription_id", subscription_id, "params", params)?;
        let args = ChannelArgs { channel, symbol, symbols, modifier: after_hours };
        // Checked before the connection, as in `subscribe()`.
        let target_ids =
            resolve_unsubscribe_target("unsubscribe", subscription_id, ids, args, AFTER_HOURS)?.futopt_ids()?;

        self.client
            .block_on_live(py, move |inner| async move { inner.unsubscribe(target_ids).await })
    }

    /// The endpoint this client connects to, e.g.
    /// `wss://api.fugle.tw/marketdata/v1.1/futopt/streaming`: `base_url`
    /// (host and path prefix), the version segment picked by `version`, then
    /// the product path. Readable before `connect()`.
    #[getter]
    pub fn url(&self) -> PyResult<String> {
        self.client.url()
    }

    /// Messages dropped because `message_buffer` unread messages were already
    /// held (`"drop_newest"` drops the new one, `"drop_oldest"` the oldest)
    /// or because they waited longer than `message_max_age_ms`.
    ///
    /// Counted from the start of the current connection (every `connect()`
    /// or reconnect restarts it); after `disconnect()` it still reads the
    /// last connection's count. 0 before the first `connect()`.
    #[pyo3(signature = ())]
    pub fn messages_dropped_total(&self) -> u64 {
        self.client.messages_dropped_total()
    }

    /// The last disconnect: who closed the connection and whether a reconnect
    /// follows, as a `DisconnectInfo` (#293). None before the first one.
    ///
    /// Written before the `disconnect` callbacks run, so a callback reads the
    /// disconnect it is handling. Never cleared: `connect()`, a reconnect and
    /// `disconnect()` returning keep it, so it is a record of the last
    /// disconnect, not the connection state — ask `is_connected()` for that.
    /// A reconnect given up (error 3005) leaves it at the drop that started
    /// the reconnect. After a `messages()` iterator ends, this is where to
    /// find why. Should two connections overlap (a `disconnect()` from a
    /// callback, then `connect()` from another thread before that callback
    /// returns), it is the disconnect handed to the callbacks last.
    #[getter]
    pub fn last_disconnect(&self) -> Option<DisconnectInfo> {
        self.client.last_disconnect()
    }

    /// Get message iterator for consuming streaming data
    ///
    /// Returns:
    ///     MessageIterator for iterating over messages
    ///
    /// Example:
    ///     ```python
    ///     for msg in ws.futopt.messages():
    ///         print(msg)
    ///     ```
    ///
    /// Iteration yields messages only: it waits while none arrive and stops
    /// once the connection is gone. `timeout_ms` is deprecated and ignored.
    ///
    /// With `raw=True` the iterator yields each message as the str the
    /// server sent instead of a dict, and no dict is built from it (#246).
    ///
    /// Callbacks and the iterator do not share messages: while a `message`
    /// or `raw_message` callback is registered, every message goes to the
    /// callbacks and the iterator receives none. Use one or the other.
    #[pyo3(signature = (timeout_ms=None, *, raw=false))]
    pub fn messages(
        &self,
        py: Python<'_>,
        timeout_ms: Option<u64>,
        raw: bool,
    ) -> PyResult<crate::iterator::MessageIterator> {
        self.client.messages(py, timeout_ms, raw)
    }

    /// Get the locally cached list of active subscription keys.
    ///
    /// Note: this is the *local* cache maintained by core's SubscriptionManager.
    /// To request the authoritative list from the server (matches the old
    /// fugle-marketdata SDK), call `subscriptions()` instead — the server's
    /// response will arrive via the registered `message` callback.
    #[pyo3(signature = ())]
    pub fn local_subscriptions(&self) -> Vec<String> {
        self.client.local_subscriptions()
    }

    /// Ask the server for its current subscription list.
    ///
    /// Sends `{"event": "subscriptions"}` to the server. The server replies
    /// asynchronously and the response is delivered via the `message` callback,
    /// matching the old `fugle-marketdata` SDK's `subscriptions()` semantics.
    ///
    /// Raises:
    ///     RuntimeError: If not connected
    #[pyo3(signature = ())]
    pub fn subscriptions(&self, py: Python<'_>) -> PyResult<()> {
        self.client.subscriptions(py)
    }

    /// Send a `ping` frame to the server (matches the old fugle-marketdata SDK).
    ///
    /// Fire and forget: the server's `pong` reply is delivered to the message
    /// handlers. To wait for it and get the round trip, use `measure_latency()`.
    ///
    /// Args:
    ///     state: Optional state string echoed back in the server's `pong` reply
    ///
    /// Raises:
    ///     RuntimeError: If not connected
    #[pyo3(signature = (state=None, *, message=None))]
    pub fn ping(&self, py: Python<'_>, state: Option<String>, message: Option<String>) -> PyResult<()> {
        let state = either_name("ping", "state", state, "message", message)?;
        self.client.ping(py, state)
    }

    /// Measure the round trip to the server: send a ping, wait for its pong,
    /// and return the time between the two in milliseconds.
    ///
    /// Works whether or not `probe_enabled` is set, and sends nothing in the
    /// background. Its pong is not delivered to the message handlers. Blocks
    /// with the GIL released.
    ///
    /// Args:
    ///     timeout_ms: How long to wait for the pong (default: 5000)
    ///
    /// Raises:
    ///     WebSocketError: Code 2010 (ClientClosed) if not connected
    ///     ConnectionError: Code 2001 if the connection closes before the pong
    ///     TimeoutError: Code 3001 if no pong arrives within `timeout_ms`
    ///     MarketDataError: Code 1005 for a `timeout_ms` of 0
    #[pyo3(signature = (timeout_ms=None))]
    pub fn measure_latency(&self, py: Python<'_>, timeout_ms: Option<u64>) -> PyResult<f64> {
        self.client.measure_latency(py, timeout_ms)
    }

    /// Connect to WebSocket server (async version)
    ///
    /// Returns a coroutine that completes when connection is established.
    /// Releases GIL during connection, enabling concurrent Python tasks.
    ///
    /// During an automatic reconnect it opens no connection of its own: it
    /// waits for that reconnect and returns once the connection is back and the
    /// subscriptions are re-sent, so a subscribe() afterwards follows them.
    /// Called from a callback, it holds up the callbacks until the reconnect
    /// ends.
    ///
    /// Keep a reference to the client while connected: once it is
    /// garbage-collected the connection is closed, with a ResourceWarning.
    ///
    /// Raises:
    ///     MarketDataError: If connection fails
    ///     WebSocketError: Code 2011 if already connected or another connect is
    ///         in progress. While waiting on a reconnect: code 2010 if
    ///         disconnect() is called, code 3005 if the reconnect runs out of
    ///         attempts
    ///     AuthError: While waiting on a reconnect, if its credentials are
    ///         rejected
    ///
    /// Example:
    ///     ```python
    ///     await ws.futopt.connect_async()
    ///     ```
    pub fn connect_async<'py>(slf: Py<Self>, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        coroutine_from(py, "FutOptWebSocketClient.connect_async", move |py| {
            let connect = slf.borrow(py).client.async_connect()?;
            future_into_py(py, async move {
                connect.run().await?;
                Ok(exit_gate::NONE)
            })
        })
    }

    /// Disconnect from WebSocket server (async version)
    ///
    /// Returns a coroutine that completes when disconnection finishes.
    ///
    /// Example:
    ///     ```python
    ///     await ws.futopt.disconnect_async()
    ///     ```
    pub fn disconnect_async<'py>(slf: Py<Self>, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        // Now, not once it runs: a callback may wait for it to run on an event
        // loop of another thread.
        let from_callback = on_stream_reader();
        coroutine_from(py, "FutOptWebSocketClient.disconnect_async", move |py| {
            slf.borrow(py).client.disconnect_async(py, from_callback)
        })
    }

    /// Subscribe to a channel (async version)
    ///
    /// Args:
    ///     channel: Channel name (trades, candles, books, aggregates)
    ///     symbol: Contract symbol, as listed by `RestClient`'s
    ///         `futopt.intraday.tickers()` (contracts expire)
    ///     after_hours: Whether to subscribe to after-hours data (default: False)
    ///
    /// Returns:
    ///     Coroutine that completes when the request is queued, without
    ///     waiting for the server's answer, a "subscribed" or "error" message.
    ///     Once it has started, cancelling it (`asyncio.wait_for()`, say) does
    ///     not take it back; do not repeat it after a timeout
    ///
    /// Example:
    ///     ```python
    ///     contract = "..."  # a `symbol` from RestClient's futopt.intraday.tickers()
    ///     await ws.futopt.subscribe_async("trades", contract)
    ///     await ws.futopt.subscribe_async({"channel": "trades", "symbol": contract})
    ///     ```
    #[pyo3(signature = (channel, symbol=None, *, symbols=None, after_hours=None))]
    pub fn subscribe_async<'py>(
        &self,
        py: Python<'py>,
        channel: &Bound<'py, PyAny>,
        symbol: Option<&str>,
        symbols: Option<Vec<String>>,
        after_hours: Option<bool>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let (channel_str, target_symbols, effective_after_hours) =
            resolve_subscribe_args("subscribe_async", channel, symbol, symbols, after_hours, AFTER_HOURS)?;
        let slot = self.session().slot.clone();

        coroutine(py, "FutOptWebSocketClient.subscribe_async", async move {
            // Parsed before the connection check; raised on await.
            let ch = channel_str
                .parse::<marketdata_core::FutOptChannel>()
                .map_err(errors::to_py_err)?;
            let ws_client = subscribe_async_client(&slot)?;
            let sub = marketdata_core::FutOptSubscription::new(ch, target_symbols)
                .with_after_hours(effective_after_hours);
            ws_client.subscribe_futopt(sub).await.map_err(errors::to_py_err)?;
            Ok(exit_gate::NONE)
        })
    }

    /// Unsubscribe from a channel (async version)
    ///
    /// Takes what `unsubscribe()` takes, but for the 2.x name `params`: the
    /// server id or `ids=`, `channel=` with `symbol=` / `symbols=` and
    /// `after_hours=`, or a dict of either.
    ///
    /// Returns:
    ///     Coroutine that completes when the request is queued.
    ///     Once it has started, cancelling it (`asyncio.wait_for()`, say) does
    ///     not take it back; do not repeat it after a timeout
    ///
    /// Example:
    ///     ```python
    ///     contract = "..."  # the symbol subscribed
    ///     await ws.futopt.unsubscribe_async(channel="trades", symbol=contract)
    ///     await ws.futopt.unsubscribe_async({"channel": "trades", "symbol": contract})
    ///     ```
    #[pyo3(signature = (subscription_id=None, *, ids=None, channel=None, symbol=None, symbols=None, after_hours=None))]
    #[allow(clippy::too_many_arguments)]
    pub fn unsubscribe_async<'py>(
        &self,
        py: Python<'py>,
        subscription_id: Option<&Bound<'py, PyAny>>,
        ids: Option<Vec<String>>,
        channel: Option<String>,
        symbol: Option<&str>,
        symbols: Option<Vec<String>>,
        after_hours: Option<bool>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let args = ChannelArgs { channel, symbol, symbols, modifier: after_hours };
        let target =
            resolve_unsubscribe_target("unsubscribe_async", subscription_id, ids, args, AFTER_HOURS)?;
        let slot = self.session().slot.clone();

        coroutine(py, "FutOptWebSocketClient.unsubscribe_async", async move {
            // Before the connection check; raised on await, as in `subscribe_async()`.
            let target_ids = target.futopt_ids()?;
            let ws_client = subscribe_async_client(&slot)?;
            ws_client.unsubscribe(target_ids).await.map_err(errors::to_py_err)?;
            Ok(exit_gate::NONE)
        })
    }

    /// Measure the round trip to the server (async version of
    /// `measure_latency()`); resolves to milliseconds.
    ///
    /// Args:
    ///     timeout_ms: How long to wait for the pong (default: 5000)
    #[pyo3(signature = (timeout_ms=None))]
    pub fn measure_latency_async<'py>(
        &self,
        py: Python<'py>,
        timeout_ms: Option<u64>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let slot = self.session().slot.clone();
        measure_latency_coroutine(py, "FutOptWebSocketClient.measure_latency_async", slot, timeout_ms)
    }

    /// Context manager support: enter
    ///
    /// Connects as `connect()` does, then gives the client itself to `as`.
    /// Interrupted by Ctrl+C, it closes the connection.
    ///
    /// Example:
    ///     ```python
    ///     contract = "..."  # a `symbol` from RestClient's futopt.intraday.tickers()
    ///     with ws.futopt as client:
    ///         client.subscribe("trades", contract)
    ///         for msg in client.messages():
    ///             print(msg)
    ///     ```
    fn __enter__<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, Self>> {
        let owner = slf.clone().into_any().unbind();
        slf.try_borrow()?.client.connect(slf.py(), owner)?;
        Ok(slf.clone())
    }

    /// Context manager support: exit
    ///
    /// Disconnects as `disconnect()` does. An exception raised in the block
    /// goes on.
    fn __exit__(
        slf: &Bound<'_, Self>,
        exc_type: &Bound<'_, PyAny>,
        _exc_value: &Bound<'_, PyAny>,
        _traceback: &Bound<'_, PyAny>,
    ) -> PyResult<()> {
        let closed = slf.try_borrow()?.client.disconnect(slf.py());
        exit_result(closed, exc_type, slf.as_any())
    }

    /// Async context manager support: enter
    ///
    /// Connects, then gives the client itself to `as`.
    ///
    /// Example:
    ///     ```python
    ///     contract = "..."  # a `symbol` from RestClient's futopt.intraday.tickers()
    ///     async with ws.futopt as client:
    ///         await client.subscribe_async("trades", contract)
    ///     ```
    fn __aenter__<'py>(slf: PyRef<'py, Self>, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let connect = slf.async_connect()?;
        let client: Py<FutOptWebSocketClient> = slf.into();
        aenter_awaitable(py, connect, client.into_any())
    }

    /// Async context manager support: exit
    ///
    /// Automatically disconnects when exiting async with block.
    fn __aexit__<'py>(
        &self,
        py: Python<'py>,
        _exc_type: &Bound<'py, PyAny>,
        _exc_value: &Bound<'py, PyAny>,
        _traceback: &Bound<'py, PyAny>,
    ) -> PyResult<Bound<'py, PyAny>> {
        self.client.disconnect_async(py, false)
    }
}

/// Convert an inbound WebSocket frame to a Python dict.
///
/// The frame is decoded straight from the wire text, so the dict holds exactly
/// what the server sent. Rebuilding it from the routing fields this SDK parses
/// out (`event` / `channel` / `symbol` / `id` / `data`) would silently drop any
/// field those five do not cover.
pub fn message_to_dict(py: Python<'_>, msg: &marketdata_core::WebSocketMessage) -> PyResult<Py<PyDict>> {
    let value: serde_json::Value = serde_json::from_str(&msg.raw).map_err(|e| {
        pyo3::exceptions::PyValueError::new_err(format!("Malformed frame: {}", e))
    })?;
    crate::types::value_to_dict(py, &value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use marketdata_core::testing::FakeStream;
    use marketdata_core::MessageOverflow;

    const AUTH: &str = r#"{"event":"authenticated"}"#;
    const DATA: &str = r#"{"event":"data"}"#;

    /// A stream reader on its own, with a `connect()` waiting for it. The
    /// client lives on, so nothing below happens for want of one.
    struct FakeReader {
        fake: FakeStream,
        handoff: Arc<Handoff>,
        abandoned: Arc<AtomicBool>,
        release: ReleaseAuthenticated,
        /// Released once that `connect()` may return.
        delivered: Latch,
        ended: Latch,
        /// The callbacks run, and for each whether `connect()` could have
        /// returned by then.
        calls: mpsc::Receiver<(String, bool)>,
    }

    impl FakeReader {
        /// `callbacks`: the events to register one for.
        fn start(
            message_buffer: usize,
            overflow: MessageOverflow,
            callbacks: &[&'static str],
            test_panic: Option<&str>,
        ) -> Self {
            let auth = marketdata_core::AuthRequest::with_api_key("test-key");
            let config = marketdata_core::ConnectionConfig::builder("ws://127.0.0.1", auth)
                .message_buffer(message_buffer)
                .message_overflow(overflow)
                .build();
            let (fake, stream) = FakeStream::new(&config);
            let (delivered, ended) = (Latch::default(), Latch::default());
            let (called, calls) = mpsc::channel();
            let registry = Arc::new(CallbackRegistry::new());
            Python::attach(|py| {
                for &event in callbacks {
                    let (called, delivered) = (called.clone(), delivered.clone());
                    let callback = pyo3::types::PyCFunction::new_closure(py, None, None, move |args, _| {
                        let first = args.get_item(0).map(|arg| arg.to_string()).unwrap_or_default();
                        let what = match event {
                            "message" | "raw_message" if first.contains("authenticated") => " authenticated",
                            "message" | "raw_message" => " data",
                            _ => "",
                        };
                        let _ = called.send((format!("{event}{what}"), delivered.wait_timeout(Duration::ZERO)));
                    })
                    .expect("callback");
                    registry.register(event, &callback).expect("registered");
                }
            });
            let handoff = Arc::new(Handoff::new(None));
            let abandoned = Arc::new(AtomicBool::new(false));
            let (release, released) = hold_authenticated();
            spawn_stream_reader(
                "test-reader",
                stream,
                registry,
                Arc::clone(&handoff),
                Arc::default(),
                Delivered::default(),
                Arc::default(),
                None,
                Arc::clone(&abandoned),
                test_panic.map(str::to_string),
                released,
                Some(AuthenticatedDelivered(delivered.clone())),
                IdleRuntime::new(&Arc::default(), || Stored::Empty),
                InFlight(ended.clone()),
            )
            .expect("the thread started");
            Self { fake, handoff, abandoned, release, delivered, ended, calls }
        }

        /// The callbacks run until `connect()` may return and the reader has
        /// ended after `disconnect()`.
        fn finish(self) -> Vec<(String, bool)> {
            drop(self.release);
            assert!(self.delivered.wait_timeout(Duration::from_secs(5)), "connect() would hang");
            self.fake.disconnected(false);
            assert!(self.ended.wait_timeout(Duration::from_secs(5)), "the reader did not end");
            self.calls.try_iter().collect()
        }
    }

    fn calls(expected: &[(&str, bool)]) -> Vec<(String, bool)> {
        expected.iter().map(|&(call, returned)| (call.to_string(), returned)).collect()
    }

    /// `connect()` returns after the callbacks for the server's
    /// `authenticated` message, both of them, and before those for the next.
    #[test]
    fn connect_returns_once_the_callbacks_of_the_auth_frame_have() {
        let r = FakeReader::start(100, MessageOverflow::DropNewest, &["authenticated", "raw_message", "message"], None);
        r.fake.authenticated(&[DATA, AUTH]);
        r.fake.message(DATA);
        assert_eq!(
            r.finish(),
            calls(&[
                ("authenticated", false),
                ("raw_message data", false),
                ("message data", false),
                ("raw_message authenticated", false),
                ("message authenticated", false),
                ("raw_message data", true),
                ("message data", true),
            ])
        );
    }

    /// The report of a drop ahead of the auth frame lets `connect()` return;
    /// the frame still reaches `message`.
    #[test]
    fn an_auth_frame_behind_a_drop_report_is_still_delivered() {
        let r = FakeReader::start(1, MessageOverflow::DropOldest, &["authenticated", "messages_dropped", "message"], None);
        r.fake.authenticated(&[DATA, AUTH]);
        assert_eq!(
            r.finish(),
            calls(&[("authenticated", false), ("messages_dropped", true), ("message authenticated", true)])
        );
    }

    /// Without the text of its frame there is no message to wait for.
    #[test]
    fn connect_returns_after_an_authenticated_without_a_frame() {
        for abandoned in [false, true] {
            let r = FakeReader::start(100, MessageOverflow::DropNewest, &["authenticated"], None);
            r.fake.authenticated(&[]);
            r.abandoned.store(abandoned, Ordering::SeqCst);
            let expected: &[(&str, bool)] = if abandoned { &[] } else { &[("authenticated", false)] };
            assert_eq!(r.finish(), calls(expected));
        }
    }

    /// The client is dropped with a `connect()` still waiting: no callback
    /// runs any more, and it returns whatever becomes of the auth frame.
    #[test]
    fn connect_returns_on_an_abandoned_connection() {
        let all: &[&str] = &["authenticated", "messages_dropped", "message"];
        for (case, buffer, overflow, callbacks) in [
            ("delivered", 100, MessageOverflow::DropNewest, all),
            ("dropped", 1, MessageOverflow::DropNewest, all),
            ("behind a drop report", 1, MessageOverflow::DropOldest, all),
            ("left to messages()", 100, MessageOverflow::DropNewest, &[]),
        ] {
            let r = FakeReader::start(buffer, overflow, callbacks, None);
            r.fake.authenticated(&[DATA, AUTH]);
            r.abandoned.store(true, Ordering::SeqCst);
            let handoff = Arc::clone(&r.handoff);
            assert_eq!(r.finish(), [], "{case}");
            let left = std::iter::from_fn(|| handoff.try_receive()).count();
            assert_eq!(left, if callbacks.is_empty() { 2 } else { 0 }, "{case}");
        }
    }

    /// A panic of the reader, wherever, lets `connect()` return.
    #[test]
    fn connect_returns_when_the_reader_panics() {
        for site in ["ws_events", "ws_messages", "ws_message_dict"] {
            let r = FakeReader::start(100, MessageOverflow::DropNewest, &["message", "error"], Some(site));
            r.fake.authenticated(&[AUTH]);
            assert_eq!(r.finish(), calls(&[("error", true)]), "{site}");
        }
    }

    /// The last event ends the reader, with the client still there, once what
    /// was queued before it is read; `messages()` ends too.
    #[test]
    fn the_reader_ends_after_the_last_event() {
        for reconnecting in [false, true] {
            let r = FakeReader::start(100, MessageOverflow::DropNewest, &[], None);
            drop(r.release);
            r.fake.authenticated(&[AUTH]);
            r.fake.message(DATA);
            r.fake.disconnected(reconnecting);
            if reconnecting {
                r.fake.reconnecting(1);
                r.fake.reconnect_failed(1);
            }
            assert!(r.ended.wait_timeout(Duration::from_secs(5)), "the reader did not end");
            assert_eq!(std::iter::from_fn(|| r.handoff.try_receive()).count(), 2);
            assert!(r.handoff.is_finished());
        }
    }

    #[test]
    fn a_failed_disconnect_does_not_replace_the_exception_of_the_block() {
        use pyo3::exceptions::{PyRuntimeError, PyValueError};

        Python::attach(|py| {
            let none = py.None().into_bound(py);
            let raised = py.get_type::<PyValueError>().into_any();
            let failed = || Err(PyRuntimeError::new_err("disconnect failed"));
            assert!(exit_result(failed(), &raised, &none).is_ok());
            let err = exit_result(failed(), &none, &none).unwrap_err();
            assert!(err.is_instance_of::<PyRuntimeError>(py));
            assert!(exit_result(Ok(()), &none, &none).is_ok());
        });
    }

    #[test]
    fn only_a_closed_connection_has_ended() {
        use marketdata_core::websocket::{ConnectionConfig, ConnectionState};

        // Around and during an automatic reconnect: dropping the client warns
        // (#388).
        assert!(!has_ended(&ConnectionState::Disconnected));
        assert!(!has_ended(&ConnectionState::Connecting));
        assert!(!has_ended(&ConnectionState::Authenticating));
        assert!(!has_ended(&ConnectionState::Connected));

        let auth = marketdata_core::AuthRequest::with_api_key("test-key");
        let client =
            marketdata_core::aio::WebSocketClient::new(ConnectionConfig::fugle_stock(auth));
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(client.force_close()).unwrap();
        assert!(has_ended(&client.state()));
    }

    #[test]
    fn test_default_versions_match_core() {
        // The Python default must not drift from core's: futopt on v1.1 means
        // trial frames arrive without opting in, and that has to be the same
        // story in every language.
        let (stock, futopt) = parse_ws_versions(None).unwrap();
        assert_eq!(stock, marketdata_core::websocket::StockVersion::V1_0);
        assert_eq!(futopt, marketdata_core::websocket::FutOptVersion::V1_1);
    }

    #[test]
    fn test_build_stream_config_appends_version_per_product() {
        // One base URL, two different version segments — the thing a version
        // baked into base_url could never express.
        let stock = build_stream_config(
            &marketdata_core::AuthRequest::with_api_key("k"),
            Some("wss://staging.example.com/marketdata"),
            WsProduct::Stock,
            Default::default(),
            Default::default(),
        )
        .unwrap();
        assert_eq!(
            stock.url,
            "wss://staging.example.com/marketdata/v1.0/stock/streaming"
        );

        let futopt = build_stream_config(
            &marketdata_core::AuthRequest::with_api_key("k"),
            Some("wss://staging.example.com/marketdata"),
            WsProduct::FutOpt,
            Default::default(),
            Default::default(),
        )
        .unwrap();
        assert_eq!(
            futopt.url,
            "wss://staging.example.com/marketdata/v1.1/futopt/streaming"
        );
    }

    #[test]
    fn test_build_stream_config_rejects_versioned_base_url() {
        // The 0.6-era form. Python callers see this as a TypeError at
        // construction, matching the official SDK.
        let err = build_stream_config(
            &marketdata_core::AuthRequest::with_api_key("k"),
            Some("wss://staging.example.com/marketdata/v1.0"),
            WsProduct::Stock,
            Default::default(),
            Default::default(),
        )
        .expect_err("a versioned base_url must be rejected");
        let msg = err.to_string();
        assert!(msg.contains("must not include a version segment"), "{msg}");
        assert!(msg.contains("base_url must not include"), "{msg}");
        assert!(msg.ends_with(BASE_URL_WORDING.version_hint), "{msg}");
    }

    #[test]
    fn test_build_stream_config_defaults_to_production() {
        let cfg = build_stream_config(&marketdata_core::AuthRequest::with_api_key("k"), None, WsProduct::FutOpt, Default::default(), Default::default())
            .unwrap();
        assert_eq!(cfg.url, marketdata_core::urls::FUTOPT_WS);
    }

    fn test_credentials() -> marketdata_core::CredentialsHandle {
        marketdata_core::CredentialsHandle::new(marketdata_core::AuthRequest::with_api_key("test-key")).unwrap()
    }

    #[test]
    fn test_websocket_client_creation_with_api_key() {
        // WebSocketClient::new requires Python bindings, test the internal child client instead
        let client = StockWebSocketClient::new(
            marketdata_core::AuthRequest::with_api_key("test-key"),
            None,
            Default::default(),
            Default::default(),
            ReconnectConfig::default(),
            HealthCheckConfig::default(),
            marketdata_core::TlsConfig::default(),
            MessageQueueSettings::parse(None, None, None).unwrap(),
            marketdata_core::websocket::DEFAULT_AUTH_TIMEOUT,
            test_credentials(),
        );
        assert!(client.session().slot.client().is_none());
    }

    #[test]
    fn test_stock_websocket_client_creation() {
        let client = StockWebSocketClient::new(
            marketdata_core::AuthRequest::with_api_key("test-key"),
            None,
            Default::default(),
            Default::default(),
            ReconnectConfig::default(),
            HealthCheckConfig::default(),
            marketdata_core::TlsConfig::default(),
            MessageQueueSettings::parse(None, None, None).unwrap(),
            marketdata_core::websocket::DEFAULT_AUTH_TIMEOUT,
            test_credentials(),
        );
        assert!(client.session().slot.client().is_none());
    }

    #[test]
    fn message_queue_settings_parse_names_and_reject_bad_values() {
        let default = MessageQueueSettings::parse(None, None, None).unwrap();
        assert_eq!(default.overflow, marketdata_core::MessageOverflow::DropNewest);
        assert_eq!(default.buffer, marketdata_core::websocket::DEFAULT_MESSAGE_BUFFER);
        let unbounded = MessageQueueSettings::parse(Some("unbounded"), Some(16), None).unwrap();
        assert_eq!(unbounded.overflow, marketdata_core::MessageOverflow::Unbounded);
        assert_eq!(unbounded.buffer, 16);
        assert!(MessageQueueSettings::parse(Some("dropNewest"), None, None).is_err());
        assert!(MessageQueueSettings::parse(None, Some(0), None).is_err());
        assert!(MessageQueueSettings::parse(None, Some(-1), None).is_err());
        let oldest = MessageQueueSettings::parse(Some("drop_oldest"), None, Some(250)).unwrap();
        assert_eq!(oldest.overflow, marketdata_core::MessageOverflow::DropOldest);
        assert_eq!(oldest.max_age, Some(Duration::from_millis(250)));
        assert_eq!(default.max_age, None);
        let err = MessageQueueSettings::parse(Some("x"), None, None).err().unwrap();
        pyo3::Python::attach(|py| {
            assert_eq!(
                err.value(py).to_string(),
                "message_overflow must be \"drop_newest\", \"drop_oldest\" or \"unbounded\", got \"x\""
            );
            for bad in [0, -5] {
                let err = MessageQueueSettings::parse(None, None, Some(bad)).err().unwrap();
                // ConfigError (1004), not ValueError, like auth_timeout_ms.
                assert!(!err.is_instance_of::<pyo3::exceptions::PyValueError>(py));
                assert!(err
                    .value(py)
                    .to_string()
                    .contains(&format!("message_max_age_ms must be greater than 0, got {bad}")));
            }
        });
    }

    #[test]
    fn handoff_capacity_follows_overflow_and_max_age() {
        use marketdata_core::MessageOverflow::{DropNewest, DropOldest, Unbounded};
        let capacity = |overflow, buffer, max_age_ms: Option<u64>| {
            let mut config = marketdata_core::ConnectionConfig::builder(
                "wss://example.com",
                marketdata_core::AuthRequest::with_api_key("k"),
            )
            .build();
            MessageQueueSettings {
                overflow,
                buffer,
                max_age: max_age_ms.map(Duration::from_millis),
            }
            .apply(&mut config);
            handoff_capacity(&config)
        };
        assert_eq!(capacity(DropNewest, 4096, None), Some(4096));
        assert_eq!(capacity(Unbounded, 4096, None), None);
        assert_eq!(capacity(DropOldest, 4096, None), Some(256));
        assert_eq!(capacity(DropOldest, 16, None), Some(16));
        assert_eq!(capacity(DropNewest, 4096, Some(50)), Some(256));
        assert_eq!(capacity(DropNewest, 16, Some(50)), Some(16));
        assert_eq!(capacity(Unbounded, 4096, Some(50)), Some(256));
        assert_eq!(capacity(Unbounded, 16, Some(50)), Some(256));
    }

    #[test]
    fn test_futopt_websocket_client_creation() {
        let client = FutOptWebSocketClient::new(
            marketdata_core::AuthRequest::with_api_key("test-key"),
            None,
            Default::default(),
            Default::default(),
            ReconnectConfig::default(),
            HealthCheckConfig::default(),
            marketdata_core::TlsConfig::default(),
            MessageQueueSettings::parse(None, None, None).unwrap(),
            marketdata_core::websocket::DEFAULT_AUTH_TIMEOUT,
            test_credentials(),
        );
        assert!(client.session().slot.client().is_none());
    }
}
