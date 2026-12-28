//! Accounts that Cirrus cannot trade in for a while.

use std::time::Duration;

use chrono::{DateTime, Utc};
use tradinx::alerts::AlertKind;
use tradinx_core::{CopyState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, FakeInstrument, Gate};

use crate::house::*;

/// Cirrus says it itself, so nobody has to open the stream again.
#[tokio::test]
async fn exit_with_a_lost_login_raises_an_alert() {
    let (house, mut service) = House::holding("lost_login", &["F1", "F2"], 75).await;
    let term = house.term().await;
    house.change_account("F1", |row| row.status = "login_required");
    house.lead(Side::Sell, 75);
    house.until_held("F2", 0).await;

    house
        .pass_until("nobody is told", || async {
            house.alert(AlertKind::LoginNeeded).await.is_some()
        })
        .await;
    let alert = house.alert(AlertKind::LoginNeeded).await.unwrap().alert;
    assert_eq!(alert.account, Some(account("F1")));
    assert!(alert.text.contains("F1") && alert.text.contains(INSTRUMENT));
    // Longer than an exit is tried. The lease is renewed all the time.
    for _ in 0..80 {
        house.pass(5).await;
    }
    assert_eq!(house.term().await, term);
    assert_eq!((house.held("F1").await, house.position("F1")), (75, 75));
    let told = service.told();
    let logins = told.iter().filter(|kind| **kind == AlertKind::LoginNeeded);
    assert_eq!(logins.count(), 1, "{told:?}");
    // A new set of snapshots asks for what is owed, and that waits too.
    house.new_stream().await;
    house.pass(10).await;
    assert_eq!(house.exits("F1").await.len(), 1);

    house.change_account("F1", |_| {});
    house
        .pass_until("the exit was not tried again", || async {
            house.held("F1").await == 0 && house.alerts().await.is_empty()
        })
        .await;
    assert_eq!(house.position("F1"), 0);
    let sold = house.orders_of("F1");
    assert_eq!(sold.iter().map(|order| order.filled).sum::<i64>(), 150);
}

/// The units are from an order that the lead has closed. That it has bought again
/// does not change this, and the new order was not copied.
#[tokio::test]
async fn owed_units_go_after_a_login_also_when_the_lead_is_in_again() {
    let (house, _service) = House::holding("in_again", &["F1"], 75).await;
    house.change_account("F1", |row| row.status = "login_required");
    house.looked_at().await;
    house.lead(Side::Sell, 75);
    house
        .pass_until("the exit has not failed", || async {
            // It is told before that, while the exit is still tried.
            house.alert(AlertKind::ExitNeeded).await.is_some()
                && house.open_copies().await.is_empty()
        })
        .await;
    house.lead(Side::Buy, 75);
    house
        .until("the entry was not skipped", || async {
            house.entries("F1").await.len() == 2
        })
        .await;
    let entry = house.entries("F1").await.remove(1);
    let why = (entry.state, entry.reason);
    assert_eq!(why, (CopyState::Skipped, Some(SkipReason::LoginNeeded)));
    // The new order has asked for the units once more, and that fails too.
    house
        .pass_until("the second exit has not failed", || async {
            house.exits("F1").await.len() == 2 && house.open_copies().await.is_empty()
        })
        .await;
    let streams = house.streams();

    house.change_account("F1", |_| {});
    house
        .pass_until("the exit was not tried again", || async {
            house.held("F1").await == 0 && house.alerts().await.is_empty()
        })
        .await;
    assert_eq!((house.position("F1"), house.streams()), (0, streams));
    assert_eq!(house.exits("F1").await.len(), 3);
    let filled = house.orders_of("F1").into_iter();
    assert_eq!(filled.filter(|order| order.filled > 0).count(), 2);
}

/// An entry of the time without a login is not sent later.
#[tokio::test]
async fn an_account_without_a_login_gets_no_entries() {
    let (house, _service) = House::on("no_login", &["F1", "F2"]).await;
    house.change_account("F2", |row| row.status = "login_required");
    house.looked_at().await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    let entry = house.entries("F2").await.remove(0);
    let why = (entry.state, entry.reason);
    assert_eq!(why, (CopyState::Skipped, Some(SkipReason::LoginNeeded)));

    house.change_account("F2", |_| {});
    // The first order after the login is copied, and only that one.
    house
        .pass_until("nothing is copied after the login", || async {
            if house.held("F2").await == 0 {
                house.lead_of("L1", OTHER, Side::Buy, 75);
            }
            house.held("F2").await > 0
        })
        .await;
    let of_old = |order: &&tradinx_fake_cirrus::FakeOrder| order.instrument == INSTRUMENT;
    assert_eq!(house.orders_of("F2").iter().filter(of_old).count(), 0);
}

/// The exit failed in the evening, and nothing of the lead comes any more.
#[tokio::test]
async fn an_exit_that_waited_for_the_market_is_sent_when_it_opens() {
    let (house, service) = House::holding("market_opens", &["F1"], 75).await;
    house.change_account("F1", |row| row.status = "login_required");
    house.lead(Side::Sell, 75);
    house
        .pass_until("the exit has not failed", || async {
            house.alert(AlertKind::ExitNeeded).await.is_some()
                && house.alert(AlertKind::LoginNeeded).await.is_some()
        })
        .await;
    service.kill();
    house.change_account("F1", |_| {});
    let instrument = FakeInstrument {
        exchange: "NSE".into(),
        ..FakeInstrument::new(INSTRUMENT, LOT, PRICE)
    };
    house.fake().add_instrument(instrument);
    let before_opening: DateTime<Utc> = "2027-01-18T03:44:40Z".parse().unwrap();
    let left = before_opening - house.world.db.clock.now();
    house.world.time.pass(left.num_seconds() as u64);
    let _service = house.start().await;
    let before = house.sends();
    house
        .pass_until("the alert stays", || async {
            house.alert(AlertKind::LoginNeeded).await.is_none()
        })
        .await;
    assert_eq!((house.held("F1").await, house.sends()), (75, before));
    // One that was made now would only fail or wait.
    assert_eq!(house.exits("F1").await.len(), 1);

    house
        .pass_until("the exit was not sent", || async {
            house.held("F1").await == 0
        })
        .await;
    let opens: DateTime<Utc> = "2027-01-18T03:45:00Z".parse().unwrap();
    assert!(house.world.db.clock.now() >= opens);
    assert_eq!((house.position("F1"), house.sends()), (0, before + 1));
}

/// The lead is out, and Cirrus takes no exit for so long that it fails.
async fn exit_fails(house: &House) {
    // The first look at the markets is over. It asks for what is owed too.
    house.looked_at().await;
    let wait = Duration::from_secs(30 * 60);
    house.fake().script(Behaviour::AskToWait { wait, times: 1 });
    house.lead(Side::Sell, 75);
    house.until_alert(AlertKind::ExitNeeded).await;
    house.pass(10).await;
    assert_eq!(
        (house.held("F1").await, house.exits("F1").await.len()),
        (75, 1)
    );
}

/// Neither a login nor an opening comes, only a new set of snapshots.
#[tokio::test]
async fn an_exit_that_has_failed_is_sent_with_the_next_set() {
    let (house, _service) = House::holding("next_set", &["F1"], 75).await;
    exit_fails(&house).await;

    house.new_stream().await;

    house
        .pass_until("the exit was not sent again", || async {
            house.held("F1").await == 0 && house.alerts().await.is_empty()
        })
        .await;
    assert_eq!(
        (house.position("F1"), house.exits("F1").await.len()),
        (0, 2)
    );
}

/// The stream lasts, so only the opening asks for it. Oil is traded from 9:00,
/// and most of the others from 9:15.
#[tokio::test]
async fn an_exit_that_has_failed_is_sent_at_the_next_opening() {
    let (house, service) = House::holding("next_opening", &["F1"], 75).await;
    service.kill();
    let oil = FakeInstrument {
        exchange: "MCX".into(),
        ..FakeInstrument::new(INSTRUMENT, LOT, PRICE)
    };
    house.fake().add_instrument(oil);
    // A Monday, 9:05 in India.
    let morning: DateTime<Utc> = "2027-01-18T03:35:00Z".parse().unwrap();
    let left = morning - house.world.db.clock.now();
    house.world.time.pass(left.num_seconds() as u64);
    let service = house.start().await;
    in_charge(&service).await;
    // An order that comes after the first set is skipped, so the set is used.
    house.lead_of("L1", OTHER, Side::Buy, 75);
    house
        .until("the set is not used", || async {
            house.entries("F1").await.len() == 2
        })
        .await;
    exit_fails(&house).await;
    let streams = house.streams();
    let opens: DateTime<Utc> = "2027-01-18T03:45:00Z".parse().unwrap();
    let left = (opens - house.world.db.clock.now()).num_seconds();
    house.pass(left as u64 - 5).await;
    assert_eq!(house.exits("F1").await.len(), 1);

    house
        .pass_until("the exit was not sent again", || async {
            house.held("F1").await == 0
        })
        .await;
    assert!(house.world.db.clock.now() >= opens);
    assert_eq!((house.position("F1"), house.streams()), (0, streams));
}

/// Nobody knows yet what the open exit leaves for the next one. When it fails,
/// no fill, no login and no new connection would ask for its units again.
#[tokio::test]
async fn units_of_an_exit_that_fails_after_a_reconnect_are_asked_for_again() {
    let (house, _service) = House::holding("open_at_ready", &["F1"], 150).await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRequest(gate.clone()));
    let refuse = Behaviour::RefuseTimes {
        code: "invalid_request",
        times: 1,
    };
    house.fake().script(refuse);
    house.lead(Side::Sell, 75);
    gate.reached().await;
    house.new_stream().await;
    // What is owed was looked at some times by now.
    house.looked_at().await;
    assert_eq!(house.exits("F1").await.len(), 1);
    let streams = house.streams();

    gate.open();

    house
        .pass_until("the units are not asked for again", || async {
            house.held("F1").await == 75
        })
        .await;
    house.until_held("F1", 75).await;
    let exits = house.exits("F1").await;
    let states: Vec<_> = exits.iter().map(|exit| exit.state).collect();
    assert_eq!(states, [CopyState::Rejected, CopyState::Copied]);
    assert_eq!(house.streams(), streams);
    assert!(house.alerts().await.is_empty());
}
