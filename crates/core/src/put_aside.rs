//! "Exit now", first half: the units that the user wants to exit leave the part of
//! the book that the rules work out exits from. So whatever becomes of the exit, no
//! rule sells them a second time.

use rust_decimal::Decimal;

use crate::book::{Book, Held};
use crate::by_hand::NotYet;
use crate::doubt::InDoubt;
use crate::gone::with_shares_within;
use crate::held::{shares_of_the_lead, without_shares};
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
    let is_own = |of: (&AccountId, &PositionKey)| of == (account, key);
    let mut exiting = book.exiting.iter();
    let mut waiting = book.waiting.iter();
    if exiting.any(|row| is_own((&row.account, &row.key)))
        || waiting.any(|row| is_own((&row.account, &row.key)))
    {
        return Err(NotYet::OnItsWay);
    }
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
            book.with_aside(&left, units)
        }
        Whose::All => {
            let units = free;
            let left = without_free_lot(book, &without_shares(row));
            book.with_all_doubt_due(row).with_aside(&left, units)
        }
    })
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
    debug_assert_eq!(shares_of_the_lead(&left), shares_of_the_lead(row));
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
