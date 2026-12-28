//! Finding the orders of a request that nobody answered. An exit has no tag of
//! ours, so only what Cirrus and the broker wrote down can tell.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use tradinx_cirrus::OrderData;
use tradinx_core::{Copy, CopyKind, CopyState, ExitTry};

use super::super::entries::feed::read_orders;
use super::super::Ctx;
use super::answer::Answer;
use super::count::count_with;
use super::progress::{is_of, is_same_order, names_of};
use crate::store::StoreError;

/// The clocks of two computers are never quite the same.
pub const CLOCKS_DIFFER_BY: TimeDelta = TimeDelta::seconds(2);
/// The orders of one request do not all show up at the same moment.
const SECOND_LOOK: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    Nothing,
    /// The one order that can have come out of it.
    One(Answer),
    /// Nobody can say which of them it is.
    Several,
    /// More of it may still show up, so look again later.
    NotYet,
}

/// An order as it was placed, before the broker split it.
pub struct Whole {
    pub created_at: DateTime<Utc>,
    pub units: i64,
}

/// Looks for the order of the last try. One for fewer units than were asked for
/// can be a part of what was placed. It only counts when the whole order book,
/// read a moment later, shows the same again.
pub async fn search(ctx: &Ctx, copy: &Copy) -> Result<Found, StoreError> {
    let found = look(ctx, copy).await?;
    let asked = copy.tries.last().map_or(0, |last| last.units);
    let is_all = |answer: &Answer| answer.placed_units() >= asked;
    if !matches!(&found, Found::One(answer) if !is_all(answer)) {
        return Ok(found);
    }
    ctx.clock.pause(SECOND_LOOK).await;
    let is_read = read_orders(ctx, &copy.follower).await;
    match is_read && look(ctx, copy).await? == found {
        true => Ok(found),
        false => Ok(Found::NotYet),
    }
}

/// Looks through the orders that are known now.
async fn look(ctx: &Ctx, copy: &Copy) -> Result<Found, StoreError> {
    let Some(last) = copy.tries.last() else {
        return Ok(Found::Nothing);
    };
    let mut found = candidates(ctx, copy, last).await?;
    let Some((tag, whole)) = found.pop() else {
        return Ok(Found::Nothing);
    };
    if !found.is_empty() || is_wanted_by_others(ctx, copy, &whole).await? {
        return Ok(Found::Several);
    }
    Ok(Found::One(Answer::found(tag, whole.units)))
}

/// The orders that the last try can have placed, by their tags.
pub async fn candidates(
    ctx: &Ctx,
    copy: &Copy,
    last: &ExitTry,
) -> Result<Vec<(String, Whole)>, StoreError> {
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
        let parts = orders.iter().filter(|row| whole_of(row).0 == tag);
        if !is_known(ctx, copy, parts).await? {
            found.push((tag, whole));
        }
    }
    Ok(found)
}

/// An order of this app without a tag of ours, for the same position and side.
fn is_like(ctx: &Ctx, copy: &Copy, row: &OrderData) -> bool {
    row.client_tag.is_none()
        && row.partner_client_id.as_deref() == Some(&ctx.own_app)
        && is_same_order(copy, row)
}

/// The tags of all orders that an exit like this one can have placed, as they are
/// known now.
pub fn tags_like(ctx: &Ctx, copy: &Copy) -> BTreeSet<String> {
    let orders = ctx.known.orders(&copy.follower);
    let like = orders.iter().filter(|row| is_like(ctx, copy, row));
    like.map(|row| whole_of(row).0).collect()
}

fn whole_of(row: &OrderData) -> (String, Whole) {
    let (tag, units) = match &row.split_from {
        Some(from) => (&from.order_tag, from.quantity),
        None => (&row.order_tag, row.quantity),
    };
    let created_at = row.created_at;
    (tag.clone(), Whole { created_at, units })
}

/// True when it is clear already which exit one of these rows came from.
pub async fn is_known<'a>(
    ctx: &Ctx,
    copy: &Copy,
    rows: impl Iterator<Item = &'a OrderData>,
) -> Result<bool, StoreError> {
    for row in rows {
        let names = names_of(row);
        let found = ctx.store.copies_by_order(&ctx.user, &copy.follower, &names);
        if found.await?.iter().any(|copy| is_of(copy, row)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// True when another exit waits for an answer too and could have placed it.
pub async fn is_wanted_by_others(
    ctx: &Ctx,
    copy: &Copy,
    whole: &Whole,
) -> Result<bool, StoreError> {
    let now = ctx.clock.now();
    let watched = ctx.store.all_watched_copies(&ctx.user, &copy.follower, now);
    let could_be = |other: &Copy| {
        let is_open = other.tries.last().is_some_and(|last| {
            !last.is_answered && whole.created_at >= last.sent_at - CLOCKS_DIFFER_BY
        });
        // Then it makes no difference which of them has it.
        let are_both_gone = copy.is_written_off && other.is_written_off;
        let is_like = other.id != copy.id && other.key == copy.key && other.side == copy.side;
        is_like && is_open && !are_both_gone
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
        count_with(ctx, &copy.id, |copy| answer.on(copy)).await?;
    }
    Ok(())
}
