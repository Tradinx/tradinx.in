//! Counting what exits have filled. Their orders carry no client tag, so they
//! are known by the tags and IDs that Cirrus gave them.

use rust_decimal::Decimal;
use tradinx_cirrus::OrderData;
use tradinx_core::{
    on_average_changed, on_copy_filled, AccountId, Book, Copy, CopyKind, CopyState, OrderState,
};

use super::super::entries::answer::merged;
use super::super::entries::count::book_of;
use super::super::entries::matching::{
    filled_of, is_over, newest_rows, open_order, price_of, OpenOrder,
};
use super::super::entries::save::{find, Tries};
use super::super::Ctx;
use super::texts;
use crate::alerts::{AlertChanges, AlertKind, Solved};
use crate::india;
use crate::store::{CopyChange, StoreError};

/// All orders of one exit, added up.
#[derive(Clone, Debug, PartialEq)]
pub struct Progress {
    pub open: Vec<OpenOrder>,
    /// Never more than the units of the exit.
    pub filled_units: i64,
    /// The value of the filled units that have a price, and the number of those
    /// that have none. A market order has no price of its own to stand in.
    value: Decimal,
    unpriced_units: i64,
    /// True when the broker has said the price of every filled unit.
    is_priced: bool,
    /// True when every order is known and none can fill any more.
    pub is_finished: bool,
    /// The text for an order that the broker accepted and then refused.
    pub rejected: Option<String>,
    order_ids: Vec<String>,
    /// Filled units, also when they are more than those of the exit.
    units_in_orders: i64,
}

impl Progress {
    /// Over all filled units. `stand_in` is for those without a price.
    fn average_price(&self, stand_in: Decimal) -> Option<Decimal> {
        let value = self.value + stand_in * Decimal::from(self.unpriced_units);
        let units = self.units_in_orders;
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
        filled_units: filled.min(copy.units),
        value: rows.iter().map(value).sum(),
        unpriced_units: rows.iter().filter(has_no_price).map(filled_of).sum(),
        units_in_orders: filled,
        is_priced: rows
            .iter()
            .all(|row| filled_of(row) == 0 || price_of(row).is_some()),
        is_finished: known >= placed && rows.iter().all(is_over),
        rejected: rejected.map(|row| row.status_message.clone().unwrap_or_default()),
        order_ids: rows.iter().filter_map(|row| row.order_id.clone()).collect(),
    }
}

/// True for an order that came out of one of its tries, and for a part of one.
fn is_of(copy: &Copy, row: &OrderData) -> bool {
    let from = row.split_from.as_ref();
    let tags = [Some(&row.order_tag), from.map(|from| &from.order_tag)];
    let whole_id = from.and_then(|from| from.order_id.as_ref());
    let ids = [row.order_id.as_ref(), whole_id];
    copy.tries.iter().any(|one| {
        let has_tag = tags
            .iter()
            .flatten()
            .any(|tag| one.order_tags.contains(tag));
        has_tag || ids.iter().flatten().any(|id| one.order_ids.contains(id))
    })
}

/// Counts what is known of the orders of an exit. The same again changes
/// nothing. Gives the copy as it is saved then.
pub async fn count_exit(ctx: &Ctx, copy_id: &str) -> Result<Copy, StoreError> {
    let mut tries = Tries::default();
    loop {
        match count_once(ctx, copy_id).await {
            Err(error) if tries.go_on(ctx, &error).await => {}
            result => return result,
        }
    }
}

async fn count_once(ctx: &Ctx, copy_id: &str) -> Result<Copy, StoreError> {
    let before = find(ctx, copy_id).await?;
    let progress = progress(&before, &ctx.known.orders(&before.follower));
    let stand_in = stand_in(ctx, &before, &progress).await?;
    let after = updated(&before, &progress, progress.average_price(stand_in));
    if after == before {
        return Ok(before);
    }
    let book = book_of(ctx, &before).await?;
    let is_of_this_book = ctx.store.is_of_current_book(&ctx.user, &before).await?;
    let book = counted(ctx, &before, &after, &book).filter(|_| is_of_this_book);
    let alerts = found(&before, &after);
    let change = CopyChange {
        book: book.as_ref(),
        alerts: Some(&alerts),
        ..CopyChange::new(&before, &after)
    };
    ctx.store
        .save_change(&ctx.lease, &ctx.user, &change)
        .await?;
    if after.filled_units > before.filled_units {
        ctx.known.fill_counted(&before.follower, &before.key);
    }
    alerts.raised.iter().for_each(|alert| ctx.tell(alert));
    Ok(after)
}

/// Without a price, units count as closed at what they had cost. So neither a
/// profit nor a loss is booked until the broker says the price.
async fn stand_in(ctx: &Ctx, copy: &Copy, progress: &Progress) -> Result<Decimal, StoreError> {
    if progress.unpriced_units == 0 {
        return Ok(Decimal::ZERO);
    }
    let book = book_of(ctx, copy).await?;
    let mut rows = book.held.iter();
    let held = rows.find(|row| row.account == copy.follower && row.key == copy.key);
    Ok(held.map_or(Decimal::ZERO, |held| held.average_price))
}

/// The copy after its orders were read. Filled units never go down. One that is
/// being worked on keeps its state: whoever runs it ends it.
fn updated(copy: &Copy, progress: &Progress, average_price: Option<Decimal>) -> Copy {
    let filled_units = progress.filled_units.max(copy.filled_units);
    let is_more = filled_units > copy.filled_units;
    // A stand-in never takes the place of a price from the broker.
    let is_corrected = progress.is_priced && progress.filled_units == copy.filled_units;
    let average_price = match is_more || is_corrected {
        true => average_price,
        false => copy.average_price,
    };
    let is_found =
        copy.state == CopyState::Unknown && !progress.order_ids.is_empty() && progress.is_finished;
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

/// None when the book stays as it is.
fn counted(ctx: &Ctx, before: &Copy, after: &Copy, book: &Book) -> Option<Book> {
    let average = after.average_price?;
    if after.filled_units > before.filled_units {
        let (units, day) = (after.filled_units, india::day(ctx.clock.now()));
        let multiplier = ctx
            .known
            .multiplier(&before.follower, &before.key.instrument);
        let book = on_copy_filled(book, before, units, average, multiplier, day);
        return Some(book);
    }
    if after.average_price == before.average_price {
        return None;
    }
    let day = india::day(before.sent_at.unwrap_or(before.created_at));
    Some(on_average_changed(book, before, average, day))
}

/// The orders of an exit that nobody knew the end of have shown up.
fn found(before: &Copy, after: &Copy) -> AlertChanges {
    if before.state != CopyState::Unknown || after.state == CopyState::Unknown {
        return AlertChanges::default();
    }
    let left = after.units - after.filled_units;
    AlertChanges {
        solved: vec![Solved {
            kinds: vec![AlertKind::UnknownResult],
            account: after.follower.clone(),
            key: Some(after.key.clone()),
            copy_id: Some(after.id.clone()),
        }],
        raised: match left {
            0 => Vec::new(),
            _ => vec![texts::exit_needed(
                after,
                "The broker did not fill all of it.",
            )],
        },
    }
}

/// Counts the exit that this order came from. The feed can be faster than the
/// answer to the exit. Whoever sent it counts the order then.
pub async fn count_order(ctx: &Ctx, account: &AccountId, tag: &str) -> Result<(), StoreError> {
    let orders = ctx.known.orders(account);
    let row = orders.iter().find(|row| row.order_tag == tag);
    let from = row.and_then(|row| row.split_from.as_ref());
    let id = row.and_then(|row| row.order_id.as_deref());
    let names = [
        Some(tag),
        id,
        from.map(|from| from.order_tag.as_str()),
        from.and_then(|from| from.order_id.as_deref()),
    ];
    let names: Vec<&str> = names.into_iter().flatten().collect();
    let copy = ctx.store.copy_by_order(&ctx.user, account, &names).await?;
    let Some(copy) = copy.filter(|copy| matches!(copy.kind, CopyKind::Exit { .. })) else {
        return Ok(());
    };
    count_exit(ctx, &copy.id).await.map(|_| ())
}

#[cfg(test)]
#[path = "count_tests.rs"]
mod tests;
