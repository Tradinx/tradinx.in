//! The rows of units that go only by hand: how they come, how they leave, and
//! the money that goes with them.

use rust_decimal::prelude::Signed;
use rust_decimal::Decimal;

use crate::book::{Book, Carried, Exiting, Held};
use crate::copy::Copy;
use crate::doubt::InDoubt;
use crate::held::closed;
use crate::types::{AccountId, PositionKey};

impl Book {
    pub(crate) fn aside(&self, account: &AccountId, key: &PositionKey) -> Option<&Held> {
        let mut rows = self.by_hand.iter();
        rows.find(|row| row.account == *account && row.key == *key)
    }

    pub(crate) fn with_aside_row(&self, row: Held) -> Book {
        let rows = self.by_hand.iter();
        let others = rows.filter(|other| other.account != row.account || other.key != row.key);
        Book {
            by_hand: others.cloned().chain([row.clone()]).collect(),
            ..self.clone()
        }
    }

    /// The book with this row, of which so many units, without a sign, go only
    /// by hand from now on.
    pub(crate) fn with_aside(&self, row: &Held, units: i64) -> Book {
        if units <= 0 {
            return self.with_held(row.clone());
        }
        let left = row.units.abs() - units;
        let kept = Held {
            units: row.units.signum() * left,
            carried: row.carried_without(left),
            ..row.clone()
        };
        let aside = Held {
            units: row.units.signum() * units,
            carried: row.carried_after(units).map(|carried| Carried {
                units: carried.units.signum() * carried.left,
                ..carried
            }),
            realised_today: Decimal::ZERO,
            shares: Vec::new(),
            missed: Vec::new(),
            lot_due: 0,
            fills: 0,
            ..row.clone()
        };
        let aside = match self.aside(&row.account, &row.key) {
            Some(earlier) => joined(earlier, &aside),
            None => aside,
        };
        self.with_held(kept).with_aside_row(aside)
    }

    /// At most `left` of them are left, without a sign. Nobody knows at what
    /// price the others went.
    pub(crate) fn with_less_aside(
        &self,
        account: &AccountId,
        key: &PositionKey,
        left: i64,
    ) -> Book {
        match self.aside(account, key) {
            Some(row) if row.units.abs() > left => self.with_aside_row(Held {
                units: row.units.signum() * left,
                carried: row.carried_without(left),
                ..row.clone()
            }),
            _ => self.clone(),
        }
    }

    /// `copy` has closed so many of them. Its fill can bring the factor.
    pub(crate) fn with_aside_closed(
        &self,
        copy: &Copy,
        units: i64,
        price: Decimal,
        multiplier: Decimal,
    ) -> Book {
        match self.aside(&copy.follower, &copy.key) {
            Some(row) => {
                let row = row.with_factor_of_fill(multiplier);
                self.with_aside_row(closed(&row, copy.side, units, price))
            }
            None => self.clone(),
        }
    }

    /// The exits of the user that are on their way.
    pub(crate) fn exits_by_hand<'a>(
        &'a self,
        account: &'a AccountId,
        key: &'a PositionKey,
    ) -> impl Iterator<Item = &'a Exiting> {
        let exits = self.exiting.iter().filter(|exit| exit.is_by_hand);
        exits.filter(|exit| exit.account == *account && exit.key == *key)
    }

    /// Those of which nobody knows what became.
    pub(crate) fn lost_by_hand<'a>(
        &'a self,
        account: &'a AccountId,
        key: &'a PositionKey,
    ) -> impl Iterator<Item = &'a InDoubt> {
        let lost = self.in_doubt.iter().filter(|lost| lost.is_by_hand);
        lost.filter(|lost| lost.account == *account && lost.key == *key)
    }

    /// True for an exit that the user asked for, until it is over.
    pub fn is_by_hand(&self, copy_id: &str) -> bool {
        let mut exiting = self.exiting.iter();
        let mut in_doubt = self.in_doubt.iter();
        exiting.any(|exit| exit.is_by_hand && exit.copy_id == copy_id)
            || in_doubt.any(|lost| lost.is_by_hand && lost.copy_id == copy_id)
    }

    pub(crate) fn marked_by_hand(&self, copy_id: &str) -> Book {
        let exiting = self.exiting.iter().map(|exit| Exiting {
            is_by_hand: exit.is_by_hand || exit.copy_id == copy_id,
            ..exit.clone()
        });
        Book {
            exiting: exiting.collect(),
            ..self.clone()
        }
    }
}

/// Two rows of one position on the same side as one, with the money of both.
fn joined(earlier: &Held, new: &Held) -> Held {
    // Nothing was put aside for a while, and then the row is of an earlier day.
    let earlier = &earlier.started(new.day, None, None);
    let (before, more) = (
        Decimal::from(earlier.units.abs()),
        Decimal::from(new.units.abs()),
    );
    let blend = |one, two| average((one, before), (two, more));
    Held {
        units: earlier.units + new.units,
        average_price: blend(earlier.average_price, new.average_price),
        day_base_price: blend(earlier.day_base_price, new.day_base_price),
        carried: match (&earlier.carried, &new.carried) {
            (Some(one), Some(two)) => Some(Carried {
                units: one.units + two.units,
                left: one.left + two.left,
                base: average((one.base, one.left), (two.base, two.left)),
                is_unknown: one.is_unknown || two.is_unknown,
                ..one.clone()
            }),
            (one, two) => one.clone().or_else(|| two.clone()),
        },
        realised_today: earlier.realised_today,
        ..new.clone()
    }
}

/// The first price when both are of nothing. What was sold still counts from it.
fn average(one: (Decimal, Decimal), two: (Decimal, Decimal)) -> Decimal {
    let sum = one.0 * one.1 + two.0 * two.1;
    sum.checked_div(one.1 + two.1).unwrap_or(one.0)
}
