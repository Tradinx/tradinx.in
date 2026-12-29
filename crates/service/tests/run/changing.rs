//! Turning a setup off, and creating and changing one.

use std::time::Duration;

use mongodb::bson::doc;
use rust_decimal_macros::dec;
use tokio::time::sleep;
use tradinx::run::{Applied, ChangeError, LeftOpen, NotReady, TurnOnError, TurnedOff};
use tradinx_core::{CopyState, FollowerState, Setup, SetupError, SetupState, Side, Size};
use tradinx_fake_cirrus::Behaviour;

use crate::house::*;
use crate::world::{OTHER_USER, USER};

async fn turn_off(service: &Service, user_knows: bool) -> Result<TurnedOff, ChangeError> {
    in_time(service.runner.turn_off(USER, "S1", user_knows)).await
}

async fn apply(service: &Service, setup: &Setup) -> Result<Applied, ChangeError> {
    in_time(service.runner.apply(USER, setup)).await
}

#[tokio::test]
async fn a_setup_that_is_turned_off_copies_nothing() {
    let (house, service) = House::on("off_plain", &["F1"]).await;

    let done = turn_off(&service, false).await.unwrap();

    assert!(done.was_on && done.left_open.is_empty());
    assert_eq!(house.setup().await.state, SetupState::Off);
    house.lead(Side::Buy, 75);
    house.looked_at().await;
    assert_eq!(house.orders_of("F1").len(), 0);
    // Doing it again is no error.
    let again = turn_off(&service, false).await.unwrap();
    assert!(!again.was_on && !again.has_ended_a_start);
    let unknown = service.runner.turn_off(USER, "S9", false).await;
    assert_eq!(unknown, Err(ChangeError::NotFound));
    let of_another = service.runner.turn_off(OTHER_USER, "S1", false).await;
    assert_eq!(of_another, Err(ChangeError::NotFound));
}

/// Nobody exits them any more, so the user must say that this is known.
#[tokio::test]
async fn open_units_are_named_before_a_setup_is_turned_off() {
    let (house, service) = House::holding("off_holds", &["F1", "F2"], 75).await;

    let refused = turn_off(&service, false).await.unwrap_err();

    let ChangeError::HoldsCopied(named) = refused else {
        panic!("{refused:?}");
    };
    assert_eq!(named.open.len(), 2);
    assert!(named.open[0].contains("75 units") && named.open[0].contains("F1"));
    assert_eq!(house.setup().await.state, SetupState::On);

    let done = turn_off(&service, true).await.unwrap();
    assert_eq!((done.was_on, done.left_open), (true, named));
    house.lead(Side::Sell, 75);
    house.looked_at().await;
    assert_eq!(house.position("F1"), 75);
}

/// They were told to look whether it was done, so it must not be done later.
#[tokio::test]
async fn nothing_is_changed_for_a_caller_that_has_gone() {
    let (house, service) = House::on("change_gone", &["F1"]).await;
    let before = house.setup().await;
    let slow = doc! { "blockConnection": true, "blockTimeMS": 300 };
    let slow = house.world.db.fail("alwaysOn", "find", slow).await;
    let ask = |wanted: Option<Setup>| {
        let runner = service.runner.clone();
        tokio::spawn(async move {
            match wanted {
                Some(wanted) => drop(runner.apply(USER, &wanted).await),
                None => drop(runner.turn_off(USER, "S1", true).await),
            }
        })
    };
    // The task of the user is busy with this one.
    let first = ask(Some(before.clone()));
    sleep(Duration::from_millis(50)).await;
    let mut other = before.clone();
    other.followers[0].max_lots = 3;
    let gone = [ask(None), ask(Some(other))];
    sleep(Duration::from_millis(50)).await;
    gone.iter().for_each(|asked| asked.abort());
    in_time(first).await.unwrap();
    // This one waited behind them.
    let same = apply(&service, &before).await;
    house.world.db.stop_failing(slow).await;
    assert_eq!(same, Ok(Applied::Same));
    assert_eq!(house.setup().await, before);
}

/// Its order rests at the broker, and nothing of it has filled by now.
#[tokio::test]
async fn an_entry_that_may_still_fill_counts_as_open() {
    let (house, service) = House::on("off_waiting", &["F1"]).await;
    house.fake().script(Behaviour::RestUnfilled);
    house.lead(Side::Buy, 75);
    house
        .until("the entry was not sent", || async {
            let entries = house.entries("F1").await;
            entries.iter().any(|copy| copy.state == CopyState::Sent)
        })
        .await;
    let refused = turn_off(&service, false).await;
    let units = "75 units of I1 in account F1 that an open order may still add";
    let named = ChangeError::HoldsCopied(LeftOpen {
        open: vec![units.to_string()],
        ..LeftOpen::default()
    });
    assert_eq!(refused, Err(named));
}

/// The lead is not logged in, so it takes until the user gives up.
#[tokio::test]
async fn turning_off_ends_a_start_that_is_under_way() {
    let house = House::new("off_start", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    house.fake().stop_order_reads("L1", true);
    let begun = service.begin(false);
    house.pass(20).await;
    assert!(!begun.is_finished());

    let done = turn_off(&service, false).await.unwrap();

    assert!(done.has_ended_a_start && !done.was_on);
    let ended = in_time(begun).await.unwrap();
    assert_eq!(ended, Err(TurnOnError::TurnedOff));
    house.fake().stop_order_reads("L1", false);
    house.looked_at().await;
    assert_eq!(house.setup().await.state, SetupState::Off);
}

#[tokio::test]
async fn a_setup_is_created_and_changed_and_stays_off() {
    let house = House::new("apply_new", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    let mut wanted = setup("S2", "L2", &["F2"]);
    wanted.state = SetupState::On;
    wanted.followers[0].state = FollowerState::Stopped;

    assert_eq!(apply(&service, &wanted).await, Ok(Applied::Created));

    let saved = || async { house.store().setup(USER, "S2").await.unwrap().unwrap() };
    let first = saved().await;
    assert_eq!(first.state, SetupState::Off);
    assert_eq!(first.followers[0].state, FollowerState::On);
    assert_eq!(apply(&service, &wanted).await, Ok(Applied::Same));

    wanted.followers = setup("S2", "L2", &["F3", "F2"]).followers;
    wanted.followers[0].max_lots = 3;
    assert_eq!(apply(&service, &wanted).await, Ok(Applied::Changed));
    let changed = saved().await;
    assert_eq!(changed.followers, wanted.followers);
    assert_eq!(changed.state, SetupState::Off);
}

#[tokio::test]
async fn what_the_store_refuses_is_said() {
    let house = House::new("apply_bad", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    let refusal = |wanted: Setup| {
        let service = &service;
        async move { apply(service, &wanted).await.unwrap_err() }
    };

    let taken = refusal(setup("S2", "L2", &["F1"])).await;
    let follows = SetupError::AlreadyFollows(account("F1"));
    assert_eq!(taken, ChangeError::Invalid(follows));
    // The history of a setup belongs to its lead.
    let other_lead = refusal(setup("S1", "L2", &["F1"])).await;
    assert_eq!(other_lead, ChangeError::OtherLead(account("L1")));
    let nobody = refusal(setup("S2", "L2", &[])).await;
    assert_eq!(nobody, ChangeError::Invalid(SetupError::NoFollowers));
    assert_eq!(house.store().setups(USER).await.unwrap().len(), 1);
}

/// Changes count from the next entry. What the service has decided about a
/// follower stays.
#[tokio::test]
async fn limits_can_be_changed_while_a_setup_is_on() {
    let (house, service) = House::holding("apply_on", &["F1", "F2"], 75).await;
    house
        .change_setup(|setup| setup.followers[1].state = FollowerState::Stopped)
        .await;
    let mut wanted = setup("S1", "L1", &["F1", "F2"]);
    wanted.followers[0].size = Size::Multiplier(dec!(2));

    assert_eq!(apply(&service, &wanted).await, Ok(Applied::Changed));

    let saved = house.setup().await;
    assert_eq!(saved.state, SetupState::On);
    assert_eq!(saved.followers[1].state, FollowerState::Stopped);
    house.lead(Side::Buy, 75);
    house.until_held("F1", 225).await;

    for followers in [&["F1"][..], &["F1", "F3"], &["F1", "F2", "F3"]] {
        let refused = apply(&service, &setup("S1", "L1", followers)).await;
        assert_eq!(refused, Err(ChangeError::NotOff), "{followers:?}");
    }
    assert_eq!(house.setup().await, saved);
}

/// The follower is paused by the service at the same moment, for example.
#[tokio::test]
async fn a_change_at_the_same_time_is_not_lost() {
    let (house, service) = House::on("apply_race", &["F1", "F2"]).await;
    let mut wanted = setup("S1", "L1", &["F1", "F2"]);
    for lots in 1..20 {
        wanted.followers[0].max_lots = lots;
        let before = house.setup().await;
        let mut paused = before.clone();
        paused.followers[1].state = match lots % 2 {
            0 => FollowerState::On,
            _ => FollowerState::Paused { until: None },
        };
        let (applied, saved) = tokio::join!(
            apply(&service, &wanted),
            house.store().change_setup(USER, &before, &paused)
        );
        assert_eq!(applied, Ok(Applied::Changed));
        let after = house.setup().await;
        assert_eq!(after.followers[0].max_lots, lots);
        if saved.is_ok() {
            assert_eq!(after.followers[1].state, paused.followers[1].state);
        }
    }
}

#[tokio::test]
async fn without_the_lease_nothing_is_changed() {
    let (house, mut service) = House::on("change_nobody", &["F1"]).await;
    let second = house.start().await;
    let refused = ChangeError::NotReady(NotReady::NoFeed);
    assert_eq!(turn_off(&second, false).await, Err(refused.clone()));
    let wanted = setup("S2", "L2", &["F2"]);
    assert_eq!(apply(&second, &wanted).await, Err(refused));
    assert_eq!(house.setup().await.state, SetupState::On);
    service.stop.cancel();
    service.stopped().await;
}
