//! What becomes known of a contract while followers hold it.

use rust_decimal::Decimal;

use crate::book::{Book, Held};
use crate::gone::on_units_gone;
use crate::types::{AccountId, InstrumentId};

/// The contract is over: nobody holds it any more, neither the lead nor a
/// follower. At what price it was settled is not known, so no profit or loss is
/// booked.
///
/// A copy of it that is not finished stays in the book until it ends. It finds
/// nothing to send.
pub fn on_expired(book: &Book, instrument: &InstrumentId) -> Book {
    let is_other = |of: &InstrumentId| of != instrument;
    let nets = book.lead_net.iter();
    let layers = book.lead_layers.iter();
    let still_held = book.still_held.iter();
    let start = Book {
        lead_net: nets
            .filter(|(key, _)| is_other(&key.instrument))
            .cloned()
            .collect(),
        lead_layers: layers
            .filter(|layer| is_other(&layer.key.instrument))
            .cloned()
            .collect(),
        still_held: still_held
            .filter(|row| is_other(&row.key.instrument))
            .cloned()
            .collect(),
        ..book.clone()
    };
    let over = book.held.iter();
    let over = over.filter(|row| !is_other(&row.key.instrument));
    let after = over.fold(start, |book, row| {
        let empty = Held {
            shares: Vec::new(),
            missed: Vec::new(),
            ..row.clone()
        };
        on_units_gone(&book.with_held(empty), &row.account, &row.key, 0)
    });
    let by_hand = book.by_hand.iter();
    let by_hand = by_hand.filter(|row| !is_other(&row.key.instrument));
    by_hand.fold(after, |book, row| {
        on_units_gone(&book, &row.account, &row.key, 0)
    })
}

/// The price-unit factor that the broker of this account gives for a contract.
pub fn with_multiplier(
    book: &Book,
    account: &AccountId,
    instrument: &InstrumentId,
    multiplier: Decimal,
) -> Book {
    book.with_rows(|row| {
        let is_meant = row.account == *account && row.key.instrument == *instrument;
        match is_meant {
            true => row.with_factor(multiplier),
            false => row.clone(),
        }
    })
}

impl Held {
    /// One factor counts for all of the row, so what was booked today is booked
    /// again with the new one.
    pub(crate) fn with_factor(&self, multiplier: Decimal) -> Held {
        if multiplier <= Decimal::ZERO || multiplier == self.multiplier {
            return self.clone();
        }
        let booked = (self.realised_today * multiplier).checked_div(self.multiplier);
        Held {
            multiplier,
            // Nothing was booked with a factor of 0.
            realised_today: booked.unwrap_or(self.realised_today),
            ..self.clone()
        }
    }

    /// The same for the factor that came with a fill. 1 can also mean that it is
    /// not known, so it changes nothing.
    pub(crate) fn with_factor_of_fill(&self, multiplier: Decimal) -> Held {
        match multiplier == Decimal::ONE {
            true => self.clone(),
            false => self.with_factor(multiplier),
        }
    }
}
