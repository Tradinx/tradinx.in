//! The position of the lead changes without an order that can be counted. The
//! user is told, and nothing is sent.

use serde_json::{json, Value};
use tradinx::alerts::{AlertKind, SavedAlert};
use tradinx_core::{Product, SetupState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::access_back::BACK;
use crate::house::*;
use crate::unreadable::put;
use crate::world::USER;

pub fn change_lead(house: &House, units: i64) {
    let (fake, product) = (house.fake(), Product::Mis);
    fake.change_position("L1", INSTRUMENT, product, units);
}

pub async fn changed(house: &House) -> Option<SavedAlert> {
    house.alert(AlertKind::PositionChanged).await
}

pub async fn until_told(house: &House, is_open: bool) {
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

/// Nobody knows whether the difference was there all the time.
#[tokio::test]
async fn the_time_without_a_stream_does_not_count() {
    let (house, _service) = House::holding("changed_blind", &["F1"], 75).await;
    change_lead(&house, -75);
    house.caught_up().await;
    house.fake().script(Behaviour::CloseStream {
        code: 4000,
        times: 10_000,
    });
    house.fake().script(Behaviour::DropStream);
    house.pass(40).await;
    let before = house.fake().snapshot_sets();
    house.fake().clear_script();
    house
        .pass_until("there is no new stream", || async {
            house.fake().snapshot_sets() > before
        })
        .await;
    // The loop has looked at it since.
    house.caught_up().await;
    assert_eq!(changed(&house).await, None);
    until_told(&house, true).await;
}

/// An order of the lead that rests at the broker, in this state.
fn rests(house: &House, state: &str) {
    house
        .fake()
        .push_order("L1", &resting(house, state).to_string());
}

pub fn resting(house: &House, state: &str) -> Value {
    let tag = house.orders_of("L1")[0].order_tag.clone();
    let mut row: Value = serde_json::from_str(&house.fake().order_row(&tag)).unwrap();
    row["order_tag"] = json!("resting");
    row["order_id"] = json!("777");
    row["state"] = json!(state);
    row["filled_qty"] = json!(0);
    row
}

/// It can have filled, and nobody has heard of it yet. `differing` says for how
/// long that counts.
#[tokio::test]
async fn nothing_is_said_while_an_order_of_the_lead_is_open() {
    let (house, _service) = House::holding("lead_trades", &["F1"], 75).await;
    rests(&house, "OPEN");
    house.looked_at().await;
    change_lead(&house, -25);
    house.pass(80).await;
    assert_eq!(changed(&house).await, None);

    rests(&house, "CANCELLED");
    until_told(&house, true).await;
}

/// Nobody says any more how it ended. It leaves with the new order book, and one that
/// is still in that can fill in the morning, like one of today.
#[tokio::test]
async fn an_open_order_of_yesterday_counts_as_long_as_it_is_listed() {
    let (house, _service) = House::at_night("lead_yesterday", &["F1"]).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    rests(&house, "OPEN");
    house.looked_at().await;
    let books = house.fake().snapshot_sets();
    house.until_tomorrow().await;
    change_lead(&house, -75);
    house.pass(40).await;
    house.looked_at().await;
    // A stream that was made anew meanwhile has brought a new order book already.
    let told = changed(&house).await;
    assert!(told.is_none() || house.fake().snapshot_sets() > books);

    let listed = json!({
        "type": "snapshot", "account": "L1", "kind": "orders", "data": [resting(&house, "OPEN")],
    });
    house.fake().send_message(USER, &listed.to_string());
    // It differs for long enough already, if nobody counted the order.
    house.pass_with_looks(5).await;
    let is_told_now = told.is_none() && changed(&house).await.is_some();
    assert!(!is_told_now || house.fake().snapshot_sets() > books);
    until_told(&house, true).await;
}

/// Its position is still told, and nobody knows what it has traded.
#[tokio::test]
async fn nothing_is_said_while_the_orders_of_the_lead_are_not_known() {
    let (house, _service) = House::holding("changed_away", &["F1"], 75).await;
    house.fake().stop_order_reads("L1", true);
    let missing = json!({
        "type": "missing", "account": "L1", "kind": "orders", "code": "stale", "reason": "x",
    });
    house.fake().send_message(USER, &missing.to_string());
    house.looked_at().await;
    change_lead(&house, -75);
    house.looked_at().await;
    house.pass(40).await;
    house.looked_at().await;
    assert_eq!(changed(&house).await, None);

    house.fake().stop_order_reads("L1", false);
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

/// What was told before stays until somebody knows it again.
#[tokio::test]
async fn the_alert_stays_while_the_positions_are_not_known() {
    let (house, _service) = House::holding("changed_stays", &["F1"], 75).await;
    change_lead(&house, -75);
    until_told(&house, true).await;
    house.change_account("L1", |account| account.stale_kind = Some("positions"));
    house.new_stream().await;
    house.looked_at().await;
    assert!(changed(&house).await.is_some());
}

#[tokio::test]
async fn the_alert_ends_with_its_setup() {
    let (house, service) = House::holding("changed_deleted", &["F1"], 75).await;
    change_lead(&house, -75);
    until_told(&house, true).await;
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    house.looked_at().await;
    assert!(changed(&house).await.is_some());
    house.delete(&service, "S1").await;
    until_told(&house, false).await;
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

/// The access was taken back, and S1 is still saved as on. It copies nothing, so
/// what its lead does is nobody's business.
#[tokio::test]
async fn a_setup_that_could_not_be_turned_off_says_nothing_either() {
    let (house, _service) = House::on("changed_not_off", &["F1"]).await;
    house.world.db.refuse_setup("setups", Some("S1")).await;
    house.fake().script(Behaviour::RevokeAccess);
    house.until_alert(AlertKind::AccessRemoved).await;
    house.world.logged_in(USER).await;
    house
        .pass_until("the login does not count", || async {
            let told = house.alert(AlertKind::AccessRemoved).await;
            // It stays until S1 is saved as off.
            told.is_some_and(|row| row.alert.text.starts_with(BACK))
        })
        .await;
    house.new_stream().await;
    house.looked_at().await;

    change_lead(&house, 75);

    house.pass(40).await;
    house.looked_at().await;
    assert_eq!(house.setup().await.state, SetupState::On);
    assert_eq!(changed(&house).await, None);
}

/// Nobody knows whether S1 is over.
#[tokio::test]
async fn the_alert_stays_while_its_setup_cannot_be_read() {
    let (house, _service) = House::holding("changed_unread", &["F1"], 75).await;
    change_lead(&house, -75);
    until_told(&house, true).await;
    put(&house, "setups", "setup.followers", "broken").await;
    house.looked_at().await;
    house.looked_at().await;
    assert!(changed(&house).await.is_some());
}
