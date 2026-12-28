//! Deleting a setup that still holds copied units, and what its ID is good for
//! afterwards.

use rust_decimal_macros::dec;
use tradinx::alerts::AlertKind;
use tradinx::store::{Lease, StoreError};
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
    let refused = db.store.delete_setup(USER, &off(), false).await;
    assert_eq!(refused, Err(StoreError::HoldsCopied));
    assert_eq!(db.store.setups(USER).await, Ok(vec![off()]));
    assert_eq!(saved_book(&db).await, book);

    let told = db.store.delete_setup(USER, &off(), true).await.unwrap();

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
    let again = db.store.delete_setup(USER, &off(), true).await;
    assert_eq!(again, Ok(Vec::new()));
    let open = db.store.open_alerts(USER).await.unwrap();
    assert_eq!((open.len(), open[0].count), (1, 1));
}

/// The first order of the new lead would never fit the book.
#[tokio::test]
async fn an_id_with_the_book_of_another_lead_is_not_used_again() {
    let (db, _lease) = holding("delete_lead").await;
    db.store.delete_setup(USER, &off(), true).await.unwrap();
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
