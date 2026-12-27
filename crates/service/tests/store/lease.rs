use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::TimeDelta;
use tradinx::store::{Lease, Saved, StoreError};

use crate::mongo::TestDb;
use crate::samples::{begin_again, copy, is_untouched, running, save, step, turned_on, USER};

#[tokio::test]
async fn only_one_holder_gets_the_lease() {
    let db = TestDb::new("one_holder").await;
    let take = |holder: &'static str| db.store.take_lease(holder, db.clock.now());

    let first = take("A").await.unwrap().unwrap();
    assert_eq!(first.holder, "A");
    assert_eq!(take("B").await, Ok(None));

    // The holder keeps its term, and its time starts again.
    db.clock.advance(20);
    assert_eq!(take("A").await, Ok(Some(first.clone())));
    db.clock.advance(29);
    assert_eq!(take("B").await, Ok(None));
    assert_eq!(take("A").await, Ok(Some(first)));
}

#[tokio::test]
async fn an_expired_lease_can_be_taken() {
    let db = TestDb::new("expired").await;
    let first = db.lease().await;

    db.clock.advance(30);
    let second = db.store.take_lease("B", db.clock.now()).await;

    let second = second.unwrap().unwrap();
    assert_eq!(second.holder, "B");
    assert!(second.term > first.term);
    assert_eq!(db.store.take_lease("A", db.clock.now()).await, Ok(None));

    // A holder that let it expire gets a new term too.
    db.clock.advance(31);
    let third = db.store.take_lease("B", db.clock.now()).await;
    assert!(third.unwrap().unwrap().term > second.term);
}

#[tokio::test]
async fn a_holder_named_like_a_field_is_only_a_name() {
    let db = TestDb::new("odd_name").await;
    let taken = db.store.take_lease("$holder", db.clock.now()).await;

    assert_eq!(taken.unwrap().unwrap().holder, "$holder");
    assert_eq!(db.store.take_lease("B", db.clock.now()).await, Ok(None));
}

#[tokio::test]
async fn a_late_renewal_does_not_shorten_the_lease() {
    let db = TestDb::new("late_renewal").await;
    let first = db.lease().await;
    let earlier = db.clock.now() - TimeDelta::seconds(20);

    let again = db.store.take_lease("A", earlier).await;

    assert_eq!(again, Ok(Some(first)));
    db.clock.advance(15);
    assert_eq!(db.store.take_lease("B", db.clock.now()).await, Ok(None));
}

#[tokio::test]
async fn two_holders_that_race_never_both_win() {
    let db = TestDb::new("race").await;
    let other = db.connect_again().await;
    for round in 0..20 {
        let now = db.clock.now();
        let (one, two) = tokio::join!(db.store.take_lease("A", now), other.take_lease("B", now));
        let winners = [one, two].map(|taken| taken.unwrap().is_some());
        assert_ne!(winners[0], winners[1], "round {round}");
        db.clock.advance(30);
    }
}

#[tokio::test]
async fn a_lost_lease_cannot_write() {
    let (db, old, book) = turned_on("lost").await;
    db.clock.advance(30);
    let new = db.store.take_lease("B", db.clock.now()).await;
    let new = new.unwrap().unwrap();
    let step = step(&book, "f1", 15);
    let wrong_term = Lease {
        term: old.term,
        ..new.clone()
    };
    let wrong_holder = Lease {
        holder: old.holder.clone(),
        ..new.clone()
    };

    for lease in [&old, &wrong_term, &wrong_holder] {
        let store = &db.store;
        let saved = store
            .save_step(lease, USER, &running(), book.version, &step)
            .await;
        assert_eq!(saved, Err(StoreError::LeaseLost));
        let copied = store
            .save_copy(lease, USER, &copy("c1"), &copy("c1"), None)
            .await;
        assert_eq!(copied, Err(StoreError::LeaseLost));
        let created = begin_again(&db, lease, Some(0), &book).await;
        assert_eq!(created, Err(StoreError::LeaseLost));
    }
    assert!(is_untouched(&db, &book).await);
    assert_eq!(save(&db, &new, &step).await, Saved::New(vec![]));
}

#[tokio::test]
async fn a_lease_that_ends_soon_cannot_write() {
    let (db, lease, book) = turned_on("ends_soon").await;
    let step = step(&book, "f1", 15);

    db.clock.advance(25);
    let refused = db
        .store
        .save_step(&lease, USER, &running(), book.version, &step)
        .await;
    assert_eq!(refused, Err(StoreError::LeaseLost));
    assert!(is_untouched(&db, &book).await);

    db.lease().await;
    db.clock.advance(23);
    assert_eq!(save(&db, &lease, &step).await, Saved::New(vec![]));
}

/// The clock is read before the writes and again before the commit.
#[tokio::test]
async fn a_process_that_was_paused_does_not_commit() {
    let (db, lease, book) = turned_on("paused").await;
    let step = step(&book, "f1", 15);
    let start = db.clock.now();
    // Asleep between the two looks, and a clock that was set back in between.
    for (first, later) in [(0, 60), (60, 0)] {
        let looks = AtomicUsize::new(0);
        let store = db.connect_again().await.with_clock(move || {
            let is_first = looks.fetch_add(1, Ordering::SeqCst) == 0;
            start + TimeDelta::seconds(if is_first { first } else { later })
        });

        let refused = store
            .save_step(&lease, USER, &running(), book.version, &step)
            .await;

        assert_eq!(refused, Err(StoreError::LeaseLost));
        assert!(is_untouched(&db, &book).await);
    }
    // Nothing is left open that would block the next writer.
    assert_eq!(save(&db, &lease, &step).await, Saved::New(vec![]));
}

/// Asked before a request leaves that must not be sent by two processes.
#[tokio::test]
async fn the_holder_can_ask_whether_it_still_has_the_lease() {
    let db = TestDb::new("ask_lease").await;
    let lease = db.lease().await;
    assert_eq!(db.store.check_lease(&lease).await, Ok(()));
    // No request leaves in the last seconds either.
    db.clock.advance(25);
    let refused = db.store.check_lease(&lease).await;
    assert_eq!(refused, Err(StoreError::LeaseLost));

    db.clock.advance(10);
    let taken = db.store.take_lease("B", db.clock.now()).await;
    let new = taken.unwrap().unwrap();
    assert_eq!(db.store.check_lease(&new).await, Ok(()));
    let refused = db.store.check_lease(&lease).await;
    assert_eq!(refused, Err(StoreError::LeaseLost));
}

#[tokio::test]
async fn a_released_lease_is_free_at_once() {
    let (db, lease, book) = turned_on("released").await;

    db.store.release_lease(&lease).await.unwrap();

    let step = step(&book, "f1", 15);
    let refused = db
        .store
        .save_step(&lease, USER, &running(), book.version, &step)
        .await;
    assert_eq!(refused, Err(StoreError::LeaseLost));
    let next = db.store.take_lease("B", db.clock.now()).await;
    let next = next.unwrap().unwrap();
    assert!(next.term > lease.term);

    // The old holder cannot end the lease of the new one.
    db.store.release_lease(&lease).await.unwrap();
    assert_eq!(save(&db, &next, &step).await, Saved::New(vec![]));
}
