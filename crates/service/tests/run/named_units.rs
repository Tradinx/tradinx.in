//! Units that another alert names.

use tradinx::alerts::AlertKind;
use tradinx::run::StateError;
use tradinx_core::Side;

use crate::daily_loss::turn_on_again;
use crate::exit_now::unfit;
use crate::house::*;
use crate::leaving::{all_pressed, press_with, PAUSED};
use crate::repeats::{sell_by_hand, turn_off, GIVEN_UP};

/// 75 units are from before the setup was turned on again, and 75 were copied since. The
/// user has sold 75 by hand and then chooses "Exit all". An alert names the 75 that are
/// left, so they are not sold for the others.
#[tokio::test]
async fn units_that_were_left_behind_are_not_sold_for_others() {
    let (house, service) = House::holding("line_behind", &["F1"], 75).await;
    turn_off(&house).await;
    turn_on_again(&house, &service).await;
    house.until_alert(AlertKind::LeftBehind).await;
    house.lead(Side::Buy, 75);
    house.until_held_of("F1", INSTRUMENT, 75).await;
    sell_by_hand(&house);
    house.looked_at().await;
    let sent = house.sends();

    let numbers = unfit((75, 150, 75));
    let answer = all_pressed(&house, &service).await;
    assert_eq!(answer, Err(StateError::DoesNotFit(numbers.clone())));
    let answer = house.answered(press_with(&service, numbers)).await;
    answer.unwrap();

    let is_paused = || async { house.state_of("S1", "F1").await == PAUSED };
    house.pass_until("it is not paused", is_paused).await;
    house.pass(GIVEN_UP).await;
    assert_eq!((house.sends(), house.position("F1")), (sent, 75));
    let told = house.until_alert(AlertKind::LeftBehind).await.alert;
    assert_eq!(told.units, Some(75));
}
