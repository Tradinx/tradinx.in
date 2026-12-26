use chrono::TimeDelta;
use rust_decimal_macros::dec;
use tradinx::store::{Lease, StoreError};
use tradinx_core::{on_copy_filled, Book, Copy, CopyState};

use crate::mongo::TestDb;
use crate::samples::{copy, now, save, saved_book, step, turned_on, USER};

/// A step with two copies is saved. Gives the book after it and one copy.
async fn with_copies(name: &str) -> (TestDb, Lease, Book, Vec<Copy>) {
    let (db, lease, book) = turned_on(name).await;
    let first = step(&book, "f1", 15);
    save(&db, &lease, &first).await;
    let book = saved_book(&db).await;
    (db, lease, book, first.copies)
}

fn sent(copy: &Copy) -> Copy {
    Copy {
        state: CopyState::Sent,
        order_ids: vec!["O1".to_string()],
        ..copy.clone()
    }
}

fn filled(copy: &Copy, units: i64) -> Copy {
    Copy {
        state: CopyState::Copied,
        filled_units: units,
        average_price: Some(dec!(100.10)),
        ..sent(copy)
    }
}

/// The book after `units` of the copy filled.
fn counted(book: &Book, copy: &Copy, units: i64) -> Book {
    let day = now().date_naive();
    on_copy_filled(book, copy, units, dec!(100.10), dec!(1), day)
}

#[tokio::test]
async fn a_copy_and_its_book_are_saved_together() {
    let (db, lease, book, copies) = with_copies("save_copy").await;
    let after = filled(&copies[0], 10);
    let changed = counted(&book, &copies[0], 10);
    let old = Book {
        version: book.version - 1,
        ..changed.clone()
    };
    let store = &db.store;

    let refused = store.save_copy(&lease, USER, &copies[0], &after, Some(&old));
    assert_eq!(refused.await, Err(StoreError::Conflict));
    assert_eq!(saved_book(&db).await, book);
    assert_eq!(store.open_copies(USER).await, Ok(copies.clone()));

    let saved = store.save_copy(&lease, USER, &copies[0], &after, Some(&changed));
    assert_eq!(saved.await, Ok(()));
    let wanted = Book {
        version: book.version + 1,
        ..changed
    };
    assert_eq!(saved_book(&db).await, wanted);
    let open = store.open_copies(USER).await.unwrap();
    assert_eq!(open, copies[1..]);
}

#[tokio::test]
async fn a_copy_can_be_saved_alone_but_never_created() {
    let (db, lease, _, copies) = with_copies("save_copy_alone").await;
    let after = sent(&copies[1]);
    let nobody = copy("nobody");
    let store = &db.store;

    let saved = store.save_copy(&lease, USER, &copies[1], &after, None);
    assert_eq!(saved.await, Ok(()));
    let nobody_sent = sent(&nobody);
    let missing = store.save_copy(&lease, USER, &nobody, &nobody_sent, None);
    assert_eq!(missing.await, Err(StoreError::NotFound));
    let of_another = store.save_copy(&lease, "U2", &copies[1], &after, None);
    assert_eq!(of_another.await, Err(StoreError::NotFound));

    let open = store.open_copies(USER).await.unwrap();
    assert_eq!(open, [copies[0].clone(), after]);
    assert_eq!(db.count("copies").await, 2);
}

/// The save of "sent" is slow and lands after the fill. If it won, the next
/// update would count the same 10 units again.
#[tokio::test]
async fn a_late_save_does_not_undo_a_fill() {
    let (db, lease, book, copies) = with_copies("late_save").await;
    let pending = &copies[0];
    let store = &db.store;
    let changed = counted(&book, pending, 10);
    let fill = filled(pending, 10);
    let saved = store.save_copy(&lease, USER, pending, &fill, Some(&changed));
    saved.await.unwrap();

    let sent = sent(pending);
    let late = store.save_copy(&lease, USER, pending, &sent, None);

    assert_eq!(late.await, Err(StoreError::Conflict));
    let same = store.save_copy(&lease, USER, &fill, &fill, None).await;
    assert_eq!(same, Ok(()), "the copy is still filled");
}

/// Also after another step has changed the book.
#[tokio::test]
async fn a_copy_that_is_saved_already_is_not_a_conflict() {
    let (db, lease, book, copies) = with_copies("saved_already").await;
    let (before, after) = (&copies[0], filled(&copies[0], 10));
    let changed = counted(&book, before, 10);
    let save_it = || {
        let store = &db.store;
        store.save_copy(&lease, USER, before, &after, Some(&changed))
    };
    save_it().await.unwrap();
    let next = saved_book(&db).await;
    assert_eq!(save_it().await, Ok(()));
    assert_eq!(saved_book(&db).await, next);

    save(&db, &lease, &step(&next, "f2", 25)).await;
    let moved = saved_book(&db).await;

    assert_eq!(save_it().await, Ok(()));
    assert_eq!(saved_book(&db).await, moved);
}

#[tokio::test]
async fn two_saves_of_one_copy_at_the_same_moment_take_effect_once() {
    let (db, lease, mut book, copies) = with_copies("two_saves").await;
    let mut before = copies[0].clone();
    for round in 1..=15 {
        let changed = Copy {
            sent_at: Some(now() + TimeDelta::seconds(round)),
            ..filled(&before, before.filled_units + 1)
        };
        let new_book = counted(&book, &before, changed.filled_units);
        // One saves the fill, one an older state without it.
        let stale = Copy {
            attempt: before.attempt + 1,
            ..before.clone()
        };
        let store = &db.store;
        let (fill, other) = tokio::join!(
            store.save_copy(&lease, USER, &before, &changed, Some(&new_book)),
            store.save_copy(&lease, USER, &before, &stale, None)
        );

        let after = saved_book(&db).await;
        let kept = match (&fill, &other) {
            (Ok(()), Err(StoreError::Conflict)) => changed,
            (Err(StoreError::Conflict), Ok(())) => stale,
            both => panic!("round {round}: {both:?}"),
        };
        assert_eq!(after.version, book.version + u64::from(fill.is_ok()));
        let units: i64 = after.held.iter().map(|row| row.units).sum();
        assert_eq!(units, kept.filled_units, "the book and the copy agree");
        (book, before) = (after, kept);
    }
}
