//! Copied units that a follower lost without a close of the lead.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::book::{Book, Held};
use crate::fills::split;
use crate::held::shares_sum;
use crate::types::{AccountId, PositionKey, Side};

/// Shares are divided and multiplied, so they can be off by a tiny part.
const SHARE_PLACES: u32 = 9;

/// A late fill closed units that the follower rightly held. Nothing buys them
/// back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HoldsLess {
    /// The side of the units that were closed.
    pub side: Side,
    /// What is left of them.
    pub units: i64,
    /// What the follower should hold on that side.
    pub share: Decimal,
}

/// Sets what is counted as held to `left`, the units without their sign that
/// the account still has on that side. It never adds units. Nobody knows at
/// what price the others went, so no profit or loss is booked.
///
/// What should be held is never more than what is left. Otherwise a later exit
/// would be too small. What goes only by hand goes first, and then a lot that
/// was due.
///
/// Units of an exit that is on its way or in doubt may be missing from `left`
/// already. They stay counted, because they go when it is known what that exit
/// has filled. So when it was the user who sold them, the book has too many
/// until then, and never too few.
///
/// With nothing left, nothing is in doubt either. When one of those exits is
/// found later, it changes nothing here.
pub fn on_units_gone(book: &Book, account: &AccountId, key: &PositionKey, left: i64) -> Book {
    let left = match left.max(0) {
        0 => 0,
        left => left + book.maybe_sold(account, key),
    };
    let held = book.held_by(account, key).map_or(0, |row| row.units.abs());
    let book = &book.with_less_aside(account, key, (left - held).max(0));
    let book = match left {
        0 => book.without_doubt(account, key),
        _ => book.clone(),
    };
    let row = book.held_by(account, key);
    match row.filter(|row| row.units.abs() > left) {
        Some(row) => {
            let others = row.units.abs() - row.lot_due;
            book.with_held(Held {
                units: row.units.signum() * left,
                carried: row.carried_without(left),
                lot_due: (left - others).max(0),
                ..with_shares_within(row, Decimal::from(left))
            })
        }
        None => book,
    }
}

impl Book {
    /// Units that open exits may have closed without anybody knowing it yet.
    fn maybe_sold(&self, account: &AccountId, key: &PositionKey) -> i64 {
        let units = [self.held_by(account, key), self.aside(account, key)];
        let units: i64 = units.into_iter().flatten().map(|row| row.units).sum();
        let is_own = |of: (&AccountId, &PositionKey, Side)| {
            of.0 == account && of.1 == key && of.2.sign() * units < 0
        };
        let lost = self.in_doubt.iter();
        let lost = lost.filter(|row| is_own((&row.account, &row.key, row.side)));
        let exiting = self.exiting.iter();
        let exiting = exiting.filter(|row| is_own((&row.account, &row.key, row.side)));
        lost.map(|row| row.units).sum::<i64>() + exiting.map(|row| row.units).sum::<i64>()
    }
}

/// The row with its shares, each made smaller by the same part when they are
/// more than `most` together.
pub(crate) fn with_shares_within(row: &Held, most: Decimal) -> Held {
    let sum = shares_sum(row);
    if sum <= most && !most.is_zero() {
        return row.clone();
    }
    let within = |shares: &[(String, Decimal)]| match most.is_zero() {
        true => Vec::new(),
        false => {
            let shares = shares.iter();
            let shares = shares.map(|(id, units)| (id.clone(), *units * most / sum));
            shares.collect()
        }
    };
    Held {
        shares: within(&row.shares),
        missed: within(&row.missed),
        ..row.clone()
    }
}

/// What an order of `side` with so many units takes from the units that `row`
/// should hold, in whole lots. Units that are owed anyway go first.
pub(crate) fn holds_less(row: &Held, side: Side, units: i64) -> Option<HoldsLess> {
    let (closes, _) = split(row.units, side, units);
    let left = row.units.abs() - closes;
    let share: Decimal = row.shares.iter().map(|(_, units)| *units).sum();
    let lot = Decimal::from(row.lot_size.max(1));
    let whole = (share / lot).round_dp(SHARE_PLACES).floor() * lot;
    (closes > 0 && whole > Decimal::from(left)).then_some(HoldsLess {
        side: match side {
            Side::Buy => Side::Sell,
            Side::Sell => Side::Buy,
        },
        units: left,
        share,
    })
}
