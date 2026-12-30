//! Units of exits of which nobody knows what became, and what is left of a
//! position without them.
//!
//! Such units may be sold already. They stay in the book, because they may be
//! open just as well, but no other exit may include them: it could sell units
//! that the follower holds from somewhere else.

use serde::{Deserialize, Serialize};

use crate::book::{Book, Exiting, Held};
use crate::by_hand::doubted_beyond_by_hand;
use crate::copy::{Copy, CopyKind};
use crate::held::{
    closing_side, on_copy_ended, plan_exit, shares_left, shares_sum, units_against, without_copy,
};
use crate::lot_due::units_with_lot;
use crate::open::units_due;
use crate::step::{has_left, with_last};
use crate::types::{AccountId, PositionKey, Side};

/// The part of an exit that may have filled or not.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InDoubt {
    pub copy_id: String,
    pub account: AccountId,
    pub key: PositionKey,
    /// The side of the exit.
    pub side: Side,
    /// Without a sign.
    pub units: i64,
    /// Those of `units` that are not due any more, because another order has
    /// closed as many. They may be sold all the same.
    #[serde(default)]
    pub not_due: i64,
    /// Those of `units` that are of `Held::lot_due`. They are due.
    #[serde(default)]
    pub lot: i64,
    /// True for an exit that the user asked for. Its units are in
    /// `Book::by_hand`, and all of them are due.
    #[serde(default)]
    pub is_by_hand: bool,
}

/// The exit has ended, and nobody knows whether the rest of it fills. When that
/// is known, count what filled and call `on_copy_ended`.
pub fn on_exit_unknown(book: &Book, exit: &Copy) -> Book {
    let mut exits = book.exiting.iter();
    let lot = exits.find(|row| row.copy_id == exit.id);
    let lot = lot.map_or(0, |row| row.lot);
    let units = exit.units - exit.filled_units;
    // An order of an earlier exit can have closed them meanwhile.
    let is_by_hand = book.is_by_hand(&exit.id);
    let due = match is_by_hand {
        true => units,
        false => units_due(book, exit).min(units),
    };
    let after = without_copy(book, &exit.id);
    let book = match book.due_of(&exit.id) {
        Some(lost) => after.with_due_of_unknown(&lost),
        None => after,
    };
    if units <= 0 {
        return book;
    }
    let row = InDoubt {
        copy_id: exit.id.clone(),
        account: exit.follower.clone(),
        key: exit.key.clone(),
        side: exit.side,
        units,
        not_due: units - due,
        lot: lot.min(due),
        is_by_hand,
    };
    Book {
        in_doubt: with_last(&book.in_doubt, row),
        ..book
    }
}

/// The exit has ended before it was sent, for example because the follower was
/// stopped. The lead has closed its part all the same. So when its units were
/// not worked out yet, that is done now, and what it would have sold is owed.
pub fn on_exit_dropped(book: &Book, exit: &Copy) -> Book {
    let mut exits = book.exiting.iter();
    let is_planned = |row: &Exiting| row.copy_id == exit.id && row.to_take.is_none();
    let book = match exits.any(is_planned) {
        true => book.clone(),
        false => plan_exit(book, exit).0,
    };
    on_exit_failed(&book, exit)
}

/// The exit has ended, and what is left of it is not sent again. It is owed.
pub fn on_exit_failed(book: &Book, exit: &Copy) -> Book {
    on_copy_ended(book, &exit.id)
}

/// Copied units that the rules may close now with an order of `side`: those that
/// are held and not in doubt.
///
/// An exit of the user in doubt is for units that go only by hand. When something else
/// has closed those, it may have sold some of these instead.
pub fn closable(book: &Book, account: &AccountId, key: &PositionKey, side: Side) -> i64 {
    let held = units_against(book, account, key, side);
    let by_hand = doubted_beyond_by_hand(book, account, key, side).into_iter();
    let by_hand: i64 = by_hand.map(|(_, units)| units).sum();
    (held - units_in_doubt(book, account, key, side) - by_hand).max(0)
}

/// Of the exits of the rules.
pub(crate) fn units_in_doubt(
    book: &Book,
    account: &AccountId,
    key: &PositionKey,
    side: Side,
) -> i64 {
    let rows = book.in_doubt.iter().filter(|row| !row.is_by_hand);
    let own = rows.filter(|row| row.side == side && row.account == *account && row.key == *key);
    own.map(|row| row.units).sum()
}

/// All units that the follower holds and the lead does not, in whole lots,
/// also those in doubt. What an exit on its way takes is only left out when the
/// lead still holds something on that side.
pub fn owed_units(book: &Book, account: &AccountId, key: &PositionKey) -> i64 {
    let row = book.held_by(account, key);
    let (Some(row), Some(side)) = (row, closing_side(book, account, key)) else {
        return 0;
    };
    let held = row.units.abs();
    match has_left(book.net(key), side) {
        true => held,
        false => units_with_lot(held, row.lot_due, shares_sum(row), row.lot_size),
    }
}

impl Book {
    /// `units` more of this exit have filled, so they are neither in doubt nor
    /// still to come.
    pub(crate) fn with_less_open(&self, copy: &Copy, units: i64) -> Book {
        if !matches!(copy.kind, CopyKind::Exit { .. }) {
            return self.clone();
        }
        let rows = self
            .in_doubt
            .iter()
            .map(|row| match row.copy_id == copy.id {
                true => InDoubt {
                    units: (row.units - units).max(0),
                    not_due: row.not_due.min(row.units - units).max(0),
                    lot: (row.lot - units).max(0),
                    ..row.clone()
                },
                false => row.clone(),
            });
        let exiting = self.exiting.iter().map(|row| match row.copy_id == copy.id {
            true => Exiting {
                units: (row.units - units).max(0),
                lot: (row.lot - units).max(0),
                ..row.clone()
            },
            false => row.clone(),
        });
        Book {
            in_doubt: rows.collect(),
            exiting: exiting.collect(),
            ..self.clone()
        }
    }

    /// The account holds nothing of the key any more, so nothing is in doubt.
    pub(crate) fn without_doubt(&self, account: &AccountId, key: &PositionKey) -> Book {
        let rows = self.in_doubt.iter();
        let others = rows.filter(|row| row.account != *account || row.key != *key);
        Book {
            in_doubt: others.cloned().collect(),
            ..self.clone()
        }
    }

    /// The row as it will be once the exits that were given and not worked out
    /// have taken their closes from its shares.
    pub(crate) fn with_closes_to_come(&self, row: &Held) -> Held {
        let exits = self.exiting.iter().filter(|exit| {
            let is_against = exit.side.sign() * row.units < 0;
            is_against && exit.account == row.account && exit.key == row.key
        });
        let shares = exits.filter_map(|exit| exit.to_take.as_ref());
        let shares = shares.fold(row.shares.clone(), |shares, share| {
            shares_left(&shares, share)
        });
        Held {
            shares,
            ..row.clone()
        }
    }
}
