//! For how long a difference of the lead's position waits before it is told.

use chrono::{NaiveTime, TimeDelta};
use mongodb::bson::doc;
use serde_json::json;
use tradinx::alerts::AlertKind;
use tradinx_core::Side;

use crate::failing::two_setups;
use crate::house::*;
use crate::lead_position::{change_lead, changed, resting, until_told};

/// Not much slower than the service looks.
async fn pass_slowly(house: &House, seconds: u64) {
    for _ in 0..seconds {
        house.pass(1).await;
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }
}

/// A stop order at the broker rests for the whole day, and that is the usual case.
/// It can also be one that nobody can use.
#[tokio::test]
async fn an_order_that_rests_hides_a_flat_lead_for_two_minutes_only() {
    for product in ["MIS", "another"] {
        let name = format!("differs_{product}");
        let (house, _service) = House::holding(&name, &["F1"], 75).await;
        let mut order = resting(&house, "OPEN");
        order["product"] = json!(product);
        house.fake().push_order("L1", &order.to_string());
        house.looked_at().await;

        change_lead(&house, -75);

        pass_slowly(&house, 100).await;
        assert_eq!(changed(&house).await, None);
        pass_slowly(&house, 40).await;
        assert!(changed(&house).await.is_some());
        assert_eq!(house.held("F1").await, 75);
    }
}

/// The same units are missing all the time. When the orders are for as many, the
/// difference is gone for a moment with each of them.
#[tokio::test]
async fn a_lead_that_trades_on_hides_nothing() {
    for missing in [25, 75] {
        let name = format!("differs_trades_{missing}");
        let (house, mut service) = House::holding(&name, &["F1"], 75).await;
        change_lead(&house, -missing);
        for side in [Side::Buy, Side::Sell, Side::Buy, Side::Sell, Side::Buy] {
            pass_slowly(&house, 10).await;
            house.lead(side, 75);
        }
        pass_slowly(&house, 5).await;
        assert!(changed(&house).await.is_some());
        assert_eq!(service.told(), [AlertKind::PositionChanged]);
    }
}

/// It buys 75 every few seconds, and each time its position follows later. The same
/// difference comes back each time, and it is never a real one.
#[tokio::test]
async fn a_lead_that_buys_in_slices_does_not_differ() {
    tokio::join!(
        buys_in_slices(4, 2),
        buys_in_slices(6, 1),
        buys_in_slices(10, 2)
    );
}

async fn buys_in_slices(every: u64, late: u64) {
    let name = format!("differs_slices_{every}");
    let (house, mut service) = House::holding(&name, &["F1"], 75).await;
    for _ in 0..50 / every {
        house.lead(Side::Buy, 75);
        change_lead(&house, -75);
        pass_seen(&house, late).await;
        change_lead(&house, 75);
        pass_seen(&house, every - late).await;
    }
    assert_eq!(changed(&house).await, None, "{every}");
    assert_eq!(service.told(), []);
}

/// So slowly that the service looks in every second.
async fn pass_seen(house: &House, seconds: u64) {
    for _ in 0..seconds {
        house.pass(1).await;
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    }
}

/// The service goes on telling nothing more, and saves the alert when it can.
#[tokio::test]
async fn a_difference_is_told_once_while_its_alert_cannot_be_saved() {
    let (house, mut service) = House::holding("differs_unsaved", &["F1"], 75).await;
    house.world.db.refuse_inserts("alerts", true).await;
    change_lead(&house, -75);
    pass_slowly(&house, 60).await;
    assert_eq!(service.told(), [AlertKind::PositionChanged]);

    house.world.db.refuse_inserts("alerts", false).await;

    until_told(&house, true).await;
    pass_slowly(&house, 10).await;
    assert_eq!(service.told(), []);
}

/// The first alert is told and can't be saved. The other one is told all the same.
#[tokio::test]
async fn an_alert_that_cannot_be_saved_hides_no_other_position() {
    let (house, mut service) = House::holding("differs_both", &["F1"], 75).await;
    house.world.db.refuse_inserts("alerts", true).await;
    let change = |instrument, units| {
        let product = key(instrument).product;
        house
            .fake()
            .change_position("L1", instrument, product, units);
    };
    for instrument in [INSTRUMENT, OTHER] {
        change(instrument, -25);
        pass_slowly(&house, 45).await;
        assert_eq!(service.told(), [AlertKind::PositionChanged], "{instrument}");
    }
}

/// The numbers of the first alert have changed, and that cannot be saved.
#[tokio::test]
async fn one_lead_with_an_error_hides_no_other() {
    hides_no_other("differs_two", -25).await;
}

/// The first lead holds again what it should.
#[tokio::test]
async fn an_alert_that_cannot_be_closed_hides_no_other_lead() {
    hides_no_other("differs_close", 25).await;
}

/// The alert of the lead of S1 cannot be changed any more, and its position
/// changes again.
async fn hides_no_other(name: &str, units: i64) {
    let (house, _service) = two_setups(name).await;
    change_lead(&house, -25);
    until_told(&house, true).await;
    let validator = doc! { "parts.setup_id": { "$ne": "S1" } };
    let command = doc! { "collMod": "alerts", "validator": validator };
    house.world.db.raw.run_command(command).await.unwrap();
    let before = changed(&house).await.unwrap().alert.text;
    change_lead(&house, units);
    let product = key(INSTRUMENT).product;
    house.fake().change_position("L2", INSTRUMENT, product, -75);

    let of_l2 = || async {
        let alerts = house.alerts().await;
        let mut alerts = alerts.iter().map(|row| &row.alert);
        alerts.any(|alert| {
            alert.kind == AlertKind::PositionChanged && alert.setup_id.as_deref() == Some("S2")
        })
    };
    house.pass_until("the other lead is not told", of_l2).await;
    pass_slowly(&house, 35).await;
    let alerts = house.alerts().await;
    let of_s1 = alerts
        .iter()
        .find(|row| row.alert.setup_id.as_deref() == Some("S1"));
    assert_eq!(of_s1.unwrap().alert.text, before);
}

/// 23:55 on the last day: the broker has settled the contract already.
#[tokio::test]
async fn a_contract_that_is_settled_in_the_evening_is_no_difference() {
    let (house, _service) = House::at_night("differs_settled", &["F1", "F2"]).await;
    for contract in [INSTRUMENT, OTHER] {
        house.fake().change_instrument(contract, |found| {
            found.expiry = Some("2027-01-15".into());
        });
    }
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    // This one was there before the market has closed, so it stays told.
    house
        .fake()
        .change_position("L1", OTHER, key(OTHER).product, 25);
    house
        .pass_until("the difference is not told", || async {
            changed(&house).await.is_some()
        })
        .await;
    let told = changed(&house).await.unwrap().alert;
    assert_eq!(told.key, Some(key(OTHER)));
    let evening = NaiveTime::from_hms_opt(23, 56, 0).unwrap();
    let now = (house.world.db.clock.now() + TimeDelta::minutes(330)).time();
    let left = (evening - now).num_seconds();
    house.world.time.pass(u64::try_from(left).unwrap());
    house.looked_at().await;

    change_lead(&house, -75);

    house.pass(40).await;
    house.looked_at().await;
    let alerts = house.alerts().await;
    let changed = alerts
        .iter()
        .filter(|row| row.alert.kind == AlertKind::PositionChanged);
    let keys: Vec<_> = changed.map(|row| row.alert.key.clone()).collect();
    assert_eq!(keys, [Some(key(OTHER))]);
}
