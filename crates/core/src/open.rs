//! Copied units that the lead does not hold any more, by who takes care of them.

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;

use crate::book::{Book, Exiting, Held};
use crate::by_hand::{
    by_hand_against, closable_by_hand, doubted_beyond, doubted_beyond_by_hand, units_by_hand,
};
use crate::copy::{Copy, CopyKind};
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
///
/// Units that go only by hand are in `left` until the user has asked for their
/// exit.
pub fn open_units(
    book: &Book,
    setup: Option<&Setup>,
    account: &AccountId,
    key: &PositionKey,
) -> OpenUnits {
    let (held, by_hand) = (
        open_of_held(book, setup, account, key),
        open_by_hand(book, account, key),
    );
    OpenUnits {
        exiting: held.exiting + by_hand.exiting,
        in_doubt: with_same(held.in_doubt, by_hand.in_doubt),
        left: held.left + by_hand.left,
    }
}

/// An exit can have sold units of both.
fn with_same(held: Vec<(String, i64)>, by_hand: Vec<(String, i64)>) -> Vec<(String, i64)> {
    let of = |rows: &[(String, i64)], id: &str| {
        let own = rows.iter().filter(|(other, _)| other == id);
        own.map(|(_, units)| *units).sum::<i64>()
    };
    let both = held
        .iter()
        .map(|(id, units)| (id.clone(), units + of(&by_hand, id)));
    let others = by_hand.iter().filter(|(id, _)| of(&held, id) == 0);
    both.chain(others.cloned()).collect()
}

/// The same for those that go only by hand. `open_units` has them too. An exit of
/// the rules that is in doubt can have sold some of them, see `closable_by_hand`.
pub fn open_by_hand(book: &Book, account: &AccountId, key: &PositionKey) -> OpenUnits {
    let units = units_by_hand(book, account, key);
    let closes = |side: Side| side.sign() * units < 0;
    let all = units.abs();
    let lost = book.lost_by_hand(account, key);
    let lost = lost.filter(|lost| closes(lost.side));
    let lost = lost.map(|lost| (lost.copy_id.clone(), lost.due()));
    let against = if units > 0 { Side::Sell } else { Side::Buy };
    let of_rules = doubted_beyond(book, account, key, against);
    let in_doubt = within(lost.chain(of_rules), all);
    let rest = all - in_doubt.iter().map(|(_, units)| *units).sum::<i64>();
    let mut exits = book.exits_by_hand(account, key);
    let exit = exits.find(|exit| closes(exit.side));
    let exiting = exit.map_or(0, |exit| match exit.to_take {
        Some(_) => rest,
        None => exit.units.min(rest),
    });
    OpenUnits {
        exiting,
        in_doubt,
        left: rest - exiting,
    }
}

fn open_of_held(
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
    let sum = |rows: &[(String, i64)]| rows.iter().map(|(_, units)| *units).sum::<i64>();
    let of_rules = in_doubt(book, row, side, all);
    // Those that the rules cannot sell, because an exit of the user may have.
    let by_hand = doubted_beyond_by_hand(book, account, key, side);
    let most = all - sum(&of_rules) - closable(book, account, key, side);
    let by_hand = within(by_hand.into_iter(), most.max(0));
    let in_doubt = [of_rules, by_hand].concat();
    let doubt = sum(&in_doubt);
    let owed = (beyond(book, row, side, shares_sum(row)) - doubt).max(0);
    let exits = book.exiting.iter().filter(|exit| !exit.is_by_hand);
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
    let new = filled_units - exit.filled_units;
    let by_hand = by_hand_against(book, &exit.follower, &exit.key, exit.side);
    (new - due_of_held(book, exit) - by_hand).max(0)
}

/// Held units that the lead does not hold and an order of this side closes.
fn due_of_held(book: &Book, exit: &Copy) -> i64 {
    let held = units_against(book, &exit.follower, &exit.key, exit.side);
    let due = |row: &Held| not_of_the_lead(book, row, exit.side, (held, row.lot_due));
    let due = book.held_by(&exit.follower, &exit.key).map_or(0, due);
    due.clamp(0, held)
}

/// How many of `units` that filled of a copy were units that go only by hand. An
/// exit of the user closes those first. One of the rules has nothing to do with
/// them, but the account has only one position: when it fills more than is due,
/// they are gone before those that the lead still holds. An entry of the other
/// side was not meant to close any, so they go first too.
pub(crate) fn closes_by_hand(book: &Book, copy: &Copy, units: i64) -> i64 {
    let by_hand = by_hand_against(book, &copy.follower, &copy.key, copy.side);
    let is_of_a_rule = matches!(copy.kind, CopyKind::Exit { .. }) && !book.is_by_hand(&copy.id);
    let others = match is_of_a_rule && by_hand > 0 {
        true => due_of_held(book, copy),
        false => 0,
    };
    (units - others).clamp(0, by_hand)
}

/// Units that this exit may still sell: held from copying, not in doubt, and
/// not held by the lead. What is in doubt and due counts as sold. A late order of
/// an exit before it can have closed what it was planned for.
pub fn units_due(book: &Book, exit: &Copy) -> i64 {
    let (account, key, side) = (&exit.follower, &exit.key, exit.side);
    if book.is_by_hand(&exit.id) {
        return closable_by_hand(book, account, key, side);
    }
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
    let rows = book.in_doubt.iter().filter(|lost| !lost.is_by_hand);
    let own = rows.filter(|lost| lost.side == side && is_of(row, &lost.account, &lost.key));
    within(own.map(|lost| (lost.copy_id.clone(), lost.due())), most)
}

fn within(rows: impl Iterator<Item = (String, i64)>, most: i64) -> Vec<(String, i64)> {
    let (_, units) = rows.fold((most, Vec::new()), |(most, mut units), (id, lost)| {
        let open = lost.min(most);
        units.extend((open > 0).then_some((id, open)));
        (most - open, units)
    });
    units
}
