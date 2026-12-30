//! What the accounts have made today and what the lead holds.

use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use tradinx_core::Side;

use crate::house::{in_charge, House, INSTRUMENT, LEASE};
use crate::site::{holding, open, until};
use crate::world::USER;

const S1: &str = "/v1/setups/S1";

fn pnl(setup: &Value) -> &Value {
    &setup["followers"][0]["pnlToday"]
}

#[tokio::test]
async fn the_profit_of_today_and_the_lead_are_shown_with_their_time() {
    let (house, _service, site) = holding("api_profit", &["F1"], 75).await;
    house.price(dec!(102));
    // The lead has paid 100 for each, and the follower 101.
    let setup = until(&house, &site, S1, |setup| pnl(setup) == "75").await;
    assert_eq!(
        (&setup["leadPnl"], &setup["feed"]),
        (&json!("150"), &json!("connected"))
    );
    let lead = json!([{
        "account": site.account("L1").await, "instrument": INSTRUMENT, "name": INSTRUMENT,
        "product": "intraday", "units": 75, "lots": "1", "isSold": false,
    }]);
    assert_eq!(setup["leadOpen"], lead);
    let listed = site.get("/v1/setups").await.done()[0].clone();
    assert!(listed["pricesAt"].is_string(), "{listed}");
    assert_eq!(listed["feed"], "connected");
    let at = setup["pricesAt"].as_str().unwrap();
    let at: chrono::DateTime<chrono::Utc> = at.parse().unwrap();
    let age = house.world.db.clock.now() - at;
    assert!((0..60).contains(&age.num_seconds()), "{age}");

    // Exited, so it is money and needs no price any more.
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;
    let setup = until(&house, &site, S1, |setup| setup["leadOpen"] == json!([])).await;
    assert_eq!(
        (pnl(&setup), &setup["pricesAt"]),
        (&json!("75"), &Value::Null)
    );
}

#[tokio::test]
async fn an_unknown_profit_is_null() {
    let (house, service, site) = holding("api_unknown", &["F1"], 75).await;
    until(&house, &site, S1, |setup| pnl(setup) == "-75").await;

    // Without the feed nobody knows what goes on.
    house.cut_off().await;
    until(&house, &site, S1, |setup| setup["feed"] == "connecting").await;
    let setup = until(&house, &site, S1, |setup| setup["feed"] == "away").await;
    assert_eq!(
        (pnl(&setup), &setup["leadPnl"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(setup["leadOpen"][0]["units"], 75, "as it was told last");
    assert_eq!(setup["followers"][0]["open"][0]["units"], 75);
    assert_eq!(site.get("/v1/setups").await.done()[0]["feed"], "away");
    house.fake().open_again().await;
    until(&house, &site, S1, |setup| pnl(setup) == "-75").await;

    // The next start hears no price of what is held.
    service.kill();
    house.world.time.pass(LEASE);
    let no_price =
        |found: &mut tradinx_fake_cirrus::FakeInstrument| found.last_price = Decimal::ZERO;
    house.fake().change_instrument(INSTRUMENT, no_price);
    let service = house.start().await;
    in_charge(&service).await;
    let site = open(&house, &service).await;
    let is_back = |setup: &Value| setup["feed"] == "connected";
    let setup = until(&house, &site, S1, is_back).await;
    house.looked_at().await;
    assert_eq!(
        (pnl(&setup), pnl(&site.setup("S1").await)),
        (&Value::Null, &Value::Null)
    );
    house.price(dec!(103));
    until(&house, &site, S1, |setup| pnl(setup) == "150").await;
}

/// Another copy of the service has the lease.
#[tokio::test]
async fn a_service_that_is_not_in_charge_knows_no_profit() {
    let house = House::new("api_not_in_charge", &["F1"]).await;
    let first = house.start().await;
    in_charge(&first).await;
    first.kill();
    house.give_lease_away(600).await;
    let service = house.start().await;
    let site = open(&house, &service).await;
    let setup = site.setup("S1").await;
    assert_eq!(
        (pnl(&setup), &setup["feed"]),
        (&Value::Null, &json!("away"))
    );
    assert_eq!(setup["leadOpen"], Value::Null, "nobody has told it");
    assert_eq!(site.get("/v1/me").await.done()["isCopying"], false);
    let off = site.ask("POST", "/v1/setups/S1/off", None).await;
    assert_eq!((off.status, off.reason().as_str()), (503, "notReady"));
    assert!(house.store().setup(USER, "S1").await.unwrap().is_some());
}
