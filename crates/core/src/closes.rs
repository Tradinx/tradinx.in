//! Which previous close is a new one. A feed can keep the close of an earlier day
//! and send it again with the first prices of a new day.

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::book::{Book, SeenClose};
use crate::types::InstrumentId;

/// Remembers a previous close that came with a price of this day. One that was seen
/// before stays on the day on which it was seen first.
pub fn with_close_seen(
    book: &Book,
    instrument: &InstrumentId,
    day: NaiveDate,
    close: Decimal,
) -> Book {
    let is_it = |row: &&SeenClose| row.instrument == *instrument;
    let known = book.closes.iter().find(is_it);
    let is_known =
        known.is_some_and(|row| day < row.day || row.close == close || row.before == Some(close));
    if is_known {
        return book.clone();
    }
    let before = known.and_then(|row| match row.day == day {
        true => row.before,
        false => Some(row.close),
    });
    let new = SeenClose {
        instrument: instrument.clone(),
        day,
        close,
        before,
    };
    let others = book.closes.iter().filter(|row| !is_it(row));
    Book {
        closes: others.cloned().chain([new]).collect(),
        ..book.clone()
    }
}

/// True for a close that no price of an earlier day came with. Another one is the
/// close of an earlier day, or both days have closed at the same price. Then the last
/// price is close to it.
pub fn is_new_close(
    book: &Book,
    instrument: &InstrumentId,
    close: Decimal,
    today: NaiveDate,
) -> bool {
    let is_it =
        |row: &SeenClose| row.instrument == *instrument && row.day == today && row.close == close;
    book.closes.iter().any(is_it)
}
