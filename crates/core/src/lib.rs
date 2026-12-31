//! Types and rules for copying trades between one person's own broker accounts.
//!
//! No network, clock or database here. Time is always passed in.

mod aside;
mod average;
mod book;
mod by_hand;
mod catch_up;
mod closes;
mod contract;
mod copy;
mod cover;
mod daily_loss;
mod doubt;
mod due;
mod entry;
mod exit;
mod exposure;
mod fills;
mod gone;
mod held;
mod layers;
mod lead_position;
mod lot_due;
mod open;
mod pieces;
mod pnl;
mod prune;
mod put_aside;
mod secret;
mod setup;
mod step;
mod still_held;
mod types;
mod uncovered;

pub use average::on_average_changed;
pub use book::{
    Book, Carried, Exiting, Expiry, Held, LeadOrder, LeadProgress, Planned, SeenClose, Waiting,
};
pub use by_hand::{
    done_by_hand, exit_by_hand, plan_exit_within, take_lead_position, units_by_hand, NotYet,
};
pub use catch_up::{catch_up, CatchUp};
pub use closes::{is_new_close, with_close_seen};
pub use contract::{before_late, is_over, on_expired, with_expired, with_expiry, with_multiplier};
pub use copy::{Copy, CopyKind, CopyState, ExitTry, Refused, StillOpen};
pub use cover::{
    contracts_to_cover, cover_of, is_same_series, Contracts, Cover, MissedCover, OptionContract,
};
pub use daily_loss::{resume, stop_for_loss};
pub use doubt::{closable, on_exit_dropped, on_exit_failed, on_exit_unknown, owed_units, InDoubt};
pub use entry::{
    check_delay, check_entry, check_state, entry_limit, entry_lots, limit_price, Conditions,
    Exposure, SkipReason, AT_MARKET,
};
pub use exit::{exit_units, Share};
pub use exposure::is_within_maximum;
pub use fills::{broker_time, late_price, see, Fill, Seen};
pub use gone::{on_units_closed_unseen, on_units_gone, HoldsLess};
pub use held::{
    holds_other_side, on_copy_ended, on_copy_filled, on_late_fill, plan_exit, units_against,
    LateFill,
};
pub use layers::{Layer, Part};
pub use lead_position::{lead_differs, LeadDiffers};
pub use open::{open_by_hand, open_units, units_due, units_too_many, OpenUnits};
pub use pieces::together;
pub use pnl::{day_pnl, day_pnls, kept_today, start_day, with_closes};
pub use prune::{day_of, prune};
pub use put_aside::{done_in_doubt, put_aside, Whose};
pub use secret::Secret;
pub use setup::{validate, Follower, FollowerState, Halt, Setup, SetupError, SetupState, Size};
pub use step::{on_lead_order, on_lead_orders, Step};
pub use still_held::StillHeld;
pub use types::{AccountId, InstrumentId, OrderState, PositionKey, Product, Segment, Side};
pub use uncovered::{contracts_of_sold, uncovered, InAccount, Uncovered, WhyBare};
