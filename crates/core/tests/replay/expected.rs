//! The entries that each follower should get for an update, worked out from the
//! lead alone.

use chrono::{DateTime, TimeDelta, Utc};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{Follower, LeadOrder, Product, Seen, Side, Size, SkipReason};

use crate::lead::Heard;

/// A fill that is older gives no entry.
const LONGEST_DELAY: TimeDelta = TimeDelta::seconds(10);
/// A broker's time that is further ahead says nothing.
const FURTHEST_AHEAD: TimeDelta = TimeDelta::seconds(60);
/// The smallest step of a price.
pub const TICK: Decimal = dec!(0.05);

/// Lots that a follower enters for an order that has opened so many units.
pub fn lots_for(size: &Size, opened: i64, lot_size: i64) -> i64 {
    let lots = opened / lot_size;
    match size {
        Size::FixedLots(fixed) => i64::from(*fixed) * i64::from(lots > 0),
        Size::Multiplier(factor) => {
            let lots = (Decimal::from(lots) * factor).floor();
            lots.to_i64().unwrap()
        }
    }
}

/// The entry that must be given, as its units and why it is not sent.
pub fn entry(
    follower: &Follower,
    order: &LeadOrder,
    heard: &Heard,
    seen: Seen,
    now: DateTime<Utc>,
) -> Option<(i64, Option<SkipReason>)> {
    let lots = |opened| lots_for(&follower.size, opened, order.lot_size);
    let new = lots(heard.opened) - lots(heard.opened - heard.opens);
    if new > 0 {
        let is_copied = matches!(order.key.product, Product::Mis | Product::Carryforward);
        let reason = match is_copied {
            false => Some(SkipReason::ProductNotSupported),
            true if is_late(order.broker_updated_at, seen, now) => Some(SkipReason::TooLate),
            true => None,
        };
        return Some((new * order.lot_size, reason));
    }
    let is_too_small = heard.is_ending && heard.opened > 0 && lots(heard.opened) == 0;
    is_too_small.then_some((0, Some(SkipReason::BelowOneLot)))
}

fn is_late(filled_at: Option<DateTime<Utc>>, seen: Seen, now: DateTime<Utc>) -> bool {
    match filled_at {
        Some(at) => now - at > LONGEST_DELAY || at - now > FURTHEST_AHEAD,
        None => seen == Seen::AfterReconnect,
    }
}

/// Whether an entry may have this limit: in the whole steps of the price, as far
/// from the lead's price as the follower allows, which is at least one step, and not a
/// step less or more.
pub fn is_limit_right(
    follower: &Follower,
    side: Side,
    lead: Option<Decimal>,
    limit: Option<Decimal>,
) -> bool {
    let (Some(lead), Some(limit)) = (lead, limit) else {
        return lead.is_none() && limit.is_none();
    };
    let gap = follower.max_gap_pct.expect("these all have one");
    let gap = lead * gap / Decimal::ONE_HUNDRED;
    let gap = gap.max(TICK);
    let unused = match side {
        Side::Buy => lead + gap - limit,
        Side::Sell => limit - (lead - gap),
    };
    // A sale is never offered below one step, however low the lead's price is.
    let is_lowest = side == Side::Sell && limit == TICK && lead - gap < TICK;
    let is_near = unused >= Decimal::ZERO && unused < TICK || is_lowest;
    is_near && (limit % TICK).is_zero()
}
