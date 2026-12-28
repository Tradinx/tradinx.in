//! Rows that this version cannot read, and a task that fails again and again.
//! Neither stops what does not depend on it, and neither goes on without a word.

use mongodb::bson::{doc, Bson, Document};
use tradinx::alerts::{AlertKind, SavedAlert};
use tradinx::store::StoreError;
use tradinx_core::{SetupState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::failing::{holds, two_setups, until_told, without_the_last_order};
use crate::house::*;
use crate::world::USER;

/// Puts this value into the row of S1, and gives the one before.
async fn put(house: &House, collection: &str, field: &str, value: impl Into<Bson>) -> Bson {
    let rows = house.world.db.raw.collection::<Document>(collection);
    let filter = doc! { "setup_id": "S1" };
    let change = doc! { "$set": { field: value.into() } };
    let before = rows.find_one_and_update(filter, change).await.unwrap();
    let mut value = Bson::Document(before.unwrap());
    for name in field.split('.') {
        value = value.as_document().unwrap().get(name).unwrap().clone();
    }
    value
}

async fn until_open(house: &House, kind: AlertKind, is_open: bool) {
    let what = format!("{kind:?} is not open: {is_open}");
    house
        .pass_until(&what, || async {
            house.alert(kind).await.is_some() == is_open
        })
        .await;
}

async fn failed(house: &House) -> SavedAlert {
    until_told(house, true).await;
    house.alert(AlertKind::CopyingFailed).await.unwrap()
}

#[tokio::test]
async fn a_setup_that_cannot_be_read_stops_no_other() {
    let (house, mut service) = two_setups("setup_unread").await;
    service.told();
    let followers = put(&house, "setups", "setup.followers", "broken").await;
    let alert = failed(&house).await.alert;
    assert_eq!(alert.setup_id.as_deref(), Some("S1"));
    assert_eq!(alert.account, Some(account("L1")));
    assert!(alert.text.contains("cannot be read"), "{}", alert.text);
    house.lead(Side::Sell, 75);
    house.lead_of("L2", INSTRUMENT, Side::Sell, 75);

    holds(&house, "F2", 0).await;
    house.pass(120).await;
    assert_eq!(house.position("F1"), 75);
    let told = service.told().into_iter();
    let told = told.filter(|kind| *kind == AlertKind::CopyingFailed);
    assert_eq!(told.count(), 1);

    put(&house, "setups", "setup.followers", followers).await;
    holds(&house, "F1", 0).await;
    until_told(&house, false).await;
}

/// Nothing says who leads it, but its book does.
#[tokio::test]
async fn an_order_that_a_setup_missed_while_it_was_unreadable_is_told() {
    let (house, _service) = two_setups("setup_missed").await;
    let setup = put(&house, "setups", "setup", "broken").await;
    let alert = failed(&house).await.alert;
    assert_eq!(alert.account, Some(account("L1")));
    house.lead(Side::Sell, 75);
    let has_it = || async { !failed(&house).await.alert.unsaved.is_empty() };
    house.until("the order is not kept", has_it).await;
    without_the_last_order(&house).await;
    house.new_stream().await;

    put(&house, "setups", "setup", setup).await;
    house
        .pass_until("no exit is named as missing", || async {
            let text = failed(&house).await.alert.text;
            text.contains("may be missing")
        })
        .await;
    assert_eq!(house.position("F1"), 75);
}

/// Not even the lead is known, so any trade may have been its own.
#[tokio::test]
async fn without_a_lead_nobody_says_that_nothing_is_missing() {
    let (house, _service) = two_setups("no_lead").await;
    let setup = put(&house, "setups", "setup", "broken").await;
    let lead = put(&house, "books", "lead", 1).await;
    failed(&house).await;

    put(&house, "books", "lead", lead).await;
    put(&house, "setups", "setup", setup).await;
    house
        .pass_until("no exit is named as missing", || async {
            let text = failed(&house).await.alert.text;
            text.contains("may be missing")
        })
        .await;
}

#[tokio::test]
async fn a_setup_that_cannot_be_read_keeps_no_other_on() {
    let (house, _service) = two_setups("unread_out").await;
    let setup = put(&house, "setups", "setup", "broken").await;
    failed(&house).await;
    house.fake().script(Behaviour::RevokeAccess);

    let alert = house.until_alert(AlertKind::AccessRemoved).await.alert;
    for follower in ["F1", "F2"] {
        assert!(alert.text.contains(follower), "{}", alert.text);
    }
    let other = house.store().setup(USER, "S2").await.unwrap().unwrap();
    assert_eq!(other.state, SetupState::Off);
    put(&house, "setups", "setup", setup).await;
    house
        .pass_until("S1 stays on", || async {
            house.setup().await.state == SetupState::Off
        })
        .await;
}

/// As an older version finds an alert of a newer one.
#[tokio::test]
async fn an_alert_of_an_unknown_kind_stops_nothing() {
    let (house, service) = two_setups("unknown_kind").await;
    let rows = house.world.db.raw.collection::<Document>("alerts");
    let row = doc! { "user": USER, "kind": "OfALaterVersion", "is_open": true };
    rows.insert_one(row).await.unwrap();
    house.new_stream().await;
    house.lead_of("L2", INSTRUMENT, Side::Sell, 75);
    holds(&house, "F2", 0).await;

    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    house.lead(Side::Sell, 75);
    until_open(&house, AlertKind::ExitNeeded, true).await;
    house.answered(service.begin(true)).await.unwrap();
    assert!(house.alert(AlertKind::LeftBehind).await.is_some());
}

/// The entry of S1 is saved as one that is still open.
#[tokio::test]
async fn a_copy_that_cannot_be_read_stops_no_other() {
    let (house, mut service) = two_setups("copy_unread").await;
    service.told();
    put(&house, "copies", "state", "Sent").await;
    let units = put(&house, "copies", "copy.units", "broken").await;

    until_open(&house, AlertKind::CopyUnreadable, true).await;
    let alert = house.alert(AlertKind::CopyUnreadable).await.unwrap().alert;
    assert_eq!(alert.setup_id.as_deref(), Some("S1"));
    assert!(alert.text.contains("F1"), "{}", alert.text);
    for lead in ["L1", "L2"] {
        house.lead_of(lead, INSTRUMENT, Side::Sell, 75);
    }
    for follower in ["F1", "F2"] {
        holds(&house, follower, 0).await;
    }
    house.pass(120).await;
    let told = service.told().into_iter();
    let told = told.filter(|kind| *kind == AlertKind::CopyUnreadable);
    assert_eq!(told.count(), 1);

    put(&house, "copies", "copy.units", units).await;
    put(&house, "copies", "state", "Copied").await;
    until_open(&house, AlertKind::CopyUnreadable, false).await;
}

/// It breaks off at every look, before anything is copied.
#[tokio::test]
async fn a_task_that_fails_again_and_again_is_told() {
    let (house, mut service) = two_setups("task_fails").await;
    service.told();
    assert_eq!(service.runner.health().failing_users, 0);
    house.world.time.break_off_always("UserLoop>::tick");
    until_open(&house, AlertKind::CopyingStopped, true).await;
    assert_eq!(service.runner.health().failing_users, 1);
    house.pass(180).await;
    let told = service.told().into_iter();
    let told = told.filter(|kind| *kind == AlertKind::CopyingStopped);
    assert_eq!(told.count(), 1);

    house.world.time.break_nothing_off();
    house.lead(Side::Sell, 75);
    holds(&house, "F1", 0).await;
    until_open(&house, AlertKind::CopyingStopped, false).await;
    assert_eq!(service.runner.health().failing_users, 0);
}

/// It starts well each time, and breaks off a few seconds later.
#[tokio::test]
async fn a_task_that_works_for_seconds_only_is_told_too() {
    let (house, _service) = two_setups("task_seconds").await;
    house.world.time.break_off_always("UserLoop>::on_order");
    for _ in 0..12 {
        house.lead_of("L2", OTHER, Side::Buy, 75);
        house.looked_at().await;
    }
    assert!(house.alert(AlertKind::CopyingStopped).await.is_some());
}

/// The next version works, and finds the alert of the one before.
#[tokio::test]
async fn an_alert_about_a_failing_task_ends_after_a_restart() {
    let (house, service) = two_setups("task_restart").await;
    house.world.time.break_off_always("UserLoop>::tick");
    until_open(&house, AlertKind::CopyingStopped, true).await;
    service.kill();
    house.world.time.break_nothing_off();
    house.world.time.pass(LEASE);
    let _service = house.start().await;
    until_open(&house, AlertKind::CopyingStopped, false).await;
}

/// The database answers, and says something that no other try changes.
#[tokio::test]
async fn setups_that_are_never_read_are_told() {
    let (house, _service) = two_setups("never_read").await;
    // Each find in a view that fails gives an error with a code.
    let raw = &house.world.db.raw;
    raw.collection::<Document>("copies").drop().await.unwrap();
    let fails = vec![doc! { "$project": { "x": { "$divide": [1, 0] } } }];
    let view = doc! { "create": "copies", "viewOn": "books", "pipeline": fails };
    raw.run_command(view).await.unwrap();
    let read = house.store().open_copies(USER).await;
    assert!(matches!(read, Err(StoreError::Database(_))), "{read:?}");
    until_open(&house, AlertKind::CopyingStopped, true).await;
}
