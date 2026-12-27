//! Copied units that the lead does not hold any more, by who takes care of them.

use crate::book::{Book, Exiting, Held};
use crate::doubt::owed_units;
use crate::exit::exit_units;
use crate::held::{closing_side, shares_of_the_lead};
use crate::setup::Setup;
use crate::step::has_left;
use crate::types::{AccountId, PositionKey, Side};

/// Together these are all units that a follower holds of a position and the
/// lead does not, in whole lots. No unit is in two of them.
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
    let all = not_of_the_lead(book, row, side);
    let in_doubt = in_doubt(book, row, side, all);
    let doubt: i64 = in_doubt.iter().map(|(_, units)| *units).sum();
    let owed = (owed_units(book, account, key) - doubt).max(0);
    let exits = book.exiting.iter();
    let exits = exits.filter(|exit| is_of(row, &exit.account, &exit.key));
    let is_copying = setup.is_some_and(|setup| setup.is_copying(account));
    // One for the other side has nothing to close, and its end gives the next.
    let exits: Vec<&Exiting> = exits
        .filter(|exit| is_copying || exit.side == side)
        .collect();
    let takes_all = |exit: &&Exiting| is_copying || exit.to_take.is_some();
    let exiting = match exits.iter().any(takes_all) {
        true => owed,
        false => owed.min(exits.iter().map(|exit| exit.units).sum()),
    };
    OpenUnits {
        exiting,
        in_doubt,
        left: all - doubt - exiting,
    }
}

fn is_of(row: &Held, account: &AccountId, key: &PositionKey) -> bool {
    row.account == *account && row.key == *key
}

/// All units of the row that the lead does not hold, in whole lots.
fn not_of_the_lead(book: &Book, row: &Held, side: Side) -> i64 {
    let held = row.units.abs();
    match has_left(book.net(&row.key), side) {
        true => held,
        false => exit_units(held, shares_of_the_lead(row), row.lot_size, false),
    }
}

/// Never more than `most` together: what is not held any more is not open.
fn in_doubt(book: &Book, row: &Held, side: Side, most: i64) -> Vec<(String, i64)> {
    let rows = book.in_doubt.iter();
    let own = rows.filter(|lost| lost.side == side && is_of(row, &lost.account, &lost.key));
    let (_, units) = own.fold((most, Vec::new()), |(most, mut units), lost| {
        let open = lost.units.min(most);
        units.extend((open > 0).then(|| (lost.copy_id.clone(), open)));
        (most - open, units)
    });
    units
}
