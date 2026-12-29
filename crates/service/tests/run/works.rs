//! The service works again after a stop, and not everything that was missed can
//! be made up for.

use mongodb::bson::{doc, Document};
use tradinx::alerts::AlertKind;
use tradinx_core::{Setup, SetupState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::failing::{holds, two_setups, without_the_last_order};
use crate::house::*;
use crate::logs;
use crate::unreadable::{is_marked_as_done, sold_while_nothing_works, told_as_missed, until_open};
use crate::world::{DAY, USER};

/// A task that ran for so many seconds counts as working.
const A_MINUTE: i64 = 60;

/// Whoever works from now on has connected after this call.
async fn connected_anew(house: &House) {
    let sets = house.fake().snapshot_sets();
    house
        .pass_until("nobody connects again", || async {
            house.fake().snapshot_sets() > sets + 1
        })
        .await;
}

/// The lead sold while nothing worked, and must log in by the time it does
/// again. So nobody has read its orders.
async fn works_without_the_lead(name: &str, is_restarted: bool) -> (House, Service) {
    let (house, service) = sold_while_nothing_works(name).await;
    house.change_account("L1", |row| row.status = "login_required");
    let service = match is_restarted {
        true => {
            service.stop().await;
            house.world.time.break_nothing_off();
            house.start().await
        }
        false => {
            connected_anew(&house).await;
            house.world.time.break_nothing_off();
            service
        }
    };
    in_charge(&service).await;
    house.pass(180).await;
    // A slow answer of the database can begin the time once more.
    house
        .pass_until("it does not work", || async {
            service.runner.health().failing_users == 0
        })
        .await;
    let alert = house.alert(AlertKind::CopyingStopped).await;
    let text = alert.expect("the sale may still be missing").alert.text;
    assert!(text.starts_with("Copying has stopped"), "{text}");
    (house, service)
}

#[tokio::test]
async fn a_stop_is_over_once_the_orders_of_every_lead_were_read() {
    for (name, is_restarted) in [("lead_back", false), ("lead_back_restart", true)] {
        let (house, _service) = works_without_the_lead(name, is_restarted).await;

        house.change_account("L1", |_| {});

        holds(&house, "F1", 0).await;
        until_open(&house, AlertKind::CopyingStopped, false).await;
    }
}

/// Its order book of the next day does not have the sale.
#[tokio::test]
async fn a_stop_stays_told_when_the_orders_of_a_lead_were_not_read_that_day() {
    for (name, is_restarted) in [("lead_away", false), ("lead_away_restart", true)] {
        let (house, service) = works_without_the_lead(name, is_restarted).await;
        without_the_last_order(&house).await;
        house.world.time.pass(DAY);
        house.change_account("L1", |_| {});

        told_as_missed(&house).await;
        drop(service);
    }
}

/// Without an access nobody reads the orders of L1 either. The day can end before
/// the user logs in again.
#[tokio::test]
async fn a_stop_stays_told_when_the_access_is_removed_and_given_again() {
    let cases = [
        ("out_at_once", 0, false),
        ("out_a_while", 20, false),
        ("out_over_night", 20, true),
    ];
    for (name, seconds, is_night) in cases {
        let (house, _service) = works_without_the_lead(name, false).await;
        house.fake().script(Behaviour::RevokeAccess);
        house.until_alert(AlertKind::AccessRemoved).await;
        house.pass(seconds).await;
        assert!(house.alert(AlertKind::CopyingStopped).await.is_some());
        without_the_last_order(&house).await;
        if is_night {
            house.world.time.pass(DAY);
            told_as_missed(&house).await;
        }

        house.world.logged_in(USER).await;
        house.looked_at().await;
        house.pass(20).await;

        assert!(house.alert(AlertKind::CopyingStopped).await.is_some());
        if !is_night {
            house.world.time.pass(DAY);
        }
        house.change_account("L1", |_| {});
        told_as_missed(&house).await;
    }
}

/// S1 is off by then. It still holds what it has copied, so its lead counts.
#[tokio::test]
async fn the_lead_of_a_setup_that_is_off_counts_only_while_units_are_held() {
    let (house, service) = two_setups("off_leads").await;
    house.add(&setup("S3", "L3", &["F3"])).await;
    house.change_account("L3", |row| row.status = "login_required");
    house.world.time.break_off_always("UserLoop>::tick");
    until_open(&house, AlertKind::CopyingStopped, true).await;
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    house.change_account("L1", |row| row.status = "login_required");
    connected_anew(&house).await;
    house.world.time.break_nothing_off();
    house.pass(180).await;
    assert!(house.alert(AlertKind::CopyingStopped).await.is_some());

    house.change_account("L1", |_| {});
    until_open(&house, AlertKind::CopyingStopped, false).await;
    drop(service);
}

/// Another follower has taken the place of the one that still holds the units.
#[tokio::test]
async fn accounts_that_hold_copied_units_are_named_whoever_follows_now() {
    let (house, service) = sold_while_nothing_works("replaced").await;
    service.stop().await;
    house.world.time.break_nothing_off();
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    house
        .change_setup(|setup| setup.followers[0].account = account("F9"))
        .await;
    without_the_last_order(&house).await;
    house.world.time.pass(DAY);

    let _service = house.start().await;

    told_as_missed(&house).await;
    let alert = house.alert(AlertKind::CopyingStopped).await.unwrap().alert;
    let named = "F9, F1 with the lead L1";
    assert!(alert.text.contains(named), "{}", alert.text);
}

/// Nothing is copied by then, whatever the service does.
#[tokio::test]
async fn copying_is_not_said_to_work_while_the_access_is_gone() {
    let (house, service) = sold_while_nothing_works("works_out").await;
    service.stop().await;
    house.world.time.break_nothing_off();
    without_the_last_order(&house).await;
    house.world.time.pass(DAY);
    house.fake().script(Behaviour::RevokeAccess);

    let mut service = house.start().await;

    house.until_alert(AlertKind::AccessRemoved).await;
    told_as_missed(&house).await;
    let alert = house.alert(AlertKind::CopyingStopped).await.unwrap().alert;
    assert!(!alert.text.contains("works again"), "{}", alert.text);
    let told = service.told().into_iter();
    let told = told.filter(|kind| *kind == AlertKind::CopyingStopped);
    assert_eq!(told.count(), 1);

    // The next start with a login says nothing new.
    service.stop().await;
    house.world.logged_in(USER).await;
    let mut service = house.start().await;
    house.pass_with_looks(180).await;
    assert!(!service.told().contains(&AlertKind::CopyingStopped));
    let after = house.alert(AlertKind::CopyingStopped).await.unwrap().alert;
    assert_eq!(after, alert);
}

/// The database was away for so long that the alert was not saved either. The
/// orders of L1 are not read yet, so it is saved now.
#[tokio::test]
async fn a_stop_that_was_not_saved_is_told_while_the_orders_of_a_lead_are_missing() {
    let (house, service) = two_setups("not_saved").await;
    house.change_account("L1", |row| row.status = "login_required");
    let db = &house.world.db;
    db.refuse_inserts("alerts", true).await;
    house.world.time.break_off_always("UserLoop>::tick");
    house
        .pass_until("the task does not fail", || async {
            service.runner.health().failing_users == 1
        })
        .await;
    connected_anew(&house).await;
    house.world.time.break_nothing_off();
    db.refuse_inserts("alerts", false).await;

    until_open(&house, AlertKind::CopyingStopped, true).await;

    house.change_account("L1", |_| {});
    until_open(&house, AlertKind::CopyingStopped, false).await;
}

/// The failures are remembered for a while after that, but the user has looked.
#[tokio::test]
async fn a_stop_that_the_user_marked_as_done_is_not_saved_again() {
    let (house, service) = two_setups("not_again").await;
    house.change_account("L1", |row| row.status = "login_required");
    let db = &house.world.db;
    db.refuse_inserts("alerts", true).await;
    house.world.time.break_off_always("UserLoop>::tick");
    house
        .pass_until("the task does not fail", || async {
            service.runner.health().failing_users == 1
        })
        .await;
    connected_anew(&house).await;
    house.world.time.break_nothing_off();
    db.refuse_inserts("alerts", false).await;
    until_open(&house, AlertKind::CopyingStopped, true).await;

    is_marked_as_done(&house, AlertKind::CopyingStopped).await;

    house.looked_at().await;
    assert!(house.alert(AlertKind::CopyingStopped).await.is_none());
}

/// The third failure in a row could not be saved, and the fourth was. The user has
/// looked before the next try, which then works.
#[tokio::test]
async fn a_stop_marked_as_done_before_the_next_try_is_not_saved_again() {
    let (house, service) = two_setups("done_early").await;
    house.change_account("L1", |row| row.status = "login_required");
    let db = &house.world.db;
    db.refuse_inserts("alerts", true).await;
    house.world.time.break_off_always("UserLoop>::tick");
    house
        .pass_until("the task does not fail", || async {
            service.runner.health().failing_users == 1
        })
        .await;
    db.refuse_inserts("alerts", false).await;
    // The next try is after 4 seconds, and the one after that 8 seconds later.
    house.pass(6).await;
    house
        .until("the stop is not saved", || async {
            house.alert(AlertKind::CopyingStopped).await.is_some()
        })
        .await;
    house.world.time.break_nothing_off();

    is_marked_as_done(&house, AlertKind::CopyingStopped).await;

    house.looked_at().await;
    assert!(house.alert(AlertKind::CopyingStopped).await.is_none());
}

/// The failures are only in memory, so a restart right after that forgets them.
#[tokio::test]
async fn a_stop_that_was_not_saved_is_told_after_a_restart_too() {
    let (house, mut service) = two_setups("not_saved_restart").await;
    house.change_account("L1", |row| row.status = "login_required");
    let db = &house.world.db;
    db.refuse_inserts("alerts", true).await;
    house.world.time.break_off_always("UserLoop>::tick");
    house
        .pass_until("the task does not fail", || async {
            service.runner.health().failing_users == 1
        })
        .await;
    house.lead(Side::Sell, 75);
    house.world.time.break_nothing_off();
    db.refuse_inserts("alerts", false).await;
    let began = db.clock.now();

    until_open(&house, AlertKind::CopyingStopped, true).await;

    let took = (db.clock.now() - began).num_seconds();
    assert!(took < A_MINUTE, "it is saved after {took} seconds");
    let told = service.told().into_iter();
    let told = told.filter(|kind| *kind == AlertKind::CopyingStopped);
    assert_eq!(told.count(), 1);
    service.stop().await;
    let service = house.start().await;
    in_charge(&service).await;
    without_the_last_order(&house).await;
    house.pass(180).await;
    assert!(house.alert(AlertKind::CopyingStopped).await.is_some());

    // The user has looked, and nothing brings it back that day.
    is_marked_as_done(&house, AlertKind::CopyingStopped).await;
    house.pass(180).await;
    assert!(house.alert(AlertKind::CopyingStopped).await.is_none());
}

/// The same with a sale of the day before. The alert is from the next day then,
/// and the order book of that day does not have the sale.
#[tokio::test]
async fn a_stop_over_midnight_that_was_not_saved_is_told_after_a_restart_too() {
    // The task can fail once more after midnight, and that saves the alert.
    for (name, fails_again) in [("not_saved_night", false), ("saved_next_day", true)] {
        not_saved_before_midnight(name, fails_again).await;
    }
}

async fn not_saved_before_midnight(name: &str, fails_again: bool) {
    let (house, service) = two_setups(name).await;
    house.world.time.pass(house.until_midnight() - 120);
    in_charge(&service).await;
    house.looked_at().await;
    let db = &house.world.db;
    db.refuse_inserts("alerts", true).await;
    house.world.time.break_off_always("UserLoop>::tick");
    house
        .pass_until("the task does not fail", || async {
            service.runner.health().failing_users == 1
        })
        .await;
    house.lead(Side::Sell, 75);
    without_the_last_order(&house).await;
    house.pass(house.until_midnight() + 1).await;
    if fails_again {
        db.refuse_inserts("alerts", false).await;
        until_open(&house, AlertKind::CopyingStopped, true).await;
    }
    house.world.time.break_nothing_off();
    db.refuse_inserts("alerts", false).await;
    until_open(&house, AlertKind::CopyingStopped, true).await;
    if fails_again {
        house.looked_at().await;
        house.pass(20).await;
    }

    service.stop().await;
    let _service = house.start().await;

    told_as_missed(&house).await;
}

/// The database is back only after midnight, and the task still fails. So a failure
/// of the new day is the first that is saved, and no task has worked since.
#[tokio::test]
async fn a_stop_that_is_saved_only_after_midnight_still_began_before_it() {
    let (house, service) = two_setups("saved_failing").await;
    house.world.time.pass(house.until_midnight() - 120);
    in_charge(&service).await;
    house.looked_at().await;
    let db = &house.world.db;
    db.refuse_inserts("alerts", true).await;
    house.world.time.break_off_always("UserLoop>::tick");
    house
        .pass_until("the task does not fail", || async {
            service.runner.health().failing_users == 1
        })
        .await;
    house.lead(Side::Sell, 75);
    without_the_last_order(&house).await;
    house.pass(house.until_midnight() + 1).await;
    db.refuse_inserts("alerts", false).await;
    until_open(&house, AlertKind::CopyingStopped, true).await;
    service.stop().await;
    house.world.time.break_nothing_off();

    let _service = house.start().await;

    told_as_missed(&house).await;
}

/// It is looked at every second while the orders of a lead are missing.
#[tokio::test]
async fn a_book_that_cannot_be_read_is_logged_once() {
    logs::begin();
    let (house, service) = two_setups("book_logged").await;
    house.add(&setup("S_BOOK", "L3", &["F3"])).await;
    house.turn_on(&service, "S_BOOK").await;
    let on = house.store().setup(USER, "S_BOOK").await.unwrap().unwrap();
    let off = Setup {
        state: SetupState::Off,
        ..on.clone()
    };
    house.store().change_setup(USER, &on, &off).await.unwrap();
    house.change_account("L3", |row| row.status = "login_required");
    let rows = house.world.db.raw.collection::<Document>("books");
    let change = doc! { "$set": { "book": "broken" } };
    let broken = rows.update_one(doc! { "setup_id": "S_BOOK" }, change).await;
    assert_eq!(broken.unwrap().modified_count, 1);
    house.world.time.break_off_always("UserLoop>::tick");
    until_open(&house, AlertKind::CopyingStopped, true).await;
    connected_anew(&house).await;
    house.world.time.break_nothing_off();
    house.pass(180).await;

    // Units of it may be open.
    assert!(house.alert(AlertKind::CopyingStopped).await.is_some());
    let lines = logs::with("S_BOOK");
    assert_eq!(lines.len(), 1, "{lines:?}");
}

/// The user has turned the setup off to exit something by hand, as the alert says.
#[tokio::test]
async fn a_stop_is_over_with_the_setups_off() {
    let (house, _service) = two_setups("all_off").await;
    house.world.time.break_off_always("UserLoop>::tick");
    until_open(&house, AlertKind::CopyingStopped, true).await;
    for id in ["S1", "S2"] {
        let before = house.store().setup(USER, id).await.unwrap().unwrap();
        let off = Setup {
            state: SetupState::Off,
            ..before.clone()
        };
        let changed = house.store().change_setup(USER, &before, &off).await;
        changed.unwrap();
    }
    house.world.time.break_nothing_off();
    until_open(&house, AlertKind::CopyingStopped, false).await;
}
