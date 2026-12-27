//! The one lot that a follower exits when a lead order ends, although it owes
//! less. The shares do not show that such a lot is owed.
//!
//! So it is counted beside them, in `Held::lot_due`, from the moment its exit is
//! worked out until it is sold. Everything else is worked out as if it were sold
//! already. Whichever order sells it, the book is then the same as if the first
//! one had.

use rust_decimal::Decimal;

use crate::book::{Book, Held};
use crate::copy::Copy;
use crate::doubt::InDoubt;
use crate::exit::exit_units;

/// Units to exit of those that are held, when `due` of them go in any case.
pub(crate) fn units_with_lot(held: i64, due: i64, kept: Decimal, lot_size: i64) -> i64 {
    let due = due.min(held);
    due + exit_units(held - due, kept, lot_size, false)
}

pub(crate) fn is_of(lost: &InDoubt, row: &Held) -> bool {
    let is_against = lost.side.sign() * row.units < 0;
    is_against && lost.account == row.account && lost.key == row.key
}

impl Book {
    /// What is due of the lot and not in doubt.
    pub(crate) fn free_lot(&self, row: &Held) -> i64 {
        let own = self.in_doubt.iter().filter(|lost| is_of(lost, row));
        let doubted: i64 = own.map(|lost| lost.lot).sum();
        (row.lot_due - doubted).max(0)
    }

    /// One more lot of the row is due. It was worked out as if all that is due
    /// and in doubt were sold. So that goes in any case as well: without the lot
    /// the shares may not ask for it any more.
    pub(crate) fn with_lot_due(&self, row: &Held, lot: i64) -> Book {
        let in_doubt = self.in_doubt.iter().map(|lost| match is_of(lost, row) {
            true => InDoubt {
                lot: lost.due(),
                ..lost.clone()
            },
            false => lost.clone(),
        });
        let book = Book {
            in_doubt: in_doubt.collect(),
            ..self.clone()
        };
        book.with_held(Held {
            lot_due: self.free_lot(row) + self.due_in_doubt(row) + lot,
            ..row.clone()
        })
    }

    /// How much of the lot that is due goes when `copy` closes so many units of
    /// the row, and how many of the units were not planned for it. An exit sells
    /// its part of the lot first and then its other units. All that is beyond
    /// those of the exit was not planned, and neither is anything that an entry
    /// closes: then the lot goes first too.
    pub(crate) fn lot_closed(&self, row: &Held, copy: &Copy, closes: i64) -> (i64, i64) {
        let exiting = self.exiting.iter();
        let exiting = exiting.map(|exit| (&exit.copy_id, exit.units, exit.lot));
        let in_doubt = self.in_doubt.iter();
        let in_doubt = in_doubt.map(|lost| (&lost.copy_id, lost.due(), lost.lot));
        let own = exiting.chain(in_doubt).find(|(id, ..)| **id == copy.id);
        let (units, lot) = own.map_or((0, 0), |(_, units, lot)| (units, lot));
        let unplanned = (closes - units).max(0);
        let lot = (closes.min(lot) + unplanned).min(row.lot_due);
        (lot, unplanned)
    }
}
