//! Takes out of a book what no later step needs, so that it does not grow with
//! every day.

use std::collections::BTreeSet;

use chrono::{Days, NaiveDate};

use crate::book::{Book, Exiting, Held, LeadProgress};
use crate::types::{InstrumentId, PositionKey};

/// Until it opens again, a broker can go on showing the orders of its last day,
/// also over a long weekend. One that the book has forgotten would count as a
/// new fill, so each is remembered for this long.
const DAYS_REMEMBERED: Days = Days::new(7);

/// The book at the start of `today`. Call `start_day` first. The same updates
/// give the same steps and copies as before, as long as no order comes that is
/// older than a week.
///
/// The day of a lead order is the one its ID starts with. One without a day
/// stays. So do the last days of all contracts: a new contract can get the number
/// of an old one at any time, and must not end with it.
pub fn prune(book: &Book, today: NaiveDate) -> Book {
    let named = named_orders(book);
    let is_old = |id: &str| day_of(id).is_some_and(|day| day < today - DAYS_REMEMBERED);
    let is_remembered = |id: &str| named.contains(id) || !is_old(id);
    let orders = book.lead_orders.iter();
    let orders = orders.filter(|(id, _)| is_remembered(id));
    // An order is only good for its day, also when nobody told its end.
    let orders = orders.map(|(id, progress)| {
        let progress = LeadProgress {
            is_done: progress.is_done || is_old(id),
            ..progress.clone()
        };
        (id.clone(), progress)
    });
    // An order can still be corrected after its end, so its plans stay as long.
    let planned = book.planned.iter();
    let planned = planned.filter(|row| is_remembered(&row.order_id));
    // One of an earlier day says nothing any more.
    let missed_cover = book.missed_cover.iter().filter(|row| row.day >= today);
    let pruned = Book {
        missed_cover: missed_cover.cloned().collect(),
        lead_orders: orders.collect(),
        lead_net: with_units(book),
        planned: planned.cloned().collect(),
        held: rows_in_use(book, &book.held, today),
        by_hand: rows_in_use(book, &book.by_hand, today),
        ..book.clone()
    };
    let used = contracts_in_use(&pruned);
    let closes = pruned.closes.iter();
    let closes = closes.filter(|row| used.contains(&row.instrument));
    // The last day of an old contract can be heard at any time, and an order of the old
    // one can still be corrected.
    let is_old = |id: &InstrumentId| pruned.expiries.iter().any(|row| row.instrument == *id);
    let is_recent = |day: NaiveDate| day >= today - DAYS_REMEMBERED;
    let traded = pruned.traded.iter();
    let traded = traded.filter(|(id, day)| used.contains(id) || is_old(id) || is_recent(*day));
    Book {
        closes: closes.cloned().collect(),
        traded: traded.cloned().collect(),
        ..pruned
    }
}

/// Those that the lead or a follower holds.
fn contracts_in_use(book: &Book) -> BTreeSet<InstrumentId> {
    let held = book.held.iter().chain(&book.by_hand).map(|row| &row.key);
    let keys = held.chain(book.lead_net.iter().map(|(key, _)| key));
    keys.map(|key| key.instrument.clone()).collect()
}

/// The day that the ID of an order starts with.
pub fn day_of(order_id: &str) -> Option<NaiveDate> {
    let (day, _) = order_id.split_once('-')?;
    NaiveDate::parse_from_str(day, "%Y%m%d").ok()
}

/// The lead orders that something in the book still belongs to. The parts of an
/// exit are not among them, because the shares it takes them from name the same
/// orders.
fn named_orders(book: &Book) -> BTreeSet<&str> {
    let layers = book.lead_layers.iter().map(|layer| layer.order_id.as_str());
    let waiting = book.waiting.iter().map(|row| row.lead_order_id.as_str());
    let shares = book.held.iter().flat_map(|row| &row.shares);
    let shares = shares.map(|(id, _)| id.as_str());
    let open = book.exiting.iter().filter(|exit| exit.to_take.is_some());
    let exits = open.flat_map(lead_order_of);
    layers.chain(waiting).chain(shares).chain(exits).collect()
}

/// The order whose fill gave this exit, from the ID of the copy. An exit that
/// was caught up has none.
fn lead_order_of(exit: &Exiting) -> impl Iterator<Item = &str> {
    let names = exit.copy_id.split(':');
    names.filter(|name| day_of(name).is_some())
}

fn with_units(book: &Book) -> Vec<(PositionKey, i64)> {
    let nets = book.lead_net.iter().filter(|(_, net)| *net != 0);
    nets.cloned().collect()
}

/// The rows without those that hold nothing, once their day is over. Until then
/// the money that was booked counts, and a price can still be corrected.
fn rows_in_use(book: &Book, rows: &[Held], today: NaiveDate) -> Vec<Held> {
    let is_in_use = |row: &&Held| {
        let is_empty = row.units == 0 && row.shares.is_empty();
        !is_empty || row.day >= today || is_worked_on(book, row)
    };
    rows.iter().filter(is_in_use).cloned().collect()
}

/// A copy that is not finished compares what it saw with the row.
fn is_worked_on(book: &Book, row: &Held) -> bool {
    let waiting = book.waiting.iter().map(|row| (&row.account, &row.key));
    let exiting = book.exiting.iter().map(|row| (&row.account, &row.key));
    let in_doubt = book.in_doubt.iter().map(|row| (&row.account, &row.key));
    let mut open = waiting.chain(exiting).chain(in_doubt);
    open.any(|of| of == (&row.account, &row.key))
}
