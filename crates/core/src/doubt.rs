//! Units of exits of which nobody knows what became, and what is left of a
//! position without them.
//!
//! Such units may be sold already. They stay in the book, because they may be
//! open just as well, but no other exit may include them: it could sell units
//! that the follower holds from somewhere else.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::book::{Book, Exiting, Held};
use crate::copy::{Copy, CopyKind};
use crate::exit::exit_units;
use crate::gone::with_shares_within;
use crate::held::{closing_side, on_copy_ended, plan_exit, shares_left, shares_sum, units_against};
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
}

/// The exit has ended, and nobody knows whether the rest of it fills. When that
/// is known, count what filled and call `on_copy_ended`.
pub fn on_exit_unknown(book: &Book, exit: &Copy) -> Book {
    let book = on_copy_ended(&book.with_lot_owed(exit), &exit.id);
    let units = exit.units - exit.filled_units;
    if units <= 0 {
        return book;
    }
    let row = InDoubt {
        copy_id: exit.id.clone(),
        account: exit.follower.clone(),
        key: exit.key.clone(),
        side: exit.side,
        units,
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
    on_copy_ended(&book.with_lot_owed(exit), &exit.id)
}

/// True while units of this exit are in doubt. An exit that ended without a
/// known result and has none was written off: what it filled is out of the book
/// already.
pub fn is_in_doubt(book: &Book, copy_id: &str) -> bool {
    book.in_doubt.iter().any(|row| row.copy_id == copy_id)
}

/// Copied units that an order of `side` may close now: those that are held and
/// not in doubt.
pub fn closable(book: &Book, account: &AccountId, key: &PositionKey, side: Side) -> i64 {
    let held = units_against(book, account, key, side);
    (held - units_in_doubt(book, account, key, side)).max(0)
}

fn units_in_doubt(book: &Book, account: &AccountId, key: &PositionKey, side: Side) -> i64 {
    let rows = book.in_doubt.iter();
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
        false => exit_units(held, shares_sum(row), row.lot_size, false),
    }
}

/// How many more units than were held an exit has closed, once `filled_units`
/// of it have filled. They were not copied, or another exit had closed them.
pub fn units_over(book: &Book, exit: &Copy, filled_units: i64) -> i64 {
    let new = filled_units - exit.filled_units;
    let held = units_against(book, &exit.follower, &exit.key, exit.side);
    (new - held).max(0)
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
                    ..row.clone()
                },
                false => row.clone(),
            });
        let exiting = self.exiting.iter().map(|row| match row.copy_id == copy.id {
            true => Exiting {
                units: (row.units - units).max(0),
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

    /// The one lot that this exit was for has not been sold. The shares do not
    /// show that, so they are made smaller by it.
    fn with_lot_owed(&self, exit: &Copy) -> Book {
        let (account, key) = (&exit.follower, &exit.key);
        let mut exits = self.exiting.iter();
        let lot = exits.find(|row| row.copy_id == exit.id && row.is_one_lot && row.units > 0);
        let held = self.held_by(account, key);
        let (Some(lot), Some(held)) = (lot, held) else {
            return self.clone();
        };
        let most = closable(self, account, key, exit.side) - lot.units;
        self.with_held(with_shares_within(held, Decimal::from(most.max(0))))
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
