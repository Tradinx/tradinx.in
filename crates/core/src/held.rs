//! What followers hold from copying, and how fills and exits change it.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::book::{with_entry, Book, Exiting, Held, Planned, Waiting};
use crate::by_hand::by_hand_against;
use crate::copy::{Copy, CopyKind};
use crate::doubt::closable;
use crate::exit::{exit_units, share_left, Share};
use crate::fills::{split, Fill};
use crate::gone::{holds_less, HoldsLess};
use crate::lot_due::units_with_lot;
use crate::open::{closes_by_hand, units_due};
use crate::pnl::start_day;
use crate::types::{AccountId, PositionKey, Side};

/// True when the account holds copied units that an order of `side` would
/// close. Call it again just before an entry is sent, and drop the entry when
/// it is true: an exit before it did not fill. Call `is_within_maximum` then
/// too.
pub fn holds_other_side(book: &Book, account: &AccountId, key: &PositionKey, side: Side) -> bool {
    units_against(book, account, key, side) > 0 || by_hand_against(book, account, key, side) > 0
}

/// The side of an order that would close what the account holds. None when it
/// holds nothing. Units that go only by hand do not count.
pub(crate) fn closing_side(book: &Book, account: &AccountId, key: &PositionKey) -> Option<Side> {
    let sides = [Side::Buy, Side::Sell];
    let mut closing = sides.into_iter();
    closing.find(|side| units_against(book, account, key, *side) > 0)
}

/// True when earlier closes left enough owed for an exit of `side`, without what
/// is in doubt.
pub(crate) fn owes_an_exit(
    book: &Book,
    account: &AccountId,
    key: &PositionKey,
    side: Side,
    lot_size: i64,
) -> bool {
    let held = units_against(book, account, key, side);
    book.held_by(account, key).is_some_and(|row| {
        let (rest, lot) = (held - book.due_in_doubt(row), book.free_lot(row));
        units_with_lot(rest, lot, shares_sum(row), lot_size) > 0
    })
}

/// Held units that an order of `side` would close, without their sign. Those that
/// go only by hand are not among them.
pub fn units_against(book: &Book, account: &AccountId, key: &PositionKey, side: Side) -> i64 {
    let units = book.held_by(account, key).map_or(0, |row| row.units);
    split(units, side, units.abs()).0
}

/// Counts what filled of a copy. `copy` is as it was before this update.
/// `filled_units` and `average_price` are totals for the whole copy, and a
/// `multiplier` of 1 also means that it is not known. The rows
/// move to `day` first, so call `start_day` with the closes before the first
/// fill of a day.
///
/// For an entry that has ended in the book already, call `on_late_fill`.
pub fn on_copy_filled(
    book: &Book,
    copy: &Copy,
    filled_units: i64,
    average_price: Decimal,
    multiplier: Decimal,
    day: NaiveDate,
) -> Book {
    let total = (filled_units, average_price);
    count_filled(book, copy, total, multiplier, day, |book, opens| {
        // What the lead has closed and no exit was given for.
        let missed = Decimal::from(opens) - book.still_held_of(&copy.id, opens);
        (Decimal::from(opens), missed)
    })
}

/// What an entry that filled after it had ended changes.
#[derive(Clone, Debug, PartialEq)]
pub struct LateFill {
    pub book: Book,
    /// Some when it closed units that the follower rightly held.
    pub holds_less: Option<HoldsLess>,
}

/// The same for an entry that has ended in the book, for example because it did
/// not show up. No exit waited for it, so units that the lead has closed since
/// are not part of its share. They are owed at once: `catch_up` gives the exit.
/// What was closed for an exit that `plan_exit` has not worked out yet is still
/// part of it, because that exit takes it.
pub fn on_late_fill(
    book: &Book,
    copy: &Copy,
    filled_units: i64,
    average_price: Decimal,
    multiplier: Decimal,
    day: NaiveDate,
) -> LateFill {
    let total = (filled_units, average_price);
    let units = (filled_units - copy.filled_units).max(0);
    let row = book.held_by(&copy.follower, &copy.key);
    let others = units - closes_by_hand(book, copy, units);
    LateFill {
        holds_less: row.and_then(|row| {
            // Units that an exit is about to close are not missed.
            holds_less(&book.with_closes_to_come(row), copy.side, others)
        }),
        book: count_filled(book, copy, total, multiplier, day, |book, opens| {
            (book.still_held_of(&copy.id, opens), Decimal::ZERO)
        }),
    }
}

/// `total` is all that filled of the copy, and its average. `share` says how
/// many of the units that were opened the follower should hold, and how many of
/// those are missed closes.
fn count_filled(
    book: &Book,
    copy: &Copy,
    (filled_units, average_price): (i64, Decimal),
    multiplier: Decimal,
    day: NaiveDate,
    share: impl Fn(&Book, i64) -> (Decimal, Decimal),
) -> Book {
    let units = filled_units - copy.filled_units;
    if units <= 0 {
        return book.clone();
    }
    let price = price_of_new_part(copy, filled_units, average_price);
    let before = book;
    let book = book.with_less_open(copy, units);
    let book = start_day(&book, &BTreeMap::new(), &BTreeMap::new(), day);
    let by_hand = closes_by_hand(before, copy, units);
    let book = book.with_aside_closed(copy, by_hand, price, multiplier);
    let row = row_to_fill(&book, copy, multiplier, day);
    let (closes, opens) = split(row.units, copy.side, units - by_hand);
    let lot_closed = before.lot_closed(&row, copy, closes);
    let closed = closed(&row, copy.side, closes, price);
    let closed = Held {
        lot_due: row.lot_due - lot_closed,
        ..closed
    };
    let book = book.with_less_due(&closed, copy.side);
    match copy.kind {
        CopyKind::Exit { .. } if closes + by_hand == 0 => book,
        // The fill changed the position all the same.
        CopyKind::Exit { .. } if closes == 0 => book.with_held(closed),
        CopyKind::Exit { .. } if closed.units == 0 => book.with_held(Held {
            shares: with_layers(&book, &closed.key, &closed.shares),
            missed: with_layers(&book, &closed.key, &closed.missed),
            ..closed
        }),
        CopyKind::Exit { .. } => book.with_held(closed),
        CopyKind::Entry { .. } => {
            let row = with_opened_share(&closed, copy, closes, share(&book, opens));
            book.with_held(opened(&row, copy, opens, price))
                .with_less_waiting(&copy.id, units)
                .without_filled(copy, filled_units)
        }
    }
}

/// The follower's row on this day, with one more fill counted.
fn row_to_fill(book: &Book, copy: &Copy, multiplier: Decimal, day: NaiveDate) -> Held {
    let row = book.held_by(&copy.follower, &copy.key).cloned();
    let row = row.unwrap_or_else(|| {
        let aside = book.aside(&copy.follower, &copy.key);
        nothing_held(copy, aside.map_or(multiplier, |row| row.multiplier), day)
    });
    Held {
        fills: row.fills + 1,
        ..row.started(day, None, None).with_factor_of_fill(multiplier)
    }
}

/// `row` after `closes` units of the old side are gone. Its shares end with it.
fn with_opened_share(
    row: &Held,
    copy: &Copy,
    closes: i64,
    (share, missed): (Decimal, Decimal),
) -> Held {
    let is_side_over = closes > 0 && row.units == 0;
    let row = if is_side_over {
        without_shares(row)
    } else {
        row.clone()
    };
    Held {
        shares: with_share(&row.shares, &copy.lead_order_id, share),
        missed: with_share(&row.missed, &copy.lead_order_id, missed),
        ..row
    }
}

/// The entry or exit is finished: filled, cancelled, refused, or an exit with
/// nothing to send. Nothing of it is in doubt any more.
pub fn on_copy_ended(book: &Book, copy_id: &str) -> Book {
    let after = without_copy(book, copy_id);
    match book.due_of(copy_id) {
        Some(ended) => after.with_due_of(&ended),
        None => after,
    }
}

/// Nothing of it is on its way or in doubt any more.
pub(crate) fn without_copy(book: &Book, copy_id: &str) -> Book {
    let waiting = book.waiting.iter().filter(|row| row.copy_id != copy_id);
    let exiting = book.exiting.iter().filter(|row| row.copy_id != copy_id);
    let in_doubt = book.in_doubt.iter().filter(|row| row.copy_id != copy_id);
    Book {
        waiting: waiting.cloned().collect(),
        exiting: exiting.cloned().collect(),
        in_doubt: in_doubt.cloned().collect(),
        ..book.with_exit_taken(copy_id)
    }
}

/// The units of an exit, worked out just before it is sent. The book it
/// returns has the close taken from the follower's shares, so save both
/// together and call it once per copy. Units that are not sent, refused or not
/// filled are still owed, and the next exit includes them.
///
/// It relies on the order of work per follower and key:
/// - Copies are sent in the order they were given.
/// - An exit is finished before the next exit is planned or a later entry is
///   sent. Otherwise the same units could be sold twice.
/// - Before this is called, waiting entries that were given before this exit are
///   settled: those of the lead orders in `share.parts`, or all of the key when
///   the exit is `is_flat`. This does not depend on the units it then gives.
///   Settled means filled, or cancelled with what filled counted.
/// - Entries of other lead orders go on waiting, and so do entries that were
///   given after this exit, also those of the same update.
///
/// Units in doubt are never in it. A lot that was due before and is not sold goes
/// with it.
///
/// 0 units means nothing to send. Call `on_copy_ended` then too.
pub fn plan_exit(book: &Book, copy: &Copy) -> (Book, i64) {
    let CopyKind::Exit { share } = &copy.kind else {
        return (book.clone(), 0);
    };
    if book.is_by_hand(&copy.id) {
        let units = units_due(book, copy);
        return (book.with_exit_planned(&copy.id, units, 0), units);
    }
    let (account, key, order_id) = (&copy.follower, &copy.key, &copy.lead_order_id);
    let book = close_shares(book, account, key, copy.side, order_id, share);
    let book = book.with_exit_taken(&copy.id);
    let free = closable(&book, account, key, copy.side);
    let held = units_against(&book, account, key, copy.side);
    let row = book.held_by(account, key).filter(|_| held > 0).cloned();
    let row = row.as_ref();
    let kept = row.map_or(Decimal::ZERO, shares_sum);
    // Worked out as if all that is due already were sold.
    let rest = held - row.map_or(0, |row| book.due_in_doubt(row));
    let earlier_lot = row.map_or(0, |row| book.free_lot(row)).min(rest);
    let others = rest - earlier_lot;
    let planned = book.planned_for(account, order_id);
    // Looked up now, because the order may have ended after this copy was made.
    let is_order_done = book.progress(order_id).is_some_and(|saved| saved.is_done);
    let is_one_lot_due = is_order_done && planned.has_closed && planned.exit_units == 0;
    let own = exit_units(others, kept, copy.lot_size, is_one_lot_due);
    let is_one_lot = own > exit_units(others, kept, copy.lot_size, false);
    let lot = earlier_lot + if is_one_lot { own } else { 0 };
    let due = earlier_lot + own;
    // The others are in doubt, so they wait until it is known whether they are
    // sold.
    let units = due.min(free);
    let later = (due - units, (lot - units).max(0));
    let book = book.with_exit_planned(&copy.id, units, lot.min(units));
    if due == 0 {
        return (book, 0);
    }
    let book = match row {
        Some(row) if is_one_lot => book.with_lot_due(row, own).with_more_due(row, later),
        Some(row) => book.with_more_due(row, later),
        None => book,
    };
    let book = book.with_planned(Planned {
        exit_units: planned.exit_units + own,
        ..planned
    });
    (book, units)
}

/// Takes a close from the shares of a follower that holds nothing on the closed
/// side, and so gets no exit for it. Such a follower was ahead of its share.
/// Without this the share would outlive the lead's units and keep a later entry
/// open.
pub(crate) fn close_unheld_shares(
    book: &Book,
    account: &AccountId,
    fill: &Fill,
    share: &Share,
) -> Book {
    match book.held_by(account, &fill.key) {
        Some(row) if row.units * fill.side.sign() >= 0 => {
            close_shares(book, account, &fill.key, fill.side, &fill.order_id, share)
        }
        _ => book.clone(),
    }
}

/// Takes what the lead closed with an order of `side` from the follower's
/// shares. The units it holds stay, so what was taken is owed.
pub(crate) fn close_shares(
    book: &Book,
    account: &AccountId,
    key: &PositionKey,
    side: Side,
    order_id: &str,
    share: &Share,
) -> Book {
    let Some(row) = book.held_by(account, key) else {
        return book.clone();
    };
    // The position can have turned since the exit was given. The lead has left
    // the old side then, but of the new one it has closed only these parts.
    let share = &Share {
        is_flat: share.is_flat && row.units.signum() != side.sign(),
        ..share.clone()
    };
    let has_part = |id: &str| share.parts.iter().any(|part| part.order_id == id);
    let is_taken = share.is_flat || row.shares.iter().any(|(id, _)| has_part(id));
    if row.shares.is_empty() || !is_taken {
        return book.clone();
    }
    book.with_held(Held {
        shares: shares_left(&row.shares, share),
        missed: shares_left(&row.missed, share),
        ..row.clone()
    })
    .with_planned(Planned {
        has_closed: true,
        ..book.planned_for(account, order_id)
    })
}

pub(crate) fn shares_left(shares: &[(String, Decimal)], share: &Share) -> Vec<(String, Decimal)> {
    if share.is_flat {
        return Vec::new();
    }
    let left = shares.iter().filter_map(|(id, units)| {
        let part = share.parts.iter().find(|part| part.order_id == *id);
        let units = part.map_or(Some(*units), |part| share_left(*units, part))?;
        Some((id.clone(), units))
    });
    left.collect()
}

/// The shares without those of orders that have no units in the lead's position
/// any more. Closes missed while copying was off leave such shares.
fn with_layers(
    book: &Book,
    key: &PositionKey,
    shares: &[(String, Decimal)],
) -> Vec<(String, Decimal)> {
    let has_layer = |order_id: &str| {
        let mut layers = book.lead_layers.iter();
        layers.any(|layer| layer.key == *key && layer.order_id == order_id)
    };
    let shares = shares.iter().filter(|(id, _)| has_layer(id));
    shares.cloned().collect()
}

pub(crate) fn without_shares(row: &Held) -> Held {
    Held {
        shares: Vec::new(),
        missed: Vec::new(),
        ..row.clone()
    }
}

/// The row of a follower that does not copy, after the lead has closed `share`.
/// Its shares stay, and what they are too many by is written down.
pub(crate) fn with_missed(row: &Held, share: &Share) -> Held {
    let missed_of = |id: &str| {
        let found = row.missed.iter().find(|(order_id, _)| order_id == id);
        found.map_or(Decimal::ZERO, |(_, units)| *units)
    };
    let missed = row.shares.iter().map(|(id, units)| {
        let held_by_lead = [(id.clone(), *units - missed_of(id))];
        let left = shares_left(&held_by_lead, share);
        (id.clone(), *units - sum_of(&left))
    });
    Held {
        missed: missed.filter(|(_, units)| !units.is_zero()).collect(),
        ..row.clone()
    }
}

/// Units the row should still hold, over all lead orders.
pub(crate) fn shares_sum(row: &Held) -> Decimal {
    sum_of(&row.shares)
}

/// Those of which the lead still holds its part.
pub(crate) fn shares_of_the_lead(row: &Held) -> Decimal {
    sum_of(&row.shares) - sum_of(&row.missed)
}

fn sum_of(shares: &[(String, Decimal)]) -> Decimal {
    shares.iter().map(|(_, units)| *units).sum()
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
        carried: None,
        shares: Vec::new(),
        missed: Vec::new(),
        lot_due: 0,
        fills: 0,
    }
}

/// The row after an order of `side` has closed `closes` of its units. An empty
/// row stays, because it holds the money booked today.
pub(crate) fn closed(row: &Held, side: Side, closes: i64, price: Decimal) -> Held {
    let units = row.units + side.sign() * closes;
    let gain = (price - row.day_base_price) * Decimal::from(row.units - units) * row.multiplier;
    Held {
        units,
        realised_today: row.realised_today + gain,
        carried: row.carried_after(units.abs()),
        ..row.clone()
    }
}

/// The row after `opens` units were added on the side of the copy.
fn opened(row: &Held, copy: &Copy, opens: i64, price: Decimal) -> Held {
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
        ..row.clone()
    }
}

/// The shares after `units` were added for one lead order.
fn with_share(
    shares: &[(String, Decimal)],
    order_id: &str,
    units: Decimal,
) -> Vec<(String, Decimal)> {
    if units.is_zero() {
        return shares.to_vec();
    }
    let found = shares.iter().find(|(id, _)| id == order_id);
    let share = found.map_or(Decimal::ZERO, |(_, saved)| *saved) + units;
    with_entry(shares, order_id.to_string(), share)
}

impl Book {
    fn with_exit_planned(&self, copy_id: &str, units: i64, lot: i64) -> Book {
        let exiting = self.exiting.iter().map(|row| match row {
            row if row.copy_id == copy_id => Exiting {
                to_take: None,
                units,
                lot,
                ..row.clone()
            },
            row => row.clone(),
        });
        Book {
            exiting: exiting.collect(),
            ..self.clone()
        }
    }

    /// Nothing of an entry that has filled completely can fill late.
    fn without_filled(&self, copy: &Copy, filled_units: i64) -> Book {
        match filled_units >= copy.units {
            true => self.with_entry_filled(&copy.id),
            false => self.clone(),
        }
    }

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
