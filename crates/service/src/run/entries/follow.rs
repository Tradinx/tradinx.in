//! Entries that do not fill or do not show up, and how they are ended.

use std::time::Duration;

use futures_util::future::join_all;
use tradinx_core::{AccountId, Copy, CopyKind, CopyState, SkipReason};

use super::super::known::has_passed;
use super::super::login::with_login;
use super::super::{Ctx, NoticeKind};
use super::counted::why_unfilled;
use super::feed::{count_missed, read_orders};
use super::matching::{match_entry, OpenOrder};
use super::save::{end, find, skip};
use crate::store::StoreError;

/// When an entry is still open after so many cancels, the user is told.
const CANCELS_BEFORE_NOTICE: u32 = 3;
/// How often `settle_entry` tries before it gives the entry back open.
const SETTLE_ROUNDS: u32 = 3;

/// Looks at every entry of one account that is sent and not over. Call it every
/// second for each account, without waiting for the calls for the others: one
/// that Cirrus answers slowly must not hold up the rest. Two calls for the same
/// account at once do no harm.
///
/// `is_feed_ready` says whether the feed tells all changes at the moment. While
/// it does not, the order book is read.
pub async fn follow_entries(ctx: &Ctx, account: &AccountId, is_feed_ready: bool) {
    count_missed(ctx, account).await;
    let (store, now) = (&ctx.store, ctx.clock.now());
    let copies = match store.watched_copies(&ctx.user, account, now).await {
        Ok(copies) => copies,
        Err(error) => {
            tracing::error!(account = account.0, %error, "the open entries were not read");
            return;
        }
    };
    let entries: Vec<_> = copies.into_iter().filter(is_followed).collect();
    if !is_feed_ready && !entries.is_empty() {
        read_when_due(ctx, account).await;
    }
    join_all(entries.iter().map(|copy| async move {
        if let Err(error) = follow_one(ctx, copy).await {
            tracing::error!(copy = copy.id, %error, "an entry was not followed");
        }
    }))
    .await;
}

/// An entry that may have been placed and is not over.
fn is_followed(copy: &Copy) -> bool {
    let is_entry = matches!(copy.kind, CopyKind::Entry { .. });
    is_entry && matches!(copy.state, CopyState::Sent | CopyState::Unknown)
}

async fn read_when_due(ctx: &Ctx, account: &AccountId) {
    let (every, now) = (ctx.timings.read_every, ctx.clock.now());
    if ctx.known.read_now(account, every, now) {
        read_orders(ctx, account).await;
    }
}

async fn follow_one(ctx: &Ctx, copy: &Copy) -> Result<(), StoreError> {
    // The reads before this may have ended it.
    let copy = find(ctx, &copy.id).await?;
    if !is_followed(&copy) {
        return Ok(());
    }
    let open = open_orders(ctx, &copy);
    if !open.is_empty() {
        return cancel_when_due(ctx, &copy, &open).await;
    }
    if copy.state == CopyState::Sent && is_older(ctx, &copy, ctx.timings.lost) {
        return give_up(ctx, &copy).await;
    }
    Ok(())
}

fn open_orders(ctx: &Ctx, copy: &Copy) -> Vec<OpenOrder> {
    let progress = match_entry(copy, &ctx.known.orders(&copy.follower));
    progress.map_or_else(Vec::new, |progress| progress.open)
}

fn is_older(ctx: &Ctx, copy: &Copy, time: Duration) -> bool {
    let sent_at = copy.sent_at.unwrap_or(copy.created_at);
    has_passed(sent_at, time, ctx.clock.now())
}

/// An entry is no longer wanted when it did not fill in time, when it was given
/// up already, or when its follower was stopped or paused.
async fn cancel_when_due(ctx: &Ctx, copy: &Copy, open: &[OpenOrder]) -> Result<(), StoreError> {
    let setup = ctx.store.setup(&ctx.user, &copy.setup_id).await?;
    let now = ctx.clock.now();
    let is_wanted = copy.state == CopyState::Sent
        && !is_older(ctx, copy, ctx.timings.unfilled)
        && why_unfilled(copy, setup.as_ref(), now) == SkipReason::PriceMoved;
    if is_wanted {
        return Ok(());
    }
    let timings = &ctx.timings;
    let wait = |count| match count {
        0..=CANCELS_BEFORE_NOTICE => timings.cancel_every,
        _ => timings.cancel_later,
    };
    let Some(earlier) = ctx.known.cancel_now(&copy.id, now, wait) else {
        return Ok(());
    };
    if earlier == CANCELS_BEFORE_NOTICE {
        ctx.tell(copy, NoticeKind::StillOpen);
    }
    if !cancel(ctx, copy, open).await {
        read_orders(ctx, &copy.follower).await;
    }
    Ok(())
}

/// True when every cancel was taken. Otherwise the orders must be read again:
/// they may have filled, or be cancelled already. The orders of one entry do not
/// wait for each other.
async fn cancel(ctx: &Ctx, copy: &Copy, open: &[OpenOrder]) -> bool {
    let cancels = open.iter().map(|order| cancel_one(ctx, copy, order));
    join_all(cancels).await.into_iter().all(|is_taken| is_taken)
}

async fn cancel_one(ctx: &Ctx, copy: &Copy, order: &OpenOrder) -> bool {
    let (cirrus, instrument) = (&ctx.cirrus, &copy.key.instrument);
    let call = |token| async move {
        let (id, units) = (&order.order_id, order.units);
        let cancel = cirrus.cancel(&token, &copy.follower, instrument, id, units);
        cancel.await
    };
    let result = with_login(ctx, call).await;
    if let Err(error) = &result {
        tracing::warn!(copy = copy.id, %error, "an entry was not cancelled");
    }
    result.is_ok()
}

/// After this the entry no longer holds up an exit. Its orders are still looked
/// for until the end of the day.
async fn give_up(ctx: &Ctx, copy: &Copy) -> Result<(), StoreError> {
    // One last look, because the feed may have missed it.
    read_orders(ctx, &copy.follower).await;
    let copy = find(ctx, &copy.id).await?;
    if copy.state != CopyState::Sent || !open_orders(ctx, &copy).is_empty() {
        return Ok(());
    }
    let unknown = Copy {
        state: CopyState::Unknown,
        ..copy.clone()
    };
    let saved = end(ctx, &copy, &unknown).await?;
    // Two calls at once can both see it end.
    if saved == unknown && ctx.known.is_first_give_up(&copy.id) {
        ctx.tell(&unknown, NoticeKind::UnknownResult);
    }
    Ok(())
}

/// Ends an entry before its time: cancels what is open and counts what filled.
/// An exit calls it for the entries that were given before it. One that comes
/// back `Sent` can still fill.
pub async fn settle_entry(ctx: &Ctx, copy_id: &str) -> Result<Copy, StoreError> {
    let copy = find(ctx, copy_id).await?;
    if copy.state == CopyState::Pending && matches!(copy.kind, CopyKind::Entry { .. }) {
        // Whoever is about to send it finds it changed, and does not.
        return Ok(skip(ctx, &copy, SkipReason::TooLate).await);
    }
    let mut copy = copy;
    for _ in 0..SETTLE_ROUNDS {
        if !is_followed(&copy) {
            return Ok(copy);
        }
        read_orders(ctx, &copy.follower).await;
        copy = find(ctx, copy_id).await?;
        let open = open_orders(ctx, &copy);
        if !is_followed(&copy) || open.is_empty() {
            return Ok(copy);
        }
        cancel(ctx, &copy, &open).await;
        read_orders(ctx, &copy.follower).await;
        copy = find(ctx, copy_id).await?;
        if is_followed(&copy) {
            ctx.clock.pause(ctx.timings.retry_wait).await;
        }
    }
    Ok(copy)
}
