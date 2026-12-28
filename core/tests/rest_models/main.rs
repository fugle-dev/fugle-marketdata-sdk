//! The REST responses as types, for tests only.
//!
//! The SDK returns REST responses as the server's own JSON. These types record
//! which fields that JSON has: the tests here decode sample responses into
//! them, and `js/scripts/check-dts-drift.mjs` compares them with the
//! TypeScript declarations.

mod model_fidelity;
#[allow(dead_code, reason = "check-dts-drift.mjs reads the fields, and not every helper method has a test")]
mod models;
mod response_shapes;
