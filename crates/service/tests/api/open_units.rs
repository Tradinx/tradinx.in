//! What is still open is named before nobody exits it any more.

use serde_json::{json, Value};
use tradinx_core::{SetupState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::house::{House, INSTRUMENT};
use crate::site::{holding, open, until, Answer, Site};

const LEAVE: &str = "leaveOpen";

/// Refused with these units, and nothing was changed.
fn units(answer: &Answer) -> Value {
    assert_eq!(
        (answer.status, answer.reason().as_str()),
        (409, "holdsCopied"),
        "{answer:?}"
    );
    answer.body()["error"]["units"].clone()
}

/// What the answer to turning off says.
fn left(open: &Value, exit_may_be_out: bool, entry_may_fill: bool) -> Value {
    json!({ "leftOpen": open, "exitMayBeOut": exit_may_be_out, "entryMayFill": entry_may_fill })
}

async fn of_f1(site: &Site, units: i64, lots: &str, is_sold: bool) -> Value {
    json!({
        "account": site.account("F1").await, "instrument": INSTRUMENT, "name": INSTRUMENT,
        "product": "intraday", "units": units, "lots": lots, "isSold": is_sold,
    })
}

#[tokio::test]
async fn what_is_still_open_is_named_before_off_on_and_delete() {
    let (house, _service, site) = holding("api_open", &["F1"], 150).await;
    let expected = json!([of_f1(&site, 150, "2", false).await]);
    assert_eq!(site.setup("S1").await["followers"][0]["open"], expected);
    let ask = |method: &'static str, path: &'static str, leave: Option<bool>| {
        let body = leave.map(|leave| json!({ LEAVE: leave }));
        let site = site.clone();
        async move { site.ask(method, path, body).await }
    };
    const OFF: &str = "/v1/setups/S1/off";
    const ON: &str = "/v1/setups/S1/on";
    const S1: &str = "/v1/setups/S1";

    for leave in [None, Some(false)] {
        assert_eq!(units(&ask("POST", OFF, leave).await), expected);
    }
    assert_eq!(house.setup().await.state, SetupState::On);
    let off = ask("POST", OFF, Some(true)).await.done();
    assert_eq!(off, left(&expected, false, false));
    assert_eq!(house.setup().await.state, SetupState::Off);

    assert_eq!(ask("POST", ON, None).await.status, 202);
    let is_failed = |setup: &Value| setup["start"]["state"] == "failed";
    let error = until(&house, &site, S1, is_failed).await["start"]["error"].clone();
    assert_eq!(
        (&error["reason"], &error["units"]),
        (&json!("holdsCopied"), &expected)
    );
    assert_eq!(house.setup().await.state, SetupState::Off);

    assert_eq!(units(&ask("DELETE", S1, None).await), expected);
    assert!(house
        .store()
        .setup(crate::world::USER, "S1")
        .await
        .unwrap()
        .is_some());

    assert_eq!(ask("POST", ON, Some(true)).await.status, 202);
    until(&house, &site, S1, |setup| setup["state"] == "on").await;
    assert_eq!(site.setup("S1").await["followers"][0]["open"], json!([]));
    ask("POST", OFF, None).await.done();
    let deleted = ask("DELETE", S1, None).await.done();
    assert_eq!(deleted, json!({ "lossNotKept": [] }));
}

#[tokio::test]
async fn sold_units_have_no_sign_and_say_that_they_were_sold() {
    let (_house, _service, site) = {
        let (house, service) = House::on("api_sold", &["F1"]).await;
        house.lead(Side::Sell, 75);
        house.until_held("F1", -75).await;
        let site = open(&house, &service).await;
        (house, service, site)
    };
    let expected = json!([of_f1(&site, 75, "1", true).await]);
    assert_eq!(site.setup("S1").await["followers"][0]["open"], expected);
    let refused = site.ask("POST", "/v1/setups/S1/off", None).await;
    assert_eq!(units(&refused), expected);
}

/// Whoever exits them by hand could trade units of their own.
#[tokio::test]
async fn an_exit_that_may_be_out_is_told_with_all_units() {
    let (house, _service, site) = holding("api_leaving", &["F1"], 150).await;
    house.fake().script(Behaviour::PlaceUnseen);
    house.lead(Side::Sell, 75);
    let is_sold = || async { house.position("F1") == 75 };
    house.until("the exit was not carried out", is_sold).await;
    let expected = json!([of_f1(&site, 150, "2", false).await]);
    let refused = site.ask("POST", "/v1/setups/S1/off", None).await;
    assert_eq!(units(&refused), expected);
    let leave = Some(json!({ LEAVE: true }));
    let off = site.ask("POST", "/v1/setups/S1/off", leave).await.done();
    assert_eq!(off, left(&expected, true, false));
}

/// Nothing is held yet, and an open order can still fill.
#[tokio::test]
async fn an_open_order_of_an_entry_is_named_too() {
    let (house, service) = House::on("api_waiting", &["F1"]).await;
    house.fake().script(Behaviour::RestUnfilled);
    house.lead(Side::Buy, 75);
    let is_out = || async { !house.orders_of("F1").is_empty() };
    house.until("the entry was not sent", is_out).await;
    let site = open(&house, &service).await;
    let refused = site.ask("POST", "/v1/setups/S1/off", None).await;
    assert_eq!(units(&refused), json!([of_f1(&site, 75, "1", false).await]));
    assert_eq!(site.setup("S1").await["followers"][0]["open"], json!([]));
    let leave = Some(json!({ LEAVE: true }));
    let off = site.ask("POST", "/v1/setups/S1/off", leave).await.done();
    assert_eq!(off, left(&json!([]), false, true));
}
