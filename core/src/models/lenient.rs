//! Deserializers for fields the server sends in more than one shape.
//!
//! Also compiled into `core/tests/rest_models` with `#[path]`, so this file may
//! not use anything else from the crate.

use serde::{Deserialize, Deserializer};

/// Deserialize a boolean flag that the server may omit *or* send as `null`,
/// treating both as `false`.
///
/// `#[serde(default)]` alone only covers the missing-key case; an explicit
/// `null` still fails with "invalid type: null, expected a boolean". The
/// marketdata API is inconsistent about which of the two it uses for absent
/// optional flags, and a frame must not fail to decode over that distinction.
pub(crate) fn deserialize_bool_lenient<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(false))
}

/// Deserialize an exchange sequence number that the server types
/// inconsistently, normalising to `String`.
///
/// Verified against live payloads: on `stock/intraday/quote`,
/// `lastTrade.serial` is a JSON number (`17738549`); on
/// `futopt/intraday/quote` the same field is a zero-padded JSON string
/// (`"00379320"`). The official TypeScript interface declares `serial: number`
/// for both, which is wrong for futopt.
///
/// This matters beyond the two REST endpoints: futopt's streaming
/// `aggregates` frame carries the same object as the futopt REST quote, so a
/// numeric-only type would fail to decode it.
///
/// `String` is the honest target type — a serial is an opaque identifier, never
/// an operand, and futopt's zero padding is fixed-width and significant.
pub(crate) fn deserialize_serial<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Serial {
        Str(String),
        Int(i64),
    }

    Ok(Option::<Serial>::deserialize(deserializer)?.map(|s| match s {
        Serial::Str(s) => s,
        Serial::Int(i) => i.to_string(),
    }))
}
