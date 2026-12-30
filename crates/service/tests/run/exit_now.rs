//! "Exit now": the units that the lead does not hold go, once, and nothing else does.

use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::sleep;
use tradinx::alerts::AlertKind;
use tradinx::run::{ExitAsked, ExitNowError, Seen, Unfit};
use tradinx_core::{CopyState, FollowerState, NotYet, OrderState, SetupState, Side};
use tradinx_fake_cirrus::{Behaviour, Gate, Settlement};

use crate::house::*;
use crate::repeats::{no_answer, turn_off, GIVEN_UP};
use crate::taking_over::by_hand;
use crate::world::{HOUR, USER};

pub type Answer = Result<Vec<ExitAsked>, ExitNowError>;

/// What the user reads that offers it for F1. Without such an alert, one that is closed.
pub async fn to_exit(house: &House) -> Seen {
    for kind in [AlertKind::ExitNeeded, AlertKind::LateFillNotExited] {
        if let Some(row) = house.alert(kind).await {
            return Seen::from(&row);
        }
    }
    Seen {
        kind: AlertKind::ExitNeeded,
        account: Some(account("F1")),
        key: Some(key(INSTRUMENT)),
        at: house.world.db.clock.now(),
        units: None,
    }
}

/// The user chooses "Exit now" for what they have read, and has said yes to these
/// numbers.
pub fn exit_seen(service: &Service, seen: &Seen, numbers: Vec<Unfit>) -> JoinHandle<Answer> {
    let (runner, seen) = (service.runner.clone(), seen.clone());
    tokio::spawn(async move { runner.exit_now(USER, seen, numbers).await })
}

pub async fn press(house: &House, service: &Service) -> JoinHandle<Answer> {
    exit_seen(service, &to_exit(house).await, Vec::new())
}

pub async fn pressed(house: &House, service: &Service) -> Answer {
    house.answered(press(house, service).await).await
}

/// The user is asked again with these numbers, `(holds, would_count, closed)`, and says
/// yes to them.
pub async fn confirmed(house: &House, service: &Service, numbers: (i64, i64, i64)) -> Answer {
    let seen = to_exit(house).await;
    let sent = house.sends();
    let answer = house.answered(exit_seen(service, &seen, Vec::new())).await;
    let numbers = unfit(numbers);
    assert_eq!(answer, Err(ExitNowError::DoesNotFit(numbers.clone())));
    assert_eq!((to_exit(house).await, house.sends()), (seen.clone(), sent));
    house.answered(exit_seen(service, &seen, numbers)).await
}

pub fn unfit((holds, would_count, closed_by_others): (i64, i64, i64)) -> Vec<Unfit> {
    vec![Unfit {
        account: account("F1"),
        key: key(INSTRUMENT),
        holds,
        would_count,
        closed_by_others,
    }]
}

/// The same as `pressed`, and the exit has not left.
async fn pressed_and_held(house: &House, service: &Service) -> (Answer, Gate) {
    let seen = to_exit(house).await;
    answered_and_held(house, || exit_seen(service, &seen, Vec::new())).await
}

/// What the service reads after the answer waits for the gate.
pub async fn answered_and_held<T>(house: &House, ask: impl FnOnce() -> JoinHandle<T>) -> (T, Gate) {
    let mut gate = Gate::new();
    house.fake().script(Behaviour::HoldRead(gate.clone()));
    let asked = ask();
    loop {
        house.until_reached(&gate).await;
        // An answer that was given is here by then.
        sleep(Duration::from_millis(50)).await;
        if asked.is_finished() {
            return (asked.await.unwrap(), gate);
        }
        let next = Gate::new();
        house.fake().script(Behaviour::HoldRead(next.clone()));
        gate.open();
        gate = next;
    }
}

/// How many are exited, below 0 for units that are bought back.
pub fn units(answer: &Answer) -> Option<i64> {
    let asked = answer.as_ref().ok()?.iter();
    Some(asked.map(|asked| -asked.side.sign() * asked.units).sum())
}

pub fn refused() -> Behaviour {
    let code = "invalid_request";
    Behaviour::RefuseTimes { code, times: 99 }
}

/// Until an exit that is refused is not tried any more, with the one more try that comes
/// some seconds after the first. The broker must go on refusing.
pub async fn until_given_up(house: &House) {
    let (mut sent, mut quiet) = (house.sends(), 0);
    for _ in 0..100 {
        house.pass(10).await;
        house.looked_at().await;
        let is_told = house.alert(AlertKind::ExitNeeded).await.is_some();
        let is_over = house.open_copies().await.is_empty();
        let is_quiet = is_told && is_over && house.sends() == sent;
        quiet = if is_quiet { quiet + 1 } else { 0 };
        if quiet == 5 {
            return;
        }
        sent = house.sends();
    }
    panic!("the exit is tried again and again");
}

/// The exit of 75 of 150 units was refused.
pub async fn one_refused(name: &str) -> (House, Service) {
    let (house, service) = House::holding(name, &["F1"], 150).await;
    house.fake().script(refused());
    house.lead(Side::Sell, 75);
    house.until_alert(AlertKind::ExitNeeded).await;
    house.fake().clear_script();
    (house, service)
}

/// An entry of 75 for F1 has no result and is given up. Gives its tag: it can still fill.
pub async fn one_given_up(house: &House) -> String {
    let before = house.orders_of("F1").len();
    let state = OrderState::Unknown;
    house.fake().script(Behaviour::UnknownSlice { state });
    house.lead(Side::Buy, 75);
    house
        .until("the entry was not sent", || async {
            house.orders_of("F1").len() == before + 1
        })
        .await;
    let is_over = || async { house.open_copies().await.is_empty() };
    house.pass_until("the entry is not given up", is_over).await;
    house.fake().clear_script();
    house.looked_at().await;
    house.orders_of("F1")[before].order_tag.clone()
}

pub async fn until_position(house: &House, units: i64) {
    let what = format!("F1 does not have {units}");
    house
        .pass_until(&what, || async { house.position("F1") == units })
        .await;
}

/// Nothing is open or told, and nothing more is sent.
pub async fn all_is_over(house: &House, held: i64, position: i64) {
    house
        .pass_until("something is still open", || async {
            house.open_copies().await.is_empty() && house.alerts().await.is_empty()
        })
        .await;
    let sent = house.sends();
    house.change_account("F1", |row| row.status = "login_required");
    house.looked_at().await;
    house.change_account("F1", |row| row.status = "ready");
    house.looked_at().await;
    house.pass(GIVEN_UP).await;
    assert_eq!((house.held("F1").await, by_hand(house).await), (held, 0));
    assert_eq!((house.position("F1"), house.sends()), (position, sent));
}

/// The user has 75 units of their own there too.
#[tokio::test]
async fn an_exit_that_was_refused_goes_and_the_others_stay() {
    let (house, service) = one_refused("now_refused").await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    house.looked_at().await;

    let answer = pressed(&house, &service).await;

    assert_eq!(units(&answer), Some(75));
    until_position(&house, 150).await;
    all_is_over(&house, 75, 150).await;
    // The follower goes on copying.
    house.lead(Side::Sell, 75);
    until_position(&house, 75).await;
}

#[tokio::test]
async fn it_works_for_a_follower_that_has_stopped_and_with_the_setup_off() {
    for is_off in [false, true] {
        let (house, service) = one_refused(&format!("now_halted_{is_off}")).await;
        match is_off {
            true => turn_off(&house).await,
            false => {
                let stop = |setup: &mut tradinx_core::Setup| {
                    setup.followers[0].state = FollowerState::Stopped;
                };
                house.change_setup(stop).await;
            }
        }

        let answer = pressed(&house, &service).await;

        // The lead still has the others, and they do not go with it.
        assert_eq!(units(&answer), Some(75), "{is_off}");
        until_position(&house, 75).await;
        all_is_over(&house, 75, 75).await;
        // Nobody copies this, but it can be exited.
        house.lead(Side::Sell, 75);
        house.until_alert(AlertKind::ExitNeeded).await;
        assert_eq!(units(&pressed(&house, &service).await), Some(75));
        until_position(&house, 0).await;
        all_is_over(&house, 0, 0).await;
    }
}

#[tokio::test]
async fn two_clicks_at_once_sell_once() {
    let (house, service) = one_refused("now_twice").await;
    let (first, second) = (press(&house, &service).await, press(&house, &service).await);

    let answers = [house.answered(first).await, house.answered(second).await];

    let refused = [
        Err(ExitNowError::NotYet(NotYet::OnItsWay)),
        Err(ExitNowError::NotFound),
    ];
    assert_eq!(answers.iter().filter_map(units).count(), 1);
    assert!(answers.iter().any(|answer| refused.contains(answer)));
    until_position(&house, 75).await;
    all_is_over(&house, 75, 75).await;
    let answer = pressed(&house, &service).await;
    assert_eq!(answer, Err(ExitNowError::NotFound));
}

/// The lead closes the rest before the exit has left.
#[tokio::test]
async fn an_exit_of_the_lead_at_the_same_time_sells_only_the_others() {
    let (house, service) = one_refused("now_both").await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRequest(gate.clone()));
    assert_eq!(units(&pressed(&house, &service).await), Some(75));
    house.until_reached(&gate).await;
    house.lead(Side::Sell, 75);
    house
        .until("the exit of the lead is not saved", || async {
            house.open_copies().await.len() == 2
        })
        .await;

    gate.open();

    until_position(&house, 0).await;
    all_is_over(&house, 0, 0).await;
    assert_eq!(house.orders_of("F1").len(), 3);
}

/// The user has sold some in the app of the broker before.
#[tokio::test]
async fn no_more_goes_than_the_account_holds() {
    // Own units of the other side come out of an exit in the app that was too large.
    for (name, sold, left) in [("some", 75, 0), ("all", 150, 0), ("turned", 225, -75)] {
        let (house, service) = House::holding(&format!("now_{name}"), &["F1"], 150).await;
        house.fake().script(refused());
        house.lead(Side::Sell, 150);
        house.until_alert(AlertKind::ExitNeeded).await;
        house.fake().clear_script();
        house.lead_of("F1", INSTRUMENT, Side::Sell, sold);
        house.looked_at().await;

        let answer = confirmed(&house, &service, (150 - sold, 150, sold)).await;

        assert_eq!(units(&answer), Some((150 - sold).max(0)), "{name}");
        until_position(&house, left).await;
        // Nobody knows whether the 75 are gone, so they stay named until "Done".
        let named = if name == "some" { 75 } else { 0 };
        house
            .pass_until("units are still counted", || async {
                house.held("F1").await + by_hand(&house).await == named
                    && house.open_copies().await.is_empty()
            })
            .await;
        house.pass(GIVEN_UP).await;
        assert_eq!(house.position("F1"), left, "{name}");
        let told = house.alert(AlertKind::ExitNeeded).await;
        let told = told.and_then(|row| row.alert.units).unwrap_or(0);
        assert_eq!(told, named, "{name}");
        if name == "some" {
            let exit = house.exits("F1").await.pop().unwrap();
            assert_eq!(exit.units, 75);
        }
        if name == "all" {
            let told = house.until_alert(AlertKind::ClosedElsewhere).await.alert;
            assert!(told.text.contains("150 units of I1"), "{}", told.text);
        }
        if name == "turned" {
            // All of them have left the book, and not only those that were short.
            let told = house.until_alert(AlertKind::PositionTurned).await.alert;
            assert!(told.text.contains("150 units of I1"), "{}", told.text);
        }
    }
}

/// An entry that was given up fills while the position is on its way to the service.
/// So what was read has none of its units, and they must not count as gone.
#[tokio::test]
async fn units_that_fill_meanwhile_do_not_count_as_gone() {
    let (house, service) = one_refused("now_meanwhile").await;
    let tag = one_given_up(&house).await;
    let (answer, gate) = pressed_and_held(&house, &service).await;
    let asked = units(&answer).unwrap();

    house.fake().settle(&tag, Settlement::Filled);
    let is_counted = || async { house.held("F1").await + by_hand(&house).await == 225 };
    house.pass_until("it is not counted", is_counted).await;
    gate.open();

    until_position(&house, 225 - asked).await;
    let is_over = || async { house.open_copies().await.is_empty() };
    house.pass_until("the exit is not over", is_over).await;
    let counted = house.held("F1").await;
    assert_eq!(counted, house.position("F1"));
}

/// Whoever has gone away does not know that it was sent.
#[tokio::test]
async fn nothing_goes_for_a_caller_that_has_gone() {
    let (house, service) = one_refused("now_gone").await;
    house.looked_at().await;
    let sent = house.sends();
    let asked = press(&house, &service).await;
    // It has asked by then, and the answer needs more than that.
    tokio::task::yield_now().await;

    asked.abort();

    house.looked_at().await;
    assert_eq!((house.sends(), house.position("F1")), (sent, 150));
    assert_eq!(by_hand(&house).await, 0);
}

/// An entry fills after the follower has stopped. The lead still holds its own, and
/// the alert names those units all the same.
#[tokio::test]
async fn units_that_filled_late_go_and_are_not_named_again() {
    let (house, service) = House::holding("now_late", &["F1"], 75).await;
    let state = OrderState::Unknown;
    house.fake().script(Behaviour::UnknownSlice { state });
    house.lead(Side::Buy, 75);
    house
        .until("the entry was not sent", || async {
            house.orders_of("F1").len() == 2
        })
        .await;
    house
        .change_setup(|setup| setup.followers[0].state = FollowerState::Stopped)
        .await;
    let is_over = || async { house.open_copies().await.is_empty() };
    house.pass_until("the entry is not given up", is_over).await;
    let tag = house.orders_of("F1")[1].order_tag.clone();
    house.fake().settle(&tag, Settlement::Filled);
    let is_told = || async { house.alert(AlertKind::LateFillNotExited).await.is_some() };
    house.pass_until("nobody is told", is_told).await;
    let told = house.until_alert(AlertKind::LateFillNotExited).await.alert;
    assert_eq!((told.units, house.position("F1")), (Some(75), 150));

    let answer = pressed(&house, &service).await;

    assert_eq!(units(&answer), Some(75));
    until_position(&house, 75).await;
    all_is_over(&house, 75, 75).await;
    assert!(house.alert(AlertKind::LateFillNotExited).await.is_none());
    let answer = pressed(&house, &service).await;
    assert_eq!(answer, Err(ExitNowError::NotFound));
}

/// It waits for the user again, whatever asks for exits.
#[tokio::test]
async fn one_that_fails_is_not_tried_again_by_itself() {
    let (house, service) = one_refused("now_fails").await;
    house.fake().script(refused());
    assert_eq!(units(&pressed(&house, &service).await), Some(75));
    house
        .pass_until("it has not failed", || async {
            house.open_copies().await.is_empty()
        })
        .await;
    house.fake().clear_script();
    let sent = house.sends();

    house.change_account("F1", |row| row.status = "login_required");
    house.looked_at().await;
    house.change_account("F1", |row| row.status = "ready");
    house.looked_at().await;
    house.new_stream().await;
    house.pass(GIVEN_UP).await;

    assert_eq!((house.sends(), house.position("F1")), (sent, 150));
    let told = house.until_alert(AlertKind::ExitNeeded).await.alert;
    assert_eq!(told.units, Some(75));
    assert!(
        told.text.contains("not tried again by itself"),
        "{}",
        told.text
    );
    assert_eq!(units(&pressed(&house, &service).await), Some(75));
    until_position(&house, 75).await;
    all_is_over(&house, 75, 75).await;
}

/// The user stops more than was stopped when they asked. Then nothing may leave any
/// more: neither the first request nor the repeat of one without an answer.
#[tokio::test]
async fn it_ends_when_copying_is_stopped_after_it_was_asked_for() {
    for has_left in [false, true] {
        let (house, service) = one_refused(&format!("now_then_off_{has_left}")).await;
        let sent = house.sends();
        let (answer, gate) = match has_left {
            true => {
                house.fake().script(no_answer(99));
                (pressed(&house, &service).await, Gate::new())
            }
            false => pressed_and_held(&house, &service).await,
        };
        assert_eq!(units(&answer), Some(75));
        if has_left {
            let what = "it was not sent again";
            let is_repeated = || async { house.sends() >= sent + 2 };
            house.pass_until(what, is_repeated).await;
        }

        turn_off(&house).await;

        gate.open();
        // One can be on its way.
        house.pass(1).await;
        house.looked_at().await;
        let sent = house.sends();
        house.pass(GIVEN_UP).await;
        house.looked_at().await;
        assert_eq!((house.sends(), house.position("F1")), (sent, 150));
        assert!(house.open_copies().await.is_empty());
        let kind = match has_left {
            true => AlertKind::UnknownResult,
            false => AlertKind::ExitNeeded,
        };
        assert_eq!(house.until_alert(kind).await.alert.units, Some(75));
    }
}

/// The service was away for an hour, and the user may have done something else.
#[tokio::test]
async fn one_that_was_asked_for_long_ago_is_not_sent() {
    let (house, service) = one_refused("now_old").await;
    let (answer, gate) = pressed_and_held(&house, &service).await;
    assert_eq!(units(&answer), Some(75));
    let sent = house.sends();
    service.kill();
    house.fake().clear_script();
    gate.open();
    house.world.time.pass(HOUR);

    let service = house.start().await;
    in_charge(&service).await;

    house.until_alert(AlertKind::ExitNeeded).await;
    house.pass(GIVEN_UP).await;
    assert_eq!((house.sends(), house.position("F1")), (sent, 150));
    let exit = house.exits("F1").await.pop().unwrap();
    assert!(!matches!(exit.state, CopyState::Pending | CopyState::Sent));
    assert_eq!(units(&pressed(&house, &service).await), Some(75));
    until_position(&house, 75).await;
}

/// The user can have exited them in the app already.
#[tokio::test]
async fn nothing_goes_while_nobody_can_say_what_the_account_holds() {
    let (house, service) = one_refused("now_unread").await;
    let sent = house.sends();
    let code = "service_unavailable";
    house
        .fake()
        .script(Behaviour::RefuseReads { code, times: 999 });

    let answer = pressed(&house, &service).await;

    assert_eq!(answer, Err(ExitNowError::PositionUnknown));
    house.fake().clear_script();
    assert_eq!(house.open_copies().await, []);
    let told = house.until_alert(AlertKind::ExitNeeded).await.alert;
    assert_eq!(told.units, Some(75));
    house.pass(GIVEN_UP).await;
    assert_eq!((house.sends(), house.position("F1")), (sent, 150));
}

#[tokio::test]
async fn it_is_refused_once_the_access_is_removed() {
    let (house, service) = one_refused("now_no_access").await;
    house.fake().script(Behaviour::RevokeAccess);
    house.until_alert(AlertKind::AccessRemoved).await;

    let answer = pressed(&house, &service).await;

    assert_eq!(answer, Err(ExitNowError::AccessRemoved));
}

#[tokio::test]
async fn it_goes_on_after_a_restart() {
    let (house, service) = one_refused("now_restart").await;
    let (answer, gate) = pressed_and_held(&house, &service).await;
    assert_eq!(units(&answer), Some(75));
    service.kill();
    house.fake().clear_script();
    gate.open();
    house.world.time.pass(LEASE);

    let service = house.start().await;
    in_charge(&service).await;

    until_position(&house, 75).await;
    all_is_over(&house, 75, 75).await;
}

#[tokio::test]
async fn it_says_why_not() {
    let (house, service) = House::holding("now_why_not", &["F1"], 150).await;
    let ask = async || pressed(&house, &service).await;
    assert_eq!(ask().await, Err(ExitNowError::NotFound));
    house.fake().script(refused());
    house.lead(Side::Sell, 75);
    house.until_alert(AlertKind::ExitNeeded).await;
    house.fake().clear_script();

    let state = OrderState::Unknown;
    house.fake().script(Behaviour::UnknownSlice { state });
    house.lead(Side::Buy, 75);
    house
        .until("the entry was not sent", || async {
            house.orders_of("F1").len() == 2
        })
        .await;
    assert_eq!(ask().await, Err(ExitNowError::NotYet(NotYet::OnItsWay)));
    let tag = house.orders_of("F1")[1].order_tag.clone();
    house.fake().settle(&tag, Settlement::Filled);
    house
        .pass_until("the entry is not over", || async {
            house.open_copies().await.is_empty()
        })
        .await;

    house.change_account("F1", |row| row.status = "login_required");
    house.looked_at().await;
    assert_eq!(ask().await, Err(ExitNowError::LoginNeeded));
    house.change_account("F1", |row| row.status = "ready");
    house.looked_at().await;
    // The login has given the exit again.
    until_position(&house, 150).await;

    let other = Seen {
        kind: AlertKind::UnknownResult,
        ..to_exit(&house).await
    };
    let answer = in_time(exit_seen(&service, &other, Vec::new())).await;
    assert_eq!(answer.unwrap(), Err(ExitNowError::NoExit));
}

/// The setup is on again with a new book, and knows nothing of these.
#[tokio::test]
async fn units_from_an_earlier_book_are_for_the_app_of_the_broker() {
    let (house, service) = House::holding("now_behind", &["F1"], 75).await;
    turn_off(&house).await;
    house.answered(service.begin(true)).await.unwrap();
    house.until_alert(AlertKind::LeftBehind).await;
    assert_eq!(house.setup().await.state, SetupState::On);

    let answer = pressed(&house, &service).await;

    assert_eq!(answer, Err(ExitNowError::NotFound));
    let named = Seen::from(&house.until_alert(AlertKind::LeftBehind).await);
    let answer = house
        .answered(exit_seen(&service, &named, Vec::new()))
        .await;
    assert_eq!(answer, Err(ExitNowError::NoExit));
    assert_eq!(house.position("F1"), 75);
}
