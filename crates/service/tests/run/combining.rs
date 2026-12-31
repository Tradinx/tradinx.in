//! A big order that reaches the lead's broker in pieces, copied with one order.

use std::time::Duration;

use rust_decimal_macros::dec;
use serde_json::{json, Value};
use tradinx::run::ChangeError;
use tradinx_core::{Side, Size};

use crate::failing::until_told;
use crate::house::*;
use crate::world::USER;

const WAIT: Duration = Duration::from_millis(500);
const LESS: Duration = Duration::from_millis(300);

/// S1 combines, and F1 copies a third. S2 does not, and shows how far the feed is.
async fn combining(name: &str) -> (House, Service) {
    let house = House::new(name, &["F1"]).await;
    house
        .change_setup(|setup| {
            setup.combine_ms = Some(500);
            setup.followers[0].size = Size::Multiplier(dec!(0.34));
        })
        .await;
    house.add(&setup("S2", "L2", &["F2"])).await;
    let service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    house.turn_on(&service, "S2").await;
    (house, service)
}

/// Everything that the leads did until now has reached the service.
async fn heard(house: &House) {
    let before = house.orders_of("F2").len();
    house.lead_of("L2", INSTRUMENT, Side::Buy, LOT);
    house
        .until("the other setup copies nothing", || async {
            house.orders_of("F2").len() > before
        })
        .await;
}

async fn pieces(house: &House, side: Side) {
    for _ in 0..3 {
        house.lead(side, 75);
    }
    heard(house).await;
}

fn units(house: &House) -> Vec<i64> {
    let orders = house.orders_of("F1").into_iter();
    orders.map(|order| order.quantity).collect()
}

/// A third of each piece is less than one lot, and of all three it is one.
#[tokio::test]
async fn three_pieces_are_copied_with_one_order() {
    let (house, _service) = combining("combined").await;
    pieces(&house, Side::Buy).await;
    assert_eq!(units(&house), [0; 0]);
    house.world.time.pass_by(WAIT);
    house.until_held("F1", 75).await;
    assert_eq!(units(&house), [75]);

    pieces(&house, Side::Sell).await;
    assert_eq!(units(&house), [75]);
    house.world.time.pass_by(WAIT);
    house.until_held("F1", 0).await;
    assert_eq!(units(&house), [75, 75]);
    assert_eq!(house.alerts().await, []);
}

/// A lead that goes on trading must not hold everything back.
#[tokio::test]
async fn the_time_counts_from_the_first_fill() {
    let (house, _service) = combining("combined_first").await;
    house.lead(Side::Buy, 150);
    heard(&house).await;
    house.world.time.pass_by(LESS);
    house.lead(Side::Buy, 75);
    heard(&house).await;
    assert_eq!(units(&house), [0; 0]);
    house.world.time.pass_by(LESS);
    house.until_held("F1", 75).await;
    assert_eq!(units(&house), [75]);
}

#[tokio::test]
async fn pieces_that_wait_when_the_service_is_killed_are_copied_once() {
    let (house, service) = combining("combined_killed").await;
    pieces(&house, Side::Buy).await;
    service.kill();
    house.world.time.pass(LEASE);
    let _service = house.start().await;
    house.until_held("F1", 75).await;
    house.world.time.pass_by(WAIT);
    heard(&house).await;
    assert_eq!(units(&house), [75]);
}

/// The whole order book comes again and brings nothing new.
#[tokio::test]
async fn pieces_that_wait_when_the_stream_breaks_are_copied_once() {
    let (house, _service) = combining("combined_stream").await;
    pieces(&house, Side::Buy).await;
    house.new_stream().await;
    house.until_held("F1", 75).await;
    house.new_stream().await;
    heard(&house).await;
    house.world.time.pass_by(WAIT);
    heard(&house).await;
    assert_eq!(units(&house), [75]);
}

/// Cirrus can read the orders of an account anew at any time, also between two pieces.
#[tokio::test]
async fn a_whole_order_book_between_the_pieces_does_not_part_them() {
    let (house, _service) = combining("combined_book").await;
    house.fake().push_book("L1");
    house.lead(Side::Buy, 75);
    house.fake().push_book("L1");
    house.lead(Side::Buy, 150);
    heard(&house).await;
    assert_eq!(units(&house), [0; 0]);
    house.world.time.pass_by(WAIT);
    house.until_held("F1", 75).await;
    house.fake().push_book("L1");
    heard(&house).await;
    house.world.time.pass_by(WAIT);
    heard(&house).await;
    assert_eq!(units(&house), [75]);
}

/// F1 holds one lot from copying.
async fn holding_one(name: &str) -> (House, Service) {
    let (house, service) = combining(name).await;
    house.lead(Side::Buy, 225);
    heard(&house).await;
    house.world.time.pass_by(WAIT);
    house.until_held("F1", 75).await;
    (house, service)
}

fn sides(house: &House) -> Vec<Side> {
    let orders = house.orders_of("F1").into_iter();
    orders.map(|order| order.side).collect()
}

/// The last order of the lead with another state and so many units filled.
fn last_order(house: &House, state: &str, filled_units: i64) -> String {
    let tag = house.orders_of("L1").last().unwrap().order_tag.clone();
    let mut row: Value = serde_json::from_str(&house.fake().order_row(&tag)).unwrap();
    (row["state"], row["filled_qty"]) = (json!(state), json!(filled_units));
    row.to_string()
}

/// An old state comes again, or the last word of the broker forgets what has filled.
#[tokio::test]
async fn an_exit_that_waits_is_not_forgotten() {
    for (name, state) in [("old", "OPEN"), ("last", "CANCELLED")] {
        let (house, _service) = holding_one(&format!("combined_{name}")).await;
        house.lead(Side::Sell, 225);
        let row = last_order(&house, state, 0);
        house.fake().push_order("L1", &row);
        heard(&house).await;
        house.world.time.pass_by(WAIT);
        house.until_held("F1", 0).await;
        assert_eq!(units(&house), [75, 75], "{state}");
    }
}

/// The lead gets out and in again within the time, and the first order fills in parts.
#[tokio::test]
async fn orders_against_each_other_keep_their_order() {
    let (house, _service) = holding_one("combined_against").await;
    house.fake().hold_updates(true);
    house.lead(Side::Sell, 450);
    let (part, all) = (
        last_order(&house, "OPEN", 225),
        last_order(&house, "FILLED", 450),
    );
    house.lead(Side::Buy, 225);
    let buy = last_order(&house, "FILLED", 225);
    for row in [part, buy, all] {
        house.fake().push_order("L1", &row);
    }
    house.fake().hold_updates(false);
    heard(&house).await;
    house.world.time.pass_by(WAIT);
    // An entry is left out when the lead is out again before it is sent.
    house
        .until("the last exit is not counted", || async {
            house.copies("F1").await.len() == 4
        })
        .await;
    let copies = house.copies("F1").await;
    let sides: Vec<Side> = copies.iter().map(|copy| copy.side).collect();
    assert_eq!(sides, [Side::Buy, Side::Sell, Side::Buy, Side::Sell]);
    house.until_held("F1", 0).await;
}

/// Only the whole order book tells of the entry, and the exit comes right after it.
#[tokio::test]
async fn a_fill_that_only_the_order_book_has_comes_before_what_follows() {
    let (house, _service) = combining("combined_missed").await;
    house.fake().hold_updates(true);
    house.lead(Side::Buy, 225);
    house.fake().push_book("L1");
    house.lead(Side::Sell, 225);
    let sell = last_order(&house, "FILLED", 225);
    house.fake().push_order("L1", &sell);
    house.fake().hold_updates(false);
    heard(&house).await;
    house
        .pass_until("the exit is not copied", || async {
            house.orders_of("F1").len() == 2
        })
        .await;
    house.until_held("F1", 0).await;
    assert_eq!(sides(&house), [Side::Buy, Side::Sell]);
}

/// What the user knew to be open was before this exit, so they are asked again.
#[tokio::test]
async fn an_exit_that_waits_goes_out_before_the_setup_is_turned_off() {
    let (house, service) = holding_one("combined_turned_off").await;
    house.lead(Side::Sell, 225);
    heard(&house).await;
    let refused = service.runner.turn_off(USER, "S1", true).await;
    assert!(matches!(refused, Err(ChangeError::HoldsCopied(_))));
    house.until_held("F1", 0).await;
    house
        .until("it cannot be turned off", || async {
            service.runner.turn_off(USER, "S1", false).await.is_ok()
        })
        .await;
    assert_eq!(sides(&house), [Side::Buy, Side::Sell]);
}

/// The book in between knows the exit already, and must not end the tries.
#[tokio::test]
async fn an_exit_that_waited_and_was_not_saved_is_tried_again() {
    let (house, _service) = holding_one("combined_not_saved").await;
    house.lead(Side::Sell, 225);
    house.fake().push_book("L1");
    heard(&house).await;
    house.world.db.refuse_setup("books", Some("S1")).await;
    until_told(&house, true).await;
    house.world.db.refuse_setup("books", None).await;
    until_told(&house, false).await;
    house.until_held("F1", 0).await;
    assert_eq!(sides(&house), [Side::Buy, Side::Sell]);
}

/// Its new book has the pieces as orders of their own.
#[tokio::test]
async fn a_setup_that_has_combined_can_be_turned_off_and_on() {
    let (house, service) = combining("combined_again").await;
    pieces(&house, Side::Buy).await;
    house.world.time.pass_by(WAIT);
    house.until_held("F1", 75).await;
    pieces(&house, Side::Sell).await;
    house.world.time.pass_by(WAIT);
    house.until_held("F1", 0).await;

    service.runner.turn_off(USER, "S1", false).await.unwrap();
    house.turn_on(&service, "S1").await;
    pieces(&house, Side::Buy).await;
    house.world.time.pass_by(WAIT);
    house.until_held("F1", 75).await;
    assert_eq!(units(&house), [75, 75, 75]);
}

/// The user turns it off while something waits.
#[tokio::test]
async fn what_waits_is_copied_when_nothing_is_combined_any_more() {
    let (house, _service) = combining("combined_off").await;
    house.lead(Side::Buy, 225);
    heard(&house).await;
    house.change_setup(|setup| setup.combine_ms = None).await;
    house.lead(Side::Buy, 225);
    house.until_held("F1", 150).await;
    assert_eq!(units(&house), [75, 75]);
}
