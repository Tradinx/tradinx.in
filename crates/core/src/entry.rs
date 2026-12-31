//! How big a copied entry is, at what limit price, and whether it may be sent.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::fills::Fill;
use crate::setup::{Follower, FollowerState, Setup, SetupState, Size};
use crate::types::{AccountId, InstrumentId, Product, Segment, Side};

/// India is this far ahead of UTC, all year.
const INDIA_OFFSET_MINUTES: i64 = 5 * 60 + 30;

/// Why an entry is not sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkipReason {
    SetupPaused,
    FollowerPaused,
    FollowerStopped,
    LoginNeeded,
    SegmentOff,
    ProductOff,
    ProductNotSupported,
    TooLate,
    /// Its market is closed, or nobody knows that it is open.
    MarketClosed,
    NoPrice,
    PriceMoved,
    HoldsOtherSide,
    MaxLots,
    DailyLoss,
    BelowOneLot,
    /// Nobody can read what the account has lost today.
    DayUnreadable,
    /// The lead does not hold what its orders say, and the user was asked to look at
    /// it.
    LeadPositionUnclear,
    /// The follower did not get an option that the lead has bought, and without it the
    /// loss of this sold one would have no limit.
    CoverMissed,
    /// There was nothing left to exit.
    AlreadyFlat,
    /// The account holds the other side, which is not from copying.
    PositionTurned,
    /// The setup was turned on again after the copy was given, and began anew.
    TurnedOnAgain,
    /// Another exit or the user had closed the units before it was sent.
    ClosedBefore,
    /// The service copies to paper accounts only, and this is not known as one.
    OnlyPaper,
}

/// What is true at the moment an entry is checked.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Conditions {
    pub now: DateTime<Utc>,
    pub logged_in: BTreeSet<AccountId>,
    /// Today's profit or loss per account. A missing account counts as 0.
    pub day_pnl: BTreeMap<AccountId, Decimal>,
    /// The accounts of which that cannot be said.
    #[serde(default)]
    pub day_unreadable: BTreeSet<AccountId>,
    /// The contracts of which the lead does not hold what its orders say. What looks
    /// like an entry can be the way back to flat there.
    #[serde(default)]
    pub unclear: BTreeSet<InstrumentId>,
}

/// What the follower has open already, as far as it matters for a new entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exposure {
    /// Lots that count against its maximum.
    pub open_lots: u32,
    /// True when it holds the other side of the key and no full exit is on its way.
    pub holds_other_side: bool,
}

/// Lots to enter now. `opened_lots_so_far` is what the lead's order has opened
/// and `planned` is what has already been planned for that order.
/// `opened_lots_so_far` is expected in whole lots.
pub fn entry_lots(size: &Size, opened_lots_so_far: Decimal, planned: u32) -> u32 {
    if opened_lots_so_far <= Decimal::ZERO {
        return 0;
    }
    match size {
        Size::Multiplier(multiplier) if *multiplier > Decimal::ZERO => {
            // Both are above 0, so a result that does not fit is a huge one.
            let lots = opened_lots_so_far
                .checked_mul(*multiplier)
                .and_then(|lots| lots.floor().to_u32())
                .unwrap_or(u32::MAX);
            lots.saturating_sub(planned)
        }
        Size::FixedLots(lots) if planned == 0 => *lots,
        Size::Multiplier(_) | Size::FixedLots(_) => 0,
    }
}

/// The limit of an entry that may fill at any price. Cirrus reads a limit of 0 as an
/// order at the market price.
pub const AT_MARKET: Decimal = Decimal::ZERO;

/// The worst price the entry may fill at, or `AT_MARKET` without a `gap_pct`. None when
/// there is no such price, which the caller shows as `NoPrice`.
pub fn entry_limit(
    side: Side,
    fill: Decimal,
    gap_pct: Option<Decimal>,
    tick: Decimal,
) -> Option<Decimal> {
    gap_pct.map_or(Some(AT_MARKET), |gap| limit_price(side, fill, gap, tick))
}

/// The worst price the entry may fill at: `gap_pct` percent from the lead's
/// fill, or one tick where that is more, rounded to a tick inside that gap.
/// Without the tick a cheap option could only be had at the lead's own price. A
/// tick of 0 or less means no rounding. A sell limit is never below one tick.
/// None when the result is 0 or below, which the caller shows as `NoPrice`.
pub fn limit_price(side: Side, fill: Decimal, gap_pct: Decimal, tick: Decimal) -> Option<Decimal> {
    let gap = fill * gap_pct / Decimal::ONE_HUNDRED;
    // Nothing is one tick away from a price that is none.
    let gap = match fill > Decimal::ZERO {
        true => gap.max(tick),
        false => gap,
    };
    let limit = match side {
        Side::Buy => fill + gap,
        Side::Sell => fill - gap,
    };
    let rounded = match side {
        _ if tick <= Decimal::ZERO => limit,
        Side::Buy => (limit / tick).floor() * tick,
        Side::Sell => ((limit / tick).ceil() * tick).max(tick),
    };
    (rounded > Decimal::ZERO).then_some(rounded)
}

/// Whether the follower may enter `lots` more. The first rule that fails is
/// the reason.
pub fn check_entry(
    setup: &Setup,
    follower: &Follower,
    fill: &Fill,
    segment: Option<Segment>,
    lots: u32,
    exposure: Exposure,
    conditions: &Conditions,
) -> Result<(), SkipReason> {
    check_state(setup, follower, conditions.now)?;
    if !conditions.logged_in.contains(&follower.account) {
        return Err(SkipReason::LoginNeeded);
    }
    check_allowed(follower, segment, fill.key.product)?;
    check_delay(setup, follower, fill.at, conditions.now)?;
    if conditions.unclear.contains(&fill.key.instrument) {
        return Err(SkipReason::LeadPositionUnclear);
    }
    if exposure.holds_other_side {
        return Err(SkipReason::HoldsOtherSide);
    }
    check_limits(follower, lots, exposure.open_lots, conditions)
}

/// Whether the setup and the follower are on. An entry that was given earlier
/// is checked again with it just before it is sent.
pub fn check_state(
    setup: &Setup,
    follower: &Follower,
    now: DateTime<Utc>,
) -> Result<(), SkipReason> {
    if setup.state != SetupState::On {
        return Err(SkipReason::SetupPaused);
    }
    match follower.state {
        FollowerState::On => Ok(()),
        FollowerState::Paused { until: Some(day) } if india_date(now) >= day => Ok(()),
        FollowerState::Paused { .. } => Err(SkipReason::FollowerPaused),
        FollowerState::Stopped | FollowerState::Leaving { .. } => Err(SkipReason::FollowerStopped),
    }
}

pub(crate) fn india_date(now: DateTime<Utc>) -> NaiveDate {
    (now + TimeDelta::minutes(INDIA_OFFSET_MINUTES)).date_naive()
}

fn check_allowed(
    follower: &Follower,
    segment: Option<Segment>,
    product: Product,
) -> Result<(), SkipReason> {
    if !segment.is_some_and(|segment| follower.segments.contains(&segment)) {
        return Err(SkipReason::SegmentOff);
    }
    if !product.is_supported() {
        return Err(SkipReason::ProductNotSupported);
    }
    if !follower.products.contains(&product.choice()) {
        return Err(SkipReason::ProductOff);
    }
    Ok(())
}

/// Whether the lead's fill is still recent enough for the follower. A fill with
/// no known time counts as too old, unless there is no limit. Checked again just before
/// an entry is sent. The time that the user lets TradinX wait for more fills does not count.
pub fn check_delay(
    setup: &Setup,
    follower: &Follower,
    filled_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Result<(), SkipReason> {
    let Some(longest) = follower.max_delay_secs else {
        return Ok(());
    };
    let longest = TimeDelta::seconds(i64::from(longest));
    let longest = longest + setup.combine_time().unwrap_or_default();
    match filled_at {
        Some(at) if now.signed_duration_since(at) <= longest => Ok(()),
        _ => Err(SkipReason::TooLate),
    }
}

fn check_limits(
    follower: &Follower,
    lots: u32,
    open_lots: u32,
    conditions: &Conditions,
) -> Result<(), SkipReason> {
    let wanted = u64::from(open_lots) + u64::from(lots);
    if follower
        .max_lots
        .is_some_and(|most| wanted > u64::from(most))
    {
        return Err(SkipReason::MaxLots);
    }
    // What it has lost does not matter without a limit.
    if follower.daily_loss.is_none() {
        return Ok(());
    }
    if conditions.day_unreadable.contains(&follower.account) {
        return Err(SkipReason::DayUnreadable);
    }
    let pnl = conditions.day_pnl.get(&follower.account);
    if follower.has_lost_its_limit(pnl.copied().unwrap_or(Decimal::ZERO)) {
        return Err(SkipReason::DailyLoss);
    }
    Ok(())
}
