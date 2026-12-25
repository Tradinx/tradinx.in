//! How many units a follower exits.

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

/// Decimals that count when owed units are turned into lots. A third is not
/// exact, so three of them come out just under one.
const OWED_DECIMALS: u32 = 12;

/// The part of the lead's position that one fill closed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    /// Units this fill closed. 0 when the order ended without a fill.
    pub closes: i64,
    /// The lead's position before the fill, without its sign.
    pub net_before: i64,
    /// True when the lead holds nothing on this side any more.
    pub is_flat: bool,
    pub is_order_done: bool,
}

/// Units to exit now, and the units still owed after that. `held` has no sign.
/// `owed` is what earlier fills left over, so `held - owed` is the follower's
/// exact share. Whole lots are sent and the rest stays owed. Part of a lot goes
/// only when it empties the position. `is_one_lot_due` is true when the lead
/// order ends and must exit at least one lot.
pub fn exit_units(
    held: i64,
    owed: Decimal,
    share: &Share,
    lot_size: i64,
    is_one_lot_due: bool,
) -> (i64, Decimal) {
    if held <= 0 {
        return (0, Decimal::ZERO);
    }
    if share.is_flat {
        return (held, Decimal::ZERO);
    }
    let owed = owed + closed_part(Decimal::from(held) - owed, share);
    let lot_size = lot_size.max(1);
    let whole = whole_lots(owed, held, lot_size);
    let units = if is_one_lot_due {
        whole.max(lot_size.min(held))
    } else {
        whole
    };
    if units == held {
        return (held, Decimal::ZERO);
    }
    (units, owed - Decimal::from(units))
}

/// `units` x `closes` / `net_before`.
fn closed_part(units: Decimal, share: &Share) -> Decimal {
    if share.closes <= 0 || share.net_before <= 0 {
        return Decimal::ZERO;
    }
    let (closes, net) = (Decimal::from(share.closes), Decimal::from(share.net_before));
    match units.checked_mul(closes) {
        Some(product) => product / net,
        // Too large to multiply first, which is the more exact way.
        None => units * (closes / net),
    }
}

/// Everything held once that much is owed, whole lots below that.
fn whole_lots(owed: Decimal, held: i64, lot_size: i64) -> i64 {
    let owed = owed.round_dp(OWED_DECIMALS);
    if owed >= Decimal::from(held) {
        return held;
    }
    let units = owed.floor().to_i64().unwrap_or(0).max(0);
    units / lot_size * lot_size
}
