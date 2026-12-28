//! Orders that can still fill after the account was seen without the units of
//! their exit.
//!
//! An order explains an empty account only when it can have filled before that.
//! One that is seen open afterwards has not, apart from what it had filled by
//! then. What it fills from then on closes units that came later.
//!
//! The same is done for the orders of an exit that was settled as never placed:
//! its units may have been exited again.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use tradinx_cirrus::OrderData;
use tradinx_core::{AccountId, Book, Copy, CopyKind, CopyState, StillOpen};

use super::super::entries::count::book_of;
use super::super::entries::follow::{cancel_wait, read_when_due};
use super::super::entries::matching::{filled_of, is_over, newest_rows};
use super::super::Ctx;
use super::count::count_exit;
use super::progress::{is_counted, is_of, is_same_order, names_of};
use super::texts;
use super::watch::cancel_all;
use crate::alerts::{AlertChanges, AlertKind, Solved};
use crate::india;
use crate::open::{copied_against, own_units, too_much, TooMany};
use crate::store::StoreError;

/// True for an exit that is over for all others, while an order of it may still
/// be open or show up.
pub fn is_looked_after(copy: &Copy) -> bool {
    copy.is_written_off || copy.never_placed > 0
}

/// True when the copy has all that is known of its orders.
pub fn is_up_to_date(copy: &Copy, orders: &[OrderData], now: DateTime<Utc>) -> bool {
    let has_open = || still_open(copy, orders, now) == copy.still_open;
    is_counted(copy, orders) && (!is_looked_after(copy) || has_open())
}

/// The orders that can still fill or could when they were seen first, as they
/// are now. One that has no ID yet can fill as well. One of which nothing is
/// heard stays as it was, until its day is over in India.
pub fn still_open(copy: &Copy, orders: &[OrderData], now: DateTime<Utc>) -> Vec<StillOpen> {
    let open = last_heard(copy, orders);
    match is_of_an_earlier_day(copy, now) {
        true => over(&open),
        false => open,
    }
}

fn over(orders: &[StillOpen]) -> Vec<StillOpen> {
    let over = orders.iter().map(|order| StillOpen {
        open_units: 0,
        ..order.clone()
    });
    over.collect()
}

/// The orders as they were when the day ended, when they counted as open until
/// now. None when nothing was open, or when it is known how they ended.
pub fn unheard(before: &Copy, orders: &[OrderData], now: DateTime<Utc>) -> Option<Vec<StillOpen>> {
    let is_due = units_open(before) > 0 && is_of_an_earlier_day(before, now);
    let last = is_due.then(|| last_heard(before, orders))?;
    last.iter()
        .any(|order| order.open_units > 0)
        .then_some(last)
}

/// The book of an exit as it is saved now.
pub struct BookNow {
    pub book: Book,
    /// False when it began after the exit.
    pub is_current: bool,
    /// False once the setup is deleted. The book can still get units after that,
    /// and no exit follows for them.
    pub has_setup: bool,
}

impl BookNow {
    pub async fn read(ctx: &Ctx, copy: &Copy) -> Result<BookNow, StoreError> {
        let (store, user) = (&ctx.store, &ctx.user);
        Ok(BookNow {
            is_current: store.is_of_current_book(user, copy).await?,
            book: book_of(ctx, copy).await?,
            has_setup: store.is_there(user, &copy.setup_id).await?,
        })
    }
}

/// The day of these orders is over, and nobody has heard how they ended. They
/// may have closed what `book` holds, which stays as it is. What is known to
/// have closed too much still counts as held when the exit is of an earlier book.
pub fn ended_unheard(before: &Copy, now: &BookNow) -> (Copy, AlertChanges) {
    let after = Copy {
        still_open: over(&before.still_open),
        ..before.clone()
    };
    let held = copied_against(&now.book, &before.follower, &before.key, before.side);
    let units = units_open(before).min(held);
    let alerts = told(before, &after);
    // The units are saved nowhere: when the order is heard of after all, it says
    // how many they were.
    let too_many = TooMany {
        certain: before.closed_too_many,
        maybe: maybe_too_many(before, units, held),
        are_uncounted: !now.is_current,
        has_setup: now.has_setup,
    };
    let maybe = (units > 0).then(|| too_much(&after, too_many));
    let raised = alerts.raised.into_iter().chain(maybe).collect();
    (after, AlertChanges { raised, ..alerts })
}

/// Units that `before` may have closed too much, with `new` ones. The same held
/// units can be meant each time, so all together are no more than are `held`.
/// What was told before stays.
pub fn maybe_too_many(before: &Copy, new: i64, held: i64) -> i64 {
    let told = before.maybe_too_many;
    (told + new).min(held.max(told))
}

fn last_heard(copy: &Copy, orders: &[OrderData]) -> Vec<StillOpen> {
    let own = orders.iter().filter(|row| is_of(copy, row));
    let rows = newest_rows(own);
    let wholes = rows.iter().fold(BTreeMap::new(), |mut wholes, row| {
        let tag = row.split_from.as_ref().map(|from| &from.order_tag);
        let parts: &mut Vec<&OrderData> = wholes.entry(tag.unwrap_or(&row.order_tag)).or_default();
        parts.push(row);
        wholes
    });
    let is_new = |tag: &str| copy.still_open.iter().all(|saved| saved.order_tag != tag);
    let new = wholes.iter().filter(|(tag, parts)| {
        is_new(tag.as_str()) && parts.iter().any(|row| !row.state.is_final())
    });
    let new = new.map(|(tag, parts)| as_now(tag, 0, parts));
    let saved = copy.still_open.iter().map(|saved| {
        let parts = wholes.get(&saved.order_tag);
        parts.map_or_else(
            || saved.clone(),
            |parts| as_now(&saved.order_tag, saved.filled_units, parts),
        )
    });
    saved.chain(new).collect()
}

/// No order lives longer than its day. An exit can be sent on a later day than
/// it was given.
pub fn is_of_an_earlier_day(copy: &Copy, now: DateTime<Utc>) -> bool {
    let last = copy.tries.last();
    last.map_or(copy.created_at, |last| last.sent_at) < india::midnight(now)
}

/// The parts of a split order arrive one by one, so those that are missing count
/// as open.
fn as_now(tag: &str, filled_before: i64, parts: &[&OrderData]) -> StillOpen {
    let whole = |row: &OrderData| row.split_from.as_ref().map(|from| from.quantity);
    let there: i64 = parts.iter().map(|row| row.quantity).sum();
    let units = parts.iter().filter_map(|row| whole(row)).max();
    let over = parts.iter().filter(|row| is_over(row));
    let ended: i64 = over.map(|row| row.quantity - filled_of(row)).sum();
    let filled: i64 = parts.iter().map(|row| filled_of(row)).sum();
    StillOpen {
        order_tag: tag.to_string(),
        filled_units: filled.max(filled_before),
        open_units: (units.unwrap_or(there).max(there) - ended - filled).max(0),
    }
}

/// Units that the orders of `before` have filled since they were seen open and
/// its units were gone.
pub fn filled_since(before: &Copy, after: &Copy) -> i64 {
    if !before.is_written_off {
        return 0;
    }
    let filled = |saved: &StillOpen| {
        let mut now = after.still_open.iter();
        let now = now.find(|now| now.order_tag == saved.order_tag);
        now.map_or(0, |now| now.filled_units - saved.filled_units)
    };
    before.still_open.iter().map(filled).sum()
}

/// What the open orders of a written off exit have filled closes other units
/// than the rest, so each is saved on its own. Nothing when nothing changed.
pub fn in_steps(before: &Copy, after: Copy) -> Vec<Copy> {
    let new = filled_since(before, &after);
    let explained = after.filled_units - before.filled_units - new;
    if after == *before {
        return Vec::new();
    }
    if new <= 0 || explained <= 0 {
        return vec![after];
    }
    let first = Copy {
        state: before.state,
        filled_units: before.filled_units + explained,
        still_open: before.still_open.clone(),
        ..after.clone()
    };
    vec![first, after]
}

/// True when nobody knows whether the last try of a written off exit has placed
/// an order, so one may rest at the broker unseen.
pub fn is_unseen(copy: &Copy) -> bool {
    let is_asked = copy.tries.last().is_some_and(|last| !last.is_answered);
    copy.is_written_off && copy.state == CopyState::Unknown && is_asked
}

pub fn units_open(copy: &Copy) -> i64 {
    copy.still_open.iter().map(|order| order.open_units).sum()
}

/// The other exits of the position whose order can still fill, each as it is and
/// as one that is written off: an order that is open now, and one that nobody
/// has seen. Read the order book before. Those that are written off already know
/// their orders.
pub async fn others_that_can_fill(ctx: &Ctx, exit: &Copy, is_write_off: bool) -> Others {
    let open = others_open(ctx, exit).await?;
    // An exit of an earlier book speaks only for its own units.
    let unseen = match is_write_off {
        true => others_unseen(ctx, exit).await?,
        false => Vec::new(),
    };
    let is_new = |(copy, _): &(Copy, Copy)| open.iter().all(|(other, _)| other.id != copy.id);
    let unseen: Vec<(Copy, Copy)> = unseen.into_iter().filter(is_new).collect();
    Ok(open.into_iter().chain(unseen).collect())
}

async fn others_unseen(ctx: &Ctx, exit: &Copy) -> Others {
    let (store, now) = (&ctx.store, ctx.clock.now());
    let watched = store.all_watched_copies(&ctx.user, &exit.follower, now);
    let others = watched.await?.into_iter();
    let others = others.filter(|copy| is_other_of(copy, exit));
    let marked = others.map(|copy| {
        let after = written_off(&copy, copy.still_open.clone());
        (copy, after)
    });
    let unseen = marked.filter(|(_, after)| is_unseen(after)).collect();
    with_own_units(ctx, unseen).await
}

/// True for another exit of the same units.
fn is_other_of(copy: &Copy, exit: &Copy) -> bool {
    matches!(copy.kind, CopyKind::Exit { .. })
        && copy.id != exit.id
        && copy.setup_id == exit.setup_id
        && copy.follower == exit.follower
        && copy.key == exit.key
        && !copy.is_written_off
}

async fn others_open(ctx: &Ctx, exit: &Copy) -> Others {
    let (orders, now) = (ctx.known.orders(&exit.follower), ctx.clock.now());
    let like = orders.iter().filter(|row| is_same_order(exit, row));
    let names: Vec<&str> = like.flat_map(names_of).collect();
    let store = &ctx.store;
    let found = store.copies_by_order(&ctx.user, &exit.follower, &names);
    let is_other = |copy: &Copy| {
        let is_running = matches!(copy.state, CopyState::Pending | CopyState::Sent);
        matches!(copy.kind, CopyKind::Exit { .. })
            && copy.id != exit.id
            && copy.setup_id == exit.setup_id
            && !copy.is_written_off
            && !is_running
    };
    let others = found.await?.into_iter().filter(is_other);
    let marked = others.map(|copy| {
        let after = written_off(&copy, still_open(&copy, &orders, now));
        (copy, after)
    });
    let open = marked.filter(|(_, after)| units_open(after) > 0).collect();
    with_own_units(ctx, open).await
}

/// The units of an exit of an earlier book are in no book, so it says itself
/// that they are gone. Those of the book of now leave the book with the exit
/// that has found the account empty.
async fn with_own_units(ctx: &Ctx, marked: Vec<(Copy, Copy)>) -> Others {
    let mut others = Vec::new();
    for (before, after) in marked {
        let is_of_this_book = ctx.store.is_of_current_book(&ctx.user, &before).await?;
        let found_gone = match is_of_this_book {
            true => after.found_gone,
            false => own_units(&before),
        };
        let after = Copy {
            found_gone,
            ..after
        };
        others.push((before, after));
    }
    Ok(others)
}

type Others = Result<Vec<(Copy, Copy)>, StoreError>;

fn written_off(copy: &Copy, still_open: Vec<StillOpen>) -> Copy {
    Copy {
        is_written_off: true,
        still_open,
        ..copy.clone()
    }
}

/// What the user is told while such an order can fill, or may be there. No save
/// of a book ends it, because it is not about units that are copied.
pub fn told(before: &Copy, after: &Copy) -> AlertChanges {
    let (was, is) = (units_open(before), units_open(after));
    let can_fill = |copy: &Copy| units_open(copy) > 0 || is_unseen(copy);
    let is_new = is != was || is_unseen(before) != is_unseen(after);
    let over = Solved {
        kinds: vec![AlertKind::UnknownResult],
        account: Some(after.follower.clone()),
        key: Some(after.key.clone()),
        setup_id: Some(after.setup_id.clone()),
        copy_id: Some(after.id.clone()),
    };
    AlertChanges {
        solved: (can_fill(before) && !can_fill(after))
            .then_some(over)
            .into_iter()
            .collect(),
        raised: (can_fill(after) && is_new)
            .then(|| match is {
                0 => texts::unseen(after),
                _ if after.is_written_off => texts::still_open(after, is),
                _ => texts::open_after_all(after, is),
            })
            .into_iter()
            .collect(),
    }
}

/// Counts the orders of the exits of one account that are written off or were
/// settled as never placed, and cancels those that can still fill, as often as
/// those of an entry. While the feed is not ready the order book is read for them,
/// also for those that nobody has seen yet. Those of an earlier day are
/// over. When nobody heard how one ended, the user is told what it may have done.
pub async fn follow_still_open(
    ctx: &Ctx,
    account: &AccountId,
    is_feed_ready: bool,
) -> Result<(), StoreError> {
    let now = ctx.clock.now();
    let exits = ctx
        .store
        .exits_with_old_orders(&ctx.user, account, now)
        .await?;
    let can_show_up = |exit: &Copy| units_open(exit) > 0 || exit.never_placed > 0;
    if !is_feed_ready && exits.iter().any(can_show_up) {
        read_when_due(ctx, account).await;
    }
    let orders = ctx.known.orders(account);
    let is_quiet =
        |exit: &&Copy| units_open(exit) == 0 && still_open(exit, &orders, now) == exit.still_open;
    for exit in exits.iter().filter(|exit| !is_quiet(exit)) {
        let counted = match count_exit(ctx, &exit.id).await {
            Ok(counted) => counted,
            Err(error) => {
                // The orders of the others can still fill.
                tracing::error!(copy = exit.id, %error, "an open order of an exit was not counted");
                continue;
            }
        };
        if units_open(&counted.copy) > 0 && !counted.progress.open.is_empty() {
            cancel_all(ctx, &counted.copy, &counted.progress, cancel_wait(ctx)).await;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;
    use tradinx_core::ExitTry;

    use super::super::samples::exit;
    use super::*;
    use crate::samples::held;

    fn with(filled_units: i64, (filled, open_units): (i64, i64)) -> Copy {
        let order = StillOpen {
            order_tag: "T1".into(),
            filled_units: filled,
            open_units,
        };
        Copy {
            state: CopyState::Unknown,
            is_written_off: true,
            filled_units,
            still_open: vec![order],
            ..exit()
        }
    }

    /// Of 100 units that are new to the exit, its open order has filled 40.
    #[test]
    fn what_an_open_order_has_filled_is_saved_apart_from_the_rest() {
        let (before, after) = (with(10, (10, 65)), with(110, (50, 25)));

        let steps = in_steps(&before, after.clone());

        assert_eq!(steps, [with(70, (10, 65)), after]);
        assert_eq!(filled_since(&before, &steps[0]), 0);
        assert_eq!(filled_since(&steps[0], &steps[1]), 40);
    }

    #[test]
    fn what_may_have_been_too_much_is_no_more_than_is_held() {
        let told = |units| Copy {
            maybe_too_many: units,
            ..exit()
        };
        assert_eq!(maybe_too_many(&told(0), 75, 100), 75);
        assert_eq!(maybe_too_many(&told(75), 75, 100), 100);
        // Some were exited since, and that they may be wrong stays told.
        assert_eq!(maybe_too_many(&told(75), 25, 50), 75);
    }

    #[test]
    fn units_of_one_kind_are_saved_in_one_step() {
        let before = with(10, (10, 65));
        for after in [with(50, (50, 25)), with(50, (10, 65))] {
            assert_eq!(in_steps(&before, after.clone()), [after]);
        }
        assert!(in_steps(&before, before.clone()).is_empty());
    }

    #[test]
    fn only_another_exit_of_the_same_position_and_setup_is_written_off_too() {
        let exit = exit();
        let other = Copy {
            id: "other".into(),
            ..exit.clone()
        };
        let mut key = other.key.clone();
        key.instrument.0 = "I9".into();
        let not_meant = [
            exit.clone(),
            Copy {
                key,
                ..other.clone()
            },
            Copy {
                setup_id: "S9".into(),
                ..other.clone()
            },
            Copy {
                follower: AccountId("F9".into()),
                ..other.clone()
            },
            Copy {
                kind: CopyKind::Entry { limit: None },
                ..other.clone()
            },
            Copy {
                is_written_off: true,
                ..other.clone()
            },
        ];
        assert!(is_other_of(&other, &exit));
        for copy in not_meant {
            assert!(!is_other_of(&copy, &exit), "{copy:?}");
        }
    }

    /// The order can have closed them as well as the others.
    #[test]
    fn units_that_go_only_by_hand_count_when_a_day_ends_unheard() {
        let row = |units| held("F", "I1", units);
        let book = Book {
            held: vec![row(20)],
            by_hand: vec![row(30)],
            ..Book::begin("S1", &[], &[])
        };
        let answered = ExitTry {
            is_answered: true,
            ..ExitTry::default()
        };
        let exit = Copy {
            tries: vec![answered],
            ..with(10, (10, 65))
        };
        let now = BookNow {
            book,
            is_current: true,
            has_setup: true,
        };
        let (after, alerts) = ended_unheard(&exit, &now);
        let maybe = TooMany {
            certain: 0,
            maybe: 50,
            are_uncounted: false,
            has_setup: true,
        };
        assert_eq!(units_open(&after), 0);
        assert_eq!(alerts.raised, [too_much(&after, maybe)]);
    }

    /// It was sent at 23:59:59 in India.
    #[test]
    fn an_open_order_is_over_at_midnight_in_india() {
        let last: DateTime<Utc> = "2027-01-15T18:29:59Z".parse().unwrap();
        let open = |copy: &Copy, now| still_open(copy, &[], now)[0].open_units;
        let given = with(10, (10, 65));
        let sent = Copy {
            tries: vec![ExitTry {
                sent_at: last,
                ..ExitTry::default()
            }],
            // It was given the day before.
            created_at: last - TimeDelta::days(1),
            ..given.clone()
        };
        let midnight = last + TimeDelta::seconds(1);
        assert_eq!((open(&sent, last), open(&sent, midnight)), (65, 0));
        let never_sent = Copy {
            tries: Vec::new(),
            created_at: last,
            ..given
        };
        let all = [last, midnight].map(|now| open(&never_sent, now));
        assert_eq!(all, [65, 0]);
        let of_the_new_day = Copy {
            created_at: midnight,
            ..never_sent
        };
        assert_eq!(open(&of_the_new_day, midnight), 65);
    }
}
