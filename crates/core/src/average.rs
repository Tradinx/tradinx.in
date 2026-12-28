//! An average price that the broker corrects after its units were counted.

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::book::{Book, Held};
use crate::copy::{Copy, CopyKind};

/// Corrects the value of units that are counted already. `copy` is as it was
/// counted, with the old average, and `average_price` is the new one. It is for
/// entries and exits. Save the book together with the copy.
///
/// `filled_on` is the day the units filled on. A row that has moved to a later
/// day counts from its last close, so only its average changes then.
///
/// After several entries and a part that was closed, the average can end a
/// little off (100 instead of 100.5). The day's total is still right.
pub fn on_average_changed(
    book: &Book,
    copy: &Copy,
    average_price: Decimal,
    filled_on: NaiveDate,
) -> Book {
    let change = average_price - copy.average_price.unwrap_or(average_price);
    if change.is_zero() || copy.filled_units <= 0 {
        return book.clone();
    }
    let by_hand = book.aside(&copy.follower, &copy.key);
    let of_it = by_hand.map_or(0, |row| still_open(row, copy, copy.filled_units));
    let book = match by_hand.filter(|_| of_it > 0) {
        Some(row) => book.with_aside_row(corrected(row, copy, of_it, change, filled_on)),
        None => book.clone(),
    };
    let others = copy.filled_units - of_it;
    match book.held_by(&copy.follower, &copy.key) {
        Some(row) => book.with_held(corrected(row, copy, others, change, filled_on)),
        None => book,
    }
}

/// How many of `units` of the copy the row still has.
fn still_open(row: &Held, copy: &Copy, units: i64) -> i64 {
    let is_entry = matches!(copy.kind, CopyKind::Entry { .. });
    match is_entry && row.units.signum() == copy.side.sign() {
        true => units.min(row.units.abs()),
        false => 0,
    }
}

/// The row counts for so many `units` of the copy. What is still open of them moves the price that the row counts from.
/// The rest was closed, by this copy or by a later one, and is booked again.
fn corrected(row: &Held, copy: &Copy, units: i64, change: Decimal, filled_on: NaiveDate) -> Held {
    let open = still_open(row, copy, units);
    let moved = match open {
        0 => Decimal::ZERO,
        open => change * Decimal::from(open) / Decimal::from(row.units.abs()),
    };
    let average_price = row.average_price + moved;
    if row.day != filled_on {
        return Held {
            average_price,
            ..row.clone()
        };
    }
    let closed = Decimal::from(copy.side.sign() * (units - open));
    Held {
        average_price,
        day_base_price: row.day_base_price + moved,
        realised_today: row.realised_today - change * closed * row.multiplier,
        ..row.clone()
    }
}
