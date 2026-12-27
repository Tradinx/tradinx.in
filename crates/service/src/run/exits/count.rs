//! Counting what exits have filled.

use rust_decimal::Decimal;
use tradinx_core::{
    is_in_doubt, on_average_changed, on_copy_filled, units_over, AccountId, Book, Copy, CopyKind,
    CopyState, Setup,
};

use super::super::entries::count::book_of;
use super::super::entries::save::{find, Tries};
use super::super::Ctx;
use super::after_all::filled_after_all;
use super::finish::with_next;
use super::progress::{is_of, progress, updated, Progress};
use super::run::start_exit;
use super::texts;
use super::told::{when_known, Left};
use crate::alerts::Alert;
use crate::india;
use crate::store::{CopyChange, StoreError};

/// Counts what is known of the orders of an exit. The same again changes
/// nothing. Gives the copy as it is saved then.
pub async fn count_exit(ctx: &Ctx, copy_id: &str) -> Result<Copy, StoreError> {
    count_with(ctx, copy_id, Copy::clone).await
}

/// The same with a change of the copy, for example orders that were found. What
/// they have filled is saved in the same step: when only the orders were saved,
/// they would look like some that are counted.
pub async fn count_with(
    ctx: &Ctx,
    copy_id: &str,
    change: impl Fn(&Copy) -> Copy,
) -> Result<Copy, StoreError> {
    let mut tries = Tries::default();
    loop {
        match count_once(ctx, copy_id, &change).await {
            Err(error) if tries.go_on(ctx, &error).await => {}
            result => return result,
        }
    }
}

async fn count_once(
    ctx: &Ctx,
    copy_id: &str,
    change: impl Fn(&Copy) -> Copy,
) -> Result<Copy, StoreError> {
    let before = find(ctx, copy_id).await?;
    let changed = change(&before);
    let progress = progress(&changed, &ctx.known.orders(&before.follower));
    let stand_in = stand_in(ctx, &before, &progress).await?;
    let after = updated(&changed, &progress, progress.average_price(stand_in));
    match after == before {
        true => Ok(before),
        false => save_known(ctx, &before, after).await,
    }
}

/// What has become known of an exit, and what that changes.
struct News {
    copy: Copy,
    /// None when it stays as it is.
    book: Option<Book>,
    next: Option<Copy>,
    left: Option<Left>,
    /// Units that it closed and that were not held any more.
    over: i64,
}

/// Saves what has become known of an exit in one step with the book and the
/// alerts. Once it is clear how a lost one ended, the exit for what is owed by
/// then is saved with it and started.
pub async fn save_known(ctx: &Ctx, before: &Copy, after: Copy) -> Result<Copy, StoreError> {
    let setup = ctx.store.setup(&ctx.user, &before.setup_id).await?;
    let book = book_of(ctx, before).await?;
    let is_of_this_book = ctx.store.is_of_current_book(&ctx.user, before).await?;
    let news = news(ctx, before, after, (&book, is_of_this_book), setup.as_ref());
    let told = left_behind(before, &news.copy, is_of_this_book);
    let told = told.or_else(|| too_much(ctx, before, &news));
    let alerts = when_known(before, &news.copy, news.left.as_ref(), told);
    let change = CopyChange {
        book: news.book.as_ref(),
        setup: setup.as_ref().filter(|_| news.next.is_some()),
        exit: news.next.as_ref(),
        alerts: Some(&alerts),
        ..CopyChange::new(before, &news.copy)
    };
    ctx.store
        .save_change(&ctx.lease, &ctx.user, &change)
        .await?;
    alerts.raised.iter().for_each(|alert| ctx.tell(alert));
    if let Some(next) = &news.next {
        start_exit(ctx, next);
    }
    Ok(news.copy)
}

/// What the user is told when it is clear that a lost exit has not closed all,
/// and the setup was turned on again since: the new book does not know the rest.
fn left_behind(before: &Copy, after: &Copy, is_of_this_book: bool) -> Option<Alert> {
    let is_settled = before.state == CopyState::Unknown && after.state != CopyState::Unknown;
    let rest = after.units - after.filled_units;
    let is_behind = is_settled && !is_of_this_book && rest > 0;
    is_behind.then(|| texts::left_behind(after, Some(rest)))
}

/// What the user is told when units were closed that should not have been.
fn too_much(ctx: &Ctx, before: &Copy, news: &News) -> Option<Alert> {
    let is_more = news.copy.filled_units > before.filled_units;
    let after_all = is_more.then(|| filled_after_all(ctx, before, &news.copy));
    match (after_all.unwrap_or(0), news.over) {
        (0, 0) => None,
        (0, over) => Some(texts::exited_too_much(&news.copy, over)),
        (units, over) => Some(texts::filled_after_all(&news.copy, units, over)),
    }
}

fn news(
    ctx: &Ctx,
    before: &Copy,
    after: Copy,
    (book, is_of_this_book): (&Book, bool),
    setup: Option<&Setup>,
) -> News {
    let was_unknown = before.state == CopyState::Unknown;
    // Without units in doubt it was written off, and they left the book then.
    let is_counted = is_of_this_book
        && !before.is_written_off
        && (!was_unknown || is_in_doubt(book, &before.id));
    let copy = Copy {
        is_written_off: before.is_written_off || was_unknown && !is_counted,
        ..after
    };
    if !is_counted {
        return News {
            copy,
            book: None,
            next: None,
            left: None,
            over: 0,
        };
    }
    let counted = counted(ctx, before, &copy, book);
    let is_settled = was_unknown && copy.state != CopyState::Unknown;
    let (new, next) = match is_settled {
        true => {
            let (book, next) = with_next(ctx, &copy, counted.as_ref().unwrap_or(book), setup);
            (Some(book), next)
        }
        false => (counted, None),
    };
    News {
        left: Some(Left::of(new.as_ref().unwrap_or(book), &copy, setup)),
        over: units_over(book, before, copy.filled_units),
        copy,
        book: new,
        next,
    }
}

/// Without a price, units count as closed at what they had cost. So neither a
/// profit nor a loss is booked until the broker says the price.
async fn stand_in(ctx: &Ctx, copy: &Copy, progress: &Progress) -> Result<Decimal, StoreError> {
    if progress.unpriced_units == 0 {
        return Ok(Decimal::ZERO);
    }
    let book = book_of(ctx, copy).await?;
    let held = book.held_by(&copy.follower, &copy.key);
    Ok(held.map_or(Decimal::ZERO, |held| held.average_price))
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
    let found = ctx.store.copies_by_order(&ctx.user, account, &names);
    let is_meant = |copy: &Copy| {
        matches!(copy.kind, CopyKind::Exit { .. }) && orders.iter().any(|row| is_of(copy, row))
    };
    for copy in found.await?.iter().filter(|copy| is_meant(copy)) {
        count_exit(ctx, &copy.id).await?;
    }
    Ok(())
}
