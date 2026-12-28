//! WebSocket messages and the parameter types of the clients.
//!
//! REST responses are returned as the server's own JSON, so there are no types
//! for them here. The ones that describe the wire format for the tests are in
//! `core/tests/rest_models`.
//!
//! - [`Channel`] - WebSocket channel types
//! - [`SubscribeRequest`], [`UnsubscribeRequest`] - Subscription management
//! - [`WebSocketMessage`], [`WebSocketRequest`] - Message wrappers
//! - [`AuthRequest`] - Authentication
//! - [`streaming`] - Typed data of the streaming channels
//! - [`futopt`] - FutOpt channels and parameter values

mod common;
pub mod futopt;
mod lenient;
pub mod streaming;
mod subscription;
pub mod symbols;

// Parts of the streaming data
pub use common::{PriceLevel, TotalStats, TradeInfo};

pub use subscription::{
    AuthRequest, Channel, SubscribeRequest, UnsubscribeRequest, WebSocketMessage, WebSocketRequest,
};
pub use symbols::Symbols;
