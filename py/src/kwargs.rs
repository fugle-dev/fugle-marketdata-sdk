//! The `**kwargs` of a REST method, resolved through core's parameter table.
//!
//! Every REST method has typed keyword arguments (the 3.x snake_case names)
//! plus `**_extra`. Whatever lands in `_extra` is either another spelling of
//! a typed argument or a mistake, and both used to end the same way: a
//! `UserWarning` and the key dropped, so `trades(symbol, limit=5)` returned
//! 50 trades and `ticker(symbol, type="oddlot")` returned board-lot data
//! (#164, #165).
//!
//! [`Kwargs::parse`] now maps each extra key onto the table in
//! `marketdata_core::rest::params` — the API's own names (`isTrial`, `from`,
//! `type="oddlot"`, `session="afterhours"`), which is what the 2.x SDK and the
//! developer.fugle.tw examples use, plus the 2.x `from_` alias for the
//! reserved word — and raises `TypeError` for anything else. Each method then
//! merges the resolved values into its typed arguments with the `take_*`
//! methods, which raise `TypeError` when the same parameter arrived under two
//! spellings. Values are passed through as given; only the booleans are
//! interpreted. A boolean argument, under any spelling, is a [`BoolParam`]:
//! `True` / `False` or the string `"true"` / `"false"` (2.x put `**params`
//! into the query string, so callers wrote `adjusted="true"`). The wire
//! spellings of the two flags (`type="oddlot"`, `session="afterhours"`) take
//! the API's literal. All are `Option` so that "not given" is distinct from
//! `False` and the conflict check covers them like every other parameter.

use std::collections::HashMap;
use std::convert::Infallible;

use marketdata_core::rest::params::{EndpointSpec, ParamSpec};
use marketdata_core::rest::request::Request;
use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::{PyDate, PyDateTime, PyDict};

/// The value of a boolean REST query parameter: a Python `bool`, or the
/// string `"true"` / `"false"` in any case. Nothing else is coerced — `1`,
/// `"yes"`, `""` and padded strings are `TypeError`.
///
/// Extraction never fails: it keeps the reason, and [`Kwargs::take_bool`] /
/// [`Kwargs::take_flag`] raise it with the method and the argument named,
/// which pyo3's own extraction errors do not do.
///
/// REST only; constructor, TLS and WebSocket booleans take `bool`.
pub struct BoolParam(Result<bool, String>);

impl<'a, 'py> FromPyObject<'a, 'py> for BoolParam {
    type Error = Infallible;

    fn extract(value: Borrowed<'a, 'py, PyAny>) -> Result<Self, Infallible> {
        let err = match value.extract::<bool>() {
            Ok(flag) => return Ok(Self(Ok(flag))),
            Err(err) => err,
        };
        if let Ok(text) = value.extract::<String>() {
            if text.eq_ignore_ascii_case("true") {
                return Ok(Self(Ok(true)));
            }
            if text.eq_ignore_ascii_case("false") {
                return Ok(Self(Ok(false)));
            }
        }
        // pyo3's wording stays first.
        Ok(Self(Err(format!(
            "{}; expected True, False, 'true' or 'false' (any case)",
            err.value(value.py())
        ))))
    }
}

/// The value of a date REST query parameter: a string, sent as given, or a
/// Python `datetime.date`, sent as `YYYY-MM-DD` (#489).
///
/// A `datetime.datetime` is a `date` to Python, but is refused: its time
/// would be dropped without a word, and its date depends on the time zone.
///
/// As with [`BoolParam`], [`Kwargs::take_date`] raises the reason kept here.
pub struct DateParam(Result<String, String>);

impl<'a, 'py> FromPyObject<'a, 'py> for DateParam {
    /// Only what `isoformat()` of a `date` subclass raises.
    type Error = PyErr;

    fn extract(value: Borrowed<'a, 'py, PyAny>) -> PyResult<Self> {
        let err = match value.extract::<String>() {
            Ok(text) => return Ok(Self(Ok(text))),
            Err(err) => err,
        };
        // First: it is an instance of `date` too.
        if value.is_instance_of::<PyDateTime>() {
            return Ok(Self(Err(
                "a datetime.datetime is not accepted, since its time would be dropped; \
                 pass its date, value.date(), or a 'YYYY-MM-DD' string"
                    .to_string(),
            )));
        }
        if value.is_instance_of::<PyDate>() {
            return Ok(Self(Ok(value.call_method0("isoformat")?.extract()?)));
        }
        // pyo3's wording stays first.
        Ok(Self(Err(format!(
            "{}; expected a 'YYYY-MM-DD' string or a datetime.date",
            err.value(value.py())
        ))))
    }
}

/// The 3.x keyword for a table parameter, where the signature spells it
/// differently: `from_date` / `to_date` for the reserved word and its pair,
/// and `type_filter` on the snapshot endpoints (whose builder method is
/// `type_filter`; the list endpoints take `type` as is). These are the
/// binding's own names, so they live here and not in the table.
fn py_name(spec: &ParamSpec) -> &'static str {
    match spec.canonical {
        "from" => "from_date",
        "to" => "to_date",
        "type" if spec.methods.contains(&"type_filter") => "type_filter",
        other => other,
    }
}

/// One resolved extra keyword: the spelling the caller used and its value.
struct Given<'py> {
    key: String,
    /// The key was the flag spelling (`odd_lot`, `oddLot`, `after_hours`),
    /// so the value is a boolean; otherwise it was the wire name (`type`,
    /// `session`) and the value is the literal the API takes.
    as_flag: bool,
    value: Bound<'py, PyAny>,
}

/// `**_extra` of one call, keyed by the table's canonical name.
pub struct Kwargs<'py> {
    method: &'static str,
    spec: &'static EndpointSpec,
    given: HashMap<&'static str, Given<'py>>,
    /// The path parameter under one of its aliases (`product` on the futopt
    /// historical endpoints, which 2.x's `candles(product=...)` used). The
    /// canonical name is the method's positional argument, so it never
    /// arrives here.
    path: Option<Given<'py>>,
}

impl<'py> Kwargs<'py> {
    /// Resolve every key of `extra`. `method` is the dotted name the table
    /// knows (`stock.intraday.trades`) and prefixes every error.
    pub fn parse(method: &'static str, extra: &Option<Bound<'py, PyDict>>) -> PyResult<Self> {
        let spec = EndpointSpec::for_name(method)
            .unwrap_or_else(|| panic!("{method} has no entry in core::rest::params"));
        let mut given: HashMap<&'static str, Given<'py>> = HashMap::new();
        let Some(extra) = extra else {
            return Ok(Self { method, spec, given, path: None });
        };
        let mut path: Option<Given<'py>> = None;
        for (key, value) in extra.iter() {
            let key: String = key.extract()?;
            if spec.path_param_aliases.contains(&key.as_str()) {
                if let Some(earlier) = &path {
                    let canonical = spec.path_param.unwrap_or("symbol");
                    return Err(multiple(method, canonical, &earlier.key, &key));
                }
                path = Some(Given { key, as_flag: false, value });
                continue;
            }
            let resolved = spec
                .resolve(&key)
                // 2.x accepted `from_` for the reserved word; the table only
                // records that `from` is a keyword, the trailing underscore
                // is this binding's rule.
                .or_else(|| {
                    let stem = key.strip_suffix('_')?;
                    spec.resolve(stem).filter(|r| r.spec.python_keyword)
                })
                .ok_or_else(|| unknown(method, spec, &key))?;
            let canonical = resolved.spec.canonical;
            if let Some(earlier) = given.get(canonical) {
                return Err(multiple(method, py_name(resolved.spec), &earlier.key, &key));
            }
            given.insert(canonical, Given { key, as_flag: resolved.as_flag, value });
        }
        Ok(Self { method, spec, given, path })
    }

    /// Merge into the positional path argument (`symbol`), which is optional
    /// in the signature only so that an alias (`product=`) can stand in for
    /// it. Missing under every spelling raises `TypeError`, as a missing
    /// positional would.
    pub fn take_path(&mut self, typed: Option<String>) -> PyResult<String> {
        let canonical = self.spec.path_param.unwrap_or("symbol");
        match (typed, self.path.take()) {
            (Some(_), Some(given)) => Err(multiple(self.method, canonical, canonical, &given.key)),
            (Some(value), None) => Ok(value),
            (None, Some(given)) => given
                .value
                .extract::<String>()
                .map_err(|err| self.bad_value(&given.key, &given.value, err)),
            (None, None) => {
                let mut spellings = vec![format!("'{canonical}'")];
                spellings.extend(self.spec.path_param_aliases.iter().map(|a| format!("'{a}'")));
                Err(PyTypeError::new_err(format!(
                    "{}() missing required argument: {}",
                    self.method,
                    spellings.join(" or ")
                )))
            }
        }
    }

    /// Merge into a typed `Option<String>` argument.
    pub fn take_string(&mut self, canonical: &str, typed: Option<String>) -> PyResult<Option<String>> {
        self.take(canonical, typed)
    }

    /// Merge into a typed date argument.
    pub fn take_date(&mut self, canonical: &str, typed: Option<DateParam>) -> PyResult<Option<String>> {
        let typed = self.check_date(py_name(self.param(canonical)), typed)?;
        let Some(given) = self.given.remove(canonical) else { return Ok(typed) };
        self.no_conflict(canonical, typed.is_some(), &given.key)?;
        self.check_date(&given.key, extract::<Option<DateParam>>(&given.value)?)
    }

    /// [`Self::check_bool`] for a [`DateParam`].
    fn check_date(&self, key: &str, value: Option<DateParam>) -> PyResult<Option<String>> {
        value.map(|DateParam(date)| date).transpose().map_err(|reason| {
            PyTypeError::new_err(format!("{}() argument '{key}': {reason}", self.method))
        })
    }

    /// Merge into a typed `Option<T>` argument. A value of the wrong type
    /// fails the way the typed keyword would (pyo3's own message), prefixed
    /// with the method and the spelling the caller used.
    pub fn take<T>(&mut self, canonical: &str, typed: Option<T>) -> PyResult<Option<T>>
    where
        T: for<'a> FromPyObject<'a, 'py>,
    {
        let Some(given) = self.given.remove(canonical) else { return Ok(typed) };
        self.no_conflict(canonical, typed.is_some(), &given.key)?;
        if given.value.is_none() {
            return Ok(None);
        }
        extract::<T>(&given.value)
            .map(Some)
            .map_err(|err| self.bad_value(&given.key, &given.value, err))
    }

    /// Merge into a typed boolean argument that the API takes as a boolean
    /// (`adjusted`, `is_trial`, ...).
    pub fn take_bool(&mut self, canonical: &str, typed: Option<BoolParam>) -> PyResult<Option<bool>> {
        let typed = self.check_bool(canonical, typed)?;
        let Some(given) = self.given.remove(canonical) else { return Ok(typed) };
        self.no_conflict(canonical, typed.is_some(), &given.key)?;
        self.check_bool(&given.key, extract::<Option<BoolParam>>(&given.value)?)
    }

    /// Raise what [`BoolParam`] extraction recorded, under the caller's
    /// spelling `key`.
    fn check_bool(&self, key: &str, value: Option<BoolParam>) -> PyResult<Option<bool>> {
        value.map(|BoolParam(flag)| flag).transpose().map_err(|reason| {
            PyTypeError::new_err(format!("{}() argument '{key}': {reason}", self.method))
        })
    }

    /// Merge into a typed boolean flag (`odd_lot`, `after_hours`), `None`
    /// when the keyword was not given.
    ///
    /// The flag spelling takes a [`BoolParam`]. The wire spelling takes the literal
    /// the API documents: `type="oddlot"` exactly, since the server is
    /// case-sensitive there; `session` case-insensitively, since the server
    /// is, with `"regular"` meaning off.
    pub fn take_flag(&mut self, canonical: &str, typed: Option<BoolParam>) -> PyResult<Option<bool>> {
        let typed = self.check_bool(canonical, typed)?;
        let Some(given) = self.given.remove(canonical) else { return Ok(typed) };
        self.no_conflict(canonical, typed.is_some(), &given.key)?;
        if given.value.is_none() {
            return Ok(None);
        }
        let spec = self.param(canonical);
        let literal = spec.flag.expect("take_flag is called for a flag parameter");
        if given.as_flag {
            return self.check_bool(&given.key, extract::<Option<BoolParam>>(&given.value)?);
        }
        let value: String = given.value.extract().map_err(|err| self.bad_value(&given.key, &given.value, err))?;
        let on = match spec.name {
            "session" => {
                if value.eq_ignore_ascii_case("regular") {
                    return Ok(Some(false));
                }
                value.eq_ignore_ascii_case(literal)
            }
            _ => value == literal,
        };
        if on {
            Ok(Some(true))
        } else {
            Err(pyo3::exceptions::PyValueError::new_err(format!(
                "{}() argument '{}' must be '{literal}' (got '{value}'); the typed keyword is {}=True",
                self.method, given.key, canonical
            )))
        }
    }

    /// Everything resolved must have been taken by the method; a leftover
    /// means the table lists a parameter this method has no keyword for.
    /// Returns the endpoint's request, for the method to add its values to.
    pub fn finish(self) -> PyResult<Request> {
        match self.path.into_iter().chain(self.given.into_values()).next() {
            None => Ok(Request::new(self.spec)),
            Some(given) => Err(PyTypeError::new_err(format!(
                "{}() does not support '{}' yet",
                self.method, given.key
            ))),
        }
    }

    fn bad_value(&self, key: &str, value: &Bound<'py, PyAny>, err: PyErr) -> PyErr {
        PyTypeError::new_err(format!("{}() argument '{key}': {}", self.method, err.value(value.py())))
    }

    fn no_conflict(&self, canonical: &str, typed_given: bool, key: &str) -> PyResult<()> {
        if typed_given {
            let spec = self.param(canonical);
            return Err(multiple(self.method, py_name(spec), py_name(spec), key));
        }
        Ok(())
    }

    fn param(&self, canonical: &str) -> &'static ParamSpec {
        self.spec
            .params
            .iter()
            .find(|p| p.canonical == canonical)
            .unwrap_or_else(|| panic!("{}: `{canonical}` is not in the table", self.method))
    }
}

/// `TypeError` for a key the endpoint does not take: names the method, the
/// nearest accepted spelling when there is one (a spelling that works as
/// written — `oddlot` points at `oddLot`, not at `type`, and `From` at
/// `from_`, not at the reserved word), and every accepted keyword.
fn unknown(method: &str, spec: &EndpointSpec, key: &str) -> PyErr {
    let hint = match spec.suggest(key) {
        Some(name) => {
            let keyword = spec.resolve(name).is_some_and(|r| r.spec.python_keyword && r.spec.name == name);
            let name = if keyword { format!("{name}_") } else { name.to_string() };
            format!(" Did you mean '{name}'?")
        }
        None => String::new(),
    };
    let mut accepted: Vec<String> = spec.path_param_aliases.iter().map(|a| a.to_string()).collect();
    for p in spec.params {
        let typed = py_name(p);
        accepted.push(typed.to_string());
        if p.name != typed {
            accepted.push(p.name.to_string());
        }
        if p.python_keyword {
            accepted.push(format!("{}_", p.name));
        }
        accepted.extend(p.aliases.iter().map(|a| a.to_string()));
    }
    PyTypeError::new_err(format!(
        "{method}() got an unexpected keyword argument '{key}'.{hint} Accepted: {}",
        accepted.join(", ")
    ))
}

/// `extract` with the error already a `PyErr`; a plain closure cannot name
/// the associated error type under the `for<'a>` bound.
fn extract<'a, 'py, T: FromPyObject<'a, 'py>>(value: &'a Bound<'py, PyAny>) -> PyResult<T> {
    value.extract::<T>().map_err(Into::into)
}

fn multiple(method: &str, canonical: &str, first: &str, second: &str) -> PyErr {
    // Same wording as the ownership methods have used since 3.0.0-rc.1.
    let spellings = if first == canonical {
        format!("also passed as '{second}'")
    } else {
        format!("passed as '{first}' and '{second}'")
    };
    PyTypeError::new_err(format!(
        "{method}() got multiple values for {canonical} ({spellings})"
    ))
}
