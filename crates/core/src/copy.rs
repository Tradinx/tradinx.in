//! One entry or exit for one follower.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::entry::SkipReason;
use crate::exit::Share;
use crate::types::{AccountId, PositionKey, Side};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum CopyKind {
    /// `limit` is None while the lead's price is not known.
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
    pub filled_units: i64,
    pub average_price: Option<Decimal>,
    pub attempt: u32,
    pub created_at: DateTime<Utc>,
    pub sent_at: Option<DateTime<Utc>>,
}
