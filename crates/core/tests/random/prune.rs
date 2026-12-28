//! A book goes on after a night as if nothing had been taken out of it.

use chrono::Days;
use tradinx_core::{prune, start_day, Book, Held, LeadProgress};

use crate::*;

const LONG_AGO: &str = "20270101-";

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

/// The book of the next morning, with all that was in it.
fn morning(book: &Book) -> Book {
    let orders = book.lead_orders.iter().map(|(id, progress)| {
        let progress = LeadProgress {
            is_done: progress.is_done || id.starts_with(LONG_AGO),
            ..progress.clone()
        };
        (id.clone(), progress)
    });
    Book {
        lead_orders: orders.collect(),
        held: start_day(
            &book.held,
            &BTreeMap::new(),
            &Default::default(),
            tomorrow(),
        ),
        ..book.clone()
    }
}

fn tomorrow() -> chrono::NaiveDate {
    today() + Days::new(1)
}

/// What the rules can still use, whatever its place in the lists.
fn in_use(book: &Book) -> Book {
    let mut book = prune(&morning(book), tomorrow());
    let held = book.held.into_iter().filter(|row| {
        let shares = row.shares.iter().chain(&row.missed).count();
        row.units != 0 || shares > 0
    });
    let held = held.map(|row| Held {
        fills: 0,
        day: tomorrow(),
        carried: None,
        realised_today: Decimal::ZERO,
        ..row
    });
    book.held = held.collect();
    book.held
        .sort_by_key(|row| format!("{:?}", (&row.account, &row.key)));
    book.lead_net.sort_by_key(|row| format!("{row:?}"));
    book.planned.sort_by_key(|row| format!("{row:?}"));
    book.lead_orders.sort_by_key(|row| row.0.clone());
    book
}

fn check_same(whole: &World, pruned: &World) -> Checked {
    prop_assert_eq!(&whole.queue, &pruned.queue);
    prop_assert_eq!(in_use(&whole.book), in_use(&pruned.book));
    Ok(())
}

proptest! {
    #![proptest_config(config())]

    // `take` also compares every copy with the second model, for both.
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
        whole.wake_up(morning(&whole.book));
        let mut pruned = whole.clone();
        pruned.book = prune(&pruned.book, tomorrow());
        for update in dated(updates(&after, 2, lot), "20270115-") {
            go_on(&mut whole, &update)?;
            go_on(&mut pruned, &update)?;
            check_same(&whole, &pruned)?;
        }
        whole.end()?;
        pruned.end()?;
        check_same(&whole, &pruned)?;
    }
}
