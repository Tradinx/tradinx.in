//! "Exit all": everything copied goes once, and then the follower stops. When an exit
//! fails it is paused, and the alert names what is left.

use tradinx::alerts::AlertKind;
use tradinx::run::{AllAsked, ExitNowError, Resumed, StateError, Unfit};
use tradinx_core::{CopyState, FollowerState, OrderState, SetupState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, Gate, Settlement};

use crate::access_back::remove;
use crate::exit_now::{answered_and_held, pressed, refused, unfit};
use crate::house::*;
use crate::pausing::{change, changed, What};
use crate::repeats::{no_answer, sell_by_hand, GIVEN_UP};
use crate::taking_over::by_hand;
use crate::world::{HOUR, USER};

type Answer = Result<AllAsked, StateError>;

pub const PAUSED: FollowerState = FollowerState::Paused { until: None };

fn press(service: &Service) -> tokio::task::JoinHandle<Answer> {
    press_with(service, Vec::new())
}

pub fn press_with(service: &Service, numbers: Vec<Unfit>) -> tokio::task::JoinHandle<Answer> {
    let runner = service.runner.clone();
    let f1 = account("F1");
    tokio::spawn(async move { runner.exit_all(USER, "S1", &f1, numbers).await })
}

pub async fn all_pressed(house: &House, service: &Service) -> Answer {
    house.answered(press(service)).await
}

/// The instruments and units of the exits that have left, below 0 for sold ones.
fn units(answer: &Answer) -> Vec<(String, i64)> {
    let exits = answer.as_ref().unwrap().exits.iter();
    let units = exits.map(|(key, exit)| (key.instrument.0.clone(), exit.side.sign() * exit.units));
    units.collect()
}

fn of(instrument: &str, units: i64) -> (String, i64) {
    (instrument.to_string(), units)
}

async fn until_state(house: &House, state: FollowerState) {
    house
        .pass_until(&format!("F1 is not {state:?}"), || async {
            house.state_of("S1", "F1").await == state
        })
        .await;
}

/// F1 has stopped with nothing open, and only `own` units are left in the account.
async fn has_left(house: &House, own: i64) {
    until_state(house, FollowerState::Stopped).await;
    let is_over = || async { house.open_copies().await.is_empty() };
    house.pass_until("an exit is not over", is_over).await;
    house.pass(GIVEN_UP).await;
    assert_eq!((house.held("F1").await, by_hand(house).await), (0, 0));
    assert_eq!(house.position("F1"), own);
    assert_eq!(house.open_copies().await, []);
}

/// F1 copies I1 bought and I2 sold, and has 75 own units of I1.
async fn with_two_positions(name: &str) -> (House, Service) {
    let (house, service) = House::holding(name, &["F1", "F2"], 150).await;
    house.lead_of("L1", OTHER, Side::Sell, 75);
    let is_copied = || async { house.book().await.unwrap().held.len() == 4 };
    house.pass_until("it was not copied", is_copied).await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    house.looked_at().await;
    (house, service)
}

#[tokio::test]
async fn exit_all_exits_then_stops_that_follower() {
    let (house, service) = with_two_positions("leave_all").await;

    let answer = all_pressed(&house, &service).await;

    assert_eq!(units(&answer), [of("I1", -150), of("I2", 75)]);
    has_left(&house, 75).await;
    assert_eq!(house.alerts().await, []);
    // The others and the lead go on, and nothing comes back.
    house.lead(Side::Buy, 75);
    house.until_held_of("F2", INSTRUMENT, 225).await;
    house.lead(Side::Sell, 225);
    house.lead_of("L1", OTHER, Side::Buy, 75);
    house.until_held("F2", 0).await;
    house.pass(GIVEN_UP).await;
    assert_eq!(house.position("F1"), 75);
    // It copies again from nothing.
    changed(&house, &service, What::Resume).await;
    house.lead(Side::Buy, 75);
    house.until_held_of("F1", INSTRUMENT, 75).await;
}

/// The lead buys while the exits are on their way.
#[tokio::test]
async fn nothing_new_is_copied_while_it_leaves() {
    let (house, service) = House::holding("leave_new", &["F1"], 75).await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldAnswer(gate.clone()));
    assert_eq!(units(&all_pressed(&house, &service).await), [of("I1", -75)]);
    house.until_reached(&gate).await;

    house.lead(Side::Buy, 75);

    let is_there = || async { house.entries("F1").await.len() == 2 };
    house.pass_until("the lead was not heard", is_there).await;
    let entry = house.entries("F1").await.pop().unwrap();
    assert_eq!(
        (entry.state, entry.reason),
        (CopyState::Skipped, Some(SkipReason::FollowerStopped))
    );
    for what in [What::Pause, What::Resume, What::ResumeAll] {
        let answer = change(&house, &service, what).await;
        assert_eq!(answer, Err(StateError::IsLeaving), "{what:?}");
    }
    gate.open();
    has_left(&house, 0).await;
}

/// Two clicks, or an exit of the lead at the same time, sell once.
#[tokio::test]
async fn two_that_exit_at_the_same_time_sell_once() {
    for with_lead in [false, true] {
        let name = format!("leave_twice_{with_lead}");
        let (house, service) = House::holding(&name, &["F1"], 75).await;
        house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
        house.looked_at().await;
        let first = press(&service);
        if with_lead {
            house.lead(Side::Sell, 75);
        }
        let second = press(&service);
        house.answered(first).await.unwrap();
        house.answered(second).await.unwrap();
        has_left(&house, 75).await;
        assert_eq!(house.alerts().await, []);
    }
}

/// An exit of the lead and an entry are on their way. They come to their end first.
#[tokio::test]
async fn what_is_on_its_way_ends_first() {
    let (house, service) = House::holding("leave_waits", &["F1"], 150).await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldAnswer(gate.clone()));
    house.lead(Side::Sell, 75);
    house.until_reached(&gate).await;

    let answer = all_pressed(&house, &service).await;

    let waits = AllAsked {
        exits: vec![],
        is_waiting: true,
    };
    assert_eq!(answer.as_ref(), Ok(&waits));
    gate.open();
    has_left(&house, 0).await;

    changed(&house, &service, What::Resume).await;
    house.fake().script(Behaviour::RestUnfilled);
    let sent = house.sends();
    house.lead_of("L1", OTHER, Side::Buy, 75);
    let is_sent = || async { house.sends() > sent };
    house.pass_until("the entry was not sent", is_sent).await;
    assert_eq!(all_pressed(&house, &service).await, Ok(waits));
    has_left(&house, 0).await;
    assert_eq!(house.alerts().await, []);
}

/// It stays in the market, so it is paused and not stopped. Nobody tries it again but
/// the user.
#[tokio::test]
async fn a_failed_exit_leaves_the_follower_paused() {
    let (house, service) = with_two_positions("leave_fails").await;
    house.fake().script(Behaviour::RefuseTimes {
        code: "invalid_request",
        times: 1,
    });

    all_pressed(&house, &service).await.unwrap();

    until_state(&house, PAUSED).await;
    let told = house.until_alert(AlertKind::ExitNeeded).await.alert;
    assert_eq!(house.alerts().await.len(), 1);
    house.lead(Side::Sell, 150);
    house.new_stream().await;
    house.pass(GIVEN_UP).await;
    let left = by_hand(&house).await.abs();
    assert_eq!((told.units, house.held("F1").await), (Some(left), 0));
    assert!(left == 150 || left == 75, "{left}");
    // A save for F2 in the same moment would make it answer without the list.
    let is_followed = || async {
        let has_exited = !house.exits("F2").await.is_empty();
        has_exited && house.open_copies().await.is_empty()
    };
    house.pass_until("F2 has not exited", is_followed).await;

    let answer = all_pressed(&house, &service).await;

    assert_eq!(units(&answer).len(), 1);
    has_left(&house, 75).await;
    assert_eq!(house.alerts().await, []);
}

/// F1 has sold I1 and bought I2. The broker does not take the first try to buy back, and
/// what was bought goes meanwhile, so nothing covers the sold units.
#[tokio::test]
async fn an_exit_that_the_broker_rejects_is_tried_once_more() {
    for has_restart in [false, true] {
        let name = format!("leave_again_{has_restart}");
        let (house, service) = House::on(&name, &["F1"]).await;
        house.lead(Side::Sell, 75);
        house.lead_of("L1", OTHER, Side::Buy, 75);
        let is_copied = || async { house.book().await.unwrap().held.len() == 2 };
        house.pass_until("it was not copied", is_copied).await;
        house.looked_at().await;
        let reason = "broker_rejected";
        house.fake().script(Behaviour::RefuseSlice { reason });

        all_pressed(&house, &service).await.unwrap();

        let told = house.until_alert(AlertKind::ExitNeeded).await.alert;
        assert!(told.text.contains("One more try follows"), "{}", told.text);
        let mut service = service;
        if has_restart {
            service.kill();
            house.world.time.pass(LEASE);
            service = house.start().await;
            in_charge(&service).await;
        }
        has_left(&house, 0).await;
        assert_eq!(house.alerts().await, []);
        assert_eq!(house.exits("F1").await.len(), 3);
        drop(service);
    }
}

/// There is no third one, and none after any other failure.
#[tokio::test]
async fn an_exit_that_is_rejected_twice_leaves_the_follower_paused() {
    let (house, service) = House::holding("leave_twice_rejected", &["F1"], 75).await;
    for _ in 0..2 {
        let reason = "broker_rejected";
        house.fake().script(Behaviour::RefuseSlice { reason });
    }

    all_pressed(&house, &service).await.unwrap();

    until_state(&house, PAUSED).await;
    house.pass(GIVEN_UP).await;
    let told = house.until_alert(AlertKind::ExitNeeded).await.alert;
    assert!(!told.text.contains("One more try"), "{}", told.text);
    assert_eq!((told.units, house.exits("F1").await.len()), (Some(75), 2));
}

/// It stopped, or the setup was turned off, and units are still in the book.
#[tokio::test]
async fn it_works_for_a_follower_that_has_stopped_and_with_the_setup_off() {
    for is_off in [false, true] {
        let name = format!("leave_stopped_{is_off}");
        let (house, service) = House::holding(&name, &["F1"], 75).await;
        match is_off {
            true => crate::repeats::turn_off(&house).await,
            false => changed(&house, &service, What::StopAll).await,
        }

        let answer = all_pressed(&house, &service).await;

        assert_eq!(units(&answer), [of("I1", -75)], "{is_off}");
        has_left(&house, 0).await;
        assert_eq!(house.alerts().await, []);
        let nothing = all_pressed(&house, &service).await;
        assert_eq!(nothing, Ok(AllAsked::default()));
    }
}

/// An exit that is refused then leaves it stopped: it must not begin to copy.
#[tokio::test]
async fn a_failed_exit_of_a_stopped_follower_leaves_it_stopped() {
    let (house, service) = House::holding("leave_stopped_fails", &["F1"], 75).await;
    changed(&house, &service, What::StopAll).await;
    house.fake().script(refused());

    all_pressed(&house, &service).await.unwrap();

    let told = house.until_alert(AlertKind::ExitNeeded).await.alert;
    house.looked_at().await;
    let state = house.state_of("S1", "F1").await;
    assert_eq!((told.units, state), (Some(75), FollowerState::Stopped));
    house.fake().clear_script();
    pressed(&house, &service).await.unwrap();
    has_left(&house, 0).await;
}

/// The user has sold some, or all, in the app of the broker before. They are asked with
/// the numbers, and nothing has begun until they say yes to them.
#[tokio::test]
async fn it_asks_when_the_account_does_not_have_all_of_them() {
    for (name, sold, left) in [("some", 75, 0), ("all", 150, 0), ("turned", 225, -75)] {
        let (house, service) = House::holding(&format!("leave_asks_{name}"), &["F1"], 150).await;
        house.lead_of("F1", INSTRUMENT, Side::Sell, sold);
        house.looked_at().await;
        let sent = house.sends();

        let answer = all_pressed(&house, &service).await;
        let numbers = unfit((150 - sold, 150, sold));
        assert_eq!(answer, Err(StateError::DoesNotFit(numbers.clone())));
        let other = unfit((150, 150, 0));
        let answer = house.answered(press_with(&service, other)).await;
        assert_eq!(answer, Err(StateError::DoesNotFit(numbers.clone())));
        house.looked_at().await;
        assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);
        assert_eq!((house.sends(), house.held("F1").await), (sent, 150));
        let answer = house.answered(press_with(&service, numbers)).await;
        answer.unwrap();

        // Nobody knows whether the 75 are gone, so they stay named.
        let (state, named) = match name {
            "some" => (PAUSED, Some(75)),
            _ => (FollowerState::Stopped, None),
        };
        until_state(&house, state).await;
        house.pass(GIVEN_UP).await;
        assert_eq!(house.position("F1"), left, "{name}");
        let told = house.alert(AlertKind::ExitNeeded).await;
        assert_eq!(told.and_then(|row| row.alert.units), named, "{name}");
    }
}

/// The account has units of the user's own on the other side, and shows less.
#[tokio::test]
async fn it_asks_when_the_position_cannot_be_read_or_is_hidden() {
    let (house, service) = House::holding("leave_unread", &["F1"], 75).await;
    let code = "service_unavailable";
    house
        .fake()
        .script(Behaviour::RefuseReads { code, times: 999 });

    let answer = all_pressed(&house, &service).await;

    let unknown = ExitNowError::PositionUnknown;
    assert_eq!(answer, Err(StateError::CannotExit(unknown)));
    house.fake().clear_script();
    house.looked_at().await;
    assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);
    assert_eq!(house.position("F1"), 75);
}

/// The service is stopped at once, before anything was sent or while Cirrus answers.
#[tokio::test]
async fn it_goes_on_after_a_restart() {
    for is_sent in [false, true] {
        let name = format!("leave_restart_{is_sent}");
        let (house, service) = House::holding(&name, &["F1"], 75).await;
        let gate = match is_sent {
            true => {
                let gate = Gate::new();
                house.fake().script(Behaviour::HoldAnswer(gate.clone()));
                all_pressed(&house, &service).await.unwrap();
                house.until_reached(&gate).await;
                gate
            }
            false => {
                let (answer, gate) = answered_and_held(&house, || press(&service)).await;
                answer.unwrap();
                gate
            }
        };
        service.kill();
        gate.open();
        house.fake().clear_script();
        house.world.time.pass(LEASE);

        let service = house.start().await;

        in_charge(&service).await;
        has_left(&house, 0).await;
        assert_eq!(house.exits("F1").await.len(), 1);
    }
}

/// The service was away for an hour. The user may have done something else since, so
/// nothing is sent, and they are asked.
#[tokio::test]
async fn one_that_was_asked_for_long_ago_is_not_sent() {
    let (house, service) = House::holding("leave_old", &["F1"], 150).await;
    house.fake().script(no_answer(9));
    house.lead(Side::Sell, 75);
    let is_there = || async { house.exits("F1").await.len() == 1 };
    house.until("there is no exit", is_there).await;
    let answer = all_pressed(&house, &service).await.unwrap();
    assert!(answer.is_waiting);
    service.kill();
    house.fake().clear_script();
    let position = house.position("F1");
    house.world.time.pass(HOUR);

    let service = house.start().await;

    in_charge(&service).await;
    until_state(&house, PAUSED).await;
    house.pass(GIVEN_UP).await;
    // The exit of the lead is still due.
    assert!(position - house.position("F1") <= 75);
    let told = house.until_alert(AlertKind::ExitNeeded).await.alert;
    assert_eq!(told.units, Some(75));
    assert_eq!(by_hand(&house).await, 75);
}

/// "Stop", or turning the setup off, ends it: nothing is sent after that.
#[tokio::test]
async fn the_user_can_end_it() {
    for is_off in [false, true] {
        let name = format!("leave_ended_{is_off}");
        let (house, service) = House::holding(&name, &["F1"], 75).await;
        let (answer, gate) = answered_and_held(&house, || press(&service)).await;
        answer.unwrap();
        let sent = house.sends();

        match is_off {
            true => {
                house
                    .change_setup(|setup| setup.state = SetupState::Off)
                    .await;
            }
            false => {
                let answer = change(&house, &service, What::StopAll).await;
                assert_eq!(answer, Ok(Resumed::default()));
            }
        }
        gate.open();

        let told = house.until_alert(AlertKind::ExitNeeded).await.alert;
        assert_eq!(told.units, Some(75));
        house.pass(GIVEN_UP).await;
        assert_eq!((house.sends(), house.position("F1")), (sent, 75), "{name}");
        let state = match is_off {
            true => PAUSED,
            false => FollowerState::Stopped,
        };
        assert_eq!(house.state_of("S1", "F1").await, state);
    }
}

/// An entry without a result fills after everything was exited.
#[tokio::test]
async fn units_that_fill_late_are_named() {
    let (house, service) = House::on("leave_late", &["F1"]).await;
    let state = OrderState::Unknown;
    house.fake().script(Behaviour::UnknownSlice { state });
    house.lead(Side::Buy, 75);
    let is_sent = || async { house.orders_of("F1").len() == 1 };
    house.until("the entry was not sent", is_sent).await;
    let tag = house.orders_of("F1")[0].order_tag.clone();
    assert!(all_pressed(&house, &service).await.unwrap().is_waiting);
    until_state(&house, FollowerState::Stopped).await;

    house.fake().settle(&tag, Settlement::Filled);

    let is_told = || async { house.alert(AlertKind::LateFillNotExited).await.is_some() };
    house.pass_until("nobody is told", is_told).await;
    assert_eq!(units(&all_pressed(&house, &service).await), [of("I1", -75)]);
    has_left(&house, 0).await;
    assert_eq!(house.alerts().await, []);
}

#[tokio::test]
async fn it_says_why_not() {
    let (house, service) = House::holding("leave_why", &["F1"], 75).await;
    let runner = &service.runner;
    let answer = runner
        .exit_all(USER, "S9", &account("F1"), Vec::new())
        .await;
    assert_eq!(answer, Err(StateError::NotFound));
    let answer = runner
        .exit_all(USER, "S1", &account("F9"), Vec::new())
        .await;
    assert_eq!(answer, Err(StateError::NoFollower));
    house.change_account("F1", |row| row.status = "login_required");
    house.looked_at().await;
    let answer = all_pressed(&house, &service).await;
    assert_eq!(
        answer,
        Err(StateError::CannotExit(ExitNowError::LoginNeeded))
    );
    house.change_account("F1", |row| row.status = "ready");
    house.looked_at().await;
    house.world.time.pass(14 * HOUR);
    in_charge(&service).await;
    house.looked_at().await;
    let answer = all_pressed(&house, &service).await;
    assert_eq!(
        answer,
        Err(StateError::CannotExit(ExitNowError::MarketClosed))
    );
    remove(&house).await;
    let answer = all_pressed(&house, &service).await;
    assert_eq!(
        answer,
        Err(StateError::CannotExit(ExitNowError::AccessRemoved))
    );
    assert_ne!(house.state_of("S1", "F1").await, FollowerState::Stopped);
    assert_eq!(house.position("F1"), 75);
}

/// Whoever has gone away does not know that it was done.
#[tokio::test]
async fn nothing_goes_for_a_caller_that_has_gone() {
    let (house, service) = House::holding("leave_gone", &["F1"], 75).await;
    let asked = press(&service);
    tokio::task::yield_now().await;

    asked.abort();

    house.looked_at().await;
    assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);
    assert_eq!((house.held("F1").await, house.position("F1")), (75, 75));
    // Selling by hand and exiting everything goes together too.
    sell_by_hand(&house);
    house.looked_at().await;
    let numbers = unfit((0, 75, 75));
    let answer = all_pressed(&house, &service).await;
    assert_eq!(answer, Err(StateError::DoesNotFit(numbers.clone())));
    let answer = house.answered(press_with(&service, numbers)).await;
    answer.unwrap();
    until_state(&house, FollowerState::Stopped).await;
}
