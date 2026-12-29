//! The user has exited by hand some of what an alert names, or units that another
//! alert names, or the units were sold ones. Then they do exactly what the text says,
//! and their own units must still be there afterwards.

use tradinx::alerts::AlertKind;
use tradinx_core::{OrderState, Side};
use tradinx_fake_cirrus::{Behaviour, FakeOrder, Settlement};

use crate::house::*;
use crate::repeats::{turn_off, GIVEN_UP};
use crate::unreadable::{is_marked_as_done, until_open};

const EXITED: &str = "yourself already, only mark this as done.";
const EXITED_SOME: &str = "If you have exited some of them, exit only the others.";
const ADDED: &str = "These units come in addition to the 75 that another alert names.";

fn refused() -> Behaviour {
    let code = "invalid_request";
    Behaviour::RefuseTimes { code, times: 99 }
}

/// The user believes that what they have exited before is part of `units`, unless the
/// text says something else. Whoever is not told that units were sold sells them.
async fn does_what_it_says(house: &House, kind: AlertKind, units: i64, exited: i64) {
    let text = house.until_alert(kind).await.alert.text;
    let named = format!("{units} units of I1 in account F1");
    assert!(text.contains(&named), "{text}");
    let left = match exited {
        _ if text.contains(ADDED) => units,
        _ if exited >= units && text.contains(EXITED) => 0,
        _ if text.contains(EXITED_SOME) => units - exited,
        _ => units,
    };
    let side = match text.contains("(sold, to be bought back)") {
        true => Side::Buy,
        false => Side::Sell,
    };
    if left > 0 {
        house.lead_of("F1", INSTRUMENT, side, left);
    }
    is_marked_as_done(house, kind).await;
}

async fn only_own_units_are_left(house: &House, units: i64) {
    house.pass(GIVEN_UP).await;
    house.looked_at().await;
    assert_eq!(house.position("F1"), units);
}

/// F1 holds `units` copied ones and 75 of the user's own.
async fn with_own_units(name: &str, units: i64) -> (House, Service) {
    let (house, service) = House::holding(name, &["F1"], units).await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    house.looked_at().await;
    (house, service)
}

/// The lead trades 75 units, and Cirrus does not know what became of the order for F1.
async fn without_an_answer(house: &House, side: Side) -> FakeOrder {
    let state = OrderState::Unknown;
    house.fake().script(Behaviour::UnknownSlice { state });
    house.lead(side, 75);
    let unknown = || {
        let mut orders = house.orders_of("F1").into_iter();
        orders.find(|order| order.state == state)
    };
    house
        .until("nothing was sent", || async { unknown().is_some() })
        .await;
    unknown().unwrap()
}

async fn until_exits(house: &House, count: usize) {
    house
        .until("the exit was not saved", || async {
            house.exits("F1").await.len() == count
        })
        .await;
}

/// The lead closes a part, and its exit is refused.
#[tokio::test]
async fn units_exited_before_are_not_exited_again_when_the_setup_is_turned_on_anew() {
    let (house, service) = with_own_units("partly_on", 150).await;
    house.fake().script(refused());
    house.lead(Side::Sell, 75);
    house.until_alert(AlertKind::ExitNeeded).await;
    turn_off(&house).await;
    does_what_it_says(&house, AlertKind::ExitNeeded, 75, 0).await;
    house.fake().clear_script();

    house.answered(service.begin(true)).await.unwrap();

    does_what_it_says(&house, AlertKind::LeftBehind, 150, 75).await;
    only_own_units_are_left(&house, 75).await;
}

/// Nobody has answered the second entry, so the exit still waits when the setup is
/// turned off. That entry fills after the user has exited the first one by hand.
#[tokio::test]
async fn units_exited_before_are_not_exited_again_when_others_fill_late() {
    let (house, _service) = with_own_units("partly_late", 75).await;
    let entry = without_an_answer(&house, Side::Buy).await;
    house.lead(Side::Sell, 150);
    until_exits(&house, 1).await;
    turn_off(&house).await;
    until_open(&house, AlertKind::ExitNeeded, true).await;
    does_what_it_says(&house, AlertKind::ExitNeeded, 75, 0).await;

    house.fake().settle(&entry.order_tag, Settlement::Filled);

    house
        .pass_until("the entry is not counted", || async {
            house.held("F1").await == 150
        })
        .await;
    does_what_it_says(&house, AlertKind::LateFillNotExited, 150, 75).await;
    only_own_units_are_left(&house, 75).await;
}

/// The account shows 75 units, and so does the alert. Only the text can say that
/// these are not the ones to sell.
#[tokio::test]
async fn units_that_were_sold_are_bought_back() {
    let (house, service) = House::on("partly_sold", &["F1"]).await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 150);
    house.looked_at().await;
    house.lead(Side::Sell, 75);
    house
        .until("it was not copied", || async {
            house.held("F1").await == -75
        })
        .await;
    turn_off(&house).await;

    house.answered(service.begin(true)).await.unwrap();

    does_what_it_says(&house, AlertKind::LeftBehind, 75, 0).await;
    only_own_units_are_left(&house, 150).await;
}

/// The first exit has no answer, and the next one still waits for it when the setup
/// is turned off.
#[tokio::test]
async fn units_of_another_alert_are_not_taken_for_the_same_ones() {
    let (house, _service) = with_own_units("partly_two", 150).await;
    without_an_answer(&house, Side::Sell).await;
    house.lead(Side::Sell, 75);
    until_exits(&house, 2).await;
    turn_off(&house).await;
    house.pass(GIVEN_UP).await;
    until_open(&house, AlertKind::UnknownResult, true).await;
    until_open(&house, AlertKind::ExitNeeded, true).await;

    does_what_it_says(&house, AlertKind::UnknownResult, 75, 0).await;
    does_what_it_says(&house, AlertKind::ExitNeeded, 75, 75).await;

    only_own_units_are_left(&house, 75).await;
}

/// The user has exited what the first book has left, and marks nothing as done. The
/// next book goes short.
#[tokio::test]
async fn units_of_two_sides_are_named_each_on_its_own() {
    let (house, service) = House::holding("partly_sides", &["F1"], 75).await;
    turn_off(&house).await;
    house.answered(service.begin(true)).await.unwrap();
    house.lead_of("F1", INSTRUMENT, Side::Sell, 75);
    house.looked_at().await;
    house.lead(Side::Sell, 150);
    house.until_held("F1", -75).await;
    turn_off(&house).await;

    house.answered(service.begin(true)).await.unwrap();

    let text = house.until_alert(AlertKind::LeftBehind).await.alert.text;
    eprintln!("SIDES {text}");
    let bought = "75 units of I1 in account F1 are still open";
    let sold = "75 units of I1 in account F1 (sold, to be bought back) are still open";
    for part in [bought, sold, "exit them there", "buy them back there"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("150"), "{text}");
}
