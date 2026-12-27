//! What is known of the orders of an exit. They carry no client tag, so they are
//! known by the tags and IDs that Cirrus gave them.

use rust_decimal::Decimal;
use tradinx_cirrus::{OrderData, OrderSide};
use tradinx_core::{Copy, CopyState, OrderState, Side};

use super::super::entries::answer::merged;
use super::super::entries::matching::{
    filled_of, is_over, newest_rows, open_order, price_of, OpenOrder,
};
use super::super::orders::product;
use super::answer::{then, Then};
use crate::india;

/// All orders of one exit, added up.
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    pub open: Vec<OpenOrder>,
    /// They can be more than the units of the exit, when an order that seemed to
    /// be over has filled after all.
    pub filled_units: i64,
    /// The value of the filled units that have a price, and the number of those
    /// that have none. A market order has no price of its own to stand in.
    value: Decimal,
    pub unpriced_units: i64,
    /// True when the broker has said the price of every filled unit.
    is_priced: bool,
    /// True when every order is known and none can fill any more.
    pub is_finished: bool,
    /// The text for an order that the broker accepted and then refused.
    pub rejected: Option<String>,
    order_ids: Vec<String>,
}

impl Progress {
    /// Over all filled units. `stand_in` is for those without a price.
    pub fn average_price(&self, stand_in: Decimal) -> Option<Decimal> {
        let value = self.value + stand_in * Decimal::from(self.unpriced_units);
        let units = self.filled_units;
        (units > 0).then(|| value / Decimal::from(units))
    }
}

/// Adds up what is known of the orders of an exit.
pub fn progress(copy: &Copy, orders: &[OrderData]) -> Progress {
    let is_own = |row: &&OrderData| row.account == copy.follower && is_of(copy, row);
    let rows = newest_rows(orders.iter().filter(is_own));
    let filled: i64 = rows.iter().map(filled_of).sum();
    let placed: i64 = copy.tries.iter().map(|one| one.placed_units).sum();
    let known: i64 = rows.iter().map(|row| row.quantity).sum();
    let price = |row: &OrderData| price_of(row).unwrap_or(row.price);
    let has_no_price = |row: &&OrderData| price(row) <= Decimal::ZERO;
    let value = |row: &OrderData| Decimal::from(filled_of(row)) * price(row);
    let rejected = rows.iter().find(|row| row.state == OrderState::Rejected);
    Progress {
        open: rows.iter().filter_map(open_order).collect(),
        filled_units: filled,
        value: rows.iter().map(value).sum(),
        unpriced_units: rows.iter().filter(has_no_price).map(filled_of).sum(),
        is_priced: rows
            .iter()
            .all(|row| filled_of(row) == 0 || price_of(row).is_some()),
        is_finished: known >= placed && rows.iter().all(is_over),
        rejected: rejected.map(|row| row.status_message.clone().unwrap_or_default()),
        order_ids: rows.iter().filter_map(|row| row.order_id.clone()).collect(),
    }
}

/// True when the copy has all that its orders have filled.
pub fn is_counted(copy: &Copy, rows: &[OrderData]) -> bool {
    progress(copy, rows).filled_units <= copy.filled_units
}

/// True when the last try asks for no more than what is left of the exit after
/// all that is known, also when that is not counted yet.
pub fn is_still_due(copy: &Copy, rows: &[OrderData]) -> bool {
    let filled = progress(copy, rows).filled_units.max(copy.filled_units);
    let last = copy.tries.last();
    last.is_some_and(|last| filled + copy.closed_late + last.units <= copy.units)
}

/// The names under which the order can be in a try: its tag and its ID, and
/// those of the order that it is a part of.
pub fn names_of(row: &OrderData) -> Vec<&str> {
    let from = row.split_from.as_ref();
    let names = [
        Some(row.order_tag.as_str()),
        row.order_id.as_deref(),
        from.map(|from| from.order_tag.as_str()),
        from.and_then(|from| from.order_id.as_deref()),
    ];
    names.into_iter().flatten().collect()
}

/// True for an order that came out of one of its tries, and for a part of one.
/// The tags of Cirrus are never used twice, but a broker uses its IDs again on
/// another day, and another order can have the same one.
pub fn is_of(copy: &Copy, row: &OrderData) -> bool {
    let from = row.split_from.as_ref();
    let tags = [Some(&row.order_tag), from.map(|from| &from.order_tag)];
    let whole_id = from.and_then(|from| from.order_id.as_ref());
    let ids = [row.order_id.as_ref(), whole_id];
    let could_be = is_same_order(copy, row);
    copy.tries.iter().any(|one| {
        let mut tags = tags.iter().flatten();
        let mut ids = ids.iter().flatten();
        let is_same_day = india::day(one.sent_at) == india::day(row.created_at);
        tags.any(|tag| one.order_tags.contains(tag))
            || could_be && is_same_day && ids.any(|id| one.order_ids.contains(id))
    })
}

/// True when the order does in the same account what the exit is for.
pub fn is_same_order(copy: &Copy, row: &OrderData) -> bool {
    row.account == copy.follower
        && row.instrument_token == copy.key.instrument
        && product(row.product).ok() == Some(copy.key.product)
        && is_side(copy, row)
}

pub fn is_side(copy: &Copy, row: &OrderData) -> bool {
    let side = match copy.side {
        Side::Buy => OrderSide::Buy,
        Side::Sell => OrderSide::Sell,
    };
    row.side == side
}

/// The copy after its orders were read. Filled units never go down. One that is
/// being worked on keeps its state: whoever runs it ends it.
pub fn updated(copy: &Copy, progress: &Progress, average_price: Option<Decimal>) -> Copy {
    let filled_units = progress.filled_units.max(copy.filled_units);
    let is_more = filled_units > copy.filled_units;
    // A stand-in never takes the place of a price from the broker.
    let is_corrected = progress.is_priced && progress.filled_units == copy.filled_units;
    let average_price = match is_more || is_corrected {
        true => average_price,
        false => copy.average_price,
    };
    let is_found = copy.state == CopyState::Unknown
        && has_all_answers(copy)
        && !progress.order_ids.is_empty()
        && progress.is_finished;
    let state = match copy.state {
        CopyState::Pending | CopyState::Sent => copy.state,
        state if !is_more && !is_found => state,
        _ if filled_units >= copy.units => CopyState::Copied,
        _ if is_found && filled_units == 0 => CopyState::Rejected,
        CopyState::Unknown if !is_found => CopyState::Unknown,
        _ => CopyState::PartlyCopied,
    };
    Copy {
        state,
        order_ids: merged(&copy.order_ids, &progress.order_ids),
        filled_units,
        average_price,
        ..copy.clone()
    }
}

/// False while nobody knows what became of a try, or of a part of one. The
/// orders of the other tries say nothing about that.
fn has_all_answers(copy: &Copy) -> bool {
    let is_clear = |refusal: &str| then(refusal) != Then::NobodyKnows;
    let mut tries = copy.tries.iter();
    tries.all(|one| one.is_answered && one.refusal.as_deref().is_none_or(is_clear))
}

#[cfg(test)]
#[path = "progress_tests.rs"]
mod tests;
