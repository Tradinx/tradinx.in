//! "Exit now", first half: the units that the user wants to exit leave the part of
//! the book that the rules work out exits from. So whatever becomes of the exit, no
//! rule sells them a second time.

use rust_decimal::Decimal;

use crate::book::{Book, Held};
use crate::by_hand::{side_against, NotYet};
use crate::doubt::InDoubt;
use crate::exit::OWED_DECIMALS;
use crate::gone::with_shares_within;
use crate::held::{shares_of_the_lead, without_copy, without_shares};
use crate::lot_due::is_of;
use crate::open::{open_by_hand, open_units};
use crate::types::{AccountId, PositionKey};

/// Which units the user wants to exit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Whose {
    /// Those that the lead does not hold any more, and at least so many: units that
    /// filled after the follower had stopped are named to the user also while the lead
    /// still holds its own.
    AtLeast(i64),
    /// Those of the lead too. The follower goes on without them.
    All,
}

/// The book with these units of the follower among those that go only by hand. Give
/// the exit with `exit_by_hand` then. What may be sold already stays where it is.
///
/// It is refused while an order of this position is on its way: nobody knows yet
/// what it leaves.
pub fn put_aside(
    book: &Book,
    account: &AccountId,
    key: &PositionKey,
    whose: Whose,
) -> Result<Book, NotYet> {
    nothing_on_its_way(book, account, key)?;
    let row = book.held_by(account, key).filter(|row| row.units != 0);
    let Some(row) = row else {
        return Ok(book.clone());
    };
    let doubted = book.in_doubt.iter().filter(|lost| is_of(lost, row));
    let doubted: i64 = doubted.map(|lost| lost.units).sum();
    let free = row.units.abs() - doubted;
    Ok(match whose {
        Whose::AtLeast(most) => {
            let by_hand = open_by_hand(book, account, key).left;
            let units = open_units(book, None, account, key).left - by_hand;
            let left = without_free_lot(book, &without_missed(row));
            let more = (most - by_hand).min(free) - units;
            if more <= 0 {
                return Ok(book.with_aside(&left, units));
            }
            let units = units + more;
            let left = with_shares_within(&left, Decimal::from(row.units.abs() - units));
            let book = book.with_aside(&left, units);
            // The user exits these instead of a lost exit, which may have sold them.
            match book.held_by(account, key) {
                Some(row) => book.with_less_due(row, side_against(row)),
                None => book,
            }
        }
        Whose::All => {
            let units = free;
            let left = without_free_lot(book, &without_shares(row));
            book.with_all_doubt_due(row).with_aside(&left, units)
        }
    })
}

/// The user has looked: the units that `open_units` names for this exit in doubt are
/// not there any more, or are theirs now. So nothing of it is owed, and no rule exits it. At what
/// price it went is not known. It is refused like `put_aside`.
pub fn done_in_doubt(book: &Book, copy_id: &str) -> Result<Book, NotYet> {
    let mut lost = book.in_doubt.iter();
    let Some(lost) = lost.find(|lost| lost.copy_id == copy_id) else {
        return Ok(book.clone());
    };
    let (account, key) = (&lost.account, &lost.key);
    nothing_on_its_way(book, account, key)?;
    let units_in = |doubt: Vec<(String, i64)>| {
        let own = doubt.into_iter().filter(|(id, _)| id == copy_id);
        own.map(|(_, units)| units).sum::<i64>()
    };
    let by_hand = units_in(open_by_hand(book, account, key).in_doubt);
    let of_rules = units_in(open_units(book, None, account, key).in_doubt) - by_hand;
    let left = |row: Option<&Held>, units: i64| row.map_or(0, |row| row.units.abs()) - units;
    let held = left(book.held_by(account, key), of_rules);
    let aside = left(book.aside(account, key), by_hand);
    let after = without_copy(book, copy_id).with_less_aside(account, key, aside);
    Ok(match of_rules {
        0 => after,
        _ => after.with_less_held(account, key, held),
    })
}

fn nothing_on_its_way(book: &Book, account: &AccountId, key: &PositionKey) -> Result<(), NotYet> {
    let is_own = |of: (&AccountId, &PositionKey)| of == (account, key);
    let mut exiting = book.exiting.iter();
    let mut waiting = book.waiting.iter();
    let is_there = exiting.any(|row| is_own((&row.account, &row.key)))
        || waiting.any(|row| is_own((&row.account, &row.key)));
    match is_there {
        true => Err(NotYet::OnItsWay),
        false => Ok(()),
    }
}

/// What the lead has closed without an exit is put aside, so it is not missed any
/// more.
fn without_missed(row: &Held) -> Held {
    let shares = row.shares.iter().map(|(id, units)| {
        let missed = row.missed.iter().filter(|(other, _)| other == id);
        let missed = missed.map(|(_, units)| *units).sum::<Decimal>();
        (id.clone(), *units - missed)
    });
    let left = Held {
        shares: shares.filter(|(_, units)| !units.is_zero()).collect(),
        missed: Vec::new(),
        ..row.clone()
    };
    let of_the_lead = |row: &Held| shares_of_the_lead(row).round_dp(OWED_DECIMALS);
    debug_assert_eq!(of_the_lead(&left), of_the_lead(row));
    left
}

fn without_free_lot(book: &Book, row: &Held) -> Held {
    Held {
        lot_due: row.lot_due - book.free_lot(row),
        ..row.clone()
    }
}

impl Book {
    /// The lead holds none of these units for the follower any more, so all that
    /// may be sold is due.
    fn with_all_doubt_due(&self, row: &Held) -> Book {
        let in_doubt = self.in_doubt.iter().map(|lost| match is_of(lost, row) {
            true => InDoubt {
                not_due: 0,
                ..lost.clone()
            },
            false => lost.clone(),
        });
        Book {
            in_doubt: in_doubt.collect(),
            ..self.clone()
        }
    }
}
