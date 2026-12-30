//! The order book and the positions of an account.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use tradinx_core::{AccountId, InstrumentId, OrderState};

use super::{OrderSide, ProductCode};
use crate::number;

/// The name of an order state on the wire.
pub fn state_name(state: OrderState) -> &'static str {
    match state {
        OrderState::Submitted => "SUBMITTED",
        OrderState::Open => "OPEN",
        OrderState::TriggerPending => "TRIGGER_PENDING",
        OrderState::PartiallyFilled => "PARTIALLY_FILLED",
        OrderState::Filled => "FILLED",
        OrderState::Cancelled => "CANCELLED",
        OrderState::Rejected => "REJECTED",
        OrderState::Expired => "EXPIRED",
        OrderState::Unknown => "UNKNOWN",
    }
}

fn write_state<S: Serializer>(state: &OrderState, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(state_name(*state))
}

/// A state we do not know is `Unknown`, which is never final.
fn read_state<'de, D: Deserializer<'de>>(deserializer: D) -> Result<OrderState, D::Error> {
    use OrderState as S;
    let text = String::deserialize(deserializer)?;
    let known = [
        S::Submitted,
        S::Open,
        S::TriggerPending,
        S::PartiallyFilled,
        S::Filled,
        S::Cancelled,
        S::Rejected,
        S::Expired,
    ];
    Ok(known
        .into_iter()
        .find(|state| state_name(*state) == text)
        .unwrap_or(S::Unknown))
}

/// One order of today's order book.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OrderData {
    pub order_tag: String,
    /// None until the broker has acknowledged the order.
    pub order_id: Option<String>,
    pub client_tag: Option<String>,
    /// The app that placed it, when it came through the API.
    pub partner_client_id: Option<String>,
    /// Set when the broker made several orders out of one. Each of them is an
    /// order of its own, and all carry the client tag.
    pub split_from: Option<SplitFrom>,
    pub account: AccountId,
    pub instrument_token: InstrumentId,
    /// For example `EQ`, `FUTIDX` or `OPTSTK`.
    pub instrument_type: Option<String>,
    pub lot_size: Option<i64>,
    pub side: OrderSide,
    pub product: ProductCode,
    pub quantity: i64,
    #[serde(with = "number")]
    pub price: Decimal,
    #[serde(serialize_with = "write_state", deserialize_with = "read_state")]
    pub state: OrderState,
    pub filled_qty: i64,
    /// 0 means not known, like None.
    #[serde(default, with = "number::shown")]
    pub average_price: Option<Decimal>,
    pub status_message: Option<String>,
    pub broker_updated_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

/// The order as it was placed, before the broker split it. It is not in the
/// order book itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SplitFrom {
    pub order_id: Option<String>,
    /// The first part keeps this tag, the others get new ones.
    pub order_tag: String,
    pub quantity: i64,
}

/// One position. An account can also have positions that nobody copied.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PositionRow {
    pub account: AccountId,
    pub instrument_token: InstrumentId,
    pub tradingsymbol: String,
    pub product: ProductCode,
    /// Above 0 for long, below 0 for short.
    pub net_qty: i64,
    #[serde(default, with = "number::shown")]
    pub average_price: Option<Decimal>,
    /// value = units x price x multiplier. None means 1.
    #[serde(default, with = "number::option")]
    pub multiplier: Option<Decimal>,
    #[serde(default, with = "number::shown")]
    pub day_pnl: Option<Decimal>,
    #[serde(default, with = "number::shown")]
    pub ltp: Option<Decimal>,
    #[serde(default, with = "number::shown")]
    pub prev_close: Option<Decimal>,
    /// The exchange time of `ltp`, and `prev_close` is as old. None when the feed
    /// did not say it.
    pub ltp_at: Option<DateTime<Utc>>,
    /// `YYYY-MM-DD`
    pub expiry: Option<String>,
}

/// Shares that an account owns since before today. What it buys today is a position
/// until the next day. What it sells today has left them already.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HoldingRow {
    pub account: AccountId,
    pub instrument_token: InstrumentId,
    pub tradingsymbol: String,
    pub quantity: i64,
    #[serde(default, with = "number::shown")]
    pub ltp: Option<Decimal>,
    #[serde(default, with = "number::shown")]
    pub prev_close: Option<Decimal>,
    /// As for a position.
    pub ltp_at: Option<DateTime<Utc>>,
}

/// `data` of the order book. An account without data is under `missing`, which
/// never means that it has no orders.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OrderBooks {
    pub accounts: Vec<AccountOrders>,
    pub missing: Vec<MissingAccount>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccountOrders {
    pub account: AccountId,
    pub data: Vec<OrderData>,
}

/// `data` of the positions, with `missing` as for the order book.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PositionBooks {
    pub accounts: Vec<AccountPositions>,
    pub missing: Vec<MissingAccount>,
}

/// `data` of the holdings, with `missing` as for the order book.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HoldingBooks {
    pub accounts: Vec<AccountHoldings>,
    pub missing: Vec<MissingAccount>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccountHoldings {
    pub account: AccountId,
    pub data: Vec<HoldingRow>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccountPositions {
    pub account: AccountId,
    /// When Cirrus last read them from the broker. The stamp is of the end of
    /// that read, so a fill just before it can still be missing.
    pub updated_at: Option<DateTime<Utc>>,
    pub data: Vec<PositionRow>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MissingAccount {
    pub account: AccountId,
    /// For example `no_session`.
    pub code: String,
}
