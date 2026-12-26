//! Entries that do not fill or do not show up, and how they are ended.

use std::collections::BTreeSet;
use std::time::Duration;

use tradinx_core::{Copy, CopyKind, CopyState, SkipReason};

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

/// Looks at every entry that is sent and not over. Call it every second.
/// `is_feed_ready` says whether the feed tells all changes at the moment.
/// While it does not, the order books are read.
pub async fn follow_entries(ctx: &Ctx, is_feed_ready: bool) {
    count_missed(ctx).await;
    let copies = match ctx.store.watched_copies(&ctx.user, ctx.clock.now()).await {
        Ok(copies) => copies,
        Err(error) => {
            tracing::error!(%error, "the open entries were not read");
            return;
        }
    };
    let entries: Vec<_> = copies.into_iter().filter(is_followed).collect();
    if !is_feed_ready {
        read_all(ctx, &entries).await;
    }
    let follow = entries.iter().map(|copy| follow_one(ctx, copy));
    for (copy, result) in entries
        .iter()
        .zip(futures_util::future::join_all(follow).await)
    {
        if let Err(error) = result {
            tracing::error!(copy = copy.id, %error, "an entry was not followed");
        }
    }
}

/// An entry that may have been placed and is not over.
fn is_followed(copy: &Copy) -> bool {
    let is_entry = matches!(copy.kind, CopyKind::Entry { .. });
    is_entry && matches!(copy.state, CopyState::Sent | CopyState::Unknown)
}

async fn read_all(ctx: &Ctx, entries: &[Copy]) {
    let accounts: BTreeSet<_> = entries.iter().map(|copy| &copy.follower).collect();
    let (every, now) = (ctx.timings.read_every, ctx.clock.now());
    let due = accounts
        .into_iter()
        .filter(|account| ctx.known.read_now(account, every, now));
    futures_util::future::join_all(due.map(|account| read_orders(ctx, account))).await;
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
/// they may have filled, or be cancelled already.
async fn cancel(ctx: &Ctx, copy: &Copy, open: &[OpenOrder]) -> bool {
    let (cirrus, instrument) = (&ctx.cirrus, &copy.key.instrument);
    let mut is_taken = true;
    for order in open {
        let call = |token| async move {
            let (id, units) = (&order.order_id, order.units);
            cirrus
                .cancel(&token, &copy.follower, instrument, id, units)
                .await
        };
        if let Err(error) = with_login(ctx, call).await {
            tracing::warn!(copy = copy.id, %error, "an entry was not cancelled");
            is_taken = false;
        }
    }
    is_taken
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
    if end(ctx, &copy, &unknown).await? == unknown {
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
