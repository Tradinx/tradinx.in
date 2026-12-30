//! Counting what exits have filled.

use rust_decimal::Decimal;
use tradinx_cirrus::OrderData;
use tradinx_core::{
    is_over, on_average_changed, on_copy_filled, units_too_many, AccountId, Book, Copy, CopyKind,
    CopyState, Held, Setup,
};

use super::super::entries::count::{book_of, count as count_entry};
use super::super::entries::save::{find, Tries};
use super::super::Ctx;
use super::after_all::search_settled;
use super::finish::{id_after, next_id, with_next};
use super::progress::{is_of, is_same_order, names_of, progress, updated, Progress};
use super::resting::{is_freed, others_with_old_orders};
use super::run::start_exit;
use super::still_open::{
    ended_unheard, filled_since, in_steps, is_looked_after, is_up_to_date, maybe_too_many,
    still_open, told, unheard, BookNow,
};
use super::told::over;
use crate::alerts::{Alert, AlertChanges, AlertKind, Cause, SavedAlert};
use crate::india;
use crate::open::{copied_against, due_behind, late, too_much, Late, TooMany};
use crate::store::{CopyChange, StoreError};

/// An exit as it is saved, with what is known of its orders. Both come from the
/// same look at them, so the copy has all that has filled in `progress`.
/// Whoever decides something about an exit must not look a second time: what
/// arrived since then is not counted yet, and would be sold again.
pub struct Counted {
    pub copy: Copy,
    pub progress: Progress,
}

/// Counts what is known of the orders of an exit. The same again changes
/// nothing.
pub async fn count_exit(ctx: &Ctx, copy_id: &str) -> Result<Counted, StoreError> {
    count_with(ctx, copy_id, Copy::clone).await
}

/// The same with a change of the copy, for example orders that were found. What
/// they have filled is saved in the same step: when only the orders were saved,
/// they would look like some that are counted.
pub async fn count_with(
    ctx: &Ctx,
    copy_id: &str,
    change: impl Fn(&Copy) -> Copy,
) -> Result<Counted, StoreError> {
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
) -> Result<Counted, StoreError> {
    let before = find(ctx, copy_id).await?;
    let changed = change(&before);
    let orders = ctx.known.orders(&before.follower);
    let progress = progress(&changed, &orders);
    let stand_in = stand_in(ctx, &before, &progress).await?;
    let after = updated(&changed, &progress, progress.average_price(stand_in));
    let now = ctx.clock.now();
    let unheard = unheard(&before, &orders, now).filter(|_| is_looked_after(&before));
    let is_unheard = unheard.is_some();
    let after = match is_looked_after(&before) {
        true => Copy {
            still_open: unheard.unwrap_or_else(|| still_open(&after, &orders, now)),
            ..after
        },
        false => after,
    };
    let mut copy = before;
    for after in in_steps(&copy, after) {
        copy = save_known(ctx, &copy, after).await?;
    }
    if is_unheard {
        copy = end_unheard(ctx, &copy).await?;
    }
    Ok(Counted { copy, progress })
}

/// All that is known of its orders is counted, and their day is over.
async fn end_unheard(ctx: &Ctx, copy: &Copy) -> Result<Copy, StoreError> {
    let (after, alerts) = ended_unheard(copy, &BookNow::read(ctx, copy).await?);
    let change = CopyChange {
        alerts: Some(&alerts),
        ..CopyChange::new(copy, &after)
    };
    ctx.save(&change).await?;
    alerts.raised.iter().for_each(|alert| ctx.tell(alert));
    Ok(after)
}

/// What has become known of an exit, and what that changes.
struct News {
    copy: Copy,
    /// None when it stays as it is.
    book: Option<Book>,
    next: Option<Copy>,
    alerts: AlertChanges,
    /// See `CopyChange`.
    others: Vec<(Copy, Copy)>,
    beyond: i64,
    unclear: i64,
}

/// Saves what has become known of an exit in one step with the book and the
/// alerts. Once it is clear how a lost one ended, the exit for what is owed by
/// then is saved with it and started.
pub async fn save_known(ctx: &Ctx, before: &Copy, after: Copy) -> Result<Copy, StoreError> {
    let setup = ctx.setup(&before.setup_id).await?;
    let is_of_this_book = ctx.store.is_of_current_book(&ctx.user, before).await?;
    if before.is_written_off || !is_of_this_book {
        count_entries(ctx, before).await?;
    }
    let book = book_of(ctx, before).await?;
    // Only a price that is corrected changes the book after that.
    let is_new = after.filled_units > before.filled_units || is_settled(before, &after);
    let is_explained = before.is_written_off && is_new && filled_since(before, &after) == 0;
    let open = told(before, &after);
    let news = match is_of_this_book && !is_explained {
        true => news(ctx, before, after, &book, setup.as_ref()),
        false => without_book(ctx, before, after, (&book, is_of_this_book)).await?,
    };
    let alerts = AlertChanges {
        solved: open.solved.into_iter().chain(news.alerts.solved).collect(),
        raised: open.raised.into_iter().chain(news.alerts.raised).collect(),
    };
    let change = CopyChange {
        book: news.book.as_ref(),
        setup: setup.as_ref().filter(|_| news.next.is_some()),
        exit: news.next.as_ref(),
        alerts: Some(&alerts),
        cause: Some(&Cause::Late(0)),
        others: &news.others,
        beyond: news.beyond,
        unclear: news.unclear,
        ..CopyChange::new(before, &news.copy)
    };
    ctx.save(&change).await?;
    alerts.raised.iter().for_each(|alert| ctx.tell(alert));
    if let Some(next) = &news.next {
        start_exit(ctx, next);
    }
    Ok(news.copy)
}

/// Counts what is known of the entries for the position of this exit. One look
/// at the order book can show their fills and that of an old order, and what the
/// old one may have closed must be in the book by then.
async fn count_entries(ctx: &Ctx, exit: &Copy) -> Result<(), StoreError> {
    let book = book_of(ctx, exit).await?;
    let waiting = book.waiting.iter();
    let own = waiting.filter(|row| row.account == exit.follower && row.key == exit.key);
    for entry in own {
        count_entry(ctx, &entry.copy_id, None).await?;
    }
    Ok(())
}

fn is_settled(before: &Copy, after: &Copy) -> bool {
    before.state == CopyState::Unknown && after.state != CopyState::Unknown
}

/// Of an exit whose units no book has. What it has filled is taken from the
/// exits that had those units since. `book` is the one of now.
async fn without_book(
    ctx: &Ctx,
    before: &Copy,
    after: Copy,
    (book, is_of_this_book): (&Book, bool),
) -> Result<News, StoreError> {
    let now = ctx.clock.now();
    let others = ctx.store.exits_without_book(&ctx.user, before, now).await?;
    let is_behind = !is_of_this_book && is_settled(before, &after);
    let after = Copy {
        is_left_behind: before.is_left_behind || is_behind,
        ..after
    };
    // No exit had what an order has filled since the units were gone.
    let new = filled_since(before, &after);
    let late = match new > 0 {
        true => Late {
            copy: after,
            others: Vec::new(),
            explained: 0,
            beyond: new,
        },
        false => late(before, after, &others),
    };
    let alerts = ctx.store.open_alerts(&ctx.user).await?;
    let is_told = |exit: &Copy| {
        let mut behind = alerts
            .iter()
            .filter(|row| row.alert.kind == AlertKind::LeftBehind);
        behind.any(|row| row.copy_ids.contains(&exit.id))
    };
    // It may have filled only now, and then it has closed what is held by now.
    let held = copied_against(book, &before.follower, &before.key, before.side);
    let unclear = (late.explained + late.not_told(before, is_told)).min(held);
    let named = late.beyond.min(named_behind(&alerts, before));
    Ok(News {
        copy: Copy {
            closed_too_many: before.closed_too_many + late.beyond,
            maybe_too_many: maybe_too_many(before, unclear, held),
            known_too_many: before.known_too_many + named,
            ..late.copy
        },
        book: None,
        next: None,
        alerts: AlertChanges::default(),
        others: late.others,
        beyond: late.beyond,
        unclear,
    })
}

/// How many units of an earlier book the open alerts name that this exit was for.
fn named_behind(alerts: &[SavedAlert], exit: &Copy) -> i64 {
    let parts = alerts.iter().flat_map(|row| &row.parts);
    let is_own = |part: &&Alert| part.setup_id.as_ref() == Some(&exit.setup_id);
    let own: Vec<Alert> = parts.filter(is_own).cloned().collect();
    due_behind(exit, &own)
}

fn news(ctx: &Ctx, before: &Copy, copy: Copy, book: &Book, setup: Option<&Setup>) -> News {
    let counted = counted(ctx, before, &copy, book);
    let id = match (is_settled(before, &copy), is_freed(before, &copy)) {
        (true, _) => Some(next_id(&copy)),
        (false, true) => Some(id_after(ctx, &copy, book)),
        (false, false) => None,
    };
    let (new, next) = match id {
        Some(id) => {
            // The book is saved also when it stays the same: an exit that ends
            // because it has waited for this order too long must notice.
            let book = counted.as_ref().unwrap_or(book);
            let (book, next) = with_next(ctx, &copy, book, (setup, id));
            (Some(book), next)
        }
        None => (counted, None),
    };
    // While it runs, its end tells.
    let is_open = matches!(copy.state, CopyState::Pending | CopyState::Sent);
    let left = new.as_ref().unwrap_or(book);
    let solved = match is_open {
        true => Vec::new(),
        false => over(&copy, left),
    };
    let too_many = match is_over(book, &copy.key.instrument) {
        // Nobody holds the contract any more, so none of them should have stayed.
        true => 0,
        false => units_too_many(book, before, copy.filled_units),
    };
    let (copy, raised) = with_too_many(before, copy, too_many, setup.is_some());
    News {
        alerts: AlertChanges { solved, raised },
        copy,
        book: new,
        next,
        others: Vec::new(),
        beyond: 0,
        unclear: 0,
    }
}

/// The book has counted these units.
fn with_too_many(before: &Copy, copy: Copy, too_many: i64, has_setup: bool) -> (Copy, Vec<Alert>) {
    let copy = Copy {
        closed_too_many: before.closed_too_many + too_many,
        known_too_many: before.known_too_many + too_many,
        ..copy
    };
    let all = TooMany {
        certain: copy.closed_too_many,
        maybe: copy.maybe_too_many,
        has_setup,
    };
    let raised = (too_many > 0).then(|| too_much(&copy, all));
    (copy, raised.into_iter().collect())
}

/// Without a price, units count as closed at what they had cost. So neither a
/// profit nor a loss is booked until the broker says the price.
async fn stand_in(ctx: &Ctx, copy: &Copy, progress: &Progress) -> Result<Decimal, StoreError> {
    if progress.unpriced_units == 0 {
        return Ok(Decimal::ZERO);
    }
    let book = book_of(ctx, copy).await?;
    Ok(cost_of(&book, copy))
}

/// What the units cost that this exit closes.
fn cost_of(book: &Book, copy: &Copy) -> Decimal {
    let is_it = |row: &&Held| row.account == copy.follower && row.key == copy.key;
    let held = book.held.iter().find(is_it);
    let by_hand = book.by_hand.iter().find(is_it);
    let first = match book.is_by_hand(&copy.id) {
        true => by_hand.or(held),
        false => held.filter(|row| row.units != 0).or(by_hand).or(held),
    };
    first.map_or(Decimal::ZERO, |row| row.average_price)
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
    let names = row.map_or_else(|| vec![tag], names_of);
    for copy in exits_of(ctx, account, &names, &orders).await? {
        count_exit(ctx, &copy.id).await?;
    }
    Ok(())
}

/// The other exits of the same setup and position, once all is counted that is
/// known of them. An order of one that ended can still fill, and the next exit
/// must not sell those units again. Those of which an order may still show up are
/// among them. One that shows up later is of none of them until this is called
/// again, so whoever sends also looks for new orders.
pub async fn others_counted(ctx: &Ctx, exit: &Copy) -> Result<Vec<Copy>, StoreError> {
    // Nobody has the orders of a settled exit until they are looked for.
    search_settled(ctx, &exit.follower).await?;
    let now = ctx.clock.now();
    let orders = ctx.known.orders(&exit.follower);
    let like = orders.iter().filter(|row| is_same_order(exit, row));
    let names: Vec<&str> = like.flat_map(names_of).collect();
    let found = exits_of(ctx, &exit.follower, &names, &orders).await?;
    let old = others_with_old_orders(ctx, exit).await?;
    let is_other = |copy: &Copy| {
        let is_old = old.iter().any(|old| old.id == copy.id);
        copy.id != exit.id && copy.setup_id == exit.setup_id && !is_old
    };
    let found: Vec<Copy> = found.into_iter().filter(is_other).collect();
    let mut others = Vec::new();
    for copy in old.into_iter().chain(found) {
        others.push(match is_up_to_date(&copy, &orders, now) {
            true => copy,
            false => count_exit(ctx, &copy.id).await?.copy,
        });
    }
    Ok(others)
}

/// The exits that one of `orders` with these names came from.
async fn exits_of(
    ctx: &Ctx,
    account: &AccountId,
    names: &[&str],
    orders: &[OrderData],
) -> Result<Vec<Copy>, StoreError> {
    let found = ctx.store.copies_by_order(&ctx.user, account, names).await?;
    let is_meant = |copy: &Copy| {
        matches!(copy.kind, CopyKind::Exit { .. }) && orders.iter().any(|row| is_of(copy, row))
    };
    Ok(found.into_iter().filter(is_meant).collect())
}

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;
    use tradinx_core::Exiting;

    use super::super::samples::exit;
    use super::*;
    use crate::samples::held;

    /// The account has units of both kinds, which had other prices.
    #[test]
    fn units_cost_what_was_paid_for_those_that_the_exit_closes() {
        let copy = exit();
        let row = |units, average_price| Held {
            average_price,
            ..held("F", "I1", units)
        };
        let by_hand = Exiting {
            copy_id: copy.id.clone(),
            account: copy.follower.clone(),
            key: copy.key.clone(),
            side: copy.side,
            is_flat: true,
            to_take: None,
            units: 0,
            lot: 0,
            is_by_hand: true,
        };
        let book = |units, exiting: &[Exiting]| Book {
            held: vec![row(units, dec!(90))],
            by_hand: vec![row(5, dec!(110))],
            exiting: exiting.to_vec(),
            ..Book::begin("S1", &[], &[])
        };
        assert_eq!(cost_of(&book(4, &[]), &copy), dec!(90));
        assert_eq!(cost_of(&book(4, &[by_hand]), &copy), dec!(110));
        // The rules have none left, so it closes the others.
        assert_eq!(cost_of(&book(0, &[]), &copy), dec!(110));
        let empty = Book::begin("S1", &[], &[]);
        assert_eq!(cost_of(&empty, &copy), Decimal::ZERO);
    }
}
