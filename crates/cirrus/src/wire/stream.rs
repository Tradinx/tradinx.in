//! The messages of the live stream. Those with other types are not read.

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use tradinx_core::{AccountId, Secret};

use super::OrderData;

/// The kind of the snapshot that every account with data has.
pub const ORDERS: &str = "orders";
pub const POSITIONS: &str = "positions";
pub const HOLDINGS: &str = "holdings";
/// Positions are sent again when their profit or loss moves with the price. The
/// daily loss stop needs it, nothing else.
pub const LIVE_PNL: &str = "live_pnl";

/// What every message has. `seq` counts up by one per connection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Head {
    pub seq: u64,
    #[serde(rename = "type")]
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Hello {
    pub accounts: Vec<StreamAccount>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StreamAccount {
    pub account: AccountId,
}

/// A `snapshot` or a `portfolio` message. What is in `data` depends on `kind`,
/// and it is always all of it, never only what changed.
#[derive(Debug, Serialize, Deserialize)]
pub struct Rows {
    pub account: AccountId,
    pub kind: String,
    pub data: Box<RawValue>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Missing {
    pub account: AccountId,
    /// None when everything of the account is missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub code: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OrderUpdate {
    pub account: AccountId,
    pub data: OrderData,
}

/// The first message. It holds the token, so it is never logged.
pub fn auth_message(token: &Secret) -> String {
    serde_json::json!({ "type": "auth", "token": token.expose() }).to_string()
}

pub fn subscribe_message() -> String {
    serde_json::json!({ "type": "subscribe", "topics": [LIVE_PNL] }).to_string()
}

/// Asks for every snapshot again.
pub fn resync_message() -> String {
    serde_json::json!({ "type": "resync" }).to_string()
}
