//! Copied units that the lead does not hold any more, by who takes care of them.

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;

use crate::book::{Book, Exiting, Held};
use crate::copy::Copy;
use crate::doubt::closable;
use crate::exit::OWED_DECIMALS;
use crate::held::{closing_side, shares_of_the_lead, shares_sum, units_against};
use crate::lot_due::units_with_lot;
use crate::setup::Setup;
use crate::step::has_left;
use crate::types::{AccountId, PositionKey, Side};

/// Together these are all units that a follower holds of a position and the
/// lead does not. No unit is in two of them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OpenUnits {
    /// Those that an exit on its way takes care of.
    pub exiting: i64,
    /// Those that may be sold already, by the ID of their exit.
    pub in_doubt: Vec<(String, i64)>,
    /// Those that nothing closes. The user must know of them.
    pub left: i64,
}

/// Without a `setup` the follower gets no exits any more. One that does gets the
/// next exit for whatever is owed when one ends, so an open exit takes care of
/// that too. Before an exit is worked out nobody knows its units, so it counts
/// for all that is owed.
///
/// What the lead has closed while the follower did not copy is in no exit until
/// the lead has left the side, also when it copies again.
pub fn open_units(
    book: &Book,
    setup: Option<&Setup>,
    account: &AccountId,
    key: &PositionKey,
) -> OpenUnits {
    let row = book.held_by(account, key);
    let (Some(row), Some(side)) = (row, closing_side(book, account, key)) else {
        return OpenUnits::default();
    };
    let all = beyond(book, row, side, shares_of_the_lead(row));
    let in_doubt = in_doubt(book, row, side, all);
    let doubt: i64 = in_doubt.iter().map(|(_, units)| *units).sum();
    let owed = (beyond(book, row, side, shares_sum(row)) - doubt).max(0);
    let exits = book.exiting.iter();
    let exits = exits.filter(|exit| is_of(row, &exit.account, &exit.key));
    let is_copying = setup.is_some_and(|setup| setup.is_copying(account));
    // One for the other side has nothing to close, and its end gives the next.
    let exits: Vec<&Exiting> = exits
        .filter(|exit| is_copying || exit.side == side)
        .collect();
    let takes_all = |exit: &&Exiting| is_copying || exit.to_take.is_some();
    let next = if exits.iter().any(takes_all) { owed } else { 0 };
    // These go in any case, also when a late fill has closed what was owed.
    let planned = exits.iter().filter(|exit| exit.side == side);
    let planned: i64 = planned.map(|exit| exit.units).sum();
    let exiting = next.max(planned).min(all - doubt);
    OpenUnits {
        exiting,
        in_doubt,
        left: all - doubt - exiting,
    }
}

fn is_of(row: &Held, account: &AccountId, key: &PositionKey) -> bool {
    row.account == *account && row.key == *key
}

/// How many more units of an exit have filled, once `filled_units` of it have,
/// than the lead did not hold by then. Another exit had closed them, or they
/// were never copied.
pub fn units_too_many(book: &Book, exit: &Copy, filled_units: i64) -> i64 {
    let held = units_against(book, &exit.follower, &exit.key, exit.side);
    let new = filled_units - exit.filled_units;
    let due = |row: &Held| not_of_the_lead(book, row, exit.side, (held, row.lot_due));
    let due = book.held_by(&exit.follower, &exit.key).map_or(0, due);
    (new - due.clamp(0, held)).max(0)
}

/// Units that this exit may still sell: held from copying, not in doubt, and
/// not held by the lead. What is in doubt and due counts as sold. A late order of
/// an exit before it can have closed what it was planned for.
pub fn units_due(book: &Book, exit: &Copy) -> i64 {
    let (account, key, side) = (&exit.follower, &exit.key, exit.side);
    let free = closable(book, account, key, side);
    units_to_exit(book, account, key, side).min(free)
}

/// The same with those that may be sold already, because they are in doubt and
/// not due.
pub(crate) fn units_to_exit(
    book: &Book,
    account: &AccountId,
    key: &PositionKey,
    side: Side,
) -> i64 {
    let held = units_against(book, account, key, side);
    let due = |row: &Held| {
        let rest = held - book.due_in_doubt(row);
        not_of_the_lead(book, row, side, (rest, book.free_lot(row)))
    };
    let due = book.held_by(account, key).map_or(0, due);
    due.clamp(0, held)
}

/// Those of the last `units` of the row that the lead does not hold, when `lot`
/// of them go in any case.
fn not_of_the_lead(book: &Book, row: &Held, side: Side, (units, lot): (i64, i64)) -> i64 {
    let kept = shares_of_the_lead(row);
    let others = row.units.abs() - units;
    let open = beyond(book, row, side, kept) - others;
    open.max(units_with_lot(units, lot, kept, row.lot_size))
}

/// The units of the row without the whole lots that `kept` needs, and the lot
/// that is due in any case. All of them once the lead has left the side.
fn beyond(book: &Book, row: &Held, side: Side, kept: Decimal) -> i64 {
    let held = row.units.abs();
    if has_left(book.net(&row.key), side) {
        return held;
    }
    let lot = row.lot_size.max(1);
    let kept = kept.round_dp(OWED_DECIMALS);
    let lots = (kept / Decimal::from(lot)).ceil().to_i64();
    let kept = lots.and_then(|lots| lots.checked_mul(lot));
    let others = held - row.lot_due;
    row.lot_due + (others - kept.unwrap_or(others)).max(0)
}

/// Never more than `most` together: what is not held any more is not open.
fn in_doubt(book: &Book, row: &Held, side: Side, most: i64) -> Vec<(String, i64)> {
    let rows = book.in_doubt.iter();
    let own = rows.filter(|lost| lost.side == side && is_of(row, &lost.account, &lost.key));
    let (_, units) = own.fold((most, Vec::new()), |(most, mut units), lost| {
        let open = lost.due().min(most);
        units.extend((open > 0).then(|| (lost.copy_id.clone(), open)));
        (most - open, units)
    });
    units
}
