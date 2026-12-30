//! The alerts about sold options without their cover, and about units of the user that an
//! entry would have closed.

use serde_json::{json, Value};
use tradinx::alerts::AlertKind;
use tradinx_core::Side;
use tradinx_fake_cirrus::Behaviour;

use crate::acts::ask;
use crate::house::{House, INSTRUMENT, OTHER};
use crate::site::{started, Site};

async fn until_told(house: &House, kind: AlertKind) {
    let is_told = || async { house.alert(kind).await.is_some() };
    house.pass_until("it was not told", is_told).await;
}

async fn the_alert(site: &Site) -> Value {
    let all = site.get("/v1/alerts").await.done();
    let rows = all.as_array().unwrap();
    assert_eq!(rows.len(), 1, "{all}");
    rows[0].clone()
}

fn seen(alert: &Value) -> Value {
    json!({ "seen": alert["seen"], "numbersSeen": null })
}

/// Also in the words of the site.
fn assert_told(alert: &Value, kind: &str, title: &str, parts: &[&str]) {
    assert_eq!(
        (&alert["kind"], &alert["title"], &alert["isUrgent"]),
        (&json!(kind), &json!(title), &json!(true))
    );
    let text = alert["text"].as_str().unwrap();
    for part in parts {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("\"Done\""), "{text}");
}

#[tokio::test]
async fn sold_units_without_cover_can_be_exited_but_not_be_done() {
    let house = House::new("api_cover", &["F1"]).await;
    for (id, name) in [(INSTRUMENT, "NIFTY 26200 CE"), (OTHER, "NIFTY 26300 CE")] {
        house.fake().change_instrument(id, |found| {
            found.symbol = Some(name.into());
            found.underlying_symbol = Some("X".into());
            found.option_type = Some("CE".into());
            found.expiry = Some("2027-01-28".into());
        });
    }
    let (service, site) = started(&house).await;
    house.turn_on(&service, "S1").await;
    house.lead(Side::Sell, 150);
    house.until_held("F1", -150).await;
    house.fake().script(Behaviour::FillPart(75));
    house.lead_of("L1", OTHER, Side::Buy, 150);
    until_told(&house, AlertKind::CoverMissing).await;

    let alert = the_alert(&site).await;
    let title = "Nothing limits the loss of sold options";
    let parts = [
        "75 units of NIFTY 26200 CE in account",
        "Buy the cover",
        "\"Exit now\"",
    ];
    assert_told(&alert, "coverMissing", title, &parts);
    assert_eq!(alert["can"], json!(["exit"]));
    let path = format!("/v1/alerts/{}", alert["id"].as_str().unwrap());
    let done = ask(&house, &site, &format!("{path}/done"), seen(&alert)).await;
    assert_eq!(done.reason(), "closesItself");
    assert_eq!(house.position("F1"), -150);

    let exit = ask(&house, &site, &format!("{path}/exit"), seen(&alert)).await;
    assert_eq!(exit.status, 202, "{exit:?}");
    let is_covered = || async { house.position("F1") == -75 && house.alerts().await.is_empty() };
    house.pass_until("it was not exited", is_covered).await;
}

#[tokio::test]
async fn units_of_the_user_that_keep_entries_away_are_told_until_done() {
    let house = House::new("api_own_units", &["F1"]).await;
    let (service, site) = started(&house).await;
    house.turn_on(&service, "S1").await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    house.looked_at().await;
    house.lead(Side::Sell, 75);
    until_told(&house, AlertKind::PositionTurned).await;

    let alert = the_alert(&site).await;
    let title = "The account holds the other side";
    let parts = ["was not copied", "\"Mark as done\""];
    assert_told(&alert, "positionTurned", title, &parts);
    assert_eq!(alert["can"], json!(["done"]));
    let copies = site.get("/v1/copies").await.done();
    assert_eq!(copies["rows"][0]["reason"], "holdsOtherSide", "{copies}");
    let path = format!("/v1/alerts/{}/done", alert["id"].as_str().unwrap());
    let done = ask(&house, &site, &path, seen(&alert)).await;
    assert_eq!(done.status, 200, "{done:?}");
    assert_eq!((house.alerts().await, house.position("F1")), (vec![], 75));
}
