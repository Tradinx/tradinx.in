//! Saving a change of a copy, together with the book.

use tradinx_core::{on_copy_ended, Book, Copy, CopyState, SkipReason};

use super::super::Ctx;
use crate::alerts::AlertChanges;
use crate::store::{CopyChange, StoreError};

/// Each time somebody else was faster, so one of them always gets through.
const MOST_CONFLICTS: u32 = 100;
/// The feed goes on meanwhile, so a database that is away is not waited for.
const MOST_OUTAGES: u32 = 3;

/// How often a change was tried.
#[derive(Default)]
pub struct Tries {
    conflicts: u32,
    outages: u32,
}

impl Tries {
    /// True when everything should be read again and the change made again.
    pub async fn go_on(&mut self, ctx: &Ctx, error: &StoreError) -> bool {
        match error {
            StoreError::Conflict => {
                self.conflicts += 1;
                self.conflicts < MOST_CONFLICTS
            }
            StoreError::Unavailable => {
                self.outages += 1;
                ctx.clock.pause(ctx.timings.retry_wait).await;
                self.outages < MOST_OUTAGES
            }
            _ => false,
        }
    }
}

pub async fn find(ctx: &Ctx, copy_id: &str) -> Result<Copy, StoreError> {
    let copy = ctx.store.copy(&ctx.user, copy_id).await?;
    copy.ok_or(StoreError::NotFound)
}

pub fn is_waiting(book: &Book, copy: &Copy) -> bool {
    book.waiting.iter().any(|row| row.copy_id == copy.id)
}

/// Saves `after` in place of `before` and ends the entry in the book. Gives the
/// copy as it is saved then, which is another one when somebody has changed it
/// since it was read.
pub async fn end(ctx: &Ctx, before: &Copy, after: &Copy) -> Result<Copy, StoreError> {
    end_with(ctx, before, after, &AlertChanges::default()).await
}

/// The same with alerts, which are saved in the same step.
pub async fn end_with(
    ctx: &Ctx,
    before: &Copy,
    after: &Copy,
    alerts: &AlertChanges,
) -> Result<Copy, StoreError> {
    let mut tries = Tries::default();
    loop {
        match end_once(ctx, before, after, alerts).await {
            Err(error) if tries.go_on(ctx, &error).await => {}
            result => return result,
        }
    }
}

async fn end_once(
    ctx: &Ctx,
    before: &Copy,
    after: &Copy,
    alerts: &AlertChanges,
) -> Result<Copy, StoreError> {
    let saved = find(ctx, &before.id).await?;
    if saved != *before {
        return Ok(saved);
    }
    let book = ctx.store.book(&ctx.user, &before.setup_id).await?;
    let ended = book
        .filter(|book| is_waiting(book, before))
        .map(|book| on_copy_ended(&book, &before.id));
    let change = CopyChange {
        book: ended.as_ref(),
        alerts: Some(alerts),
        ..CopyChange::new(before, after)
    };
    let save = ctx.store.save_change(&ctx.lease, &ctx.user, &change);
    save.await?;
    Ok(after.clone())
}

/// Ends an entry that was not placed. When that cannot be saved, it stays as it
/// was.
pub async fn skip(ctx: &Ctx, copy: &Copy, reason: SkipReason) -> Copy {
    let skipped = Copy {
        state: CopyState::Skipped,
        reason: Some(reason),
        ..copy.clone()
    };
    end_or_log(ctx, copy, &skipped).await
}

pub async fn end_or_log(ctx: &Ctx, before: &Copy, after: &Copy) -> Copy {
    end(ctx, before, after).await.unwrap_or_else(|error| {
        tracing::error!(copy = before.id, %error, "the end of an entry was not saved");
        before.clone()
    })
}
