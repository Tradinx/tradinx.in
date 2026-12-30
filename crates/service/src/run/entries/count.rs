//! Counting: from the orders that are known to the saved copy and the book.

use tradinx_core::{Book, Copy, CopyKind, SkipReason};

use super::super::calendar::is_open;
use super::super::hours::Purpose;
use super::super::market::market_now;
use super::super::Ctx;
use super::answer::Answer;
use super::counted::{updated, why_unfilled, Change, Situation};
use super::matching::match_entry;
use super::save::{find, Tries};
use crate::store::{CopyChange, StoreError};

/// Counts what is known about the orders of an entry, and with it the answer to
/// its request, if that is new. The same again changes nothing. Gives the copy
/// as it is saved then.
pub async fn count(ctx: &Ctx, copy_id: &str, answer: Option<&Answer>) -> Result<Copy, StoreError> {
    let mut tries = Tries::default();
    loop {
        match count_once(ctx, copy_id, answer).await {
            Err(error) if tries.go_on(ctx, &error).await => {}
            result => return result,
        }
    }
}

/// Some brokers keep an order until the market opens, so the price is not why it did not
/// fill.
fn is_after_closing(ctx: &Ctx, copy: &Copy) -> bool {
    let instrument = &copy.key.instrument;
    let market = market_now(ctx, instrument);
    !is_open(
        ctx,
        &copy.follower,
        instrument,
        market.as_ref(),
        Purpose::Exit,
    )
}

/// The copy is read before the book: when somebody ends the entry in between,
/// the copy is no longer the saved one and nothing is written.
async fn count_once(ctx: &Ctx, copy_id: &str, answer: Option<&Answer>) -> Result<Copy, StoreError> {
    let before = find(ctx, copy_id).await?;
    if !matches!(before.kind, CopyKind::Entry { .. }) {
        return Ok(before);
    }
    let answered = answer.map_or_else(|| before.clone(), |answer| answer.on(&before));
    let setup = ctx.setup(&before.setup_id).await?;
    let now = ctx.clock.now();
    let after = match match_entry(&answered, &ctx.known.orders(&before.follower)) {
        Some(progress) => {
            let why = match why_unfilled(&before, setup.as_ref(), now) {
                SkipReason::PriceMoved if is_after_closing(ctx, &before) => {
                    SkipReason::MarketClosed
                }
                why => why,
            };
            updated(&answered, &progress, why)
        }
        None => answered,
    };
    if after == before {
        return Ok(before);
    }
    let book = book_of(ctx, &before).await?;
    let is_of_this_book = ctx.store.is_of_current_book(&ctx.user, &before).await?;
    let instrument = &before.key.instrument;
    let situation = Situation {
        copy: &before,
        book: &book,
        is_of_this_book,
        setup: setup.as_ref(),
        multiplier: ctx.known.multiplier(&before.follower, instrument),
        now,
    };
    let change = situation.change(after);
    save(ctx, &situation, &change).await?;
    change
        .alerts
        .raised
        .iter()
        .for_each(|alert| ctx.tell(alert));
    Ok(change.copy)
}

pub async fn book_of(ctx: &Ctx, copy: &Copy) -> Result<Book, StoreError> {
    let book = ctx.store.book(&ctx.user, &copy.setup_id).await?;
    book.ok_or(StoreError::NotFound)
}

async fn save(ctx: &Ctx, read: &Situation<'_>, change: &Change) -> Result<(), StoreError> {
    let change = CopyChange {
        book: change.book.as_ref(),
        // The exit depends on the setup, so it must not change meanwhile.
        setup: read.setup.filter(|_| change.is_late),
        exit: change.exit.as_ref(),
        alerts: Some(&change.alerts),
        cause: change.cause.as_ref(),
        ..CopyChange::new(read.copy, &change.copy)
    };
    ctx.save(&change).await
}
