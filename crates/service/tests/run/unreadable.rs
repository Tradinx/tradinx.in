//! Rows that this version cannot read, and a task that fails again and again.
//! Neither stops what does not depend on it, and neither goes on without a word.

use mongodb::bson::{doc, Bson, Document};
use tradinx::alerts::{AlertKind, SavedAlert, Solved};
use tradinx::store::StoreError;
use tradinx_core::{SetupState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::failing::{
    forget_the_last_order, holds, two_setups, until_told, without_the_last_order,
};
use crate::house::*;
use crate::logs;
use crate::world::{DAY, USER};

/// Puts this value into the row of S1, and gives the one before.
pub async fn put(house: &House, collection: &str, field: &str, value: impl Into<Bson>) -> Bson {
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

pub async fn until_open(house: &House, kind: AlertKind, is_open: bool) {
    let what = format!("{kind:?} is not open: {is_open}");
    house
        .pass_until(&what, || async {
            house.alert(kind).await.is_some() == is_open
        })
        .await;
}

pub async fn is_marked_as_done(house: &House, kind: AlertKind) {
    let done = Solved {
        kinds: vec![kind],
        account: None,
        key: None,
        setup_id: None,
        copy_id: None,
    };
    house.store().solve_alerts(USER, &done).await.unwrap();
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
    forget_the_last_order(&house).await;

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
    // The first alert can be from between the two, when the book still named it.
    house
        .pass_until("the lead is still known", || async {
            let unsaved = failed(&house).await.alert.unsaved;
            unsaved.iter().any(|(id, _)| id.is_empty())
        })
        .await;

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

/// Nobody finds the entry of S1 any more after midnight, unless it was read.
async fn unread_until_midnight(name: &str) -> (House, Service, Bson) {
    let (house, service) = two_setups(name).await;
    service.stop().await;
    house.world.time.pass(house.until_midnight() - 20);
    let service = house.start().await;
    in_charge(&service).await;
    put(&house, "copies", "state", "Unknown").await;
    let units = put(&house, "copies", "copy.units", "broken").await;
    until_open(&house, AlertKind::CopyUnreadable, true).await;
    (house, service, units)
}

#[tokio::test]
async fn a_copy_that_was_never_read_again_stays_told_after_midnight() {
    let (house, mut service, units) = unread_until_midnight("copy_midnight").await;
    service.told();
    for _ in 0..3 {
        house.pass(20).await;
        house.looked_at().await;
        assert!(house.alert(AlertKind::CopyUnreadable).await.is_some());
    }
    assert!(!service.told().contains(&AlertKind::CopyUnreadable));

    put(&house, "copies", "copy.units", units).await;
    until_open(&house, AlertKind::CopyUnreadable, false).await;
}

#[tokio::test]
async fn a_copy_that_was_never_read_again_stays_told_after_a_restart() {
    let (house, service, units) = unread_until_midnight("copy_restart").await;
    service.stop().await;
    house.world.time.pass(DAY);

    let mut service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    assert!(house.alert(AlertKind::CopyUnreadable).await.is_some());
    assert!(!service.told().contains(&AlertKind::CopyUnreadable));

    put(&house, "copies", "copy.units", units).await;
    until_open(&house, AlertKind::CopyUnreadable, false).await;
}

/// The user has looked, and nothing can come of that copy any more.
#[tokio::test]
async fn a_copy_from_yesterday_that_was_marked_as_done_is_not_told_again() {
    let (house, _service, _) = unread_until_midnight("copy_marked").await;
    house.pass(20).await;
    house.looked_at().await;
    is_marked_as_done(&house, AlertKind::CopyUnreadable).await;
    house.pass(60).await;
    house.looked_at().await;
    assert!(house.alert(AlertKind::CopyUnreadable).await.is_none());
}

/// Its order can still show up today.
#[tokio::test]
async fn an_exit_that_seemed_never_placed_and_cannot_be_read_is_told() {
    let (house, _service) = two_setups("settled_unread").await;
    put(&house, "copies", "state", "Rejected").await;
    put(&house, "copies", "copy.never_placed", 75_i64).await;
    house.looked_at().await;
    assert!(house.alert(AlertKind::CopyUnreadable).await.is_none());

    put(&house, "copies", "copy.units", "broken").await;

    until_open(&house, AlertKind::CopyUnreadable, true).await;
}

/// It is looked at again and again.
#[tokio::test]
async fn a_setup_that_cannot_be_read_is_logged_once() {
    logs::begin();
    let (house, _service) = two_setups("logged_once").await;
    house.add(&setup("S_LOGGED", "L3", &["F3"])).await;
    let rows = house.world.db.raw.collection::<Document>("setups");
    let change = doc! { "$set": { "setup.followers": "broken" } };
    let broken = rows.update_one(doc! { "setup_id": "S_LOGGED" }, change);
    broken.await.unwrap();
    until_open(&house, AlertKind::CopyingFailed, true).await;
    house.pass(120).await;
    house.looked_at().await;

    let lines = logs::with("S_LOGGED");
    assert_eq!(lines.len(), 1, "{lines:?}");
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
    // The alert is closed first.
    house
        .pass_until("it still counts as failing", || async {
            service.runner.health().failing_users == 0
        })
        .await;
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
    service.stop().await;
    house.world.time.break_nothing_off();
    let _service = house.start().await;
    until_open(&house, AlertKind::CopyingStopped, false).await;
}

/// F1 holds 75, and nothing works when the lead sells them.
pub async fn sold_while_nothing_works(name: &str) -> (House, Service) {
    let (house, service) = two_setups(name).await;
    house.world.time.break_off_always("UserLoop>::tick");
    until_open(&house, AlertKind::CopyingStopped, true).await;
    house.lead(Side::Sell, 75);
    (house, service)
}

/// The order book of the next day does not have the sale, so the alert is all
/// that is left of it.
pub async fn told_as_missed(house: &House) {
    let until_told = || {
        house.pass_until("nobody says that an exit may be missing", || async {
            let alert = house.alert(AlertKind::CopyingStopped).await;
            alert.is_some_and(|row| row.alert.text.contains("may be missing"))
        })
    };
    until_told().await;
    house.pass(180).await;
    // A task that loses its lease three times meanwhile is told as failing, until it
    // has worked for a minute. An alert that was closed does not come back.
    until_told().await;
    let alert = house.alert(AlertKind::CopyingStopped).await.unwrap().alert;
    for account in ["F1", "F2"] {
        assert!(alert.text.contains(account), "{}", alert.text);
    }
    assert_eq!(house.position("F1"), 75);
}

#[tokio::test]
async fn a_stop_over_night_stays_told_after_a_restart() {
    let (house, service) = sold_while_nothing_works("stopped_restart").await;
    service.stop().await;
    house.world.time.break_nothing_off();
    without_the_last_order(&house).await;
    house.world.time.pass(DAY);

    let mut service = house.start().await;
    told_as_missed(&house).await;
    let told = service.told().into_iter();
    let told = told.filter(|kind| *kind == AlertKind::CopyingStopped);
    assert_eq!(told.count(), 1);
    assert_eq!(service.runner.health().failing_users, 0);

    // The next start says nothing new.
    service.stop().await;
    let mut service = house.start().await;
    told_as_missed(&house).await;
    assert!(!service.told().contains(&AlertKind::CopyingStopped));

    is_marked_as_done(&house, AlertKind::CopyingStopped).await;
    house.pass(180).await;
    assert!(house.alert(AlertKind::CopyingStopped).await.is_none());
}

/// It fails on until the morning.
#[tokio::test]
async fn a_stop_over_night_stays_told_without_a_restart() {
    let (house, service) = sold_while_nothing_works("stopped_night").await;
    without_the_last_order(&house).await;
    house.world.time.pass(DAY);
    // The lease has ended, so the next term counts anew.
    house
        .pass_until("the task does not fail", || async {
            service.runner.health().failing_users == 1
        })
        .await;

    house.world.time.break_nothing_off();

    told_as_missed(&house).await;
    assert_eq!(service.runner.health().failing_users, 0);
}

/// The user marks it as done after midnight, while nothing works yet. The next
/// failure brings it back, and it still says that it began the day before.
#[tokio::test]
async fn a_stop_that_began_just_before_midnight_stays_told() {
    let (house, service) = two_setups("stopped_midnight").await;
    service.stop().await;
    house.world.time.pass(house.until_midnight() - 20);
    let service = house.start().await;
    in_charge(&service).await;
    house.world.time.pass(house.until_midnight());
    house.world.time.break_off_always("UserLoop>::tick");
    house.lead(Side::Sell, 75);
    house.until_alert(AlertKind::CopyingStopped).await;
    without_the_last_order(&house).await;
    house.pass(house.until_midnight() + 1).await;

    is_marked_as_done(&house, AlertKind::CopyingStopped).await;

    let alert = house.until_alert(AlertKind::CopyingStopped).await;
    assert!(alert.at >= midnight(), "{alert:?}");
    assert!(alert.first_at < midnight(), "{alert:?}");
    house.world.time.break_nothing_off();
    told_as_missed(&house).await;
}

/// The order book still has what was missed.
#[tokio::test]
async fn a_stop_that_ends_on_the_same_day_is_over() {
    let (house, service) = sold_while_nothing_works("stopped_day").await;
    service.stop().await;
    house.world.time.break_nothing_off();
    house.world.time.pass(3 * 3600);

    let _service = house.start().await;

    until_open(&house, AlertKind::CopyingStopped, false).await;
    holds(&house, "F1", 0).await;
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
