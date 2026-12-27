//! How many units of the exits that nobody knows the end of are still due.
//!
//! What such an exit is for counts as sold. When another order closes units
//! instead of it, as many of its own are not due any more: they would be sold
//! although the lead holds them. They stay in doubt, because the exit may have
//! sold them all the same.

use crate::book::{Book, Held};
use crate::doubt::{closable, owed_units, InDoubt};
use crate::lot_due::is_of;
use crate::types::Side;

impl InDoubt {
    pub(crate) fn due(&self) -> i64 {
        self.units - self.not_due
    }

    /// With so many units that are due, and no more of the lot than that.
    fn with_due(&self, due: i64, lot: i64) -> InDoubt {
        InDoubt {
            not_due: self.units - due,
            lot: lot.min(due),
            ..self.clone()
        }
    }
}

impl Book {
    /// Units of the row that are in doubt and due.
    pub(crate) fn due_in_doubt(&self, row: &Held) -> i64 {
        let own = self.in_doubt.iter().filter(|lost| is_of(lost, row));
        own.map(InDoubt::due).sum()
    }

    /// The exit has ended without what was in doubt, so that is owed. As far as
    /// only units in doubt are left for it, those of the others are due instead.
    pub(crate) fn with_due_of(&self, ended: &InDoubt) -> Book {
        let Some(row) = self.held_by(&ended.account, &ended.key) else {
            return self.clone();
        };
        let free = closable(self, &ended.account, &ended.key, ended.side);
        let later = (ended.due() - free).max(0);
        self.with_more_due(row, (later, (ended.lot - free).max(0)), false)
    }

    /// So many more units of the row are due, with their part of the lot, and
    /// only units in doubt are left for them. With `is_all_lot` all that is due
    /// is of the lot.
    pub(crate) fn with_more_due(
        &self,
        row: &Held,
        (units, lot): (i64, i64),
        is_all_lot: bool,
    ) -> Book {
        let start = ((units, lot), Vec::new());
        let (_, in_doubt) = self
            .in_doubt
            .iter()
            .fold(start, |((units, lot), rows), lost| {
                let more = if is_of(lost, row) {
                    units.min(lost.not_due)
                } else {
                    0
                };
                let more_lot = lot.min(more);
                let due = lost.due() + more;
                let own_lot = if is_all_lot && more > 0 {
                    due
                } else {
                    lost.lot + more_lot
                };
                let rows = rows
                    .into_iter()
                    .chain([lost.with_due(due, own_lot)])
                    .collect();
                ((units - more, lot - more_lot), rows)
            });
        Book {
            in_doubt,
            ..self.clone()
        }
    }

    /// An order of `side` has closed `units` that were not planned for it, and
    /// `row` is what is left. Units that are owed and not in doubt go first, and
    /// then those of the exit that was lost last.
    pub(crate) fn with_less_due(&self, row: &Held, side: Side, units: i64) -> Book {
        let is_own = |lost: &InDoubt| {
            lost.side == side && lost.account == row.account && lost.key == row.key
        };
        let own = self.in_doubt.iter().filter(|lost| is_own(lost));
        let due: i64 = own.map(InDoubt::due).sum();
        if units <= 0 || due == 0 {
            return self.clone();
        }
        let owed = owed_units(&self.with_held(row.clone()), &row.account, &row.key);
        let less = due - due.min(owed.max(due - units));
        let newest_first = self.in_doubt.iter().rev();
        let start = (less, Vec::new());
        let (_, rows) = newest_first.fold(start, |(less, rows), lost| {
            let own = if is_own(lost) {
                less.min(lost.due())
            } else {
                0
            };
            let row = lost.with_due(lost.due() - own, lost.lot);
            (less - own, rows.into_iter().chain([row]).collect())
        });
        Book {
            in_doubt: rows.into_iter().rev().collect(),
            ..self.clone()
        }
    }
}
