//! Failures that MongoDB itself is told to produce.

use std::time::Duration;

use mongodb::bson::{doc, Document};
use tradinx::store::{Saved, StoreError};

use crate::samples::{is_saved_once, is_untouched, save, step, turned_on, USER};

/// MongoDB did the work, but the other servers did not confirm it in time.
fn not_confirmed() -> Document {
    doc! { "writeConcernError": { "code": 64, "errmsg": "waiting timed out" } }
}

#[tokio::test]
async fn a_lost_connection_is_tried_again() {
    let (db, lease, book) = turned_on("lost_connection").await;
    let step = step(&book, "f1", 15);
    let how = doc! { "closeConnection": true };
    let turn = db.fail(doc! { "times": 2 }, "insert", how).await;

    let saved = save(&db, &lease, &step).await;
    db.stop_failing(turn).await;

    assert_eq!(saved, Saved::New);
    assert!(is_saved_once(&db, &book, &step).await);
}

#[tokio::test]
async fn an_interrupted_transaction_leaves_nothing() {
    let (db, lease, book) = turned_on("interrupted").await;
    let step = step(&book, "f1", 15);
    let how = doc! { "closeConnection": true };
    let turn = db.fail("alwaysOn", "insert", how).await;

    let failed = db.store.save_step(&lease, USER, book.version, &step).await;
    db.stop_failing(turn).await;

    assert_eq!(failed, Err(StoreError::Unavailable));
    assert!(is_untouched(&db, &book).await);
    assert_eq!(save(&db, &lease, &step).await, Saved::New);
}

#[tokio::test]
async fn a_commit_that_is_never_confirmed_is_looked_up() {
    let (db, lease, book) = turned_on("not_confirmed").await;
    let step = step(&book, "f1", 15);
    let turn = db
        .fail("alwaysOn", "commitTransaction", not_confirmed())
        .await;

    let saved = db.store.save_step(&lease, USER, book.version, &step).await;
    db.stop_failing(turn).await;

    assert_eq!(saved, Ok(Saved::New));
    assert!(is_saved_once(&db, &book, &step).await);
}

#[tokio::test]
async fn a_commit_that_never_arrives_is_not_called_saved() {
    let (db, lease, book) = turned_on("never_arrives").await;
    let step = step(&book, "f1", 15);
    let how = doc! { "closeConnection": true };
    let turn = db.fail("alwaysOn", "commitTransaction", how).await;

    let failed = db.store.save_step(&lease, USER, book.version, &step).await;
    db.stop_failing(turn).await;

    assert_eq!(failed, Err(StoreError::Unavailable));
    assert!(is_untouched(&db, &book).await);
}

/// The step was saved, but MongoDB says it was not. The second try finds the
/// step. It must not call it a repeat, or nobody would send the copies.
#[tokio::test]
async fn an_own_commit_that_is_found_later_is_new() {
    let (db, lease, book) = turned_on("found_later").await;
    let step = step(&book, "f1", 15);
    let mut how = not_confirmed();
    how.insert("errorLabels", ["TransientTransactionError"]);
    let turn = db.fail(doc! { "times": 1 }, "commitTransaction", how).await;

    let saved = db.store.save_step(&lease, USER, book.version, &step).await;
    db.stop_failing(turn).await;

    assert_eq!(saved, Ok(Saved::New));
    assert!(is_saved_once(&db, &book, &step).await);
}

#[tokio::test]
async fn a_caller_that_goes_away_leaves_all_or_nothing() {
    let (db, lease, mut book) = turned_on("goes_away").await;
    for round in 0..15 {
        let step = step(&book, &format!("f{round}"), round);
        let (store, own_lease, own_step) = (db.store.clone(), lease.clone(), step.clone());
        let version = book.version;
        let caller = tokio::spawn(async move {
            let saving = store.save_step(&own_lease, USER, version, &own_step);
            saving.await
        });
        tokio::time::sleep(Duration::from_millis(round as u64)).await;
        caller.abort();
        let _ = caller.await;

        // New or a repeat, but after it everything is there exactly once.
        save(&db, &lease, &step).await;
        let saved = db.store.book(USER, "S1").await.unwrap().unwrap();
        assert_eq!(saved.version, version + 1);
        assert_eq!(saved.lead_net, step.book.lead_net);
        assert_eq!(db.count("fills").await, round as u64 + 1);
        assert_eq!(db.count("copies").await, 2 * (round as u64 + 1));
        book = saved;
    }
}
