//! Two alerts, one after the other, about the same units. The user does what the
//! first one says, and must not be made to exit units of their own by the next.
//! F1 holds 75 copied units and 75 of the user's own.

use tradinx::alerts::AlertKind;
use tradinx_core::Side;

use crate::access_back::{remove, until_text, BACK};
use crate::exit_now::refused;
use crate::house::*;
use crate::reader::Reader;
use crate::repeats::{no_answer, sell_by_hand, then_cut_off, turn_off, GIVEN_UP};
use crate::unreadable::until_open;
use crate::world::USER;

/// Only what the user had bought is left, and nobody asks for it again.
async fn only_own_units_are_left(house: &House, kind: AlertKind) {
    house.pass(GIVEN_UP).await;
    house.looked_at().await;
    assert_eq!(house.position("F1"), 75);
    assert!(house.alert(kind).await.is_none());
}

#[tokio::test]
async fn units_in_doubt_are_not_exited_a_second_time() {
    let (house, service) = then_cut_off("twice_doubt", no_answer(1)).await;
    turn_off(&house).await;
    sell_by_hand(&house);

    house.fake().open_again().await;
    house.pass(GIVEN_UP).await;

    let kind = AlertKind::UnknownResult;
    let mut user = Reader::has_exited(75);
    user.ends(&house, &service, kind, 75).await;
    only_own_units_are_left(&house, kind).await;
}

/// The copied units, and those of the user.
async fn holding_both(name: &str) -> (House, Service) {
    let (house, service) = House::holding(name, &["F1"], 75).await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    house.looked_at().await;
    (house, service)
}

#[tokio::test]
async fn units_that_the_lead_closed_unseen_are_not_exited_a_second_time() {
    let (house, service) = holding_both("twice_unseen").await;
    house.cut_off().await;
    until_open(&house, AlertKind::FeedLost, true).await;
    house.lead(Side::Sell, 75);
    turn_off(&house).await;
    sell_by_hand(&house);

    house.fake().open_again().await;

    let kind = AlertKind::ExitNeeded;
    let mut user = Reader::has_exited(75);
    user.ends(&house, &service, kind, 75).await;
    only_own_units_are_left(&house, kind).await;
}

#[tokio::test]
async fn units_are_not_exited_again_after_the_login_that_was_asked_for() {
    let (house, service) = holding_both("twice_login").await;
    remove(&house).await;
    let kind = AlertKind::AccessRemoved;
    let mut user = Reader::default();
    user.only_trades(&house, kind, 75).await;

    house.world.logged_in(USER).await;
    until_text(&house, BACK).await;

    user.ends(&house, &service, kind, 75).await;
    only_own_units_are_left(&house, kind).await;
}

/// Without "Done" the book still has the units of the first alert.
#[tokio::test]
async fn units_that_are_exited_are_not_exited_again_when_the_access_is_removed() {
    let (house, service) = holding_both("twice_removed").await;
    house.fake().script(refused());
    house.lead(Side::Sell, 75);
    house.until_alert(AlertKind::ExitNeeded).await;
    turn_off(&house).await;
    let mut user = Reader::default();
    user.only_trades(&house, AlertKind::ExitNeeded, 75).await;
    house.fake().clear_script();

    remove(&house).await;
    let kind = AlertKind::AccessRemoved;
    user.only_trades(&house, kind, 75).await;
    house.world.logged_in(USER).await;
    until_text(&house, BACK).await;

    user.ends(&house, &service, kind, 75).await;
    only_own_units_are_left(&house, kind).await;
}
