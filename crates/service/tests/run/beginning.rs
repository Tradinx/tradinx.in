//! What must be known of the lead before a setup is turned on. A fill that is
//! in only one of its orders and its positions would be copied although it is
//! old: the followers would then hold units while the lead holds nothing.

use chrono::TimeDelta;
use serde_json::{json, Value};
use tradinx::run::{NotReady, TurnOnError};
use tradinx_core::{SetupState, Side};
use tradinx_fake_cirrus::{Behaviour, FakeAccount, Gate};

use crate::house::*;
use crate::world::USER;

fn requests(house: &House) -> usize {
    house.requests_to("GET", "/v1/portfolio/positions").len()
}

/// The lead was looked at for longer than turning on takes, and that turned
/// nothing on.
async fn stays_off(house: &House) {
    let before = requests(house);
    house
        .pass_until("the lead is not looked at", || async {
            let is_on = house.setup().await.state != SetupState::Off;
            is_on || requests(house) >= before + 8
        })
        .await;
    assert_eq!(house.setup().await.state, SetupState::Off);
    assert_eq!(house.book().await, None);
}

/// The lead goes flat from 75 in steps that a wrong book would copy.
async fn goes_flat(house: &House) {
    let lead = house.setup().await.lead.0;
    for side in [Side::Sell, Side::Sell, Side::Buy] {
        house.lead_of(&lead, INSTRUMENT, side, 75);
    }
    assert_eq!(house.position(&lead), 0);
    house.looked_at().await;
    house
        .pass_until("copies are open", || async {
            house.open_copies().await.is_empty()
        })
        .await;
    assert_eq!((house.position("F1"), house.held("F1").await), (0, 0));
}

/// The feed goes on telling only that the login is missing, and brings no order
/// book after the login.
#[tokio::test]
async fn a_lead_that_logs_in_later_begins_with_its_orders() {
    let house = House::new("logs_in", &["F1"]).await;
    house.lead(Side::Buy, 75);
    house.world.time.pass(30);
    house.change_account("L1", |row| row.status = "login_required");
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    house.change_account("L1", |_| {});

    house.answered(service.begin(false)).await.unwrap();

    house.looked_at().await;
    assert_eq!(
        house.book().await.unwrap().lead_net,
        [(key(INSTRUMENT), 75)]
    );
    goes_flat(&house).await;
}

/// What was known of its orders is from before the login was lost.
#[tokio::test]
async fn orders_from_before_a_lost_login_are_not_enough() {
    let house = House::new("lost_and_back", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    house.change_account("L1", |row| row.status = "login_required");
    house.new_stream().await;
    house.looked_at().await;
    house.fake().hold_updates(true);
    house.lead(Side::Buy, 75);
    house.pass(30).await;
    house.change_account("L1", |_| {});

    let turning = service.begin(false);
    house.looked_at().await;
    house.fake().hold_updates(false);
    house.answered(turning).await.unwrap();

    goes_flat(&house).await;
}

/// It is linked while the stream is open, which never tells its order book.
#[tokio::test]
async fn a_lead_that_is_linked_later_is_read() {
    let house = House::new("linked", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    house.fake().add_account(USER, FakeAccount::ready("L2"));
    house.fake().hold_updates(true);
    house.lead_of("L2", INSTRUMENT, Side::Buy, 75);
    house.pass(30).await;
    house.change_setup(|setup| setup.lead = account("L2")).await;

    let turning = service.begin(false);
    house.looked_at().await;
    house.fake().hold_updates(false);
    house.answered(turning).await.unwrap();

    goes_flat(&house).await;
}

/// The lead was flat, so the feed has said nothing of its positions.
#[tokio::test]
async fn the_first_fill_of_a_flat_lead_is_waited_for() {
    let house = House::new("flat", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    house.fake().hold_updates(true);
    house.lead(Side::Buy, 75);
    house.pass(30).await;
    let turning = service.begin(false);
    stays_off(&house).await;

    house.fake().hold_updates(false);
    house.fake().move_price(INSTRUMENT, PRICE);
    house.answered(turning).await.unwrap();

    assert_eq!(
        house.book().await.unwrap().lead_net,
        [(key(INSTRUMENT), 75)]
    );
    goes_flat(&house).await;
}

/// Cirrus has read the positions, and not yet the order book: neither the feed
/// nor a read lists the order, and both know the position.
#[tokio::test]
async fn positions_newer_than_the_order_book_are_not_used() {
    let house = House::new("newer", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    house.fake().stop_order_reads("L1", true);
    house.fake().hold_updates(true);
    house.lead(Side::Buy, 75);
    let tag = house.orders_of("L1")[0].order_tag.clone();
    house.fake().leave_out_order(&tag);
    house.fake().hold_updates(false);
    house.pass(30).await;
    let turning = service.begin(false);
    stays_off(&house).await;

    house.fake().show_orders();
    house.fake().stop_order_reads("L1", false);
    house.answered(turning).await.unwrap();

    assert_eq!(
        house.book().await.unwrap().lead_net,
        [(key(INSTRUMENT), 75)]
    );
    goes_flat(&house).await;
}

/// A read of the order book that ends just after the one of the positions can
/// have begun before the fill.
#[tokio::test]
async fn an_order_book_of_the_same_moment_is_too_early() {
    let house = House::new("same_moment", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    house.fake().hold_updates(true);
    house.lead(Side::Buy, 75);
    let tag = house.orders_of("L1")[0].order_tag.clone();
    house.fake().leave_out_order(&tag);
    house.fake().hold_updates(false);
    house.pass(30).await;
    let before = requests(&house);
    let turning = service.begin(false);
    // The second look is over when the third begins.
    house
        .pass_until("the lead is not looked at", || async {
            requests(&house) >= before + 3 || turning.is_finished()
        })
        .await;
    assert_eq!(house.setup().await.state, SetupState::Off);

    house.fake().show_orders();
    house.answered(turning).await.unwrap();
    goes_flat(&house).await;
}

/// The same for a follower: without its order book it would get no entries.
#[tokio::test]
async fn a_follower_that_is_linked_later_gets_entries() {
    let house = House::new("follower_linked", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    let streams = house.streams();
    house.add(&setup("S2", "L2", &["F2"])).await;
    house.turn_on(&service, "S2").await;

    house
        .pass_until("nothing is copied", || async {
            house.lead_of("L2", OTHER, Side::Buy, 75);
            let orders = house.orders_of("F2");
            orders.iter().any(|order| order.filled > 0)
        })
        .await;
    assert_eq!(house.streams(), streams);
}

/// It is in the positions, and no rule can count it.
#[tokio::test]
async fn a_filled_order_that_cannot_be_used_is_told() {
    let house = House::new("odd_order", &["F1"]).await;
    house.lead(Side::Buy, 75);
    house.world.time.pass(30);
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    let tag = house.orders_of("L1")[0].order_tag.clone();
    let mut row: Value = serde_json::from_str(&house.fake().order_row(&tag)).unwrap();
    row["product"] = json!("another");
    house.fake().push_order("L1", &row.to_string());
    house.looked_at().await;

    let answer = house.answered(service.begin(false)).await;

    let odd = TurnOnError::NotReady(NotReady::OrderNotUsable);
    assert_eq!(answer, Err(odd));
    assert_eq!(house.setup().await.state, SetupState::Off);
    goes_flat(&house).await;
}

/// The user is told what to do, but only after two minutes.
#[tokio::test]
async fn a_lead_without_a_login_is_told_after_two_minutes() {
    let house = House::new("two_minutes", &["F1"]).await;
    house.lead(Side::Buy, 75);
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    // Cirrus calls it ready, and its orders are not read.
    house.fake().stop_order_reads("L1", true);
    house.fake().send_message(
        USER,
        r#"{"type":"missing","account":"L1","code":"no_session","reason":"x"}"#,
    );
    house.looked_at().await;
    let began = house.world.db.clock.now();
    let turning = service.begin(false);
    stays_off(&house).await;
    let waited = house.world.db.clock.now() - began;
    house.pass(110 - waited.num_seconds() as u64).await;
    assert!(!turning.is_finished());

    let answer = house.answered(turning).await;

    let waited = house.world.db.clock.now() - began;
    assert!(waited.num_seconds() <= 130, "{waited}");
    let error = TurnOnError::NotReady(NotReady::LeadNotLoggedIn);
    assert_eq!(answer, Err(error));
    goes_flat(&house).await;
}

/// The setup gets another lead while the first one is read. That one holds 75
/// from the day before, so neither of them has an order today.
#[tokio::test]
async fn positions_of_an_earlier_lead_are_not_used() {
    let house = House::new("lead_of_yesterday", &["F1"]).await;
    house.fake().add_account(USER, FakeAccount::ready("L2"));
    house.lead(Side::Buy, 75);
    let yesterday = house.orders_of("L1").remove(0);
    house.fake().leave_out_order(&yesterday.order_tag);
    house.world.time.pass(30);
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRead(gate.clone()));
    let before = requests(&house);
    let turning = service.begin(false);
    gate.reached().await;
    assert_eq!(requests(&house), before + 1, "another read is held");
    house.change_setup(|setup| setup.lead = account("L2")).await;
    // The order book of the new lead is read long after these positions.
    house.pass(10).await;
    house.refresh("L2").await;
    gate.open();

    house.answered(turning).await.unwrap();

    assert_eq!(house.position("L1"), 75);
    assert_eq!(house.book().await.unwrap().lead_net, []);
}

/// Nobody would know that it is on.
#[tokio::test]
async fn nothing_is_turned_on_for_a_caller_that_has_gone() {
    let house = House::new("caller_gone", &["F1"]).await;
    house.lead(Side::Buy, 75);
    house.world.time.pass(30);
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    house.fake().stop_order_reads("L1", true);
    let turning = service.begin(false);
    stays_off(&house).await;
    turning.abort();
    assert!(turning.await.unwrap_err().is_cancelled());

    house.fake().stop_order_reads("L1", false);
    // As slowly as when somebody waits for it.
    let until = house.world.db.clock.now() + TimeDelta::seconds(60);
    house
        .pass_until("the time stands still", || async {
            house.world.db.clock.now() >= until
        })
        .await;

    assert_eq!(house.setup().await.state, SetupState::Off);
    goes_flat(&house).await;
}
