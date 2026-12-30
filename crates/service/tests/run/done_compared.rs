//! What the user says with "Done" is compared with what the account holds now. F1 holds
//! 150 copied units at first, and the exit of 75 was refused.

use tradinx::alerts::AlertKind;
use tradinx::run::{Done, DoneError, Says};
use tradinx_core::Side;
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::access_back::{remove, until_text, BACK};
use crate::done::{click, done, done_for_sure, seen};
use crate::exit_now::{one_refused, refused};
use crate::failing::two_setups;
use crate::house::*;
use crate::repeats::{sell_by_hand, turn_off};
use crate::unreadable::until_open;
use crate::world::USER;

const KIND: AlertKind = AlertKind::ExitNeeded;

/// Cirrus reads the account seldom, and has not heard yet of what the user has sold.
#[tokio::test]
async fn the_position_is_asked_for_anew() {
    let (house, service) = one_refused("compared_anew").await;
    house.looked_at().await;
    house.fake().lag_positions("F1");
    house.fake().hold_updates(true);
    sell_by_hand(&house);

    let answer = done(&house, &service, KIND, Says::Gone).await;

    assert_eq!(answer, Ok(Done::default()));
    assert_eq!(house.held("F1").await, 75);
}

/// The lead buys, and that is copied while the position is on its way to the service.
/// What was read has none of the new units, so it would look as if the 75 were gone.
#[tokio::test]
async fn a_position_from_before_a_fill_is_read_again() {
    let (house, service) = one_refused("compared_fill").await;
    let told = seen(&house, KIND).await;
    house.looked_at().await;
    // Only the second read is newer than what was known.
    let (first, second) = (Gate::new(), Gate::new());
    for gate in [&first, &second] {
        house.fake().script(Behaviour::HoldRead(gate.clone()));
    }
    let asked = click(&service, &told, Says::Gone);
    house.until_reached(&first).await;
    house.pass(3).await;
    first.open();
    house.until_reached(&second).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 225).await;

    second.open();

    let answer = house.answered(asked).await;
    let Err(DoneError::DoesNotFit(places)) = answer else {
        panic!("{answer:?}");
    };
    assert_eq!((places[0].holds, places[0].would_count), (225, 150));
    assert_eq!(house.held("F1").await, 225);
}

/// Whoever has gone away does not know that it was done.
#[tokio::test]
async fn nothing_is_done_for_a_caller_that_has_gone() {
    let (house, service) = one_refused("compared_gone").await;
    sell_by_hand(&house);
    let told = seen(&house, KIND).await;
    house.looked_at().await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRead(gate.clone()));
    let asked = click(&service, &told, Says::Gone);
    house.until_reached(&gate).await;

    asked.abort();
    gate.open();

    house.looked_at().await;
    assert_eq!(house.held("F1").await, 150);
    assert_eq!(seen(&house, KIND).await, told);
}

/// 75 of the first book are still in the account, and an alert names them.
#[tokio::test]
async fn units_that_an_earlier_book_has_left_are_expected_too() {
    let (house, service) = House::holding("compared_behind", &["F1"], 75).await;
    turn_off(&house).await;
    house.answered(service.begin(true)).await.unwrap();
    until_open(&house, AlertKind::LeftBehind, true).await;
    house.new_stream().await;
    house.lead(Side::Sell, 75);
    house.lead(Side::Buy, 150);
    let is_copied = || async { house.held("F1").await == 150 };
    house.pass_until("it was not copied", is_copied).await;
    house.fake().script(refused());
    house.lead(Side::Sell, 75);
    until_open(&house, KIND, true).await;
    house.fake().clear_script();
    sell_by_hand(&house);

    let answer = done(&house, &service, KIND, Says::Gone).await;

    assert_eq!(answer, Ok(Done::default()));
    assert_eq!((house.held("F1").await, house.position("F1")), (75, 150));
    assert!(house.alert(AlertKind::LeftBehind).await.is_some());
}

/// After the login S1 is turned on again and copies, and S2 stays off.
#[tokio::test]
async fn a_setup_that_is_on_again_keeps_what_it_has() {
    let (house, service) = two_setups("compared_on").await;
    remove(&house).await;
    house.world.logged_in(USER).await;
    until_text(&house, BACK).await;
    house.answered(service.begin(true)).await.unwrap();
    house.new_stream().await;
    house.lead_of("L1", OTHER, Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.looked_at().await;

    let kind = AlertKind::AccessRemoved;
    let answer = done_for_sure(&house, &service, kind).await;

    assert_eq!(answer, Ok(Done::default()));
    assert_eq!(house.held("F1").await, 75);
    let left = house.store().book(USER, "S2").await.unwrap().unwrap();
    assert!(left.held.iter().all(|row| row.units == 0), "{left:?}");
    house.looked_at().await;
    assert!(house.alert(kind).await.is_none());
}
