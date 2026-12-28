//! The position of the lead changes without an order that can be counted. The
//! user is told, and nothing is sent.

use serde_json::{json, Value};
use tradinx::alerts::{AlertKind, SavedAlert};
use tradinx_core::{Product, SetupState, Side};

use crate::house::*;

fn change_lead(house: &House, units: i64) {
    let (fake, product) = (house.fake(), Product::Mis);
    fake.change_position("L1", INSTRUMENT, product, units);
}

async fn changed(house: &House) -> Option<SavedAlert> {
    house.alert(AlertKind::PositionChanged).await
}

async fn until_told(house: &House, is_open: bool) {
    let what = format!("the alert is not open: {is_open}");
    house
        .pass_until(&what, || async {
            changed(house).await.is_some() == is_open
        })
        .await;
}

#[tokio::test]
async fn a_lead_position_changed_without_an_order_raises_an_alert() {
    let (house, mut service) = House::holding("changed", &["F1", "F2"], 75).await;
    let sent = house.sends();

    // Flat, but not by an exit.
    change_lead(&house, -75);

    until_told(&house, true).await;
    let alert = changed(&house).await.unwrap().alert;
    assert_eq!(alert.setup_id.as_deref(), Some("S1"));
    assert_eq!(
        (alert.account, alert.key),
        (Some(account("L1")), Some(key(INSTRUMENT)))
    );
    for part in ["holds 0 of I1", "but 75 by", "account F1", "account F2"] {
        assert!(alert.text.contains(part), "{part}: {}", alert.text);
    }
    house.pass(40).await;
    assert_eq!((house.held("F1").await, house.sends()), (75, sent));
    let told = service.told();
    assert_eq!(told, [AlertKind::PositionChanged]);

    // The number changes, and that is not told again.
    change_lead(&house, 25);
    house
        .pass_until("the alert has the old number", || async {
            let alert = changed(&house).await.unwrap().alert;
            alert.text.contains("holds 25 of I1")
        })
        .await;
    assert_eq!(service.told(), []);

    change_lead(&house, 50);
    until_told(&house, false).await;
    assert_eq!(house.sends(), sent);
}

/// The position can arrive some time before the order, or after it.
#[tokio::test]
async fn a_short_difference_is_not_told() {
    let (house, mut service) = House::holding("short_change", &["F1"], 75).await;
    change_lead(&house, 75);
    house.pass(25).await;
    change_lead(&house, -25);
    house.pass(25).await;
    change_lead(&house, -50);
    house.pass(40).await;
    house.looked_at().await;
    assert_eq!(changed(&house).await, None);
    assert_eq!(service.told(), []);
}

/// An order of the lead that rests at the broker, in this state.
fn rests(house: &House, state: &str) {
    let tag = house.orders_of("L1")[0].order_tag.clone();
    let mut row: Value = serde_json::from_str(&house.fake().order_row(&tag)).unwrap();
    row["order_tag"] = json!("resting");
    row["order_id"] = json!("777");
    row["state"] = json!(state);
    row["filled_qty"] = json!(0);
    house.fake().push_order("L1", &row.to_string());
}

/// It can have filled, and nobody has heard of it yet.
#[tokio::test]
async fn nothing_is_said_while_an_order_of_the_lead_is_open() {
    let (house, _service) = House::holding("lead_trades", &["F1"], 75).await;
    rests(&house, "OPEN");
    house.looked_at().await;
    change_lead(&house, -25);
    house.pass(40).await;
    house.looked_at().await;
    assert_eq!(changed(&house).await, None);

    rests(&house, "CANCELLED");
    until_told(&house, true).await;
}

/// Nobody says any more how it ended.
#[tokio::test]
async fn an_open_order_of_yesterday_is_over() {
    let (house, _service) = House::at_night("lead_yesterday", &["F1"]).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    rests(&house, "OPEN");
    house.looked_at().await;
    house.until_tomorrow().await;
    change_lead(&house, -75);
    house.pass(40).await;
    house.looked_at().await;
    assert_eq!(changed(&house).await, None);

    house.new_stream().await;
    until_told(&house, true).await;
}

/// An exit that nobody can read is not copied, and the followers stay in.
#[tokio::test]
async fn an_exit_order_of_the_lead_that_cannot_be_used_is_noticed() {
    let (house, _service) = House::holding("odd_exit", &["F1"], 75).await;
    let (fake, sent) = (house.fake(), house.sends());
    fake.hold_updates(true);
    house.lead(Side::Sell, 75);
    let tag = house.orders_of("L1")[1].order_tag.clone();
    let mut row: Value = serde_json::from_str(&fake.order_row(&tag)).unwrap();
    row["product"] = json!("another");
    fake.leave_out_order(&tag);
    fake.push_order("L1", &row.to_string());
    fake.hold_updates(false);

    until_told(&house, true).await;

    assert_eq!((house.held("F1").await, house.sends()), (75, sent));
}

/// The alert was told before, and a new start does not tell it again.
#[tokio::test]
async fn a_new_start_does_not_tell_it_again() {
    let (house, service) = House::holding("changed_restart", &["F1"], 75).await;
    change_lead(&house, -75);
    until_told(&house, true).await;
    service.stop().await;

    let mut service = house.start().await;
    house.looked_at().await;
    house.pass(40).await;
    house.looked_at().await;

    assert_eq!(service.told(), []);
    assert_eq!(changed(&house).await.unwrap().count, 1);
}

/// Not known is not flat.
#[tokio::test]
async fn positions_that_are_not_known_change_nothing() {
    let (house, _service) = House::holding("changed_unknown", &["F1"], 75).await;
    house.change_account("L1", |account| account.stale_kind = Some("positions"));
    house.new_stream().await;
    house.pass(40).await;
    house.looked_at().await;
    assert_eq!(changed(&house).await, None);
}

/// S1 is off, and nothing of it is open.
#[tokio::test]
async fn a_setup_that_copies_nothing_says_nothing_more() {
    let (house, _service) = House::on("changed_off", &["F1"]).await;
    change_lead(&house, 75);
    until_told(&house, true).await;
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    until_told(&house, false).await;
}
