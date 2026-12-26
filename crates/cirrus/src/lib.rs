//! A client for the parts of the public Cirrus API that TradinX uses.
//!
//! It never retries and never makes an idempotency key: the caller decides
//! when an order may be sent again.

mod error;
mod number;
mod oauth;
mod rest;
mod results;
mod transport;
pub mod wire;

pub use error::{CirrusError, RETRYABLE};
pub use oauth::{LoginRequest, OAuth, OAuthError, TokenPair, OUR_FAULT};
pub use rest::Cirrus;
pub use transport::{http_client, Timeouts, NOTHING_DONE};
pub use wire::{
    AccountReadiness, AccountUpdates, AccountView, EntryOrder, ExitOrder, ExitResult,
    InstrumentRow, MissingField, OrderSide, OrderView, ProductCode, SliceResult, SliceStatus,
};
