//! One REST request of a binding, built from [`params`](super::params) (#565).
//!
//! A binding hands over the values a caller gave, by canonical name; the
//! table supplies the key on the wire (`is_trial` is `isTrial`) and the
//! literal of a flag (`odd_lot = true` is `type=oddlot`). Nothing on the wire
//! is spelled in a binding.
//!
//! Hidden from the docs and the public-API baseline like
//! [`RestClient::get_json`]: the typed builders are the Rust API.

use super::params::EndpointSpec;
use super::RestClient;
use crate::errors::MarketDataError;
use crate::models::futopt::{ContractType, FutOptType};

/// A parameter's value, before the table decides how it is sent.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// Sent verbatim, even when empty.
    Str(String),
    /// Sent as `true` / `false`; for a flag of the table (`odd_lot`), `true`
    /// sends its literal and `false` nothing.
    Bool(bool),
    /// Sent in decimal.
    U32(u32),
    /// Sent with Rust's `{}` (`2380.5` is `2380.5`, `2380.0` is `2380`); the
    /// locale never applies.
    F64(f64),
}

impl From<String> for Value {
    fn from(value: String) -> Self {
        Self::Str(value)
    }
}

impl From<&str> for Value {
    fn from(value: &str) -> Self {
        Self::Str(value.to_string())
    }
}

impl From<bool> for Value {
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<u32> for Value {
    fn from(value: u32) -> Self {
        Self::U32(value)
    }
}

impl From<f64> for Value {
    fn from(value: f64) -> Self {
        Self::F64(value)
    }
}

/// A parameter to send: its canonical name and value.
pub type Field = (&'static str, Value);

/// An endpoint, its path parameter and the fields to send, in that order.
#[derive(Debug, Clone)]
pub struct Request {
    spec: &'static EndpointSpec,
    /// See [`path_param()`](Self::path_param()).
    pub path_param: Option<String>,
    fields: Vec<Field>,
}

impl Request {
    pub fn new(spec: &'static EndpointSpec) -> Self {
        Self {
            spec,
            path_param: None,
            fields: Vec::new(),
        }
    }

    /// For a path such as `["stock", "intraday", "trades"]`.
    ///
    /// # Panics
    /// If the table has no such endpoint.
    pub fn for_path(path: &[&str]) -> Self {
        let spec = EndpointSpec::for_path(path)
            .unwrap_or_else(|| panic!("{} has no entry in core::rest::params", path.join("/")));
        Self::new(spec)
    }

    /// The last path segment (`symbol`, `market`, `product`).
    pub fn path_param(mut self, value: String) -> Self {
        self.path_param = Some(value);
        self
    }

    /// Send `value` as the parameter `canonical`; `None` sends nothing.
    pub fn field(mut self, canonical: &'static str, value: Option<impl Into<Value>>) -> Self {
        self.fields.extend(value.map(|v| (canonical, v.into())));
        self
    }

    /// Send each of `fields`.
    pub fn fields(mut self, fields: impl IntoIterator<Item = Field>) -> Self {
        self.fields.extend(fields);
        self
    }

    /// The query, in the order the fields were given.
    ///
    /// # Errors
    /// 1005 `INVALID_PARAMETER` for a field the endpoint does not take.
    pub fn query(&self) -> Result<Vec<(&'static str, String)>, MarketDataError> {
        let mut pairs = Vec::with_capacity(self.fields.len());
        for (canonical, value) in &self.fields {
            let Some(resolved) = self.spec.resolve(canonical) else {
                let accepted: Vec<&str> = self.spec.names().collect();
                return Err(MarketDataError::invalid_parameter(
                    *canonical,
                    format!(
                        "`{}` does not accept `{canonical}`; accepted keys: {}",
                        self.spec.path.join("."),
                        accepted.join(", ")
                    ),
                ));
            };
            let flag = resolved.spec.flag.filter(|_| resolved.as_flag);
            let value = match (value, flag) {
                (Value::Bool(true), Some(literal)) => literal.to_string(),
                (Value::Bool(false), Some(_)) => continue,
                (Value::Str(s), _) => s.clone(),
                (Value::Bool(b), None) => b.to_string(),
                (Value::U32(n), _) => n.to_string(),
                (Value::F64(f), _) => f.to_string(),
            };
            pairs.push((resolved.spec.name, value));
        }
        Ok(pairs)
    }

    /// Send the request, blocking, and return the response as is.
    ///
    /// # Errors
    /// As [`query`](Self::query), before any I/O, and
    /// [`RestClient::get_json`].
    pub fn send(self, client: &RestClient) -> Result<serde_json::Value, MarketDataError> {
        let query = self.query()?;
        let mut segments = self.spec.path.to_vec();
        segments.extend(self.path_param.as_deref());
        client.get_json(&segments, &query)
    }
}

/// The `type` of the futopt list endpoints, as the bindings accept it: the
/// API's value or its plural.
///
/// `upper` is in upper case already. The bindings accept any case, but not by
/// the same rule: Python's is ASCII only, the others' is Unicode's. `None` is
/// for the binding to report, each with its own kind of error.
pub fn parse_futopt_type(upper: &str) -> Option<FutOptType> {
    match upper {
        "FUTURE" | "FUTURES" => Some(FutOptType::Future),
        "OPTION" | "OPTIONS" => Some(FutOptType::Option),
        _ => None,
    }
}

/// The `contractType` of the futopt list endpoints: the API's letter or the
/// word it stands for. `upper` and `None` as for [`parse_futopt_type`].
pub fn parse_contract_type(upper: &str) -> Option<ContractType> {
    match upper {
        "I" | "INDEX" => Some(ContractType::Index),
        "R" | "RATE" => Some(ContractType::Rate),
        "B" | "BOND" => Some(ContractType::Bond),
        "C" | "CURRENCY" => Some(ContractType::Currency),
        "S" | "STOCK" => Some(ContractType::Stock),
        "E" | "ETF" => Some(ContractType::Etf),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(name: &str) -> Request {
        Request::new(EndpointSpec::for_name(name).unwrap())
    }

    fn pairs(request: Request) -> Vec<(&'static str, String)> {
        request.query().unwrap()
    }

    #[test]
    fn fields_keep_their_order_and_take_the_name_on_the_wire() {
        let sent = pairs(
            request("stock.intraday.trades")
                .field("limit", Some(5))
                .field("sort", None::<String>)
                .field("is_trial", Some(false))
                .field("offset", Some(0)),
        );
        let want = [("limit", "5"), ("isTrial", "false"), ("offset", "0")];
        assert_eq!(sent, want.map(|(k, v)| (k, v.to_string())));
    }

    #[test]
    fn a_flag_sends_the_literal_of_its_endpoint_or_nothing() {
        for (name, flag, key, literal) in [
            ("stock.intraday.quote", "odd_lot", "type", "oddlot"),
            ("futopt.intraday.quote", "after_hours", "session", "afterhours"),
            ("futopt.intraday.tickers", "after_hours", "session", "AFTERHOURS"),
        ] {
            assert_eq!(
                pairs(request(name).field(flag, Some(true))),
                [(key, literal.to_string())]
            );
            assert!(pairs(request(name).field(flag, Some(false))).is_empty());
        }
    }

    #[test]
    fn an_unknown_field_is_refused_before_sending() {
        let client = RestClient::new(crate::rest::Auth::ApiKey("test".to_string()))
            .base_url("http://127.0.0.1:9");
        let err = request("stock.corporate_actions.capital_changes")
            .field("exchange", Some("TWSE"))
            .send(&client)
            .unwrap_err();
        assert_eq!(err.info().code, crate::error_code::INVALID_PARAMETER);
    }

    #[test]
    fn futopt_values_are_matched_in_upper_case_and_in_full() {
        for (value, want) in [
            ("FUTURE", Some(FutOptType::Future)),
            ("FUTURES", Some(FutOptType::Future)),
            ("OPTION", Some(FutOptType::Option)),
            ("OPTIONS", Some(FutOptType::Option)),
            ("future", None),
            // Accepted by the UniFFI binding only, which adds them itself.
            ("F", None),
            ("O", None),
            (" FUTURE", None),
            ("", None),
        ] {
            assert_eq!(parse_futopt_type(value), want, "{value:?}");
        }
        for (value, want) in [
            ("I", Some(ContractType::Index)),
            ("RATE", Some(ContractType::Rate)),
            ("BOND", Some(ContractType::Bond)),
            ("C", Some(ContractType::Currency)),
            ("STOCK", Some(ContractType::Stock)),
            ("ETF", Some(ContractType::Etf)),
            ("Z", None),
            ("", None),
        ] {
            assert_eq!(parse_contract_type(value), want, "{value:?}");
        }
    }
}
