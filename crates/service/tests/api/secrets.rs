//! What never reaches a browser.

use serde_json::{json, Value};
use tradinx::alerts::{Alert, AlertKind};
use tradinx_core::{CopyState, InstrumentId, Product, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::acts::ask;
use crate::house::{account, setup, House, INSTRUMENT, OTHER};
use crate::site::{input, put, started};
use crate::world::USER;

const LEAD: &str = "LEAD55667788";
const FOLLOWER: &str = "TRAIL443322";
const LATER: &str = "FOLLOW998877";

fn an_alert(kind: AlertKind, text: String) -> Alert {
    Alert {
        kind,
        setup_id: None,
        account: None,
        key: None,
        copy_id: None,
        text,
        units: None,
        cause: None,
        unsaved: Vec::new(),
        is_sold: false,
        lead_holds: None,
        uncounted: 0,
    }
}

/// Everything is done once: made, turned on, copied, refused by the broker, turned off,
/// deleted.
#[tokio::test]
async fn no_answer_holds_a_token_or_a_full_account_number() {
    let house = House::new("api_secrets", &[LATER]).await;
    house.add(&setup("S2", LEAD, &[FOLLOWER])).await;
    let (service, site) = started(&house).await;
    house.turn_on(&service, "S2").await;
    house.lead_of(LEAD, INSTRUMENT, Side::Buy, 150);
    house
        .pass_until("nothing was copied", || async {
            house.fake().position(FOLLOWER, INSTRUMENT, Product::Mis) == 150
        })
        .await;
    let reason = "broker_rejected";
    house.fake().script(Behaviour::RefuseSlice { reason });
    house.lead_of(LEAD, OTHER, Side::Buy, 75);
    let is_refused = || async {
        let copies = house.copies(FOLLOWER).await;
        copies.iter().any(|copy| copy.state == CopyState::Rejected)
    };
    house.pass_until("nothing was refused", is_refused).await;
    // As a broker can write it.
    let text = "Account trail443322 has no funds left";
    put(&house, "copies", "S2", "copy.message", text).await;
    // No setup and no field names these two.
    let text = format!("Compare lead account {LEAD} with {FOLLOWER}; and {LATER} too.");
    let alert = an_alert(AlertKind::CopyingStopped, text);
    house.store().raise_alert(USER, &alert).await.unwrap();

    let mut answers = Vec::new();
    for path in [
        "/v1/me",
        "/v1/accounts",
        "/v1/setups",
        "/v1/setups/S1",
        "/v1/setups/S2",
        "/v1/copies",
        "/v1/alerts",
    ] {
        let answer = site.get(path).await;
        assert_eq!(answer.status, 200, "{answer:?}");
        answers.push(answer);
    }
    let (lead, follower) = (site.account(LEAD).await, site.account(FOLLOWER).await);
    let later = site.account(LATER).await;
    let leave = || Some(json!({ "leaveOpen": true }));
    // So that the numbers do not fit.
    house.lead_of(FOLLOWER, INSTRUMENT, Side::Sell, 75);
    house.looked_at().await;
    let of_follower = format!("/v1/setups/S2/followers/{follower}");
    let (stop, exit) = (format!("{of_follower}/stop"), format!("{of_follower}/exit"));
    let s1 = site.setup("S1").await["version"].clone();
    let s2 = site.setup("S2").await["version"].clone();
    let change = |follower: &str, version: &Value| {
        let mut wanted = input("A", &lead, &[follower]);
        wanted["version"] = version.clone();
        Some(wanted)
    };
    let misfit = ask(&house, &site, &exit, json!({})).await;
    assert_eq!(misfit.reason(), "doesNotFit");
    answers.push(misfit);
    for (method, path, body, status) in [
        (
            "POST",
            "/v1/setups",
            Some(input("A", &lead, &[&later])),
            400,
        ),
        ("PUT", "/v1/setups/S1", change(&later, &s1), 409),
        ("PUT", "/v1/setups/S2", change(&later, &s2), 400),
        ("PUT", "/v1/setups/S2", change(&follower, &s2), 200),
        // It has another version now.
        ("PUT", "/v1/setups/S2", change(&follower, &s2), 409),
        ("POST", "/v1/setups/S2/on", None, 409),
        ("POST", &stop, None, 409),
        ("POST", "/v1/setups/S2/off", None, 409),
        ("POST", "/v1/disconnect", None, 409),
        ("POST", "/v1/setups/S2/off", leave(), 200),
        ("DELETE", "/v1/setups/S2", None, 409),
        ("DELETE", "/v1/setups/S2", leave(), 200),
    ] {
        let answer = site.ask(method, path, body).await;
        assert_eq!(answer.status, status, "{method} {path}: {answer:?}");
        answers.push(answer);
    }
    // The setup is gone now, and with it the place that names its accounts.
    for path in ["/v1/copies", "/v1/alerts", "/v1/setups"] {
        answers.push(site.get(path).await);
    }

    let cookie = site.cookie["cookie"].to_str().unwrap();
    let (_, session) = cookie.split_once('=').unwrap();
    let secrets = house.fake().issued();
    assert!(secrets.len() > 3);
    for answer in &answers {
        for secret in secrets.iter().map(String::as_str).chain([session]) {
            assert!(!answer.text.contains(secret), "{answer:?}");
        }
        for number in [LEAD, FOLLOWER, LATER] {
            // Not even a longer end of it than the four characters.
            let end = &number[number.len() - 5..];
            assert!(!answer.text.contains(end), "{number}: {answer:?}");
        }
    }
    let all: String = answers.iter().map(|answer| answer.text.as_str()).collect();
    for shown in ["…7788", "…3322", "…8877", "has no funds left"] {
        assert!(all.contains(shown), "{shown} is not there");
    }
    // The numbers are where the test looks for them.
    let copies = house.copies(FOLLOWER).await;
    assert!(copies[0].id.contains(LEAD));
    assert_eq!(copies[0].follower, account(FOLLOWER));
    assert_eq!(copies[0].key.instrument, InstrumentId(INSTRUMENT.into()));
}
