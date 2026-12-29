//! "Exit now": the units that the lead does not hold go, once, and nothing else does.

use tradinx::alerts::AlertKind;
use tradinx::run::{ExitAsked, ExitNowError};
use tradinx_core::{CopyState, FollowerState, NotYet, OrderState, SetupState, Side};
use tradinx_fake_cirrus::{Behaviour, Gate, Settlement};

use crate::house::*;
use crate::repeats::{no_answer, turn_off, GIVEN_UP};
use crate::taking_over::by_hand;
use crate::world::{HOUR, USER};

pub type Answer = Result<ExitAsked, ExitNowError>;

/// The user chooses "Exit now" for what F1 holds.
pub fn press(service: &Service) -> tokio::task::JoinHandle<Answer> {
    let runner = service.runner.clone();
    tokio::spawn(async move {
        let (account, key) = (account("F1"), key(INSTRUMENT));
        runner.exit_now(USER, "S1", &account, &key).await
    })
}

pub async fn pressed(house: &House, service: &Service) -> Answer {
    house.answered(press(service)).await
}

fn units(answer: &Answer) -> Option<i64> {
    let asked = answer.as_ref().ok();
    asked.map(|asked| -asked.side.sign() * asked.units)
}

pub fn refused() -> Behaviour {
    let code = "invalid_request";
    Behaviour::RefuseTimes { code, times: 99 }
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
            let is_told = house.alert(AlertKind::ExitNeeded).await.is_some();
            house.open_copies().await.is_empty() && !is_told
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
    let (first, second) = (press(&service), press(&service));

    let answers = [house.answered(first).await, house.answered(second).await];

    let refused = [
        Err(ExitNowError::NotYet(NotYet::OnItsWay)),
        Err(ExitNowError::NothingOpen),
    ];
    assert_eq!(answers.iter().filter_map(units).count(), 1);
    assert!(answers.iter().any(|answer| refused.contains(answer)));
    until_position(&house, 75).await;
    all_is_over(&house, 75, 75).await;
    let answer = pressed(&house, &service).await;
    assert_eq!(answer, Err(ExitNowError::NothingOpen));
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

        let answer = pressed(&house, &service).await;

        assert_eq!(units(&answer), Some(150), "{name}");
        until_position(&house, left).await;
        house
            .pass_until("units are still counted", || async {
                house.held("F1").await + by_hand(&house).await == 0
            })
            .await;
        house.pass(GIVEN_UP).await;
        assert_eq!(house.position("F1"), left, "{name}");
        assert!(house.alert(AlertKind::ExitNeeded).await.is_none(), "{name}");
        if name == "some" {
            let exit = house.exits("F1").await.pop().unwrap();
            assert_eq!(exit.units, 75, "the others are gone");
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
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRead(gate.clone()));
    let asked = units(&pressed(&house, &service).await).unwrap();
    house.until_reached(&gate).await;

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
    let asked = press(&service);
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
    assert_eq!(
        pressed(&house, &service).await,
        Err(ExitNowError::NothingOpen)
    );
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
        let gate = Gate::new();
        house.fake().script(match has_left {
            true => no_answer(99),
            false => Behaviour::HoldRead(gate.clone()),
        });
        let sent = house.sends();
        assert_eq!(units(&pressed(&house, &service).await), Some(75));
        if has_left {
            let what = "it was not sent again";
            let is_repeated = || async { house.sends() >= sent + 2 };
            house.pass_until(what, is_repeated).await;
        } else {
            house.until_reached(&gate).await;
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
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRead(gate.clone()));
    assert_eq!(units(&pressed(&house, &service).await), Some(75));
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

    assert_eq!(units(&pressed(&house, &service).await), Some(75));

    house
        .pass_until("it has not ended", || async {
            house.open_copies().await.is_empty()
        })
        .await;
    house.fake().clear_script();
    let told = house.until_alert(AlertKind::ExitNeeded).await.alert;
    assert!(told.text.contains("not certain what the account holds"));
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
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRead(gate.clone()));
    assert_eq!(units(&pressed(&house, &service).await), Some(75));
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
    let (house, service) = House::holding("now_why_not", &["F1"], 75).await;
    let ask = async || pressed(&house, &service).await;
    assert_eq!(ask().await, Err(ExitNowError::NothingOpen));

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

    house.fake().script(refused());
    house.lead(Side::Sell, 75);
    house.until_alert(AlertKind::ExitNeeded).await;
    house.fake().clear_script();
    house.change_account("F1", |row| row.status = "login_required");
    house.looked_at().await;
    assert_eq!(ask().await, Err(ExitNowError::LoginNeeded));
    house.change_account("F1", |row| row.status = "ready");
    house.looked_at().await;
    until_position(&house, 75).await;

    house.world.time.pass(14 * HOUR);
    in_charge(&service).await;
    house.looked_at().await;
    assert_eq!(ask().await, Err(ExitNowError::MarketClosed));
    let runner = &service.runner;
    let (account, key) = (account("F1"), key(INSTRUMENT));
    let other = in_time(runner.exit_now(USER, "S9", &account, &key)).await;
    assert_eq!(other, Err(ExitNowError::MarketClosed));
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

    assert_eq!(answer, Err(ExitNowError::NothingOpen));
    assert_eq!(house.position("F1"), 75);
}
