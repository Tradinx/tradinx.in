//! What is kept of a day for an account, and the books that changed.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal_macros::dec;
use tradinx::days::{BookId, Days};
use tradinx::store::StoreError;

use crate::mongo::TestDb;
use crate::samples::{
    account, begin_again, empty_book, now, save, saved_book, step, turned_on, USER,
};

fn today() -> NaiveDate {
    now().date_naive()
}

/// F lost 100.05 in the first book of S1 and was stopped, and G made 2.
fn days() -> Days {
    let book = BookId {
        setup_id: "S1".into(),
        began_at: 0,
    };
    let results = [(account("F"), dec!(-100.05)), (account("G"), dec!(2.0))];
    Days::default()
        .with_results(&book, &results.into())
        .with_stop(&account("F"))
}

#[tokio::test]
async fn a_day_of_an_account_comes_back_as_it_was_saved() {
    let db = TestDb::new("days").await;
    let lease = db.lease().await;
    let (store, days) = (&db.store, days());
    let all = days.changed(&Days::default());
    assert_eq!(all.len(), 2);

    // Twice, as after an answer that was lost.
    for _ in 0..2 {
        store.save_days(&lease, USER, today(), &all).await.unwrap();
    }

    assert_eq!(store.days(USER, today()).await, Ok(days.clone()));
    assert_eq!(db.count("days").await, 2);
    let tomorrow = today().succ_opt().unwrap();
    assert_eq!(store.days(USER, tomorrow).await, Ok(Days::default()));
    assert_eq!(store.days("U2", today()).await, Ok(Days::default()));
}

#[tokio::test]
async fn only_the_holder_of_the_lease_saves_a_day() {
    let db = TestDb::new("days_lease").await;
    let old = db.lease().await;
    db.clock.advance(3600);
    let taken = db.store.take_lease("another", db.clock.now()).await;
    assert!(taken.unwrap().is_some());

    let all = days().changed(&Days::default());
    let refused = db.store.save_days(&old, USER, today(), &all).await;

    assert_eq!(refused, Err(StoreError::LeaseLost));
    assert_eq!(db.count("days").await, 0);
}

#[tokio::test]
async fn only_books_that_have_changed_are_read_again() {
    let (db, lease, book) = turned_on("newer_books").await;
    let known = |version: u64| BTreeMap::from([("S1".to_string(), version)]);
    let newer = |version| db.store.newer_books(USER, version);
    let first = newer(BTreeMap::new()).await.unwrap();
    let first = first.rows;
    assert_eq!(first.len(), 1);
    assert_eq!((first[0].began_at, &first[0].book), (0, &book));
    assert_eq!(newer(known(0)).await.unwrap().rows, []);

    save(&db, &lease, &step(&book, "L:20270115-1:10", 15)).await;
    let changed = newer(known(0)).await.unwrap().rows;
    assert_eq!(
        (changed[0].began_at, &changed[0].book),
        (0, &saved_book(&db).await)
    );
    assert_eq!(newer(known(1)).await.unwrap().rows, []);

    let fresh = tradinx_core::Book {
        lead_orders: saved_book(&db).await.lead_orders,
        ..empty_book("S1")
    };
    begin_again(&db, &lease, Some(1), &fresh).await.unwrap();
    let begun = newer(known(1)).await.unwrap().rows;
    assert_eq!((begun[0].began_at, begun[0].book.version), (2, 2));
}
