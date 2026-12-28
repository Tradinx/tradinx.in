//! What each follower should get for an update, and what it should hold, worked
//! out from the lead alone.

use std::collections::BTreeMap;

use chrono::{DateTime, TimeDelta, Utc};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use tradinx_core::{AccountId, Follower, LeadOrder, PositionKey, Product, Seen, Size, SkipReason};

use crate::lead::Heard;

/// A fill that is older gives no entry.
const LONGEST_DELAY: TimeDelta = TimeDelta::seconds(10);
/// A broker's time that is further ahead says nothing.
const FURTHEST_AHEAD: TimeDelta = TimeDelta::seconds(60);
/// For the rounding of shares.
const NEARLY_NOTHING: f64 = 1e-6;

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

type Id = (AccountId, PositionKey);

/// The units of each follower that the lead still holds its part of, per order,
/// as if every entry had filled at once. Not in whole lots.
#[derive(Default)]
pub struct Shares(BTreeMap<Id, BTreeMap<String, f64>>);

impl Shares {
    pub fn close(&mut self, key: &PositionKey, heard: &Heard) {
        let rows = self.0.iter_mut().filter(|((_, own), _)| own == key);
        for (_, shares) in rows {
            for (order, closed, before) in &heard.closed {
                if let Some(share) = shares.get_mut(order) {
                    *share *= (before - closed) as f64 / *before as f64;
                }
            }
        }
    }

    pub fn enter(&mut self, id: Id, order: &str, units: i64) {
        let share = self.0.entry(id).or_default();
        *share.entry(order.to_string()).or_default() += units as f64;
    }

    fn of(&self, id: &Id) -> f64 {
        self.0.get(id).map_or(0.0, |shares| shares.values().sum())
    }

    /// Only whole lots are traded, so less than one lot can be missing or too
    /// many.
    pub fn is_met(&self, id: &Id, held: i64, lot_size: i64) -> bool {
        let difference = (held.abs() as f64 - self.of(id)).abs();
        difference < lot_size as f64 - NEARLY_NOTHING
    }

    pub fn is_passed(&self, id: &Id, held: i64, lot_size: i64) -> bool {
        held.abs() as f64 >= self.of(id) + lot_size as f64 - NEARLY_NOTHING
    }
}
