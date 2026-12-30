//! Who gets an answer at all.

use serde_json::{json, Value};
use tradinx::web::routes;

use crate::house::House;
use crate::site::{off, Answer, Site, ORIGIN};
use crate::world::{MINUTE, OTHER_USER};

const ALLOWED: &str = "access-control-allow-origin";

fn header<'a>(answer: &'a Answer, name: &str) -> Option<&'a str> {
    answer
        .headers
        .get(name)
        .map(|value| value.to_str().unwrap())
}

/// Every route, with S1 where it has an ID.
fn every_route() -> Vec<(&'static str, String)> {
    let all = routes().into_iter();
    let all: Vec<_> = all
        .map(|(method, path)| {
            (
                method,
                path.replace("{id}", "S1").replace("{account}", "F1"),
            )
        })
        .collect();
    assert!(all.len() >= 12);
    all
}

/// Everything that this could have changed.
async fn rows(house: &House) -> Vec<u64> {
    let mut counts = Vec::new();
    for rows in [
        "setups",
        "setup_accounts",
        "sessions",
        "connections",
        "books",
    ] {
        counts.push(house.world.db.count(rows).await);
    }
    counts
}

#[tokio::test]
async fn without_a_session_nothing_is_answered() {
    let (house, _service, site) = off("api_session", &["F1"]).await;
    let before = (house.setup().await, rows(&house).await);
    let mut stranger = site.as_nobody();
    for cookie in [None, Some("__Host-tradinx_session=made-up")] {
        if let Some(cookie) = cookie {
            stranger.cookie.insert("cookie", cookie.parse().unwrap());
        }
        for (method, path) in every_route() {
            let answer = stranger.ask(method, &path, None).await;
            assert_eq!(answer.status, 401, "{method} {path}: {answer:?}");
            assert_eq!(answer.reason(), "notLoggedIn");
            assert_eq!(header(&answer, "cache-control"), Some("no-store"));
            assert_eq!(
                header(&answer, ALLOWED),
                Some(ORIGIN),
                "the site can read it"
            );
        }
    }
    assert_eq!((house.setup().await, rows(&house).await), before);
}

#[tokio::test]
async fn another_website_changes_nothing() {
    let (house, _service, site) = off("api_origin", &["F1"]).await;
    let before = (house.setup().await, rows(&house).await);
    let wrong = [
        None,
        Some("null"),
        Some("https://evil.example"),
        Some("http://tradinx.example"),
        Some("https://tradinx.example/"),
        Some("https://tradinx.example.evil.example"),
        Some("https://tradinx.example:8443"),
    ];
    for origin in wrong {
        let other = site.from(origin);
        for (method, path) in every_route() {
            let body = (method != "GET").then(|| json!({ "leaveOpen": true }));
            let answer = other.ask(method, &path, body).await;
            assert_eq!(header(&answer, ALLOWED), None, "{origin:?} {method} {path}");
            if method != "GET" {
                assert_eq!(answer.status, 403, "{origin:?} {method} {path}: {answer:?}");
                assert_eq!(answer.reason(), "wrongOrigin");
            }
            let asked = other.ask("OPTIONS", &path, None).await;
            assert_eq!(header(&asked, ALLOWED), None, "{origin:?} OPTIONS {path}");
        }
    }
    assert_eq!((house.setup().await, rows(&house).await), before);
}

#[tokio::test]
async fn only_the_site_is_let_in_and_with_its_cookie() {
    let (_house, _service, site) = off("api_cors", &["F1"]).await;
    let asked = site.as_nobody().ask("OPTIONS", "/v1/setups/S1", None).await;
    assert_eq!(asked.status, 204);
    let own = site.get("/v1/me").await;
    assert_eq!(own.status, 200);
    let nowhere = site.get("/v1/nowhere").await;
    assert_eq!(
        (nowhere.status, nowhere.reason().as_str()),
        (404, "notFound")
    );
    let wrong_method = site.ask("PUT", "/v1/me", None).await;
    assert_eq!(wrong_method.status, 405);
    for answer in [&asked, &own, &nowhere, &wrong_method] {
        assert_eq!(header(answer, ALLOWED), Some(ORIGIN));
        let with_cookies = header(answer, "access-control-allow-credentials");
        assert_eq!(with_cookies, Some("true"));
        let readable = header(answer, "access-control-expose-headers");
        assert_eq!(readable, Some("retry-after"));
        assert_eq!(header(answer, "vary"), Some("origin"));
        assert_eq!(header(answer, "cache-control"), Some("no-store"));
    }
    let methods = header(&asked, "access-control-allow-methods").unwrap();
    for method in ["PUT", "POST", "DELETE"] {
        assert!(methods.contains(method));
    }
    let headers = header(&asked, "access-control-allow-headers");
    assert_eq!(headers, Some("content-type"));
}

async fn change(site: &Site) -> Answer {
    site.ask("POST", "/v1/setups/S9/off", None).await
}

#[tokio::test]
async fn a_user_changes_at_most_60_things_a_minute() {
    let (house, _service, site) = off("api_limit", &["F1"]).await;
    let other = site.of(&house, OTHER_USER).await;
    for _ in 0..60 {
        assert_eq!(change(&site).await.status, 404);
    }
    let refused = change(&site).await;
    assert_eq!(
        (refused.status, refused.reason().as_str()),
        (429, "tooMany")
    );
    let wait: u64 = header(&refused, "retry-after").unwrap().parse().unwrap();
    assert!((1..=60).contains(&wait), "{wait}");
    assert_eq!(site.get("/v1/setups").await.status, 200, "reads go on");
    assert_eq!(change(&other).await.status, 404, "others go on");
    house.pass(MINUTE).await;
    assert_eq!(change(&site).await.status, 404);
}

#[tokio::test]
async fn a_body_that_is_no_json_is_refused() {
    let (_house, _service, site) = off("api_body", &["F1"]).await;
    let bodies = [
        json!("text"),
        json!([true]),
        json!({ "leaveOpen": "yes" }),
        json!({ "leaveOpne": true }),
        json!({ "leaveOpen": true, "text": "x".repeat(70_000) }),
    ];
    for body in bodies {
        let answer = site.ask("POST", "/v1/setups/S1/off", Some(body)).await;
        assert_eq!(answer.status, 400, "{answer:?}");
        assert_eq!(answer.reason(), "badQuestion");
    }
}

#[tokio::test]
async fn the_site_knows_who_is_logged_in_and_whether_it_copies() {
    let (house, service, site) = off("api_me", &["F1"]).await;
    let me = crate::site::until(&house, &site, "/v1/me", |me| me["email"] != Value::Null).await;
    let expected = json!({
        "email": "user-a@mail.example", "paperOnly": false, "isCopying": true,
        "brokersUrl": crate::site::BROKERS,
    });
    assert_eq!(me, expected);
    service.stop().await;
    assert_eq!(site.get("/v1/me").await.done()["isCopying"], false);
}
