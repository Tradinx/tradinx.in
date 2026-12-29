//! Nobody answers the exit of a follower, and the user does by hand what the
//! alert says. F1 holds 75 copied units and 75 of the user's own.

use tradinx::alerts::AlertKind;
use tradinx_core::{Copy, CopyState, FollowerState, Setup, SetupState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::access_back::until_text;
use crate::house::*;
use crate::unreadable::until_open;
use crate::world::USER;

/// Longer than an exit without an answer is looked for.
pub const GIVEN_UP: u64 = 6 * 60;

pub fn no_answer(times: u32) -> Behaviour {
    let code = "broker_outcome_unknown";
    Behaviour::RefuseTimes { code, times }
}

/// The lead has sold, and the exit has reached Cirrus.
pub async fn asked_once(name: &str, lost: Behaviour) -> (House, Service) {
    let (house, service) = House::holding(name, &["F1"], 75).await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    house.looked_at().await;
    let before = house.sends();
    house.fake().script(lost);
    house.lead(Side::Sell, 75);
    house
        .until("the exit was not sent", || async { house.sends() > before })
        .await;
    (house, service)
}

/// The connection is lost right after that, for so long that the user is told.
pub async fn then_cut_off(name: &str, lost: Behaviour) -> (House, Service) {
    let (house, service) = asked_once(name, lost).await;
    house.cut_off().await;
    until_open(&house, AlertKind::FeedLost, true).await;
    (house, service)
}

pub async fn turn_off(house: &House) {
    let off = |setup: &mut Setup| setup.state = SetupState::Off;
    house.change_setup(off).await;
}

pub fn sell_by_hand(house: &House) {
    house.lead_of("F1", INSTRUMENT, Side::Sell, 75);
}

async fn the_exit(house: &House) -> Copy {
    let mut exits = house.exits("F1").await;
    assert_eq!(exits.len(), 1);
    exits.remove(0)
}

/// Nothing else was sent, the units of the user are still there, and the ones of
/// the exit are named.
async fn nothing_was_sold_twice(house: &House, sends: usize, told: AlertKind) {
    house.pass(GIVEN_UP).await;
    house
        .pass_until("the exit is still open", || async {
            house.open_copies().await.is_empty()
        })
        .await;
    assert_eq!((house.position("F1"), house.sends()), (75, sends));
    assert_eq!(the_exit(house).await.state, CopyState::Unknown);
    let text = house.until_alert(told).await.alert.text;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");
    assert!(!text.contains("by themselves"), "{text}");
}

#[tokio::test]
async fn an_exit_is_not_asked_for_again_once_the_setup_is_off() {
    let (house, _service) = then_cut_off("repeat_off", no_answer(1)).await;
    turn_off(&house).await;
    sell_by_hand(&house);
    let sends = house.sends();

    house.fake().open_again().await;

    until_open(&house, AlertKind::FeedLost, false).await;
    nothing_was_sold_twice(&house, sends, AlertKind::UnknownResult).await;
}

/// The user finds only their own units in the account, and sells nothing.
#[tokio::test]
async fn an_exit_that_did_arrive_counts_after_the_setup_is_off() {
    let (house, _service) = then_cut_off("repeat_arrived", Behaviour::PlaceUnseen).await;
    turn_off(&house).await;
    let sends = house.sends();

    house.fake().open_again().await;
    house.pass(20).await;
    house.fake().show_orders();

    house
        .pass_until("the exit is still open", || async {
            house.open_copies().await.is_empty()
        })
        .await;
    let exit = the_exit(&house).await;
    assert_eq!((exit.state, exit.filled_units), (CopyState::Copied, 75));
    assert_eq!((house.position("F1"), house.sends()), (75, sends));
    until_open(&house, AlertKind::FeedLost, false).await;
    // They may have sold the copied ones as soon as the setup was off.
    let told = house.alerts().await.into_iter().map(|row| row.alert.kind);
    assert_eq!(told.collect::<Vec<_>>(), [AlertKind::LeftBehindClosed]);
}

/// Whatever it is that ends the exits of the follower.
#[tokio::test]
async fn an_exit_is_not_asked_for_again_once_the_follower_gets_none() {
    for name in ["repeat_stopped", "repeat_removed", "repeat_deleted"] {
        let (house, service) = then_cut_off(name, no_answer(1)).await;
        let mut told = AlertKind::UnknownResult;
        match name {
            "repeat_stopped" => {
                let stop = |setup: &mut Setup| setup.followers[0].state = FollowerState::Stopped;
                house.change_setup(stop).await;
            }
            "repeat_removed" => {
                let other = |setup: &mut Setup| setup.followers[0].account = account("F9");
                house.change_setup(other).await;
            }
            _ => {
                turn_off(&house).await;
                let off = house.setup().await;
                house.delete(&service, &off.id).await;
                told = AlertKind::LeftBehind;
            }
        }
        sell_by_hand(&house);
        let sends = house.sends();

        house.fake().open_again().await;

        nothing_was_sold_twice(&house, sends, told).await;
    }
}

/// By then the setup is on, but its new book does not know the exit.
#[tokio::test]
async fn an_exit_is_not_asked_for_again_once_the_setup_was_turned_on_anew() {
    let (house, service) = asked_once("repeat_anew", no_answer(99)).await;
    turn_off(&house).await;
    sell_by_hand(&house);
    house.answered(service.begin(true)).await.unwrap();
    let sends = house.sends();

    house.fake().clear_script();

    nothing_was_sold_twice(&house, sends, AlertKind::LeftBehind).await;
}

/// The next login gives tokens again, and the setups are off.
#[tokio::test]
async fn an_exit_is_not_asked_for_again_after_the_next_login() {
    let (house, _service) = asked_once("repeat_login", no_answer(1)).await;
    house.fake().script(Behaviour::RevokeAccess);
    house.until_alert(AlertKind::AccessRemoved).await;
    sell_by_hand(&house);
    let sends = house.sends();

    house.world.logged_in(USER).await;

    nothing_was_sold_twice(&house, sends, AlertKind::UnknownResult).await;
    // The alert about the access is about the same units, and they may be gone.
    let doubt = "75 units of I1 in account F1, of which 75 may have been exited already";
    let text = until_text(&house, doubt).await;
    assert!(
        text.contains("look first how many are still there"),
        "{text}"
    );
}

/// The service was not there when the user turned the setup off.
#[tokio::test]
async fn an_exit_is_not_asked_for_again_after_a_restart_with_the_setup_off() {
    let (house, service) = asked_once("repeat_restart", no_answer(1)).await;
    service.stop().await;
    turn_off(&house).await;
    sell_by_hand(&house);
    let sends = house.sends();

    let service = house.start().await;
    in_charge(&service).await;

    nothing_was_sold_twice(&house, sends, AlertKind::UnknownResult).await;
}
