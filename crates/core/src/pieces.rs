//! Several orders of the lead that count as one.
//!
//! An exchange limits how big one order can be, so a big one goes out in pieces. Copied
//! one by one, each piece gives an order of its own in a follower and is rounded down on
//! its own. Counted as one, they give one order of the whole size.
//!
//! The pieces keep their own rows in the book, so that each fill is counted once. The
//! order that they count as has a row too, and everything else belongs to that one.

use chrono::TimeDelta;
use rust_decimal::Decimal;

use crate::book::{Book, LeadOrder, LeadProgress};
use crate::fills::{is_own, Seen};
use crate::prune::day_of;
use crate::types::OrderState;

/// Follows the ID of the first piece. No broker gives an ID that ends in it.
const ALL: &str = "-all";
/// Many brokers say the time of an order in whole seconds.
const A_SECOND: TimeDelta = TimeDelta::seconds(1);

/// Which of these orders are to be given to `on_lead_orders` together: the first one, and
/// those that count as one order with it. All of them are new, for the same position and
/// on the same side, and nothing else of that position comes between them.
///
/// `within` is the time that the user has chosen, or None when each order counts on its
/// own. Orders that were seen live have come within that time already. Of the others the
/// broker must say when they filled: a whole order book has those of the whole day.
pub fn together(
    book: &Book,
    orders: &[&LeadOrder],
    within: Option<TimeDelta>,
    own_app: &str,
    seen: Seen,
) -> Vec<usize> {
    let (Some(first), Some(within)) = (orders.first(), within) else {
        return (0..orders.len().min(1)).collect();
    };
    if !is_new(book, first, own_app) {
        return vec![0];
    }
    let is_near = |order: &LeadOrder| match (first.broker_updated_at, order.broker_updated_at) {
        _ if seen == Seen::Live => true,
        (Some(one), Some(other)) => (other - one).abs() <= within.max(A_SECOND),
        _ => false,
    };
    let is_like = |order: &LeadOrder| {
        order.side == first.side
            && day(order) == day(first)
            && is_near(order)
            && is_new(book, order, own_app)
    };
    let same_position = orders.iter().enumerate();
    let same_position = same_position.filter(|(_, order)| order.key == first.key);
    let joined = same_position.take_while(|(at, order)| *at == 0 || is_like(order));
    joined.map(|(at, _)| at).collect()
}

/// It has filled, and nothing of it is counted yet.
fn is_new(book: &Book, order: &LeadOrder, own_app: &str) -> bool {
    let Some(id) = order.order_id.as_deref().filter(|id| !id.is_empty()) else {
        return false;
    };
    let is_counted =
        |saved: &LeadProgress| saved.filled_units > 0 || saved.is_done || saved.counts_as.is_some();
    order.filled_units > 0 && !is_own(order, own_app) && !book.progress(id).is_some_and(is_counted)
}

fn day(order: &LeadOrder) -> Option<chrono::NaiveDate> {
    order.order_id.as_deref().and_then(day_of)
}

/// The one order that these count as, and the book that knows them as its pieces. An
/// order that is no piece stays as it is. None without any order.
pub(crate) fn as_one(book: &Book, orders: &[LeadOrder]) -> Option<(Book, LeadOrder)> {
    let last = orders.last()?;
    let whole = match orders {
        [_] => whole_of(book, last),
        [first, ..] => first.order_id.as_ref().map(|id| format!("{id}{ALL}")),
        [] => None,
    };
    let Some(whole) = whole else {
        return Some((book.clone(), last.clone()));
    };
    let counted = orders
        .iter()
        .fold(book.clone(), |book, order| with_piece(&book, order, &whole));
    // Unknown when one of them is.
    let times: Option<Vec<_>> = orders.iter().map(|order| order.broker_updated_at).collect();
    let like = LeadOrder {
        broker_updated_at: times.and_then(|times| times.into_iter().max()),
        ..last.clone()
    };
    let order = sum(&counted, &whole, &like);
    Some((counted, order))
}

fn whole_of(book: &Book, order: &LeadOrder) -> Option<String> {
    let saved = book.progress(order.order_id.as_deref()?)?;
    saved.counts_as.clone()
}

fn with_piece(book: &Book, order: &LeadOrder, whole: &str) -> Book {
    let Some(id) = order.order_id.as_deref() else {
        return book.clone();
    };
    let row = LeadProgress::before_start(order, book.net(&order.key));
    let row = match book.progress(id) {
        Some(saved) => saved.merged(row),
        None => row,
    };
    let row = LeadProgress {
        counts_as: Some(whole.to_string()),
        ..row
    };
    book.with_order(id, row)
}

/// All pieces of `whole` as one order. What it shares with them is taken from `like`.
fn sum(book: &Book, whole: &str, like: &LeadOrder) -> LeadOrder {
    let pieces: Vec<&LeadProgress> = book.pieces_of(whole).map(|(_, piece)| piece).collect();
    let filled_units: i64 = pieces.iter().map(|piece| piece.filled_units).sum();
    let is_priced = pieces
        .iter()
        .all(|piece| piece.priced_units == piece.filled_units);
    let value: Decimal = pieces.iter().map(|piece| piece.value).sum();
    let average_price =
        (is_priced && filled_units > 0).then(|| value / Decimal::from(filled_units));
    LeadOrder {
        order_id: Some(whole.to_string()),
        state: match pieces.iter().all(|piece| piece.is_done) {
            true => OrderState::Filled,
            false => OrderState::PartiallyFilled,
        },
        filled_units,
        average_price,
        ..like.clone()
    }
}

impl Book {
    /// The orders that count as this one, with what is counted of each. None for an order
    /// that is not in pieces.
    pub fn pieces_of<'a>(
        &'a self,
        lead_order_id: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a LeadProgress)> {
        let orders = self.lead_orders.iter();
        let own = orders.filter(move |(_, row)| row.counts_as.as_deref() == Some(lead_order_id));
        own.map(|(id, row)| (id.as_str(), row))
    }

    /// The whole of a piece whose units are in the lead's position already has them too.
    pub(crate) fn with_whole_seen(&self, order: &LeadOrder) -> Book {
        let Some(whole) = whole_of(self, order) else {
            return self.clone();
        };
        let row = LeadProgress::before_start(&sum(self, &whole, order), self.net(&order.key));
        let row = match self.progress(&whole) {
            Some(saved) => saved.merged(row),
            None => row,
        };
        self.with_order(&whole, row)
    }
}
