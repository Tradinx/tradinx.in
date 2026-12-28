//! What becomes known of a contract while followers hold it.

use rust_decimal::Decimal;

use crate::book::{Book, Held};
use crate::gone::on_units_gone;
use crate::types::InstrumentId;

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
    over.fold(start, |book, row| {
        let empty = Held {
            shares: Vec::new(),
            missed: Vec::new(),
            ..row.clone()
        };
        on_units_gone(&book.with_held(empty), &row.account, &row.key, 0)
    })
}

/// The price-unit factor that the broker gives for a contract. It is 1 until it
/// is known, so what was booked today was booked with the old one.
pub fn with_multiplier(book: &Book, instrument: &InstrumentId, multiplier: Decimal) -> Book {
    let is_wrong = |row: &Held| row.key.instrument == *instrument && row.multiplier != multiplier;
    if multiplier <= Decimal::ZERO || !book.held.iter().any(is_wrong) {
        return book.clone();
    }
    let held = book.held.iter().map(|row| match is_wrong(row) {
        true => Held {
            multiplier,
            realised_today: match row.multiplier.is_zero() {
                true => row.realised_today,
                false => row.realised_today * multiplier / row.multiplier,
            },
            ..row.clone()
        },
        false => row.clone(),
    });
    Book {
        held: held.collect(),
        ..book.clone()
    }
}
