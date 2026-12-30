//! Entries: sending them, following their orders and counting what fills.
//!
//! 1. `price_entries` gives an entry its limit when the lead's price came late.
//! 2. `send_entries` places them, all followers of a fill in one request.
//! 3. `take_orders` counts what the feed says about their orders, and
//!    `take_positions` keeps what the feed says about contracts and positions.
//!    `forget_positions` and `forget_all_positions` say that this is over.
//! 4. `follow_entries` cancels what does not fill and gives up what does not
//!    show up. Call it every second, for each account on its own.
//! 5. `settle_entry` ends one before its time.

pub(super) mod answer;
mod check;
pub(super) mod count;
pub(super) mod counted;
mod cover;
pub(super) mod feed;
pub(super) mod follow;
pub(super) mod matching;
mod own_units;
mod price;
mod request;
pub(super) mod save;
mod send;

pub use feed::{
    forget_all_positions, forget_positions, take_holdings, take_orders, take_positions,
};
pub use follow::{follow_entries, settle_entry};
pub use matching::{joined, match_entry, EntryProgress, OpenOrder};
pub use price::{price_entries, saved_price};
pub use send::send_entries;
