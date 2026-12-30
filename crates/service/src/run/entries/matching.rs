//! What the order book says about one entry. An entry can be several orders:
//! Cirrus sends a large one in slices, and a broker can split an order again.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use rust_decimal::Decimal;
use tradinx_cirrus::OrderData;
use tradinx_core::{Copy, CopyKind, OrderState, Refused, AT_MARKET};

/// An order that the broker has and that can still fill.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenOrder {
    pub order_id: String,
    pub units: i64,
}

/// All orders of one entry, added up.
#[derive(Clone, Debug, PartialEq)]
pub struct EntryProgress {
    pub order_ids: Vec<String>,
    pub open: Vec<OpenOrder>,
    /// Never more than the units of the entry.
    pub filled_units: i64,
    /// Over the filled units. Where the broker does not say it, the limit
    /// stands in, which is the worst it can be.
    pub average_price: Option<Decimal>,
    /// True when the broker has said the price of every filled unit.
    pub is_priced: bool,
    /// True when nothing can change any more: every order is over, and together
    /// with what was refused they are all that was asked for.
    pub is_finished: bool,
    /// True when every unit was refused.
    pub is_refused: bool,
    /// The broker's text for the first order it refused.
    pub message: Option<String>,
}

/// Adds up all orders of an entry in the order book of its follower. None when
/// nothing is known about it. The same order may be in `orders` more than once,
/// in any order.
///
/// The units can be too few for a moment, while the parts of a split order
/// arrive one by one. They are never too many.
pub fn match_entry(copy: &Copy, orders: &[OrderData]) -> Option<EntryProgress> {
    let own = own_rows(copy, orders);
    let rows: Vec<&OrderData> = own.iter().collect();
    if rows.is_empty() && copy.refused.is_empty() {
        return None;
    }
    let (refused_units, seen_refusals) = refusals(copy, &rows);
    let is_seen = |row: &&&OrderData| !seen_refusals.contains(row.order_tag.as_str());
    let sum = rows.iter().map(|row| row.quantity).sum::<i64>() + refused_units;
    let rejected = |row: &&&OrderData| row.state == OrderState::Rejected && row.filled_qty <= 0;
    let is_all_there = sum == copy.units;
    let filled: i64 = rows.iter().map(|row| filled_of(row)).sum();
    let mut texts = rows.iter().filter(rejected);
    let text = texts.find_map(|row| row.status_message.clone());
    let ids = rows.iter().filter(is_seen);
    Some(EntryProgress {
        order_ids: ids.filter_map(|row| row.order_id.clone()).collect(),
        open: rows.iter().filter_map(|row| open_order(row)).collect(),
        filled_units: filled.min(copy.units),
        average_price: average(copy, &rows, filled),
        is_priced: filled <= copy.units && rows.iter().all(|row| is_priced(row)),
        is_finished: is_all_there && rows.iter().all(|row| is_over(row)),
        is_refused: is_all_there && rows.iter().filter(rejected).count() == rows.len(),
        message: text.or_else(|| copy.message.clone()),
    })
}

/// True when `new` says as much or more about the same order than `old`. The
/// feed can repeat an old state after a newer one. A part has the tag that the
/// whole order had before it was split, so it always comes after that.
fn is_newer(new: &OrderData, old: &OrderData) -> bool {
    let rank = |row: &OrderData| {
        (
            row.split_from.is_some(),
            row.filled_qty,
            row.state.is_final(),
            row.order_id.is_some(),
            row.average_price.is_some_and(|price| !price.is_zero()),
            row.broker_updated_at,
        )
    };
    rank(new).cmp(&rank(old)) != Ordering::Less
}

/// What is known of an order after both of these states, whichever came first.
///
/// Brokers can forget in their last word what has filled. A later end counts all
/// the same, and the units stay.
pub fn joined(new: &OrderData, old: &OrderData) -> OrderData {
    let (more, less) = match is_newer(new, old) {
        true => (new, old),
        false => (old, new),
    };
    if !is_later_end(less, more) {
        return more.clone();
    }
    OrderData {
        filled_qty: more.filled_qty,
        average_price: more.average_price,
        ..less.clone()
    }
}

fn is_later_end(end: &OrderData, open: &OrderData) -> bool {
    let is_same_kind = end.split_from.is_some() == open.split_from.is_some();
    let times = end.broker_updated_at.zip(open.broker_updated_at);
    is_same_kind
        && end.state.is_final()
        && !open.state.is_final()
        && times.is_some_and(|(end, open)| end > open)
}

/// The tag of the order that this one is a part of.
fn parent(row: &OrderData) -> Option<&str> {
    row.split_from.as_ref().map(|from| from.order_tag.as_str())
}

/// What is known of each order of this entry.
fn own_rows(copy: &Copy, orders: &[OrderData]) -> Vec<OrderData> {
    let Some(client_tag) = copy.client_tag.as_deref() else {
        return Vec::new();
    };
    let of_account = || orders.iter().filter(|row| row.account == copy.follower);
    let tagged = of_account().filter(|row| row.client_tag.as_deref() == Some(client_tag));
    let tags: BTreeSet<&str> = tagged.map(|row| row.order_tag.as_str()).collect();
    // A part whose client tag is missing is found by the order it came from.
    let is_own = |row: &&OrderData| {
        row.client_tag.as_deref() == Some(client_tag)
            || row.client_tag.is_none() && parent(row).is_some_and(|tag| tags.contains(tag))
    };
    newest_rows(of_account().filter(is_own))
}

/// Each order once, and a split order either whole or in parts.
pub fn newest_rows<'a>(rows: impl Iterator<Item = &'a OrderData>) -> Vec<OrderData> {
    let newest = rows.fold(Vec::new(), |rows: Vec<OrderData>, row| with_row(&rows, row));
    // Until its first part arrives, a split order is still there as a whole.
    // Its units would count twice.
    let split: BTreeSet<&str> = newest.iter().filter_map(|row| parent(row)).collect();
    let is_old =
        |row: &&OrderData| row.split_from.is_none() && split.contains(row.order_tag.as_str());
    newest.iter().filter(|row| !is_old(row)).cloned().collect()
}

fn with_row(rows: &[OrderData], row: &OrderData) -> Vec<OrderData> {
    let is_same = |saved: &OrderData| saved.order_tag == row.order_tag;
    if !rows.iter().any(is_same) {
        return rows.iter().cloned().chain([row.clone()]).collect();
    }
    let kept = rows.iter().map(|saved| match is_same(saved) {
        true => joined(row, saved),
        false => saved.clone(),
    });
    kept.collect()
}

/// The refused units that are not in the order book, and the tags of those that
/// are. A refused slice can also show up there, as rejected, and must count
/// once.
fn refusals<'a>(copy: &Copy, rows: &[&'a OrderData]) -> (i64, BTreeSet<&'a str>) {
    let named: BTreeSet<&str> = tags_of(&copy.refused).collect();
    let is_named = |row: &&&OrderData| named.contains(row.order_tag.as_str());
    let seen: BTreeSet<&str> = rows
        .iter()
        .filter(is_named)
        .map(|row| row.order_tag.as_str())
        .collect();
    copy.refused
        .iter()
        .fold((0, seen), |(units, seen), refused| {
            let row = match &refused.order_tag {
                Some(tag) if seen.contains(tag.as_str()) => return (units, seen),
                Some(_) => None,
                None => unnamed(copy, rows, refused.units, &seen),
            };
            match row {
                Some(tag) => (units, seen.into_iter().chain([tag]).collect()),
                None => (units + refused.units, seen),
            }
        })
}

fn tags_of(refused: &[Refused]) -> impl Iterator<Item = &str> {
    refused.iter().filter_map(|row| row.order_tag.as_deref())
}

/// A rejected order that fits a refusal for which Cirrus gave no tag. One that
/// Cirrus had accepted has its ID in the copy, so it is another one.
fn unnamed<'a>(
    copy: &Copy,
    rows: &[&'a OrderData],
    units: i64,
    seen: &BTreeSet<&str>,
) -> Option<&'a str> {
    let is_accepted = |row: &OrderData| {
        let id = row.order_id.as_ref();
        id.is_some_and(|id| copy.order_ids.contains(id))
    };
    let mut rows = rows.iter();
    let found = rows.find(|row| {
        row.state == OrderState::Rejected
            && row.quantity == units
            && !is_accepted(row)
            && !seen.contains(row.order_tag.as_str())
    });
    found.map(|row| row.order_tag.as_str())
}

pub fn filled_of(row: &OrderData) -> i64 {
    row.filled_qty.max(0)
}

/// A filled order whose units have not all arrived is not over.
pub fn is_over(row: &OrderData) -> bool {
    let is_filled = row.state == OrderState::Filled;
    row.state.is_final() && (!is_filled || row.filled_qty >= row.quantity)
}

pub fn open_order(row: &OrderData) -> Option<OpenOrder> {
    let order_id = row.order_id.clone().filter(|_| !row.state.is_final())?;
    let units = row.quantity - filled_of(row);
    Some(OpenOrder { order_id, units })
}

/// The price that the broker has said.
pub fn price_of(row: &OrderData) -> Option<Decimal> {
    row.average_price.filter(|price| *price > Decimal::ZERO)
}

fn is_priced(row: &OrderData) -> bool {
    filled_of(row) == 0 || price_of(row).is_some()
}

fn average(copy: &Copy, rows: &[&OrderData], filled: i64) -> Option<Decimal> {
    if filled <= 0 {
        return None;
    }
    let limit = match copy.kind {
        CopyKind::Entry { limit } => limit.filter(|limit| *limit != AT_MARKET),
        CopyKind::Exit { .. } => None,
    };
    let price = |row: &OrderData| price_of(row).or(limit).unwrap_or(row.price);
    let value: Decimal = rows
        .iter()
        .map(|row| Decimal::from(filled_of(row)) * price(row))
        .sum();
    Some(value / Decimal::from(filled))
}

#[cfg(test)]
#[path = "matching_tests.rs"]
mod tests;
