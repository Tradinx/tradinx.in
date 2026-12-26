//! Counting: from the orders that are known to the saved copy and the book.

use tradinx_core::{Book, Copy, CopyKind};

use super::super::{Ctx, NoticeKind};
use super::answer::Answer;
use super::counted::{updated, why_unfilled, Change, Situation};
use super::matching::match_entry;
use super::save::{find, is_waiting, Tries};
use crate::store::StoreError;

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

/// The copy is read before the book: when somebody ends the entry in between,
/// the copy is no longer the saved one and nothing is written.
async fn count_once(ctx: &Ctx, copy_id: &str, answer: Option<&Answer>) -> Result<Copy, StoreError> {
    let before = find(ctx, copy_id).await?;
    if !matches!(before.kind, CopyKind::Entry { .. }) {
        return Ok(before);
    }
    let answered = answer.map_or_else(|| before.clone(), |answer| answer.on(&before));
    let setup = ctx.store.setup(&ctx.user, &before.setup_id).await?;
    let now = ctx.clock.now();
    let after = match match_entry(&answered, &ctx.known.orders(&before.follower)) {
        Some(progress) => {
            let why = why_unfilled(&before, setup.as_ref(), now);
            updated(&answered, &progress, why)
        }
        None => answered,
    };
    if after == before {
        return Ok(before);
    }
    let book = book_of(ctx, &before).await?;
    let open = ctx.store.open_copies(&ctx.user).await?;
    let instrument = &before.key.instrument;
    let situation = Situation {
        copy: &before,
        book: &book,
        setup: setup.as_ref(),
        open: &open,
        multiplier: ctx.known.multiplier(&before.follower, instrument),
        now,
    };
    let change = situation.change(after);
    save(ctx, &situation, &change).await?;
    if change.is_left_open {
        ctx.tell(&change.copy, NoticeKind::LateFillNotExited);
    }
    Ok(change.copy)
}

async fn book_of(ctx: &Ctx, copy: &Copy) -> Result<Book, StoreError> {
    let book = ctx.store.book(&ctx.user, &copy.setup_id).await?;
    book.ok_or(StoreError::NotFound)
}

async fn save(ctx: &Ctx, read: &Situation<'_>, change: &Change) -> Result<(), StoreError> {
    let (store, lease, user) = (&ctx.store, &ctx.lease, &ctx.user);
    let copies = (read.copy, &change.copy);
    let is_late = !is_waiting(read.book, read.copy);
    match (&change.book, read.setup) {
        // The exit depends on the setup, so it must not change meanwhile.
        (Some(book), Some(setup)) if is_late => {
            let exit = change.exit.as_ref();
            let save = store.save_late_fill(lease, user, setup, copies, book, exit);
            save.await
        }
        (book, _) => {
            let save = store.save_copy(lease, user, copies.0, copies.1, book.as_ref());
            save.await
        }
    }
}
