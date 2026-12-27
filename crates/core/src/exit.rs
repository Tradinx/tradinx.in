//! How many units a follower exits.

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::layers::Part;

/// Decimals that count when owed units are turned into lots. A third is not
/// exact, so three of them come out just under one.
pub(crate) const OWED_DECIMALS: u32 = 12;

/// What one update closed of the lead's position.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    /// The lead orders whose units were closed. Empty when the order ended
    /// without a fill.
    pub parts: Vec<Part>,
    /// True for a full exit: the lead holds nothing on this side any more, or
    /// held nothing just before the fill and the units are left over.
    pub is_flat: bool,
}

/// Units to exit now. `held` has no sign, and `kept` is what the follower
/// should still hold. The rest of `held` is owed: whole lots of it go, and
/// part of a lot only when it empties the position. `is_one_lot_due` is true
/// when the lead order ends without an exit so far: then one lot goes if
/// anything is owed. A follower that is ahead of its share exits nothing.
pub fn exit_units(held: i64, kept: Decimal, lot_size: i64, is_one_lot_due: bool) -> i64 {
    let owed = (Decimal::from(held) - kept).round_dp(OWED_DECIMALS);
    if held <= 0 || owed <= Decimal::ZERO {
        return 0;
    }
    if owed >= Decimal::from(held) {
        return held;
    }
    let lot_size = lot_size.max(1);
    let whole = owed.floor().to_i64().unwrap_or(0) / lot_size * lot_size;
    if is_one_lot_due {
        whole.max(lot_size.min(held))
    } else {
        whole
    }
}

/// What is left of a follower's share of one lead order after a close. None
/// when nothing is.
pub(crate) fn share_left(share: Decimal, part: &Part) -> Option<Decimal> {
    let left = part.units_before - part.closes;
    if left <= 0 {
        return None;
    }
    let (left, before) = (Decimal::from(left), Decimal::from(part.units_before));
    Some(match share.checked_mul(left) {
        Some(product) => product / before,
        // Too large to multiply first, which is the more exact way.
        None => share * (left / before),
    })
}
