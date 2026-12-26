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
    let row = book.held_by(&copy.follower, &copy.key);
    match row {
        Some(row) if !change.is_zero() && copy.filled_units > 0 => {
            book.with_held(corrected(row, copy, change, filled_on))
        }
        _ => book.clone(),
    }
}

/// What is still open of the copy moves the price that the row counts from.
/// The rest was closed, by this copy or by a later one, and is booked again.
fn corrected(row: &Held, copy: &Copy, change: Decimal, filled_on: NaiveDate) -> Held {
    let is_open =
        matches!(copy.kind, CopyKind::Entry { .. }) && row.units.signum() == copy.side.sign();
    let open = match is_open {
        true => copy.filled_units.min(row.units.abs()),
        false => 0,
    };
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
    let closed = Decimal::from(copy.side.sign() * (copy.filled_units - open));
    Held {
        average_price,
        day_base_price: row.day_base_price + moved,
        realised_today: row.realised_today - change * closed * row.multiplier,
        ..row.clone()
    }
}
