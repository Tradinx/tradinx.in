//! What followers hold from copying, and how fills and exits change it.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::book::{Book, Held, Planned, Waiting};
use crate::copy::{Copy, CopyKind};
use crate::exit::exit_units;
use crate::fills::split;
use crate::pnl::start_day;
use crate::types::{AccountId, PositionKey, Side};

/// True when the account holds copied units that an order of `side` would
/// close. Call it again just before an entry is sent, and drop the entry when
/// it is true: an exit before it did not fill.
pub fn holds_other_side(book: &Book, account: &AccountId, key: &PositionKey, side: Side) -> bool {
    units_against(book, account, key, side) > 0
}

/// Held units that an order of `side` would close, without their sign.
fn units_against(book: &Book, account: &AccountId, key: &PositionKey, side: Side) -> i64 {
    let units = book.held_by(account, key).map_or(0, |row| row.units);
    split(units, side, units.abs()).0
}

/// Counts what filled of a copy. `copy` is as it was before this update.
/// `filled_units` and `average_price` are totals for the whole copy. The rows
/// move to `day` first, so call `start_day` with the closes before the first
/// fill of a day.
pub fn on_copy_filled(
    book: &Book,
    copy: &Copy,
    filled_units: i64,
    average_price: Decimal,
    multiplier: Decimal,
    day: NaiveDate,
) -> Book {
    let units = filled_units - copy.filled_units;
    if units <= 0 {
        return book.clone();
    }
    let price = price_of_new_part(copy, filled_units, average_price);
    let book = Book {
        held: start_day(&book.held, &BTreeMap::new(), day),
        ..book.clone()
    };
    let row = book.held_by(&copy.follower, &copy.key).cloned();
    let row = row.unwrap_or_else(|| nothing_held(copy, multiplier, day));
    let (closes, opens) = split(row.units, copy.side, units);
    let closed = closed(&row, copy.side, closes, price, multiplier);
    match copy.kind {
        CopyKind::Exit { .. } if closes == 0 => book,
        CopyKind::Exit { .. } => book.with_held(closed),
        CopyKind::Entry { .. } => book
            .with_held(opened(&closed, copy, opens, price, multiplier))
            .with_less_waiting(&copy.id, units),
    }
}

/// The entry or exit is finished: filled, cancelled, refused, or an exit with
/// nothing to send.
pub fn on_copy_ended(book: &Book, copy_id: &str) -> Book {
    let waiting = book.waiting.iter().filter(|row| row.copy_id != copy_id);
    let exiting = book.exiting.iter().filter(|row| row.copy_id != copy_id);
    Book {
        waiting: waiting.cloned().collect(),
        exiting: exiting.cloned().collect(),
        ..book.clone()
    }
}

/// The units of an exit, worked out just before it is sent. The book it
/// returns counts them as sent, so save both together and call it once per copy.
///
/// It relies on the order of work per follower and key:
/// - Copies are sent in the order they were given.
/// - An exit is finished before the next exit is planned or a later entry is
///   sent. Otherwise the same units could be sold twice.
/// - Entries from before the exit are settled first, later ones are not.
///
/// 0 units means nothing to send. Call `on_copy_ended` then too.
pub fn plan_exit(book: &Book, copy: &Copy) -> (Book, i64) {
    let CopyKind::Exit { share } = &copy.kind else {
        return (book.clone(), 0);
    };
    let held = units_against(book, &copy.follower, &copy.key, copy.side);
    let row = match book.held_by(&copy.follower, &copy.key) {
        Some(row) if held > 0 => row,
        _ => return (book.clone(), 0),
    };
    let planned = book.planned_for(&copy.follower, &copy.lead_order_id);
    let has_closed = planned.has_closed || share.closes > 0;
    let is_one_lot_due = share.is_order_done && has_closed && planned.exit_units == 0;
    let (units, owed) = exit_units(held, row.owed, share, copy.lot_size, is_one_lot_due);
    let book = book
        .with_held(Held {
            owed,
            ..row.clone()
        })
        .with_planned(Planned {
            exit_units: planned.exit_units + units,
            has_closed,
            ..planned
        });
    (book, units)
}

/// The price of the units since the last update, from the change in value. The
/// reported average when that gives no price above 0.
fn price_of_new_part(copy: &Copy, filled_units: i64, average_price: Decimal) -> Decimal {
    let Some(earlier) = copy.average_price else {
        return average_price;
    };
    let value = Decimal::from(filled_units) * average_price;
    let earlier_value = Decimal::from(copy.filled_units) * earlier;
    let price = (value - earlier_value) / Decimal::from(filled_units - copy.filled_units);
    if price > Decimal::ZERO {
        price
    } else {
        average_price
    }
}

fn nothing_held(copy: &Copy, multiplier: Decimal, day: NaiveDate) -> Held {
    Held {
        account: copy.follower.clone(),
        key: copy.key.clone(),
        units: 0,
        lot_size: copy.lot_size,
        average_price: Decimal::ZERO,
        multiplier,
        day_base_price: Decimal::ZERO,
        realised_today: Decimal::ZERO,
        day,
        owed: Decimal::ZERO,
    }
}

/// The row after `closes` of its units were closed. An empty row stays, because
/// it holds the money booked today.
fn closed(row: &Held, side: Side, closes: i64, price: Decimal, multiplier: Decimal) -> Held {
    let units = row.units + side.sign() * closes;
    let gain = (price - row.day_base_price) * Decimal::from(row.units - units) * multiplier;
    Held {
        units,
        realised_today: row.realised_today + gain,
        owed: if units == 0 { Decimal::ZERO } else { row.owed },
        ..row.clone()
    }
}

/// The row after `opens` units were added on the side of the copy.
fn opened(row: &Held, copy: &Copy, opens: i64, price: Decimal, multiplier: Decimal) -> Held {
    if opens == 0 {
        return row.clone();
    }
    let (before, added) = (Decimal::from(row.units.abs()), Decimal::from(opens));
    let blend = |old: Decimal| (old * before + price * added) / (before + added);
    Held {
        units: row.units + copy.side.sign() * opens,
        lot_size: copy.lot_size,
        average_price: blend(row.average_price),
        day_base_price: blend(row.day_base_price),
        multiplier,
        ..row.clone()
    }
}

impl Book {
    fn with_less_waiting(&self, copy_id: &str, filled: i64) -> Book {
        let waiting = self.waiting.iter().map(|row| match row {
            row if row.copy_id == copy_id => Waiting {
                units: (row.units - filled).max(0),
                ..row.clone()
            },
            row => row.clone(),
        });
        Book {
            waiting: waiting.collect(),
            ..self.clone()
        }
    }
}
