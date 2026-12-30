//! One entry or exit for one follower.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::entry::SkipReason;
use crate::exit::Share;
use crate::setup::Halt;
use crate::types::{AccountId, PositionKey, Side};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum CopyKind {
    /// `limit` is None while the lead's price is not known, and `AT_MARKET` for an
    /// entry at any price.
    Entry {
        limit: Option<Decimal>,
    },
    Exit {
        share: Share,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CopyState {
    Pending,
    Sent,
    Copied,
    PartlyCopied,
    Skipped,
    Rejected,
    Unknown,
}

/// Units of a copy that Cirrus or the broker refused when it was sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Refused {
    /// None when Cirrus gave none. The order can still show up in the order
    /// book as rejected.
    pub order_tag: Option<String>,
    pub units: i64,
}

/// One time that an exit was sent. All that a repeat needs is here, because
/// Cirrus remembers a key only together with the same request.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExitTry {
    /// Units that were asked for. 0 when nothing was sent, because the position
    /// was not certain.
    pub units: i64,
    /// Units of the orders that came out of it.
    pub placed_units: i64,
    /// When it was sent for the first time.
    pub sent_at: DateTime<Utc>,
    /// False while nobody knows what became of it. It stays false for one that
    /// was taken for never placed, also when its orders show up after all.
    pub is_answered: bool,
    /// The tags of the orders that came out of it, and the IDs of those that
    /// have no tag.
    pub order_tags: Vec<String>,
    pub order_ids: Vec<String>,
    /// The code of a refusal, of all or of a part.
    pub refusal: Option<String>,
    /// `Held::fills` when it was saved. What Cirrus then says of the position is
    /// not about a fill that was counted later.
    #[serde(default)]
    pub fills: u64,
    /// True when a stop or target could not be removed.
    #[serde(default)]
    pub has_protection_left: bool,
}

/// An order that was still open when the account had been seen without the units
/// of its exit. So it is not why they were gone, and what it fills from then on
/// closes other units.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StillOpen {
    /// That of the whole order, when the broker has split it.
    pub order_tag: String,
    /// What it had filled when it was looked at last.
    pub filled_units: i64,
    /// What it can still fill. 0 once it is over.
    pub open_units: i64,
}

/// An order for one follower, or the reason why there is none.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Copy {
    /// The same lead fill always gives the same IDs.
    pub id: String,
    pub setup_id: String,
    pub fill_id: String,
    pub lead_order_id: String,
    pub follower: AccountId,
    pub key: PositionKey,
    pub kind: CopyKind,
    /// The side of the follower's order. An exit goes against what the follower
    /// holds, which is not always the side of the lead order.
    pub side: Side,
    /// 0 for an exit until `plan_exit` has worked it out.
    pub units: i64,
    pub lot_size: i64,
    pub state: CopyState,
    pub reason: Option<SkipReason>,
    /// The broker's own text when it refuses the order.
    pub message: Option<String>,
    pub client_tag: Option<String>,
    pub order_ids: Vec<String>,
    /// The parts that were refused. A large order is sent in parts, and
    /// without this the units would never add up.
    #[serde(default)]
    pub refused: Vec<Refused>,
    /// Of an exit, the first one first. The place is in the key of the request.
    #[serde(default)]
    pub tries: Vec<ExitTry>,
    /// True for an exit that was over, or had no known result, when the account
    /// was seen without the units of its position. They left the book then, so
    /// what is found of it later changes no book.
    #[serde(default)]
    pub is_written_off: bool,
    /// Of an exit that is written off.
    #[serde(default)]
    pub still_open: Vec<StillOpen>,
    /// Units that this exit found gone from the account, and that left the book
    /// with it. Orders that show up later can explain them.
    #[serde(default)]
    pub found_gone: i64,
    /// Of the units that this exit found gone, or that it was for and no book
    /// has any more, those that a late order of another exit has closed.
    #[serde(default)]
    pub closed_late: i64,
    /// Units of an exit that were taken for never placed, because nothing of
    /// them had shown up for too long. Their orders can still do so.
    #[serde(default)]
    pub never_placed: i64,
    /// Units that an exit has sold although the lead held them, or that were not
    /// copied at all. Its orders filled more than was still to be exited.
    #[serde(default)]
    pub closed_too_many: i64,
    /// Units that an exit may have sold although they were bought later. Nobody
    /// knows whether they had filled before that. Not in `closed_too_many`.
    #[serde(default)]
    pub maybe_too_many: i64,
    /// Of those two, the units that the book has counted, that another alert had
    /// named, or for which the user has said what became of them.
    #[serde(default)]
    pub known_too_many: i64,
    /// True for an exit that ended after its setup had been turned on again, or had
    /// no known result when the user said that its units are done. No book owes the
    /// units that it did not close.
    #[serde(default)]
    pub is_left_behind: bool,
    /// Of an exit that the user asked for: how far copying was stopped by then. It
    /// ends when copying is stopped further. None for all others.
    #[serde(default)]
    pub asked_while: Option<Halt>,
    pub filled_units: i64,
    pub average_price: Option<Decimal>,
    /// The number in the key of the last request.
    pub attempt: u32,
    pub created_at: DateTime<Utc>,
    pub sent_at: Option<DateTime<Utc>>,
}
