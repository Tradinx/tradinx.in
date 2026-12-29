//! A book goes on after a night as if nothing had been taken out of it.

use std::collections::BTreeSet;

use chrono::{Days, NaiveDate};
use tradinx_core::{day_of, prune, start_day, Book, Held, LeadProgress, PositionKey};

use crate::*;

const LONG_AGO: &str = "20270101-";
/// An order that is older can be forgotten.
const DAYS_REMEMBERED: u64 = 7;

/// The same updates as orders of that day.
fn dated(updates: Vec<(LeadOrder, Event)>, day: &str) -> Vec<(LeadOrder, Event)> {
    let dated = updates.into_iter().map(|(order, event)| {
        let id = order.order_id.map(|id| format!("{day}{id}"));
        let order = LeadOrder {
            order_id: id,
            ..order
        };
        (order, event)
    });
    dated.collect()
}

fn go_on(world: &mut World, (update, event): &(LeadOrder, Event)) -> Checked {
    world.turn(event)?;
    world.take(update)?;
    if event.is_repeated {
        world.take(update)?;
    }
    world.settle_after(event)?;
    world.fill_late()
}

pub fn is_old(id: &str, today: NaiveDate) -> bool {
    let day = NaiveDate::parse_from_str(&id[..8], "%Y%m%d").unwrap();
    day + Days::new(DAYS_REMEMBERED) < today
}

/// The book of the next morning, with all that was in it.
pub fn morning(book: &Book, today: NaiveDate) -> Book {
    start_day(book, &BTreeMap::new(), &BTreeMap::new(), today)
}

/// Every old order is over, also when nobody told its end.
pub fn without_old_orders(book: &Book, today: NaiveDate) -> Book {
    let orders = book.lead_orders.iter().map(|(id, progress)| {
        let progress = LeadProgress {
            is_done: progress.is_done || is_old(id, today),
            ..progress.clone()
        };
        (id.clone(), progress)
    });
    Book {
        lead_orders: orders.collect(),
        ..book.clone()
    }
}

/// Every order that something in the book still has units of.
fn used(book: &Book) -> BTreeSet<&str> {
    let layers = book.lead_layers.iter().map(|layer| &layer.order_id);
    let waiting = book.waiting.iter().map(|row| &row.lead_order_id);
    let shares = book.held.iter().flat_map(|row| &row.shares);
    let ids = layers.chain(waiting).chain(shares.map(|(id, _)| id));
    ids.map(String::as_str).collect()
}

/// A copy that is not finished compares how often fills were counted.
fn is_worked_on(book: &Book, row: &Held) -> bool {
    let is_own =
        |account: &AccountId, key: &PositionKey| row.account == *account && row.key == *key;
    let mut waiting = book.waiting.iter();
    let mut exiting = book.exiting.iter();
    let mut in_doubt = book.in_doubt.iter();
    waiting.any(|open| is_own(&open.account, &open.key))
        || exiting.any(|open| is_own(&open.account, &open.key))
        || in_doubt.any(|open| is_own(&open.account, &open.key))
}

/// What the night itself must leave: orders with units, and rows of open copies.
/// Later an entry of a forgotten order can still fill, and then only the fill
/// counts.
pub fn check_night(whole: &Book, pruned: &Book) -> Checked {
    let used = used(whole);
    let is_used = |id: &str| used.contains(id);
    for (id, _) in whole.lead_orders.iter().filter(|(id, _)| is_used(id)) {
        let mut kept = pruned.lead_orders.iter();
        prop_assert!(kept.any(|(kept, _)| kept == id), "forgot {}", id);
    }
    let planned = whole.planned.iter();
    for row in planned.filter(|row| is_used(&row.order_id)) {
        prop_assert!(pruned.planned.contains(row), "forgot {:?}", row);
    }
    for row in whole.held.iter().filter(|row| is_worked_on(whole, row)) {
        prop_assert!(pruned.held.contains(row), "forgot {:?}", row);
    }
    Ok(())
}

/// How often fills were counted begins again with a new row, and a row of no
/// units has no price.
fn uncounted(row: &Held) -> Held {
    let is_empty = row.units == 0;
    let price = |price| if is_empty { Decimal::ZERO } else { price };
    Held {
        fills: 0,
        average_price: price(row.average_price),
        day_base_price: price(row.day_base_price),
        ..row.clone()
    }
}

fn check_by_hand(whole: &Book, pruned: &Book, today: NaiveDate) -> Checked {
    for row in &whole.by_hand {
        let is_empty = row.units == 0 && row.day < today;
        prop_assert!(pruned.by_hand.contains(row) || is_empty, "forgot {:?}", row);
    }
    prop_assert!(pruned.by_hand.len() <= whole.by_hand.len());
    Ok(())
}

/// `pruned` may only lack what is old and empty. All the rest is the same.
pub fn check_same_book(whole: &Book, pruned: &Book, today: NaiveDate) -> Checked {
    let lists = |book: &Book| Book {
        lead_net: vec![],
        lead_orders: vec![],
        held: vec![],
        by_hand: vec![],
        planned: vec![],
        traded: vec![],
        missed_cover: vec![],
        ..book.clone()
    };
    prop_assert_eq!(lists(whole), lists(pruned));
    // No last day is known here, so a day counts only for what an order has left.
    let layers = pruned.lead_layers.iter();
    let ordered = layers.filter(|layer| day_of(&layer.order_id).is_some());
    let ordered: Vec<_> = ordered.map(|layer| &layer.key.instrument).collect();
    for row in &whole.traded {
        let is_kept = pruned.traded.contains(row);
        prop_assert!(is_kept || !ordered.contains(&&row.0), "forgot {:?}", row);
    }
    let may_go = |id: &str| is_old(id, today);
    for (id, progress) in &whole.lead_orders {
        let kept = pruned.lead_orders.iter().find(|(kept, _)| kept == id);
        prop_assert!(kept.is_some() || may_go(id), "forgot {}", id);
        prop_assert!(
            kept.is_none_or(|(_, kept)| kept == progress),
            "changed {}",
            id
        );
    }
    for row in &whole.planned {
        let is_kept = pruned.planned.contains(row);
        prop_assert!(is_kept || may_go(&row.order_id), "forgot {:?}", row);
    }
    for row in &whole.held {
        let kept = pruned.held_by(&row.account, &row.key).map(uncounted);
        let is_empty = row.units == 0 && row.shares.is_empty() && row.day < today;
        let is_same = kept.as_ref() == Some(&uncounted(row));
        prop_assert!(
            is_same || kept.is_none() && is_empty,
            "{:?} for {:?}",
            kept,
            row
        );
    }
    check_by_hand(whole, pruned, today)?;
    for (key, units) in &whole.lead_net {
        prop_assert_eq!(net(pruned, key), *units);
    }
    // Nothing is in it that was not there.
    prop_assert!(pruned.lead_orders.len() <= whole.lead_orders.len());
    prop_assert!(pruned.planned.len() <= whole.planned.len());
    prop_assert!(pruned.held.len() <= whole.held.len());
    prop_assert!(pruned.lead_net.len() <= whole.lead_net.len());
    Ok(())
}

fn check_same(whole: &World, pruned: &World, today: NaiveDate) -> Checked {
    prop_assert_eq!(&whole.queue, &pruned.queue);
    check_same_book(&whole.book, &pruned.book, today)
}

proptest! {
    #![proptest_config(config())]

    // `take` also compares every copy with the second model, for both. The fills
    // after the night are counted on the day before it, which changes nothing
    // but the money.
    #[test]
    fn a_pruned_book_goes_on_like_the_whole_one(
        before in with_late_entries(rough_events(12)),
        after in with_late_entries(rough_events(12)),
        setup in any_setup(), nets in nets(), lot in lot_size(),
    ) {
        let mut whole = World::new(setup, nets, lot);
        for update in dated(updates(&before, 2, lot), LONG_AGO) {
            go_on(&mut whole, &update)?;
        }
        let book = morning(&whole.book, today());
        whole.wake_up(without_old_orders(&book, today()));
        let mut pruned = whole.clone();
        pruned.book = prune(&book, today());
        check_night(&whole.book, &pruned.book)?;
        check_same(&whole, &pruned, today())?;
        for update in dated(updates(&after, 2, lot), "20270115-") {
            go_on(&mut whole, &update)?;
            go_on(&mut pruned, &update)?;
            check_same(&whole, &pruned, today())?;
        }
        whole.end()?;
        pruned.end()?;
        check_same(&whole, &pruned, today())?;
    }
}
