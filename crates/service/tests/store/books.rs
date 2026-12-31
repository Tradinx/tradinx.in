//! Turning a setup on.

use std::collections::{BTreeMap, BTreeSet};

use mongodb::bson::serialize_to_vec;
use rust_decimal_macros::dec;
use tradinx::store::{Lease, Saved, StoreError};
use tradinx_core::{
    on_lead_order, on_lead_orders, Book, Conditions, LeadOrder, OrderState, Seen, Segment, Setup,
    SetupState, Side, Step,
};

use crate::mongo::TestDb;
use crate::samples::{
    account, begin_again, empty_book, is_saved_once, is_untouched, key, now, running, save,
    saved_book, setup, step, turned_on, with_order, ORDER, USER,
};

/// A buy order of the lead that has filled `total` so far.
fn order(total: i64) -> LeadOrder {
    LeadOrder {
        order_id: Some(ORDER.to_string()),
        key: key("I1"),
        side: Side::Buy,
        state: OrderState::PartiallyFilled,
        filled_units: total,
        average_price: Some(dec!(100)),
        broker_updated_at: None,
        lot_size: 1,
        segment: Some(Segment::Futures),
        client_tag: None,
        partner_client_id: None,
    }
}

/// The book when copying starts and the order has filled `total`.
fn begun(setup_id: &str, total: i64) -> Book {
    Book::begin(setup_id, &[order(total)], &[(key("I1"), total)])
}

/// What the rules make of the update to `total`.
fn update(book: &Book, setup: &Setup, total: i64) -> Step {
    let conditions = Conditions {
        now: now(),
        logged_in: [account("F")].into(),
        day_pnl: BTreeMap::new(),
        day_unreadable: BTreeSet::new(),
        unclear: BTreeSet::new(),
    };
    let (order, tick) = (order(total), dec!(0.05));
    on_lead_order(book, setup, &order, tick, "app", Seen::Live, &conditions)
}

/// S1 has copied the order up to 10 units.
async fn copied_ten(name: &str) -> (TestDb, Lease) {
    let (db, lease, book) = turned_on(name).await;
    let step = update(&book, &running(), 10);
    assert_eq!(save(&db, &lease, &step).await, Saved::New(vec![]));
    (db, lease)
}

#[tokio::test]
async fn a_new_book_never_begins_before_a_fill_that_was_counted() {
    let (db, lease) = copied_ten("old_orders").await;
    let before = saved_book(&db).await;

    // A list that says 5, and one that does not know the order.
    for old in [begun("S1", 5), empty_book("S1")] {
        let refused = begin_again(&db, &lease, Some(before.version), &old).await;
        assert_eq!(refused, Err(StoreError::OldOrders));
        assert_eq!(saved_book(&db).await, before);
    }

    // With a fresh list only what comes after it is copied.
    let fresh = begin_again(&db, &lease, Some(before.version), &begun("S1", 10)).await;
    let step = update(&fresh.unwrap(), &running(), 20);
    assert_eq!(step.fill.as_ref().unwrap().units, 10);
    assert_eq!(save(&db, &lease, &step).await, Saved::New(vec![]));
}

#[tokio::test]
async fn fills_counted_by_another_setup_of_the_lead_count_too() {
    let (db, lease) = copied_ten("other_setup").await;
    let store = &db.store;
    let off = Setup {
        state: SetupState::Off,
        ..running()
    };
    store.change_setup(USER, &running(), &off).await.unwrap();
    db.delete_setup(USER, &off, true).await.unwrap();
    let second = setup("S2", "L", &["G"]);
    store.create_setup(USER, &second).await.unwrap();

    let old = begun("S2", 5);
    let refused = store.create_book(&lease, USER, &second, None, &old).await;
    assert_eq!(refused, Err(StoreError::OldOrders));

    let fresh = begun("S2", 10);
    let saved = store.create_book(&lease, USER, &second, None, &fresh).await;
    assert!(saved.is_ok());
}

#[tokio::test]
async fn only_fills_of_this_lead_and_of_today_count() {
    let (db, lease) = copied_ten("today").await;
    let other_lead = setup("S2", "M", &["G"]);
    db.store.create_setup(USER, &other_lead).await.unwrap();
    let begin_other = db
        .store
        .create_book(&lease, USER, &other_lead, None, &empty_book("S2"))
        .await;
    assert!(begin_other.is_ok());

    // It is 10:30 in India. The next day starts at midnight there.
    for (seconds, is_refused) in [(13 * 3600 + 1799, true), (1, false)] {
        db.clock.advance(seconds);
        let lease = db.store.take_lease("B", db.clock.now()).await;
        let lease = lease.unwrap().unwrap();
        let version = saved_book(&db).await.version;
        let begun = begin_again(&db, &lease, Some(version), &empty_book("S1")).await;
        assert_eq!(begun == Err(StoreError::OldOrders), is_refused, "{begun:?}");
        assert_eq!(begun.is_ok(), !is_refused);
    }
}

/// A commodity order fills at 23:50 and is saved at 00:05. The order list of the
/// new day does not have it, so that must not stop the user from starting.
#[tokio::test]
async fn a_fill_of_yesterday_that_was_saved_today_does_not_stop_a_new_book() {
    let (db, lease, book) = turned_on("saved_after_midnight").await;
    // It is 10:30 in India.
    db.clock.advance(13 * 3600 + 35 * 60);
    let late = db.store.take_lease(&lease.holder, db.clock.now()).await;
    let lease = late.unwrap().unwrap();
    save(&db, &lease, &update(&book, &running(), 10)).await;
    let version = saved_book(&db).await.version;

    // A list that knows the order with less is too old, whatever its day.
    let old = begin_again(&db, &lease, Some(version), &begun("S1", 5)).await;
    assert_eq!(old, Err(StoreError::OldOrders));
    let begun = begin_again(&db, &lease, Some(version), &empty_book("S1")).await;
    assert!(begun.is_ok(), "{begun:?}");
}

/// The second guard, for a book that got past the first one: here a fill of
/// yesterday that is reported again today.
#[tokio::test]
async fn a_fill_from_before_the_book_began_is_not_a_repeat() {
    let (db, lease) = copied_ten("before_begin").await;
    db.clock.advance(24 * 3600);
    let version = saved_book(&db).await.version;
    let lease = db.store.take_lease(&lease.holder, db.clock.now()).await;
    let lease = lease.unwrap().unwrap();
    let old = begun("S1", 5);
    let book = begin_again(&db, &lease, Some(version), &old).await.unwrap();

    let again = update(&book, &running(), 10);
    let saved = db
        .store
        .save_step(&lease, USER, &running(), book.version, &again)
        .await;

    assert_eq!(saved, Err(StoreError::OldOrders));
    assert_eq!(saved_book(&db).await, book);
}

#[tokio::test]
async fn a_new_book_replaces_the_one_that_was_read_and_goes_on_from_its_version() {
    let (db, lease, book) = turned_on("new_book").await;
    let old_step = step(&book, "f1", 15);

    for wrong in [None, Some(book.version + 1)] {
        let refused = begin_again(&db, &lease, wrong, &empty_book("S1")).await;
        assert_eq!(refused, Err(StoreError::Conflict));
    }
    let old_version = Some(book.version);
    let again = begin_again(&db, &lease, old_version, &empty_book("S1")).await;
    let again = again.unwrap();

    assert_eq!(saved_book(&db).await, again);
    assert!(again.version > book.version);
    // A second request to turn it on would wipe a book that is in use.
    let twice = begin_again(&db, &lease, old_version, &empty_book("S1")).await;
    assert_eq!(twice, Err(StoreError::Conflict));
    let late = db
        .store
        .save_step(&lease, USER, &running(), book.version, &old_step)
        .await;
    assert_eq!(late, Err(StoreError::Conflict));
}

/// Two orders of the broker were copied as one. Its list knows only the two.
#[tokio::test]
async fn a_new_book_never_begins_before_a_piece_that_was_counted() {
    let (db, lease, book) = turned_on("old_pieces").await;
    let piece = |number: u32, units| LeadOrder {
        order_id: Some(format!("20270115-{number}")),
        ..order(units)
    };
    let conditions = Conditions {
        now: now(),
        logged_in: [account("F")].into(),
        day_pnl: BTreeMap::new(),
        day_unreadable: BTreeSet::new(),
        unclear: BTreeSet::new(),
    };
    let (orders, tick) = ([piece(7, 10), piece(8, 10)], dec!(0.05));
    let live = Seen::Live;
    let step = on_lead_orders(&book, &running(), &orders, tick, "app", live, &conditions);
    assert_eq!(save(&db, &lease, &step).await, Saved::New(vec![]));
    let version = Some(saved_book(&db).await.version);

    let begin = |orders: &[LeadOrder]| Book::begin("S1", orders, &[(key("I1"), 20)]);
    for old in [begin(&[piece(7, 10)]), begin(&[piece(7, 10), piece(8, 5)])] {
        let refused = begin_again(&db, &lease, version, &old).await;
        assert_eq!(refused, Err(StoreError::OldOrders));
    }
    let fresh = begin_again(&db, &lease, version, &begin(&orders)).await;
    assert!(fresh.is_ok(), "{fresh:?}");
}

#[tokio::test]
async fn a_book_needs_the_setup_that_was_read() {
    let db = TestDb::new("book_needs_setup").await;
    let lease = db.lease().await;
    let first = begun("S1", 5);
    let begin = || begin_again(&db, &lease, None, &first);

    assert_eq!(begin().await, Err(StoreError::NotFound));
    let other_lead = Setup {
        lead: account("M"),
        ..running()
    };
    db.add_setup(&other_lead).await;

    assert_eq!(begin().await, Err(StoreError::Conflict));
    assert_eq!(db.count("books").await, 0);
}

const MIB: usize = 1024 * 1024;

fn size(book: &Book) -> usize {
    serialize_to_vec(book).unwrap().len()
}

/// `book` with so many finished orders that it takes about this many bytes.
fn grown(book: &Book, bytes: usize) -> Book {
    let filled = with_order(book, 10);
    let (id, progress) = filled.lead_orders[0].clone();
    let with_orders = |count: usize| {
        let more = (0..count).map(|at| (format!("{at:01000}"), progress.clone()));
        Book {
            lead_orders: [(id.clone(), progress.clone())]
                .into_iter()
                .chain(more)
                .collect(),
            ..filled.clone()
        }
    };
    let per_order = (size(&with_orders(1000)) - size(&filled)) / 1000;
    with_orders(bytes / per_order)
}

/// MongoDB would still take this book. It is refused before anything else is
/// looked at, so also without the lease.
#[tokio::test]
async fn a_book_that_hardly_fits_is_refused_and_nothing_is_written() {
    let (db, mut lease, book) = turned_on("too_large").await;
    lease.term += 1;
    let store = &db.store;
    let large = Step {
        book: grown(&book, 15 * MIB + MIB / 2),
        ..step(&book, "f1", 15)
    };
    assert!((15 * MIB..16 * MIB).contains(&size(&large.book)));

    let saved = store.save_step(&lease, USER, &running(), 0, &large).await;
    assert_eq!(saved, Err(StoreError::TooLarge));
    let copy = &large.copies[0];
    let saved = store.save_copy(&lease, USER, copy, copy, Some(&large.book));
    assert_eq!(saved.await, Err(StoreError::TooLarge));
    let begun = begin_again(&db, &lease, Some(0), &large.book).await;
    assert_eq!(begun, Err(StoreError::TooLarge));
    assert!(is_untouched(&db, &book).await);
}

#[tokio::test]
async fn a_book_that_just_fits_is_saved() {
    let (db, lease, book) = turned_on("just_fits").await;
    let fits = Step {
        book: grown(&book, 14 * MIB + MIB / 2),
        ..step(&book, "f1", 15)
    };
    assert!(size(&fits.book) > 14 * MIB);

    assert_eq!(save(&db, &lease, &fits).await, Saved::New(vec![]));
    assert!(is_saved_once(&db, &book, &fits).await);
}
