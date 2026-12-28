//! Deleting a setup that still holds copied units, and what its ID is good for
//! afterwards.

use futures_util::TryStreamExt;
use mongodb::bson::{doc, DateTime, Document};
use rust_decimal_macros::dec;
use tradinx::alerts::AlertKind;
use tradinx::days::{BookId, Days};
use tradinx::store::{LastDays, Lease, StoreError};
use tradinx_core::{Book, Held, Setup, SetupState};

use crate::mongo::TestDb;
use crate::samples::*;

fn off() -> Setup {
    Setup {
        state: SetupState::Off,
        ..running()
    }
}

/// S1 is off. F holds 75 units, and so does the lead.
async fn holding(name: &str) -> (TestDb, Lease) {
    let db = TestDb::new(name).await;
    let lease = db.lease().await;
    db.add_setup(&running()).await;
    let sample = full_book("S1").held.remove(0);
    let held = Held {
        units: 75,
        lot_size: 75,
        shares: vec![(ORDER.into(), dec!(75))],
        missed: Vec::new(),
        lot_due: 0,
        ..sample
    };
    let book = Book {
        held: vec![held],
        ..Book::begin("S1", &[], &[(key("I1"), 75)])
    };
    begin_again(&db, &lease, None, &book).await.unwrap();
    let changed = db.store.change_setup(USER, &running(), &off()).await;
    changed.unwrap();
    (db, lease)
}

#[tokio::test]
async fn a_setup_that_holds_copied_units_is_only_deleted_when_the_user_knows() {
    let (db, _lease) = holding("delete_holding").await;
    let book = saved_book(&db).await;
    let refused = db.delete_setup(USER, &off(), false).await;
    assert_eq!(refused, Err(StoreError::HoldsCopied));
    assert_eq!(db.store.setups(USER).await, Ok(vec![off()]));
    assert_eq!(saved_book(&db).await, book);

    let told = db.delete_setup(USER, &off(), true).await.unwrap();

    assert_eq!(told.len(), 1);
    assert_eq!(told[0].kind, AlertKind::LeftBehind);
    assert_eq!(
        (told[0].units, &told[0].account),
        (Some(75), &Some(account("F")))
    );
    let open = db.store.open_alerts(USER).await.unwrap();
    let open: Vec<_> = open.into_iter().map(|row| row.alert).collect();
    assert_eq!(open, told);
    assert_eq!(db.store.setups(USER).await, Ok(Vec::new()));
    assert!(saved_book(&db).await.held.is_empty());
    // The second time it is gone already, and nothing is told again.
    let again = db.delete_setup(USER, &off(), true).await;
    assert_eq!(again, Ok(Vec::new()));
    let open = db.store.open_alerts(USER).await.unwrap();
    assert_eq!((open.len(), open[0].count), (1, 1));
}

/// The first order of the new lead would never fit the book.
#[tokio::test]
async fn an_id_with_the_book_of_another_lead_is_not_used_again() {
    let (db, _lease) = holding("delete_lead").await;
    db.delete_setup(USER, &off(), true).await.unwrap();
    let other = setup("S1", "M", &["F"]);
    let refused = db.store.create_setup(USER, &other).await;
    assert_eq!(refused, Err(StoreError::OtherLead));
    assert_eq!(db.store.setups(USER).await, Ok(Vec::new()));
    // On at once, it would copy the sale of what is left behind as a new entry.
    for state in [SetupState::On, SetupState::Paused] {
        let at_once = Setup { state, ..running() };
        let refused = db.store.create_setup(USER, &at_once).await;
        assert_eq!(refused, Err(StoreError::NotOff));
    }
    assert_eq!(db.store.create_setup(USER, &off()).await, Ok(()));
    // The empty book does not know what the lead has done.
    let turned_on = db.store.change_setup(USER, &off(), &running()).await;
    assert_eq!(turned_on, Err(StoreError::NotBegun));
}

/// What F lost today is saved with the deletion or not at all, and never in
/// place of what a newer book says.
#[tokio::test]
async fn the_results_of_the_day_are_saved_with_the_deletion() {
    let (db, lease) = holding("delete_days").await;
    let version = saved_book(&db).await.version;
    let id = BookId {
        setup_id: "S1".into(),
        began_at: version,
    };
    let days = Days::default().with_results(&id, &[(account("F"), dec!(-600))].into());
    let all = days.changed(&Days::default());
    let date = db.clock.now().date_naive();
    let delete = |book_version, user_knows| {
        let (store, lease, all) = (&db.store, &lease, &all);
        async move {
            let last = LastDays {
                book_version,
                date,
                days: all,
            };
            store
                .delete_setup(lease, USER, &off(), user_knows, &last)
                .await
        }
    };
    let refused = delete(Some(version), false).await;
    assert_eq!(refused, Err(StoreError::HoldsCopied));
    for other in [None, Some(version + 1)] {
        assert_eq!(delete(other, true).await, Err(StoreError::Conflict));
    }
    assert_eq!(db.count("days").await, 0);
    assert_eq!(db.store.setups(USER).await, Ok(vec![off()]));

    delete(Some(version), true).await.unwrap();

    assert_eq!(db.store.days(USER, date).await, Ok(days));
    assert_eq!(db.store.setups(USER).await, Ok(Vec::new()));
}

/// It would write old numbers over new ones.
#[tokio::test]
async fn only_the_holder_of_the_lease_deletes() {
    let (db, old) = holding("delete_lease").await;
    let book_version = Some(saved_book(&db).await.version);
    db.clock.advance(3600);
    let taken = db.store.take_lease("another", db.clock.now()).await;
    assert!(taken.unwrap().is_some());
    let last = LastDays {
        book_version,
        date: db.clock.now().date_naive(),
        days: &[],
    };
    let refused = db.store.delete_setup(&old, USER, &off(), true, &last).await;
    assert_eq!(refused, Err(StoreError::LeaseLost));
    assert_eq!(db.store.setups(USER).await, Ok(vec![off()]));
}

/// Otherwise it would be read at every start for ever. The time of MongoDB is
/// not the time of the tests, so this only looks at what it goes by.
#[tokio::test]
async fn the_book_of_a_deleted_setup_goes_with_the_results_of_its_last_day() {
    let (db, _) = holding("delete_ends").await;
    let ends_at = || async {
        let books = db.raw.collection::<Document>("books");
        let row = books.find_one(doc! { "setup_id": "S1" }).await.unwrap();
        row.unwrap().get_datetime("ended_at").ok().copied()
    };
    assert_eq!(ends_at().await, None);

    db.delete_setup(USER, &off(), true).await.unwrap();

    assert_eq!(
        ends_at().await,
        Some(DateTime::from_millis(db.clock.now().timestamp_millis()))
    );
    let seconds = |collection: &str, field: &str| {
        let (rows, key) = (db.raw.collection::<Document>(collection), doc! { field: 1 });
        async move {
            let indexes: Vec<_> = rows
                .list_indexes()
                .await
                .unwrap()
                .try_collect()
                .await
                .unwrap();
            let index = indexes.into_iter().find(|index| index.keys == key);
            index.unwrap().options.unwrap().expire_after
        }
    };
    let of_books = seconds("books", "ended_at").await;
    assert!(of_books.is_some());
    assert_eq!(of_books, seconds("days", "created_at").await);
}
