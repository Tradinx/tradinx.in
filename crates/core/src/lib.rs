//! Types and rules for copying trades between one person's own broker accounts.
//!
//! No network, clock or database here. Time is always passed in.

mod book;
mod fills;
mod setup;
mod types;

pub use book::{Book, Held, LeadOrder, LeadProgress, Planned};
pub use fills::{late_price, see, Fill, Seen};
pub use setup::{validate, Follower, FollowerState, Setup, SetupError, SetupState, Size};
pub use types::{AccountId, InstrumentId, OrderState, PositionKey, Product, Segment, Side};
