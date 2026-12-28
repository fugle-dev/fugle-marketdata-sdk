//! The REST responses as types, for tests only.
//!
//! The SDK returns REST responses as the server's own JSON. These types record
//! which fields that JSON has: the tests here decode sample responses into
//! them, and `js/scripts/check-dts-drift.mjs` compares them with the
//! TypeScript declarations.

mod model_fidelity;
#[allow(dead_code, reason = "the fields are read by check-dts-drift.mjs")]
mod models;
mod response_shapes;
