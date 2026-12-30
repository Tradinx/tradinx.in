//! What the user must know.

use serde_json::{json, Value};
use tradinx::alerts::{Alert, AlertKind};

use crate::house::{account, House};
use crate::site::{off, Site};
use crate::world::USER;

pub fn of(kind: AlertKind, name: Option<&str>, text: &str) -> Alert {
    Alert {
        kind,
        setup_id: name.map(|_| "S1".to_string()),
        account: name.map(account),
        key: None,
        copy_id: None,
        text: text.into(),
        units: None,
        cause: None,
        unsaved: Vec::new(),
        is_sold: false,
        lead_holds: None,
        uncounted: 0,
    }
}

async fn raise(house: &House, alert: Alert) {
    house.store().raise_alert(USER, &alert).await.unwrap();
}

async fn alerts(site: &Site) -> Vec<Value> {
    site.get("/v1/alerts")
        .await
        .done()
        .as_array()
        .unwrap()
        .clone()
}

#[tokio::test]
async fn the_urgent_alerts_come_first_and_say_what_can_be_done() {
    let (house, _service, site) = off("api_alerts", &["F1"]).await;
    assert_eq!(alerts(&site).await, [] as [Value; 0]);
    raise(
        &house,
        of(AlertKind::LoginNeeded, Some("F1"), "Log in again."),
    )
    .await;
    house.pass(3).await;
    raise(
        &house,
        of(AlertKind::DailyLoss, Some("F1"), "It has lost much."),
    )
    .await;
    let rows = alerts(&site).await;
    let kinds: Vec<_> = rows
        .iter()
        .map(|row| (&row["kind"], &row["isUrgent"]))
        .collect();
    let expected = [
        (&json!("loginNeeded"), &json!(true)),
        (&json!("dailyLoss"), &json!(false)),
    ];
    assert_eq!(kinds, expected);
    let login = &rows[0];
    assert_eq!(login["account"], json!(site.account("F1").await));
    assert_eq!(
        (&login["setup"], &login["text"]),
        (&json!("S1"), &json!("Log in again."))
    );
    assert_eq!(
        (&login["can"], &rows[1]["can"]),
        (&json!(["brokerLogin"]), &json!([]))
    );
    assert_eq!(login["since"], login["at"]);
    assert!(rows
        .iter()
        .all(|row| !row["title"].as_str().unwrap().is_empty()));
}

/// Whoever has read the old text has not read this one.
#[tokio::test]
async fn an_alert_that_changes_keeps_its_id_and_is_another_version() {
    let (house, _service, site) = off("api_seen", &["F1"]).await;
    let kind = AlertKind::PositionChanged;
    raise(&house, of(kind, Some("L1"), "One")).await;
    let first = alerts(&site).await.remove(0);
    assert_eq!(alerts(&site).await, std::slice::from_ref(&first));
    // At the same moment.
    raise(&house, of(kind, Some("L1"), "Two")).await;
    let second = alerts(&site).await.remove(0);
    assert_eq!(second["id"], first["id"]);
    assert_ne!(second["seen"], first["seen"]);
}
