//! A pause stops entries and never exits. A follower that has stopped gets neither, and
//! what it holds then goes only when the user asks for it.

use std::future::Future;
use std::time::Duration;

use rust_decimal_macros::dec;
use tradinx::alerts::AlertKind;
use tradinx::run::{NotReady, Resumed, StateError};
use tradinx_core::{AccountId, Copy, CopyState, FollowerState, SetupState, Side, SkipReason};
use tradinx_fake_cirrus::Behaviour;

use crate::access_back::{remove, until_text};
use crate::daily_loss::{holding, until_paused};
use crate::done::done_for_sure;
use crate::exit_now::{all_is_over, one_refused, until_position};
use crate::house::*;
use crate::repeats::{sell_by_hand, turn_off, GIVEN_UP};
use crate::taking_over::by_hand;
use crate::world::USER;

const PAUSED: FollowerState = FollowerState::Paused { until: None };

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    PauseSetup,
    ResumeSetup,
    Pause,
    Resume,
    ResumeAll,
    Stop,
    StopAll,
}

/// For S1 and F1. `ResumeAll` and `StopAll` know that units are open.
pub fn ask(service: &Service, what: What) -> tokio::task::JoinHandle<Result<Resumed, StateError>> {
    let runner = service.runner.clone();
    let none = |()| Resumed::default();
    tokio::spawn(async move {
        let (user, id, f1) = (USER, "S1", &account("F1"));
        match what {
            What::PauseSetup => runner.pause_setup(user, id).await.map(none),
            What::ResumeSetup => runner.resume_setup(user, id).await.map(none),
            What::Pause => runner.pause_follower(user, id, f1).await.map(none),
            What::Resume => runner.resume_follower(user, id, f1, false).await,
            What::ResumeAll => runner.resume_follower(user, id, f1, true).await,
            What::Stop => runner.stop_follower(user, id, f1, false).await.map(none),
            What::StopAll => runner.stop_follower(user, id, f1, true).await.map(none),
        }
    })
}

pub async fn change(house: &House, service: &Service, what: What) -> Result<Resumed, StateError> {
    house.answered(ask(service, what)).await
}

pub async fn changed(house: &House, service: &Service, what: What) {
    let answer = change(house, service, what).await;
    assert_eq!(answer, Ok(Resumed::default()), "{what:?}");
}

/// The newest entry of a follower, once it has ended.
async fn ended(house: &House, follower: &str, entries: usize) -> Copy {
    let is_there = || async {
        let own = house.entries(follower).await;
        own.len() == entries && house.open_copies().await.is_empty()
    };
    house.pass_until("the entry has not ended", is_there).await;
    house.entries(follower).await.pop().unwrap()
}

/// The rules hold so many units for F1, which has own ones too.
async fn until_counted(house: &House, units: i64) {
    let is_counted =
        || async { house.held("F1").await == units && house.open_copies().await.is_empty() };
    house.pass_until("it is not copied", is_counted).await;
}

/// The lead buys twice and exits everything in three parts. Also after a restart.
#[tokio::test]
async fn a_pause_stops_entries_and_no_exits() {
    let pauses = [
        ("setup", What::PauseSetup, What::ResumeSetup, 0),
        ("follower", What::Pause, What::Resume, 75),
    ];
    for (name, pause, resume, others) in pauses {
        let (house, service) = House::holding(&format!("pause_{name}"), &["F1", "F2"], 150).await;
        changed(&house, &service, pause).await;
        changed(&house, &service, pause).await;
        service.stop().await;
        let service = house.start().await;
        in_charge(&service).await;
        house.looked_at().await;

        house.lead(Side::Buy, 75);

        let entry = ended(&house, "F1", 2).await;
        let why = match pause {
            What::PauseSetup => SkipReason::SetupPaused,
            _ => SkipReason::FollowerPaused,
        };
        assert_eq!((entry.state, entry.reason), (CopyState::Skipped, Some(why)));
        house.until_held("F2", 150 + others).await;
        house.lead(Side::Sell, 150);
        house.until_held("F1", 75).await;

        changed(&house, &service, resume).await;
        changed(&house, &service, resume).await;

        // Not what the lead has bought meanwhile.
        house.pass(GIVEN_UP).await;
        assert_eq!(house.position("F1"), 75, "{name}");
        house.lead(Side::Buy, 75);
        house.until_held("F1", 150).await;
        house.lead(Side::Sell, 150);
        for follower in ["F1", "F2"] {
            house.until_held(follower, 0).await;
            assert_eq!(house.position(follower), 0, "{name}");
        }
        assert_eq!(house.alerts().await, []);
    }
}

/// Neither an order that rests at the broker nor one that Cirrus wants later.
#[tokio::test]
async fn a_pause_ends_an_entry_that_is_on_its_way() {
    // Cirrus goes on refusing until the entry has ended.
    let (wait, times) = (Duration::from_secs(4), u32::MAX);
    let ways = [
        ("rests", Behaviour::RestUnfilled),
        ("later", Behaviour::AskToWait { wait, times }),
    ];
    for pause in [What::PauseSetup, What::Pause, What::StopAll] {
        for (name, way) in ways.clone() {
            let name = format!("pause_{name}_{pause:?}").to_lowercase();
            let (house, service) = House::on(&name, &["F1"]).await;
            house.fake().script(way);
            let sent = house.sends();
            house.lead(Side::Buy, 75);
            let is_sent = || async { house.sends() > sent };
            house.until("the entry was not sent", is_sent).await;

            changed(&house, &service, pause).await;

            let entry = ended(&house, "F1", 1).await;
            assert_eq!(
                (entry.state, entry.filled_units),
                (CopyState::Skipped, 0),
                "{name}"
            );
            let sent = house.sends();
            house.pass(GIVEN_UP).await;
            assert_eq!((house.sends(), house.position("F1")), (sent, 0), "{name}");
        }
    }
}

/// F1 has lost its limit today, and nobody can make it copy again before tomorrow.
#[tokio::test]
async fn a_follower_that_has_lost_its_limit_goes_on_tomorrow() {
    let (house, service) = holding("pause_loss", &["F1"]).await;
    house.price(dec!(80));
    until_paused(&house, "S1", "F1").await;
    let tomorrow = Resumed {
        paused_until: house.day().succ_opt(),
    };

    assert_eq!(change(&house, &service, What::Resume).await, Ok(tomorrow));
    until_paused(&house, "S1", "F1").await;

    // Also by way of a pause, and then it is told once.
    changed(&house, &service, What::Pause).await;
    assert_eq!(house.state_of("S1", "F1").await, PAUSED);
    assert_eq!(change(&house, &service, What::Resume).await, Ok(tomorrow));
    until_paused(&house, "S1", "F1").await;
    house.lead(Side::Buy, 75);
    assert_eq!(ended(&house, "F1", 2).await.state, CopyState::Skipped);
    house.price(dec!(100));
    house.until_tomorrow().await;
    assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);
}

/// The limit is reached in a pause of the user, and nobody was told.
#[tokio::test]
async fn a_loss_in_a_pause_is_told_when_the_user_resumes() {
    let (house, mut service) = holding("pause_told", &["F1"]).await;
    changed(&house, &service, What::Pause).await;
    house.price(dec!(80));
    house.looked_at().await;
    assert_eq!(service.told(), []);

    let answer = change(&house, &service, What::Resume).await;

    let paused_until = house.day().succ_opt();
    assert_eq!(answer, Ok(Resumed { paused_until }));
    let until = paused_until;
    let state = house.state_of("S1", "F1").await;
    assert_eq!(state, FollowerState::Paused { until });
    house.looked_at().await;
    assert_eq!(service.told(), [AlertKind::DailyLoss]);
}

/// The user must know of the units first. After that nothing exits them.
#[tokio::test]
async fn a_follower_that_has_stopped_gets_no_exits() {
    let (house, service) = House::holding("stop_holds", &["F1", "F2"], 75).await;
    let refused = change(&house, &service, What::Stop).await;
    assert_eq!(refused, Err(StateError::HoldsCopied));
    assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);

    changed(&house, &service, What::StopAll).await;
    changed(&house, &service, What::Stop).await;

    assert_eq!(house.state_of("S1", "F1").await, FollowerState::Stopped);
    house.lead(Side::Buy, 75);
    house.until_held("F2", 150).await;
    house.lead(Side::Sell, 150);
    house.until_held("F2", 0).await;
    let told = house.until_alert(AlertKind::ExitNeeded).await.alert;
    assert_eq!(told.units, Some(75));
    house.pass(GIVEN_UP).await;
    assert_eq!(
        (house.position("F1"), house.exits("F1").await),
        (75, vec![])
    );

    let service = {
        service.stop().await;
        house.start().await
    };
    in_charge(&service).await;
    house.looked_at().await;
    house.pass(GIVEN_UP).await;
    assert_eq!(house.position("F1"), 75);
}

/// Without units it stops at once, and copies again when it is resumed.
#[tokio::test]
async fn a_follower_without_units_stops_and_goes_on() {
    let (house, service) = House::on("stop_flat", &["F1", "F2"]).await;
    changed(&house, &service, What::Stop).await;
    house.lead(Side::Buy, 75);
    house.until_held("F2", 75).await;
    assert_eq!(house.entries("F1").await, []);

    changed(&house, &service, What::Resume).await;

    house.lead(Side::Buy, 75);
    house.until_held("F2", 150).await;
    house.until_held("F1", 75).await;
    house.lead(Side::Sell, 150);
    house.until_held("F1", 0).await;
    assert_eq!(house.position("F1"), 0);
}

/// Nothing is exited with the lead then, so there is nothing that they must know.
#[tokio::test]
async fn a_follower_of_a_setup_that_is_off_stops_at_once() {
    let (house, service) = House::holding("stop_off", &["F1"], 75).await;
    turn_off(&house).await;

    changed(&house, &service, What::Stop).await;

    let state = house.state_of("S1", "F1").await;
    assert_eq!(state, FollowerState::Stopped);
}

/// An exit that Cirrus wants later does not go once the follower has stopped.
#[tokio::test]
async fn no_exit_is_repeated_after_a_stop() {
    let (house, service) = House::holding("stop_repeat", &["F1"], 75).await;
    let wait = Duration::from_secs(4);
    // It is over only when the stop is saved.
    house.world.time.hold_wait(Some(wait));
    house.fake().script(Behaviour::AskToWait { wait, times: 1 });
    let sent = house.sends();
    house.lead(Side::Sell, 75);
    let is_sent = || async { house.sends() > sent };
    house.until("the exit was not sent", is_sent).await;
    let sent = house.sends();
    let refused = change(&house, &service, What::Stop).await;
    assert_eq!(refused, Err(StateError::HoldsCopied));

    changed(&house, &service, What::StopAll).await;
    house.world.time.hold_wait(None);

    let is_told = || async { house.alert(AlertKind::ExitNeeded).await.is_some() };
    house.pass_until("no alert", is_told).await;
    house.pass(GIVEN_UP).await;
    assert_eq!((house.sends(), house.position("F1")), (sent, 75));
}

/// The user has sold the units in the broker's app, or not, and has as many own ones.
/// So no rule may exit them after the follower goes on.
#[tokio::test]
async fn units_from_before_a_stop_go_only_by_hand_when_it_goes_on() {
    for is_sold in [true, false] {
        let name = format!("stop_again_{is_sold}");
        let (house, service) = House::holding(&name, &["F1"], 75).await;
        house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
        changed(&house, &service, What::StopAll).await;
        if is_sold {
            sell_by_hand(&house);
        }
        house.looked_at().await;
        let refused = change(&house, &service, What::Resume).await;
        assert_eq!(refused, Err(StateError::HoldsCopied));
        let before = house.position("F1");

        changed(&house, &service, What::ResumeAll).await;

        assert_eq!((house.held("F1").await, by_hand(&house).await), (0, 75));
        let told = house.until_alert(AlertKind::ExitNeeded).await.alert;
        assert_eq!(told.units, Some(75));
        assert!(told.text.contains("copying had stopped"), "{}", told.text);
        house.lead(Side::Buy, 75);
        until_counted(&house, 75).await;
        house.lead(Side::Sell, 150);
        until_counted(&house, 0).await;
        house.pass(GIVEN_UP).await;
        assert_eq!(house.position("F1"), before, "{is_sold}");
        if is_sold {
            let answer = done_for_sure(&house, &service, AlertKind::ExitNeeded).await;
            answer.unwrap();
            all_is_over(&house, 0, 75).await;
        } else {
            crate::exit_now::pressed(&house, &service).await.unwrap();
            until_position(&house, 75).await;
            all_is_over(&house, 0, 75).await;
        }
    }
}

/// Those that the follower had put aside before are no reason to ask again.
#[tokio::test]
async fn a_pause_changes_nothing_that_is_told_of_open_units() {
    let (house, service) = one_refused("pause_alert").await;
    let told = house.until_alert(AlertKind::ExitNeeded).await;

    changed(&house, &service, What::Pause).await;
    changed(&house, &service, What::Resume).await;
    changed(&house, &service, What::PauseSetup).await;

    house.looked_at().await;
    assert_eq!(house.alerts().await, [told]);
    crate::exit_now::pressed(&house, &service).await.unwrap();
    until_position(&house, 75).await;
}

async fn refused<T: PartialEq + std::fmt::Debug>(
    asked: impl Future<Output = Result<T, StateError>>,
    why: StateError,
) {
    assert_eq!(asked.await, Err(why));
}

#[tokio::test]
async fn it_says_why_not() {
    let (house, service) = House::on("pause_why", &["F1"]).await;
    let runner = &service.runner;
    let nobody = AccountId("F9".into());
    refused(runner.pause_setup(USER, "S9"), StateError::NotFound).await;
    let asked = runner.pause_follower(USER, "S1", &nobody);
    refused(asked, StateError::NoFollower).await;
    let asked = runner.stop_follower(USER, "S1", &nobody, true);
    refused(asked, StateError::NoFollower).await;
    // The lead is no follower.
    let lead = account("L1");
    let asked = runner.resume_follower(USER, "S1", &lead, true);
    refused(asked, StateError::NoFollower).await;
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    for what in [What::PauseSetup, What::ResumeSetup] {
        let answer = change(&house, &service, what).await;
        assert_eq!(answer, Err(StateError::IsOff), "{what:?}");
    }
    assert_eq!(house.setup().await.state, SetupState::Off);
    // A follower keeps its state for the next time.
    changed(&house, &service, What::Pause).await;
    house.turn_on(&service, "S1").await;
    assert_eq!(house.state_of("S1", "F1").await, PAUSED);
    changed(&house, &service, What::Stop).await;
    let answer = change(&house, &service, What::Pause).await;
    assert_eq!(answer, Err(StateError::HasStopped));
    assert_eq!(house.state_of("S1", "F1").await, FollowerState::Stopped);
}

/// The access is gone, and the setup cannot be saved as off.
#[tokio::test]
async fn a_setup_that_is_not_off_yet_is_not_resumed() {
    let (house, service) = House::on("pause_not_off", &["F1"]).await;
    house.world.db.refuse_setup("setups", Some("S1")).await;
    remove(&house).await;
    until_text(&house, "could not be saved as turned off").await;

    for what in [What::ResumeSetup, What::Pause, What::StopAll] {
        let answer = change(&house, &service, what).await;
        let away = StateError::NotReady(NotReady::BeingTurnedOff);
        assert_eq!(answer, Err(away), "{what:?}");
    }
}

/// Whoever has gone away does not know that it was done.
#[tokio::test]
async fn nothing_changes_for_a_caller_that_has_gone() {
    let (house, service) = House::on("pause_gone", &["F1"]).await;
    let asked = ask(&service, What::PauseSetup);
    tokio::task::yield_now().await;

    asked.abort();

    house.looked_at().await;
    assert_eq!(house.setup().await.state, SetupState::On);
}
