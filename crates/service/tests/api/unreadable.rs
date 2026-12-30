//! What this version cannot read is named and hides nothing else.

use mongodb::bson::{doc, DateTime, Document};
use serde_json::{json, Value};
use tradinx::alerts::{Alert, AlertKind};
use tradinx_core::Side;

use crate::house::{in_charge, setup, House, LEASE};
use crate::site::{off, open, put, until};
use crate::world::USER;

#[tokio::test]
async fn what_cannot_be_read_hides_nothing_else() {
    let (house, service) = House::holding("api_unread", &["F1"], 75).await;
    house.add(&setup("S2", "L2", &["F2"])).await;
    house.add(&setup("S3", "L3", &["F3"])).await;
    let site = open(&house, &service).await;
    put(&house, "setups", "S2", "setup.followers", "broken").await;
    let shown = site.get("/v1/setups").await.done();
    let states: Vec<_> = shown
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["state"])
        .collect();
    assert_eq!(states.len(), 3);
    let row = |id: &str| {
        let mut rows = shown.as_array().unwrap().iter();
        rows.find(|row| row["id"] == id).unwrap().clone()
    };
    assert_eq!(
        (&row("S1")["state"], &row("S3")["state"]),
        (&json!("on"), &json!("off"))
    );
    let broken = row("S2");
    assert_eq!(
        (&broken["state"], &broken["followers"]),
        (&json!("unreadable"), &json!([]))
    );
    assert_eq!(broken["lead"], json!(site.account("L2").await));
    let detail = site.setup("S2").await;
    assert_eq!(
        (&detail["state"], &detail["leadPnl"]),
        (&json!("unreadable"), &Value::Null)
    );
    assert_eq!(
        (&detail["leadOpen"], &detail["pricesAt"]),
        (&Value::Null, &Value::Null)
    );
    // Nobody can say that it is free.
    let accounts = site.get("/v1/accounts").await.done();
    let mut accounts = accounts.as_array().unwrap().iter();
    assert_eq!(
        accounts.find(|row| row["tail"] == "F2").unwrap()["inSetup"],
        "S2"
    );
    // What is known is named, and that there can be more is said.
    let refused = site.ask("POST", "/v1/disconnect", None).await;
    assert_eq!(
        (refused.status, refused.reason().as_str()),
        (409, "holdsCopied")
    );
    let error = refused.body()["error"].clone();
    assert_eq!(error["units"][0]["units"], 75);
    assert!(error["text"].as_str().unwrap().contains("not named here"));
}

/// Its followers may hold anything, so it must not look as if they held nothing. But
/// it goes on, so the user must still be able to pause it and to turn it off.
#[tokio::test]
async fn a_setup_whose_units_cannot_be_read_keeps_its_state() {
    let (house, service) = House::holding("api_unread_book", &["F1"], 75).await;
    let site = open(&house, &service).await;
    put(&house, "books", "S1", "book.held", "broken").await;
    let shown = site.setup("S1").await;
    assert_eq!(shown["state"], "on");
    assert_eq!(site.get("/v1/setups").await.done()[0]["state"], "on");
    assert_eq!(shown["followers"].as_array().unwrap().len(), 1);
    let accounts = site.get("/v1/accounts").await.done();
    let mut accounts = accounts.as_array().unwrap().iter();
    let lead = accounts.find(|row| row["id"] == shown["lead"]).unwrap();
    assert_eq!(
        (&lead["canLead"], &lead["notALead"]),
        (&json!(true), &Value::Null)
    );
    assert_eq!(shown["followers"][0]["open"], Value::Null);
    assert_eq!(shown["followers"][0]["pnlToday"], Value::Null);
    let refused = site.ask("POST", "/v1/setups/S1/off", None).await;
    assert_eq!(
        (refused.status, refused.reason().as_str()),
        (409, "holdsCopied")
    );
    assert_eq!(refused.body()["error"]["units"], Value::Null);
    let everything = site.ask("POST", "/v1/disconnect", None).await;
    assert_eq!(everything.status, 409);
    assert_eq!(everything.body()["error"]["units"], Value::Null);
    let leave = Some(json!({ "leaveOpen": true }));
    let off = site.ask("POST", "/v1/setups/S1/off", leave).await.done();
    assert_eq!(
        off,
        json!({ "leftOpen": null, "exitMayBeOut": true, "entryMayFill": true })
    );
    assert_eq!(site.setup("S1").await["state"], "off");
    // Neither goes through as if nothing were open.
    let deleted = site.ask("DELETE", "/v1/setups/S1", None).await;
    assert_eq!((deleted.status, deleted.reason().as_str()), (503, "failed"));
    let began = site.ask("POST", "/v1/setups/S1/on", None).await;
    assert_eq!((began.status, began.body()), (202, json!({})));
    let is_over = |setup: &Value| setup["start"]["state"] == "failed";
    let setup = until(&house, &site, "/v1/setups/S1", is_over).await;
    assert_eq!(setup["start"]["error"]["reason"], "failed");
    assert_eq!(setup["state"], "off");
}

#[tokio::test]
async fn a_copy_that_cannot_be_read_hides_no_other() {
    let (house, service) = House::holding("api_unread_copy", &["F1"], 75).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 150).await;
    let site = open(&house, &service).await;
    let copies = house.world.db.raw.collection::<Document>("copies");
    let newest = house.copies("F1").await.pop().unwrap().id;
    let broken = doc! { "$set": { "copy.units": "broken" } };
    copies
        .update_one(doc! { "copy.id": newest }, broken)
        .await
        .unwrap();
    let page = site.get("/v1/copies").await.done();
    assert_eq!(page["rows"].as_array().unwrap().len(), 1, "{page}");
    assert_eq!(page["next"], Value::Null);
}

#[tokio::test]
async fn an_alert_that_cannot_be_read_is_told_as_one() {
    let (house, _service, site) = off("api_unread_alert", &["F1"]).await;
    let alert = |kind| Alert {
        kind,
        setup_id: None,
        account: None,
        key: None,
        copy_id: None,
        text: "It waits.".into(),
        units: None,
        cause: None,
        unsaved: Vec::new(),
        is_sold: false,
        lead_holds: None,
        uncounted: 0,
    };
    house
        .store()
        .raise_alert(USER, &alert(AlertKind::DailyLoss))
        .await
        .unwrap();
    house
        .store()
        .raise_alert(USER, &alert(AlertKind::HoldsLess))
        .await
        .unwrap();
    let rows = house.world.db.raw.collection::<Document>("alerts");
    let broken = doc! { "$set": { "parts": "broken" } };
    rows.update_one(doc! { "kind": "HoldsLess" }, broken)
        .await
        .unwrap();
    let shown = site.get("/v1/alerts").await.done();
    let kinds: Vec<_> = shown
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["kind"])
        .collect();
    assert_eq!(kinds, ["unreadable", "dailyLoss"]);
    assert_eq!(
        (&shown[0]["isUrgent"], &shown[0]["can"]),
        (&json!(true), &json!([]))
    );
}

#[tokio::test]
async fn a_day_that_cannot_be_read_is_no_profit_of_0() {
    let (house, service) = House::holding("api_unread_day", &["F1"], 75).await;
    let site = open(&house, &service).await;
    let pnl = |setup: &Value| setup["followers"][0]["pnlToday"].clone();
    until(&house, &site, "/v1/setups/S1", |setup| pnl(setup) == "-75").await;
    service.kill();
    let days = house.world.db.raw.collection::<Document>("days");
    let row = doc! {
        "_id": { "user": USER, "id": format!("{}/F1", house.day()) },
        "user": USER, "date": house.day().to_string(), "created_at": DateTime::now(),
        "day": { "account": "F1" },
    };
    days.delete_many(doc! {}).await.unwrap();
    days.insert_one(row).await.unwrap();
    house.world.time.pass(LEASE);
    let service = house.start().await;
    in_charge(&service).await;
    let site = open(&house, &service).await;
    let is_back = |setup: &Value| setup["feed"] == "connected";
    until(&house, &site, "/v1/setups/S1", is_back).await;
    house.looked_at().await;
    assert_eq!(pnl(&site.setup("S1").await), Value::Null);
}
