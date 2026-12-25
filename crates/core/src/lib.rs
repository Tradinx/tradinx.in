//! Types and rules for copying trades between one person's own broker accounts.
//!
//! No network, clock or database here. Time is always passed in.

mod book;
mod entry;
mod fills;
mod pnl;
mod setup;
mod types;

pub use book::{Book, Held, LeadOrder, LeadProgress, Planned};
pub use entry::{check_entry, entry_lots, limit_price, Conditions, SkipReason};
pub use fills::{late_price, see, Fill, Seen};
pub use pnl::{day_pnl, start_day};
pub use setup::{validate, Follower, FollowerState, Setup, SetupError, SetupState, Size};
pub use types::{AccountId, InstrumentId, OrderState, PositionKey, Product, Segment, Side};
