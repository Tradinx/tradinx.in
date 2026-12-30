//! Rows that this version cannot read.

use mongodb::bson::{doc, Document};
use tradinx::alerts::{Alert, AlertKind, Solved};
use tradinx::store::StoreError;
use tradinx_core::Setup;

use crate::mongo::TestDb;
use crate::samples::*;

fn exit_needed(text: &str, setup_id: &str) -> Alert {
    Alert {
        kind: AlertKind::ExitNeeded,
        setup_id: Some(setup_id.into()),
        account: Some(account("F")),
        key: None,
        copy_id: None,
        text: text.into(),
        units: None,
        is_sold: false,
        lead_holds: None,
        uncounted: 0,
        cause: None,
        unsaved: Vec::new(),
    }
}

async fn texts(db: &TestDb) -> Vec<String> {
    let open = db.store.open_alerts(USER).await.unwrap();
    open.into_iter().map(|row| row.alert.text).collect()
}

async fn change_all(db: &TestDb, collection: &str, change: Document) {
    let rows = db.raw.collection::<Document>(collection);
    let changed = rows.update_many(doc! {}, doc! { "$set": change }).await;
    assert!(changed.unwrap().modified_count > 0);
}

/// The one that takes its place keeps what can still be read.
#[tokio::test]
async fn an_alert_that_cannot_be_read_is_left_out_and_replaced() {
    let db = TestDb::new("alert_unread").await;
    let store = &db.store;
    for (text, setup) in [("One.", "S1"), ("Two.", "S2")] {
        let alert = exit_needed(text, setup);
        store.raise_alert(USER, &alert).await.unwrap();
    }
    change_all(&db, "alerts", doc! { "first_at": "broken" }).await;
    assert!(texts(&db).await.is_empty());

    let solved = Solved {
        kinds: vec![AlertKind::ExitNeeded],
        account: None,
        key: None,
        setup_id: Some("S1".into()),
        copy_id: None,
    };
    store.solve_alerts(USER, &solved).await.unwrap();
    store
        .raise_alert(USER, &exit_needed("New.", "S2"))
        .await
        .unwrap();
    assert_eq!(texts(&db).await, ["One.\nNew."]);
}

#[tokio::test]
async fn a_part_of_an_alert_that_cannot_be_read_goes_with_the_next_one() {
    let db = TestDb::new("part_unread").await;
    let store = &db.store;
    for (text, setup) in [("One.", "S1"), ("Two.", "S2")] {
        let alert = exit_needed(text, setup);
        store.raise_alert(USER, &alert).await.unwrap();
    }
    change_all(&db, "alerts", doc! { "parts.0.cause": "OfALaterVersion" }).await;
    assert!(texts(&db).await.is_empty());
    store
        .raise_alert(USER, &exit_needed("New.", "S3"))
        .await
        .unwrap();
    assert_eq!(texts(&db).await, ["Two.\nNew."]);
}

/// Its accounts stay taken all the same.
#[tokio::test]
async fn a_setup_that_cannot_be_read_holds_up_no_change_of_another() {
    let db = TestDb::new("setup_unread").await;
    let broken = setup("S1", "L1", &["F1"]);
    let other = setup("S2", "L2", &["F2"]);
    for setup in [&broken, &other] {
        db.store.create_setup(USER, setup).await.unwrap();
    }
    let rows = db.raw.collection::<Document>("setups");
    let change = doc! { "$set": { "setup.followers": "broken" } };
    rows.update_one(doc! { "setup_id": "S1" }, change)
        .await
        .unwrap();

    let after = Setup {
        followers: setup("S2", "L2", &["F3"]).followers,
        ..other.clone()
    };
    db.store.change_setup(USER, &other, &after).await.unwrap();
    let third = setup("S3", "L3", &["F1"]);
    let taken = db.store.create_setup(USER, &third).await;
    assert_eq!(taken, Err(StoreError::AccountInUse));
    let found = db.store.found_setups(USER).await.unwrap();
    assert_eq!(found.rows, [after]);
    let names = found.unreadable.iter();
    let names: Vec<_> = names
        .map(|row| (row.setup_id.as_deref(), row.account.clone()))
        .collect();
    assert_eq!(names, [(Some("S1"), Some(account("L1")))]);
}
