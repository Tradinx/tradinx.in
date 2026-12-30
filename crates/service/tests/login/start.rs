use std::collections::HashMap;

use axum::http::HeaderValue;
use mongodb::bson::{doc, Document};
use tradinx_fake_cirrus::Behaviour;

use crate::world::{World, MINUTE, PUBLIC, SITE, USER};

const STARTS_A_MINUTE: usize = 20;

#[tokio::test]
async fn start_sends_pkce_state_and_scopes() {
    let world = World::new("start_sends").await;
    let mut browser = world.browser();

    let page = browser.open("/auth/start").await;

    let login = page.to();
    let asked: HashMap<String, String> = login.query_pairs().into_owned().collect();
    assert_eq!(page.status, 303);
    assert_eq!(page.headers["cache-control"], "no-store");
    let expected_page = world.fake.url().join("oauth/authorize").unwrap();
    assert!(login.as_str().starts_with(expected_page.as_str()));
    assert_eq!(asked["response_type"], "code");
    assert_eq!(asked["client_id"], "client-1");
    assert_eq!(asked["redirect_uri"], format!("{PUBLIC}auth/callback"));
    assert_eq!(asked["scope"], "read orders triggers");
    assert_eq!(asked["code_challenge_method"], "S256");
    assert_eq!(asked["code_challenge"].len(), 43);
    assert_eq!(asked["state"].len(), 43);
    assert_eq!(asked.len(), 7);
    assert!(!login.as_str().contains("offline_access"));
}

#[tokio::test]
async fn the_login_cookie_is_locked_down_and_short() {
    let world = World::new("login_cookie").await;

    let page = world.browser().open("/auth/start").await;

    let cookies = page.set_cookies();
    assert_eq!(cookies.len(), 1);
    let (name, rest) = cookies[0].split_once('=').unwrap();
    let (value, attributes) = rest.split_once("; ").unwrap();
    assert_eq!(name, "__Host-tradinx_login");
    assert_eq!(value.len(), 43);
    assert_eq!(
        attributes,
        "HttpOnly; Secure; SameSite=Lax; Path=/; Max-Age=600"
    );
    assert!(!page.to().as_str().contains(value));
}

#[tokio::test]
async fn every_start_is_different() {
    let world = World::new("every_start").await;
    let mut browser = world.browser();

    let first = browser.open("/auth/start").await.to();
    let second = browser.open("/auth/start").await.to();

    let value = |url: &url::Url, name: &str| {
        let found = url.query_pairs().find(|(key, _)| key == name);
        found.unwrap().1.into_owned()
    };
    for name in ["state", "code_challenge"] {
        assert_ne!(value(&first, name), value(&second, name));
    }
}

#[tokio::test]
async fn starts_are_limited_per_address() {
    let world = World::with_still_time("starts_limited").await;
    let mut browser = world.browser();
    let from = |address: &'static str| HeaderValue::from_static(address);

    for _ in 0..STARTS_A_MINUTE {
        assert_eq!(browser.open("/auth/start").await.status, 303);
    }
    let refused = browser.open("/auth/start").await;
    assert_eq!(refused.status, 429);
    assert_eq!(refused.headers["retry-after"], "60");
    assert_eq!(world.db.count("logins").await, STARTS_A_MINUTE as u64);

    // Everybody can write a header, so without a setting none is read.
    for named in ["x-forwarded-for", "x-real-ip", "forwarded"] {
        browser.headers.insert(named, from("192.0.2.1"));
        assert_eq!(browser.open("/auth/start").await.status, 429, "{named}");
    }

    world.time.pass(MINUTE);
    browser.headers.clear();
    assert_eq!(browser.open("/auth/start").await.status, 303);
}

#[tokio::test]
async fn behind_a_proxy_the_header_of_the_setting_counts() {
    let world = World::behind_a_proxy("starts_proxy", "x-real-ip").await;
    let mut browser = world.browser();
    let from = |address: &'static str| HeaderValue::from_static(address);

    browser.headers.insert("x-real-ip", from("192.0.2.1"));
    for _ in 0..STARTS_A_MINUTE {
        assert_eq!(browser.open("/auth/start").await.status, 303);
    }
    assert_eq!(browser.open("/auth/start").await.status, 429);
    // What the client itself wrote changes nothing.
    browser.headers.insert("x-forwarded-for", from("192.0.2.7"));
    assert_eq!(browser.open("/auth/start").await.status, 429);

    browser.headers.insert("x-real-ip", from("192.0.2.2"));
    assert_eq!(browser.open("/auth/start").await.status, 303);
}

/// A start writes a row before anybody is known.
#[tokio::test]
async fn very_many_open_logins_do_not_fill_the_database() {
    let world = World::new("very_many_logins").await;
    let rows = world.db.raw.collection::<Document>("logins");
    let ends = mongodb::bson::DateTime::MAX;
    let open = (0..100_000).map(|n: i32| doc! { "_id": n.to_string(), "expires_at": ends });
    rows.insert_many(open).await.unwrap();

    let page = world.browser().open("/auth/start").await;

    assert_eq!(page.to().as_str(), format!("{SITE}?login=failed"));
    assert_eq!(world.db.count("logins").await, 100_000);
    rows.delete_one(doc! { "_id": "7" }).await.unwrap();
    let page = world.browser().open("/auth/start").await;
    assert_ne!(page.to().as_str(), format!("{SITE}?login=failed"));
}

#[tokio::test]
async fn a_start_without_cirrus_goes_back_to_the_site() {
    let world = World::new("start_outage").await;
    world.fake.close().await;

    let page = world.browser().open("/auth/start").await;

    assert_eq!(page.to().as_str(), format!("{SITE}?login=failed"));
    assert_eq!(world.db.count("logins").await, 0);
}

#[tokio::test]
async fn old_logins_and_sessions_are_deleted_by_the_database() {
    let world = World::new("expiring").await;
    world.logged_in(USER).await;

    for name in ["logins", "sessions"] {
        let rows = world.db.raw.collection::<Document>(name);
        let mut indexes = rows.list_indexes().await.unwrap();
        let mut found = false;
        while indexes.advance().await.unwrap() {
            let index = indexes.deserialize_current().unwrap();
            let after = index.options.and_then(|options| options.expire_after);
            found |= index.keys.contains_key("expires_at") && after.is_some_and(|t| t.is_zero());
        }
        assert!(found, "{name}");
    }
}

/// Cirrus would ask its user to allow the same again.
#[tokio::test]
async fn a_browser_that_is_logged_in_goes_straight_to_the_site() {
    let world = World::new("start_inside").await;
    let mut browser = world.logged_in(USER).await;
    let cookie = browser.cookie();

    for (next, page) in [
        ("?next=%2Foverview", format!("{SITE}overview")),
        ("?next=%2F%2Fevil.example", SITE.to_string()),
        ("", SITE.to_string()),
    ] {
        let answer = browser.open(&format!("/auth/start{next}")).await;
        assert_eq!((answer.status, answer.to().as_str()), (303, page.as_str()));
        assert!(answer.set_cookies().is_empty());
    }
    assert_eq!(browser.cookie(), cookie);
    assert_eq!(world.db.count("logins").await, 0);
}

/// The login page of Cirrus would not help either.
#[tokio::test]
async fn while_cirrus_is_away_a_session_is_enough() {
    let world = World::new("start_away").await;
    let mut browser = world.logged_in(USER).await;
    let code = "service_unavailable";
    let away = Behaviour::RefuseReads { code, times: 9 };
    world.fake.script(away);
    let page = browser.open("/auth/start").await;
    assert_eq!(page.to().as_str(), SITE);
}

#[tokio::test]
async fn a_new_login_begins_without_a_session_or_without_the_access() {
    let world = World::new("start_outside").await;
    let mut browser = world.logged_in(USER).await;
    let is_cirrus = |page: url::Url| page.path() == "/oauth/authorize";

    assert!(is_cirrus(world.browser().open("/auth/start").await.to()));

    // The user has removed TradinX in Cirrus, and nobody has noticed yet.
    world.fake.script(Behaviour::RevokeAccess);
    assert!(is_cirrus(browser.open("/auth/start").await.to()));
}

#[tokio::test]
async fn after_a_logout_a_new_login_begins() {
    let world = World::new("start_logged_out").await;
    let mut browser = world.logged_in(USER).await;
    browser.log_out(Some("https://tradinx.example")).await;
    let page = browser.open("/auth/start").await.to();
    assert_eq!(page.path(), "/oauth/authorize");
}
