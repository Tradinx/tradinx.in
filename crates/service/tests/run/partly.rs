//! The user has exited by hand some of what an alert names, or units that another
//! alert names, or the units were sold ones. Then they do exactly what the text says,
//! and their own units must still be there afterwards.

use tradinx::alerts::AlertKind;
use tradinx_core::{OrderState, Side};
use tradinx_fake_cirrus::{Behaviour, FakeOrder, Settlement};

use crate::exit_now::refused;
use crate::house::*;
use crate::reader::Reader;
use crate::repeats::{sell_by_hand, turn_off, GIVEN_UP};
use crate::unreadable::until_open;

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

/// The lead closes a part, and its exit is refused. What the user has marked as done
/// is not named again, and what they have only exited counts for the next alert.
#[tokio::test]
async fn units_exited_before_are_not_exited_again_when_the_setup_is_turned_on_anew() {
    for (name, is_marked, named) in [("partly_on", true, 75), ("partly_read", false, 150)] {
        let (house, service) = with_own_units(name, 150).await;
        house.fake().script(refused());
        house.lead(Side::Sell, 75);
        house.until_alert(AlertKind::ExitNeeded).await;
        turn_off(&house).await;
        let mut user = Reader::default();
        match is_marked {
            true => user.ends(&house, &service, AlertKind::ExitNeeded, 75).await,
            false => user.only_trades(&house, AlertKind::ExitNeeded, 75).await,
        }
        house.fake().clear_script();

        house.answered(service.begin(true)).await.unwrap();

        user.ends(&house, &service, AlertKind::LeftBehind, named)
            .await;
        only_own_units_are_left(&house, 75).await;
        assert_eq!(house.alerts().await, [], "{name}");
    }
}

/// Nobody has answered the second entry, so the exit still waits when the setup is
/// turned off. That entry fills after the user has exited the first one by hand.
#[tokio::test]
async fn units_exited_before_are_not_exited_again_when_others_fill_late() {
    for (name, is_marked, named) in [("partly_late", true, 75), ("partly_seen", false, 150)] {
        let (house, service) = with_own_units(name, 75).await;
        let entry = without_an_answer(&house, Side::Buy).await;
        house.lead(Side::Sell, 150);
        until_exits(&house, 1).await;
        turn_off(&house).await;
        until_open(&house, AlertKind::ExitNeeded, true).await;
        // "Done" is refused while the entry can still fill.
        house.pass(GIVEN_UP).await;
        let mut user = Reader::default();
        match is_marked {
            true => user.ends(&house, &service, AlertKind::ExitNeeded, 75).await,
            false => user.only_trades(&house, AlertKind::ExitNeeded, 75).await,
        }

        house.fake().settle(&entry.order_tag, Settlement::Filled);

        let kind = AlertKind::LateFillNotExited;
        user.ends(&house, &service, kind, named).await;
        only_own_units_are_left(&house, 75).await;
    }
}

/// The account shows 75 units, and so does the alert. Only the text can say that
/// these are not the ones to sell.
#[tokio::test]
async fn units_that_were_sold_are_bought_back() {
    let (house, service) = House::on("partly_sold", &["F1"]).await;
    house.lead(Side::Sell, 75);
    house
        .until("it was not copied", || async {
            house.held("F1").await == -75
        })
        .await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 150);
    house.looked_at().await;
    turn_off(&house).await;

    house.answered(service.begin(true)).await.unwrap();

    let mut user = Reader::default();
    user.ends(&house, &service, AlertKind::LeftBehind, 75).await;
    only_own_units_are_left(&house, 150).await;
}

/// The first exit has no answer, and the next one still waits for it when the setup
/// is turned off. `side` is the one of the copied units.
async fn one_lost_and_one_waits(house: &House, side: Side) {
    let exit = match side {
        Side::Buy => Side::Sell,
        Side::Sell => Side::Buy,
    };
    without_an_answer(house, exit).await;
    house.lead(exit, 75);
    until_exits(house, 2).await;
    turn_off(house).await;
    house.pass(GIVEN_UP).await;
    until_open(house, AlertKind::UnknownResult, true).await;
    until_open(house, AlertKind::ExitNeeded, true).await;
}

#[tokio::test]
async fn units_of_another_alert_are_not_taken_for_the_same_ones() {
    for (name, exited) in [("partly_two", 0), ("partly_half", 75), ("partly_both", 150)] {
        let (house, service) = with_own_units(name, 150).await;
        one_lost_and_one_waits(&house, Side::Buy).await;
        if exited > 0 {
            house.lead_of("F1", INSTRUMENT, Side::Sell, exited);
        }
        let mut user = Reader::has_exited(exited);

        user.ends(&house, &service, AlertKind::UnknownResult, 75)
            .await;
        user.ends(&house, &service, AlertKind::ExitNeeded, 75).await;

        only_own_units_are_left(&house, 75).await;
        assert_eq!(house.alerts().await, [], "{name}");
    }
}

/// F1 has 150 units copied on this side, and 75 of the user's own. Those come later: on
/// the other side nothing would have been copied with them.
async fn copied_on(name: &str, side: Side, own: Side) -> (House, Service) {
    let (house, service) = House::on(name, &["F1"]).await;
    house.lead(side, 150);
    let held = 150 * side.sign();
    house
        .until("it was not copied", || async {
            house.held("F1").await == held
        })
        .await;
    house.lead_of("F1", INSTRUMENT, own, 75);
    house.looked_at().await;
    (house, service)
}

/// The user acts on both alerts, and then the setup is turned on again or deleted. What
/// was marked as done is named by nothing. Of what was only exited one alert tells in
/// two texts, and they must not make the user exit it once more.
async fn two_alerts_and_then_a_new_start(name: &str, side: Side, own: Side) {
    for (is_deleted, is_marked) in [(false, true), (false, false), (true, true), (true, false)] {
        let name = format!("{name}_{is_deleted}_{is_marked}");
        let (house, service) = copied_on(&name, side, own).await;
        one_lost_and_one_waits(&house, side).await;
        let mut user = Reader::default();
        for kind in [AlertKind::UnknownResult, AlertKind::ExitNeeded] {
            match is_marked {
                true => user.ends(&house, &service, kind, 75).await,
                false => user.only_trades(&house, kind, 75).await,
            }
        }
        assert_eq!(house.position("F1"), 75 * own.sign(), "{name}");

        match is_deleted {
            true => drop(house.delete(&service, "S1").await),
            false => drop(house.answered(service.begin(true)).await.unwrap()),
        }

        if !is_marked {
            let told = house.until_alert(AlertKind::LeftBehind).await.alert.text;
            assert!(!told.contains("others that are open"), "{told}");
            user.ends(&house, &service, AlertKind::LeftBehind, 150)
                .await;
        }
        only_own_units_are_left(&house, 75 * own.sign()).await;
        assert_eq!(house.alerts().await, [], "{name}");
    }
}

#[tokio::test]
async fn bought_units_of_two_alerts_are_not_exited_again_after_a_new_start() {
    two_alerts_and_then_a_new_start("partly_a", Side::Buy, Side::Buy).await;
}

#[tokio::test]
async fn sold_units_of_two_alerts_are_not_bought_back_again_after_a_new_start() {
    two_alerts_and_then_a_new_start("partly_d", Side::Sell, Side::Buy).await;
}

#[tokio::test]
async fn sold_units_next_to_own_sold_ones_are_not_bought_back_again_after_a_new_start() {
    two_alerts_and_then_a_new_start("partly_e", Side::Sell, Side::Sell).await;
}

/// 75 units of the first book are left behind, and the user has not dealt with them.
/// Of the 150 of the next one 75 are in an exit without an answer, which turns out to
/// have been refused, and 75 wait.
#[tokio::test]
async fn units_of_three_alerts_are_exited_once() {
    for (name, is_marked) in [("partly_b", true), ("partly_c", false)] {
        let (house, service) = with_own_units(name, 75).await;
        turn_off(&house).await;
        house.answered(service.begin(true)).await.unwrap();
        until_open(&house, AlertKind::LeftBehind, true).await;
        house.new_stream().await;
        house.lead(Side::Sell, 75);
        house.lead(Side::Buy, 150);
        house
            .until("it was not copied", || async {
                house.held("F1").await == 150
            })
            .await;
        let lost = without_an_answer(&house, Side::Sell).await;
        house.lead(Side::Sell, 75);
        until_exits(&house, 2).await;
        turn_off(&house).await;
        house.pass(GIVEN_UP).await;
        until_open(&house, AlertKind::ExitNeeded, true).await;
        let mut user = Reader::default();
        match is_marked {
            true => {
                user.ends(&house, &service, AlertKind::UnknownResult, 75)
                    .await
            }
            false => user.only_trades(&house, AlertKind::UnknownResult, 75).await,
        }

        house.fake().settle(&lost.order_tag, Settlement::Rejected);
        house.pass(GIVEN_UP).await;
        house.looked_at().await;

        until_open(&house, AlertKind::UnknownResult, false).await;
        let left = if is_marked { 75 } else { 150 };
        let kinds = [AlertKind::ExitNeeded, AlertKind::LateFillNotExited];
        let told = house.alerts().await.into_iter();
        let told: Vec<_> = told
            .filter(|told| kinds.contains(&told.alert.kind))
            .collect();
        let [told] = told.as_slice() else {
            panic!("{told:?}");
        };
        assert!(
            !told.alert.text.contains("filled late"),
            "{}",
            told.alert.text
        );
        user.ends(&house, &service, told.alert.kind, left).await;
        user.ends(&house, &service, AlertKind::LeftBehind, 75).await;
        only_own_units_are_left(&house, 75).await;
        assert_eq!(house.alerts().await, [], "{name}");
    }
}

/// The follower goes on copying, and the refused exit is tried again by itself. The
/// text of the other one tells to exit only its own units.
#[tokio::test]
async fn units_of_an_alert_that_is_still_open_are_exited_by_the_setup() {
    let (house, service) = with_own_units("partly_on_still", 150).await;
    without_an_answer(&house, Side::Sell).await;
    until_open(&house, AlertKind::UnknownResult, true).await;
    house.fake().script(refused());
    house.lead(Side::Sell, 75);
    until_open(&house, AlertKind::ExitNeeded, true).await;
    let mut user = Reader::default();
    user.ends(&house, &service, AlertKind::UnknownResult, 75)
        .await;
    house.fake().clear_script();

    house.new_stream().await;

    house
        .pass_until("the setup does not exit the others", || async {
            house.held("F1").await == 0
        })
        .await;
    only_own_units_are_left(&house, 75).await;
}

/// The user has exited what the first book has left, and marks nothing as done. The
/// next book goes short.
#[tokio::test]
async fn units_of_two_sides_are_named_each_on_its_own() {
    let (house, service) = House::holding("partly_sides", &["F1"], 75).await;
    turn_off(&house).await;
    house.answered(service.begin(true)).await.unwrap();
    sell_by_hand(&house);
    house.looked_at().await;
    house.lead(Side::Sell, 150);
    house.until_held("F1", -75).await;
    turn_off(&house).await;

    house.answered(service.begin(true)).await.unwrap();

    let text = house.until_alert(AlertKind::LeftBehind).await.alert.text;
    let bought = "75 units of I1 in account F1 are still open";
    let sold = "75 units of I1 in account F1 (sold, to be bought back) are still open";
    for part in [bought, sold, "exit them there", "buy them back there"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("150"), "{text}");
}
