//! What belongs to one user is not there for another one.

use serde_json::json;
use tradinx::alerts::{Alert, AlertKind};
use tradinx::web::routes;
use tradinx_fake_cirrus::FakeAccount;

use crate::house::House;
use crate::site::{holding, input};
use crate::world::{OTHER_USER, USER};

/// The first user has an alert.
async fn raise(house: &House) {
    let alert = Alert {
        kind: AlertKind::CopyingStopped,
        setup_id: None,
        account: None,
        key: None,
        copy_id: None,
        text: "made up".into(),
        units: None,
        cause: None,
        unsaved: Vec::new(),
        is_sold: false,
        lead_holds: None,
        uncounted: 0,
    };
    house.store().raise_alert(USER, &alert).await.unwrap();
}

#[tokio::test]
async fn one_user_never_sees_or_changes_what_another_has() {
    let (house, _service, site) = holding("api_others", &["F1"], 75).await;
    for account in ["L7", "F7"] {
        house
            .fake()
            .add_account(OTHER_USER, FakeAccount::ready(account));
    }
    let before = (house.setup().await, house.book().await);
    let other = site.of(&house, OTHER_USER).await;
    let (lead, follower) = (other.account("L7").await, other.account("F7").await);

    raise(&house).await;
    let alerts = site.get("/v1/alerts").await.done();
    let alert = alerts[0]["id"].as_str().unwrap().to_string();
    let f1 = site.account("F1").await;

    let with_id = routes()
        .into_iter()
        .filter(|(_, path)| path.contains("{id}"));
    let with_id: Vec<_> = with_id.collect();
    assert!(with_id.len() >= 5);
    for (method, path) in with_id {
        let body = match method {
            "GET" => None,
            "PUT" => {
                let mut wanted = input("Mine", &lead, &[&follower]);
                wanted["version"] = json!("made up");
                Some(wanted)
            }
            _ => Some(json!({ "leaveOpen": true })),
        };
        let ask = |id: &str| {
            let path = path.replace("{id}", id).replace("{account}", &f1);
            let (other, body) = (other.clone(), body.clone());
            async move { other.ask(method, &path, body).await }
        };
        let own = match path.contains("alerts") {
            true => &alert,
            false => "S1",
        };
        let (of_another, of_nobody) = (ask(own).await, ask("S9").await);
        assert_eq!(of_another.status, 404, "{method} {path}: {of_another:?}");
        assert_eq!(of_another.reason(), "notFound");
        assert_eq!(of_another.text, of_nobody.text, "{method} {path}");
    }
    // Not even a mistake in the body tells the two apart.
    let empty = other.ask("PUT", "/v1/setups/S1", Some(json!({}))).await;
    assert_eq!(empty.status, 404);
    // An account that follows is there only in its own setup.
    let mine = input("Mine", &lead, &[&follower]);
    let mine = other.ask("POST", "/v1/setups", Some(mine)).await.done();
    let path = format!("/v1/setups/{}/followers", mine["id"].as_str().unwrap());
    let answer = other.ask("POST", &format!("{path}/{f1}/stop"), None).await;
    assert_eq!(answer.status, 404);
    let own = format!("/v1/setups/{}", mine["id"].as_str().unwrap());
    assert_eq!(other.ask("DELETE", &own, None).await.status, 200);
    for list in ["/v1/setups", "/v1/alerts"] {
        assert_eq!(other.get(list).await.done(), json!([]), "{list}");
    }
    assert_eq!(other.get("/v1/copies").await.done()["rows"], json!([]));
    let of_s1 = "/v1/copies?setup=S1";
    assert_eq!(other.get(of_s1).await.done()["rows"], json!([]));
    assert_eq!(
        site.get(of_s1).await.done()["rows"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!((house.setup().await, house.book().await), before);
    let setups = house.store().setups(OTHER_USER).await.unwrap();
    assert_eq!(setups, []);

    let all = other.ask("POST", "/v1/disconnect", None).await;
    assert_eq!(all.status, 200);
    assert_eq!((house.setup().await, house.book().await), before);
    assert_eq!(site.get("/v1/me").await.status, 200);
}
