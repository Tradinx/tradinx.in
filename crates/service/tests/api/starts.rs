//! Turning on takes long, so it is asked for and looked at later.

use mongodb::bson::{self, doc, Document};
use serde_json::{json, Value};
use tradinx_core::{SetupState, Side};
use tradinx_fake_cirrus::FakeAccount;

use crate::house::House;
use crate::site::{off, started, until, Answer, Site};
use crate::world::USER;

const S1: &str = "/v1/setups/S1";

async fn on(site: &Site) -> Answer {
    site.ask("POST", "/v1/setups/S1/on", None).await
}

fn is_over(setup: &Value) -> bool {
    setup["start"]["state"] != "underWay"
}

/// Reads of the lead's positions: each start needs its own.
fn reads(house: &House) -> usize {
    house.requests_to("GET", "/v1/portfolio/positions").len()
}

#[tokio::test]
async fn a_start_answers_at_once_and_its_end_is_seen() {
    let (house, _service, site) = off("api_start", &["F1", "F2"]).await;
    house.change_account("F2", |account| account.status = "login_required");
    let began = on(&site).await;
    assert_eq!(began.status, 202, "{began:?}");
    let shown = site.setup("S1").await;
    assert_eq!(shown["start"], json!({ "state": "underWay" }));
    assert_eq!(shown["state"], "off");
    assert_eq!(on(&site).await.status, 202, "a second click");

    let shown = until(&house, &site, S1, is_over).await;
    assert_eq!(
        (&shown["state"], &shown["start"]),
        (&json!("on"), &Value::Null)
    );
    let away = json!([site.account("F2").await]);
    let shown = until(&house, &site, S1, |setup| setup["notLoggedIn"] == away).await;
    assert_eq!(shown["state"], "on");
    // The click came once the setup was on already.
    let late = on(&site).await;
    assert_eq!((late.status, late.reason().as_str()), (409, "alreadyOn"));
    assert_eq!(site.setup("S1").await["start"], Value::Null);
}

#[tokio::test]
async fn a_second_click_starts_nothing() {
    let (house, _service, site) = off("api_clicks", &["F1"]).await;
    let clicks = tokio::join!(on(&site), on(&site), on(&site));
    for click in [clicks.0, clicks.1, clicks.2] {
        assert_eq!(click.status, 202);
    }
    let first_read = || async { reads(&house) > 0 };
    house.until("nothing is read", first_read).await;
    house.fake().ping_streams();
    assert_eq!(reads(&house), 1);
    let shown = until(&house, &site, S1, is_over).await;
    assert_eq!(
        (&shown["state"], &shown["start"]),
        (&json!("on"), &Value::Null)
    );
}

#[tokio::test]
async fn a_failed_start_keeps_its_reason_until_the_next_change() {
    let (house, _service, site) = off("api_failed", &["F1"]).await;
    let polls = |is_polled: bool| {
        house.change_account("L1", |account| {
            account.updates = Some(if is_polled { "polling" } else { "stream" });
        });
    };
    polls(true);
    assert_eq!(on(&site).await.status, 202);
    let failed = until(&house, &site, S1, is_over).await["start"].clone();
    assert_eq!(failed["state"], "failed");
    assert_eq!(failed["error"]["reason"], "cannotLead");
    assert!(failed["error"]["text"].is_string());
    house.pass(120).await;
    assert_eq!(site.setup("S1").await["start"], failed);
    assert_eq!(site.get("/v1/setups").await.done()[0]["start"], failed);

    let accounts = (site.account("L1").await, site.account("F1").await);
    let wanted = crate::site::input("Mine", &accounts.0, &[&accounts.1]);
    let changed = site.change("S1", &wanted).await.done();
    assert_eq!(changed["start"], Value::Null, "it was changed");
    assert_eq!(on(&site).await.status, 202);
    until(&house, &site, S1, |setup| {
        setup["start"]["state"] == "failed"
    })
    .await;
    let off = site.ask("POST", "/v1/setups/S1/off", None).await;
    assert_eq!(off.status, 200);
    assert_eq!(
        site.setup("S1").await["start"],
        Value::Null,
        "it was turned off"
    );

    polls(false);
    assert_eq!(on(&site).await.status, 202);
    assert_eq!(
        site.setup("S1").await["start"],
        json!({ "state": "underWay" })
    );
    let shown = until(&house, &site, S1, is_over).await;
    assert_eq!(
        (&shown["state"], &shown["start"]),
        (&json!("on"), &Value::Null)
    );
}

#[tokio::test]
async fn turning_off_ends_a_start_and_leaves_no_error() {
    let (house, _service, site) = off("api_off_start", &["F1"]).await;
    assert_eq!(on(&site).await.status, 202);
    let off = site.ask("POST", "/v1/setups/S1/off", None).await.done();
    assert_eq!(
        off,
        json!({ "leftOpen": [], "exitMayBeOut": false, "entryMayFill": false })
    );
    house.pass(130).await;
    let shown = site.setup("S1").await;
    assert_eq!(
        (&shown["state"], &shown["start"]),
        (&json!("off"), &Value::Null)
    );
    assert_eq!(house.setup().await.state, SetupState::Off);
}

/// Nobody waits for the answer in the browser, but the setup is on all the same.
#[tokio::test]
async fn copying_begins_although_the_page_was_closed() {
    let (house, _service, site) = off("api_closed_page", &["F1"]).await;
    house.fake().add_account(USER, FakeAccount::ready("F9"));
    assert_eq!(on(&site).await.status, 202);
    drop(site);
    let is_on = || async { house.setup().await.state == SetupState::On };
    house.pass_until("it is not on", is_on).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
}

/// What F1 has lost today cannot be read, so nothing of it is kept.
#[tokio::test]
async fn a_loss_that_is_not_kept_is_said_until_the_setup_is_off() {
    let (house, service) = House::holding("api_not_kept", &["F1", "F2"], 75).await;
    service.stop().await;
    break_day(&house, "F1").await;
    let (_service, site) = started(&house).await;
    assert_eq!(site.setup("S1").await["lossNotKept"], json!([]));
    let leave = || Some(json!({ "leaveOpen": true }));
    site.ask("POST", "/v1/setups/S1/off", leave()).await.done();
    let f1 = json!([site.account("F1").await]);

    site.ask("POST", "/v1/setups/S1/on", leave()).await.done();
    let is_on = |setup: &Value| setup["state"] == "on" && is_over(setup);
    let shown = until(&house, &site, S1, is_on).await;
    assert_eq!(
        (&shown["start"], &shown["lossNotKept"]),
        (&Value::Null, &f1)
    );
    assert_eq!(site.get("/v1/setups").await.done()[0]["lossNotKept"], f1);
    house.pass(120).await;
    assert_eq!(site.setup("S1").await["lossNotKept"], f1);

    site.ask("POST", "/v1/setups/S1/off", leave()).await.done();
    assert_eq!(site.setup("S1").await["lossNotKept"], json!([]));
}

/// The row of today cannot be read any more.
async fn break_day(house: &House, follower: &str) {
    let days = house.world.db.raw.collection::<Document>("days");
    let day = house.day();
    let id = doc! { "user": USER, "id": format!("{day}/{follower}") };
    days.delete_one(doc! { "_id": id.clone() }).await.unwrap();
    let row = doc! {
        "_id": id, "user": USER, "date": day.to_string(),
        "created_at": bson::DateTime::now(), "day": { "account": 9 },
    };
    let insert = days.insert_one(row).bypass_document_validation(true);
    insert.await.unwrap();
}
