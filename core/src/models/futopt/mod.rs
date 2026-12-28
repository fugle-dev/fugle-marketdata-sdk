//! FutOpt (Futures and Options) channels and parameter values
//!
//! - [`FutOptType`] - Futures vs Options distinction
//! - [`ContractType`] - Index, Stock, ETF, etc.
//! - [`FutOptSession`] - Regular vs after-hours trading
//! - [`OptionRight`] - Call vs Put for options
//! - [`FutOptChannel`] - WebSocket channel types
//!
//! # Example
//!
//! ```rust
//! use marketdata_core::models::futopt::{ContractType, FutOptSession, FutOptType};
//!
//! let typ = FutOptType::Future;
//! let contract = ContractType::Index;
//! let session = FutOptSession::AfterHours;
//!
//! // Serialization for API requests
//! assert_eq!(typ.as_str(), "FUTURE");
//! assert_eq!(contract.as_code(), "I");
//! assert_eq!(session.as_str(), "afterhours");
//! ```

mod channel;
mod common;

pub use channel::FutOptChannel;
pub use common::{ContractType, FutOptSession, FutOptType, OptionRight};
