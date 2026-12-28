//! From an order of the lead to orders of its followers.

use tradinx_core::{CopyKind, CopyState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::house::*;

#[tokio::test]
async fn a_lead_fill_reaches_both_followers() {
    let (house, service) = House::on("both", &["F1", "F2"]).await;

    house.lead(Side::Buy, 150);
    for follower in ["F1", "F2"] {
        house.until_held(follower, 150).await;
        let entries = house.entries(follower).await;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].state, CopyState::Copied);
    }
    house.lead(Side::Sell, 75);
    for follower in ["F1", "F2"] {
        house.until_held(follower, 75).await;
        assert_eq!(house.orders_of(follower).len(), 2);
    }

    // One request for both entries, and one for each exit.
    assert_eq!(house.requests_to("POST", "/v1/orders").len(), 1);
    assert_eq!(house.requests_to("POST", "/v1/positions/exit").len(), 2);
    assert!(house.alerts().await.is_empty());
    service.stop().await;
}

/// The lead buys, and the broker does not say at what price. Gives the tag of
/// the order when its fill is saved.
async fn fill_without_a_price(house: &House) -> String {
    house.fake().hold_updates(true);
    house.lead(Side::Buy, 75);
    let tag = house.orders_of("L1")[0].order_tag.clone();
    house.fake().hide_price(&tag);
    house.fake().hold_updates(false);
    // The next change of anything tells what was held.
    house.fake().move_price(OTHER, PRICE);
    house
        .until("the fill was not saved", || async {
            house.entries("F1").await.len() == 1
        })
        .await;
    assert_eq!(house.sends(), 0);
    tag
}

/// Now the broker says it.
fn push_price(house: &House, tag: &str) {
    let row = house.fake().order_row(tag);
    let mut row: serde_json::Value = serde_json::from_str(&row).unwrap();
    row["average_price"] = serde_json::json!(100);
    house.fake().push_order("L1", &row.to_string());
}

#[tokio::test]
async fn a_price_that_never_comes_is_skipped() {
    let (house, _service) = House::on("no_price", &["F1"]).await;
    fill_without_a_price(&house).await;
    house.pass(5).await;
    assert_eq!(house.entries("F1").await[0].state, CopyState::Pending);

    house
        .pass_until("the entry still waits", || async {
            house.open_copies().await.is_empty()
        })
        .await;
    let waited = house.world.db.clock.now() - house.entries("F1").await[0].created_at;
    assert!((10..=20).contains(&waited.num_seconds()), "{waited}");
    assert_eq!((house.held("F1").await, house.position("F1")), (0, 0));
    let entry = house.entries("F1").await.remove(0);
    let why = (entry.state, entry.reason);
    assert_eq!(why, (CopyState::Skipped, Some(SkipReason::NoPrice)));
    assert_eq!(house.sends(), 0);
}

#[tokio::test]
async fn a_price_that_comes_late_sends_the_entry() {
    let (house, _service) = House::on("late_price", &["F1"]).await;
    let tag = fill_without_a_price(&house).await;

    push_price(&house, &tag);

    house.until_held("F1", 75).await;

    assert_eq!(
        house.orders_of("F1")[0].price,
        rust_decimal_macros::dec!(101)
    );
    assert_eq!(house.sends(), 1);
}

/// The fill is saved at once, and the entry gets its limit when it is known in
/// which steps the price moves.
#[tokio::test]
async fn an_entry_waits_until_the_tick_is_known() {
    let (house, _service) = House::on("tick", &["F1"]).await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRead(gate.clone()));
    house.lead(Side::Buy, 75);
    gate.reached().await;
    let asked = house.fake().requests().last().unwrap().path.clone();
    assert!(asked.starts_with("/v1/instruments/"), "{asked}");
    house
        .until("the fill was not saved", || async {
            house.entries("F1").await.len() == 1
        })
        .await;
    let limit = house.entries("F1").await[0].kind.clone();
    assert_eq!(limit, CopyKind::Entry { limit: None });
    assert_eq!(house.sends(), 0);

    gate.open();

    house.until_held("F1", 75).await;
    assert_eq!(
        house.orders_of("F1")[0].price,
        rust_decimal_macros::dec!(101)
    );
}

/// Nothing else about the order changes with its price, and it is not told
/// again.
#[tokio::test]
async fn a_price_that_comes_before_the_tick_is_kept() {
    let (house, _service) = House::on("price_kept", &["F1"]).await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRead(gate.clone()));
    let tag = fill_without_a_price(&house).await;
    gate.reached().await;
    push_price(&house, &tag);
    // The feed has brought it once it has brought what comes after it.
    house.lead_of("L1", OTHER, Side::Buy, 75);
    house
        .until("the next fill was not saved", || async {
            house.entries("F1").await.len() == 2
        })
        .await;
    gate.open();
    let is_filled = || async { house.position("F1") == 75 };
    house.until("the entry was not sent", is_filled).await;
}
