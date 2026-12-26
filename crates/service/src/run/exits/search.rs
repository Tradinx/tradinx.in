//! Finding the orders of a request that nobody answered. An exit has no tag of
//! ours, so only what Cirrus and the broker wrote down can tell.

use std::collections::BTreeMap;

use chrono::{DateTime, TimeDelta, Utc};
use tradinx_cirrus::{OrderData, OrderSide};
use tradinx_core::{Copy, CopyKind, CopyState, Side};

use super::super::orders::product;
use super::super::Ctx;
use super::answer::Answer;
use super::count::count_exit;
use super::save::change_copy;
use crate::store::StoreError;

/// The clocks of two computers are never quite the same.
const CLOCKS_DIFFER_BY: TimeDelta = TimeDelta::seconds(2);

#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    Nothing,
    /// The one order that can have come out of it.
    One(Answer),
    /// Nobody can say which of them it is.
    Several,
}

/// An order as it was placed, before the broker split it.
struct Whole {
    created_at: DateTime<Utc>,
    units: i64,
    order_id: Option<String>,
}

/// Looks through the orders that are known now for those of the last try.
pub async fn search(ctx: &Ctx, copy: &Copy) -> Result<Found, StoreError> {
    let Some(last) = copy.tries.last() else {
        return Ok(Found::Nothing);
    };
    let since = last.sent_at - CLOCKS_DIFFER_BY;
    let orders = ctx.known.orders(&copy.follower);
    let fitting = orders.iter().filter(|row| is_like(ctx, copy, row));
    let wholes = fitting.fold(BTreeMap::new(), |mut wholes, row| {
        let (tag, whole) = whole_of(row);
        wholes.entry(tag).or_insert(whole);
        wholes
    });
    let fits = |whole: &Whole| whole.created_at >= since && whole.units <= last.units;
    let mut found = Vec::new();
    for (tag, whole) in wholes.into_iter().filter(|(_, whole)| fits(whole)) {
        if !is_known(ctx, copy, &tag, &whole).await? {
            found.push((tag, whole));
        }
    }
    let Some((tag, whole)) = found.pop() else {
        return Ok(Found::Nothing);
    };
    if !found.is_empty() || is_wanted_by_others(ctx, copy, &whole).await? {
        return Ok(Found::Several);
    }
    Ok(Found::One(Answer::found(tag, whole.units)))
}

/// An order of this app without a tag of ours, for the same position and side.
fn is_like(ctx: &Ctx, copy: &Copy, row: &OrderData) -> bool {
    let side = match copy.side {
        Side::Buy => OrderSide::Buy,
        Side::Sell => OrderSide::Sell,
    };
    row.client_tag.is_none()
        && row.partner_client_id.as_deref() == Some(&ctx.own_app)
        && row.instrument_token == copy.key.instrument
        && product(row.product).ok() == Some(copy.key.product)
        && row.side == side
}

fn whole_of(row: &OrderData) -> (String, Whole) {
    let (tag, units, order_id) = match &row.split_from {
        Some(from) => (&from.order_tag, from.quantity, &from.order_id),
        None => (&row.order_tag, row.quantity, &row.order_id),
    };
    let whole = Whole {
        created_at: row.created_at,
        units,
        order_id: order_id.clone(),
    };
    (tag.clone(), whole)
}

/// True when it is clear already which exit this order came from.
async fn is_known(ctx: &Ctx, copy: &Copy, tag: &str, whole: &Whole) -> Result<bool, StoreError> {
    let names: Vec<&str> = [Some(tag), whole.order_id.as_deref()]
        .into_iter()
        .flatten()
        .collect();
    let found = ctx.store.copy_by_order(&ctx.user, &copy.follower, &names);
    Ok(found.await?.is_some())
}

/// True when another exit waits for an answer too and could have placed it.
async fn is_wanted_by_others(ctx: &Ctx, copy: &Copy, whole: &Whole) -> Result<bool, StoreError> {
    let now = ctx.clock.now();
    let watched = ctx.store.watched_copies(&ctx.user, &copy.follower, now);
    let could_be = |other: &Copy| {
        let is_open = other.tries.last().is_some_and(|last| {
            !last.is_answered && whole.created_at >= last.sent_at - CLOCKS_DIFFER_BY
        });
        other.id != copy.id && other.key == copy.key && other.side == copy.side && is_open
    };
    Ok(watched.await?.iter().any(could_be))
}

/// Looks for the orders of an exit that was given up, and counts them.
pub async fn search_given_up(ctx: &Ctx, copy: &Copy) -> Result<(), StoreError> {
    let is_exit = matches!(copy.kind, CopyKind::Exit { .. });
    let is_answered = copy.tries.last().is_none_or(|last| last.is_answered);
    if !is_exit || copy.state != CopyState::Unknown || is_answered {
        return Ok(());
    }
    if let Found::One(answer) = search(ctx, copy).await? {
        change_copy(ctx, &copy.id, |copy| answer.on(copy)).await?;
        count_exit(ctx, &copy.id).await?;
    }
    Ok(())
}
