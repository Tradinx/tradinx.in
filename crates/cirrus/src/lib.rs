//! A client for the parts of the public Cirrus API that TradinX uses.
//!
//! It never retries and never makes an idempotency key: the caller decides
//! when an order may be sent again.

mod budget;
mod error;
mod number;
mod oauth;
mod rest;
mod results;
mod stream;
mod transport;
pub mod wire;

pub use budget::{Budget, Held, Need, Pass, WINDOW as REFUSALS_COUNT_FOR};
pub use error::{CirrusError, LOGIN_NEEDED, NO_SESSION, RETRYABLE, RETRYABLE_SLICES};
pub use oauth::{LoginRequest, OAuth, OAuthError, TokenPair, OUR_FAULT};
pub use rest::Cirrus;
pub use stream::{
    open_feed, open_feed_heard, open_feed_with, FeedEvent, FeedTimings, Heard, Listener, NoToken,
    TokenSource,
};
pub use transport::{http_client, Timeouts, NOTHING_DONE};
pub use wire::{
    AccountPositions, AccountReadiness, AccountUpdates, AccountView, CalendarEvent, EntryOrder,
    ExitOrder, ExitResult, HoldingRow, InstrumentRow, MissingField, OrderData, OrderSide,
    PositionRow, ProductCode, SliceResult, SliceStatus, SplitFrom,
};
