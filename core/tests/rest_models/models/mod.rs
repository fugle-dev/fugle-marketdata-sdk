//! The REST responses as types. They match the wire format field by field:
//! `js/scripts/check-dts-drift.mjs` reads the `pub struct`s below and compares
//! their fields with `js/index.d.ts`.
//!
//! `PriceLevel`, `TradeInfo` and `TotalStats` are core's own, since the
//! WebSocket messages use them too.

mod candle;
pub mod futopt;
mod historical;
#[path = "../../../src/models/lenient.rs"]
mod lenient;
mod ownership;
mod quote;
mod snapshot;
mod technical;
mod ticker;
mod trade;
mod volume;

pub use candle::IntradayCandlesResponse;
pub use quote::Quote;
pub use ticker::Ticker;
pub use trade::TradesResponse;
pub use volume::VolumesResponse;
