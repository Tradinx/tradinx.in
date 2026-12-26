//! What Cirrus says about how long an access token lasts.

use serde_json::{json, Value};
use tradinx_fake_cirrus::Behaviour;

use crate::logs;
use crate::world::{World, HOUR, MINUTE, SITE, USER};

/// A user whose login gave tokens with this `expires_in`.
async fn with_life(name: &str, life: Option<Value>) -> World {
    let world = World::with_still_time(name).await;
    let mut browser = world.browser();
    let login = browser.open("/auth/start").await.to();
    let back = world.fake.approve(USER, &login);
    world.fake.script(Behaviour::OddLife(life.clone()));
    let page = browser.open(back.as_str()).await;
    assert_eq!(page.to().as_str(), SITE, "{life:?}");
    world
}

/// The tokens are good, and throwing them away would end the connection.
#[tokio::test]
async fn a_token_without_a_usable_life_counts_as_five_minutes() {
    logs::collect();
    let lives = [
        ("life_missing", None),
        ("life_null", Some(Value::Null)),
        ("life_text", Some(json!("soon"))),
        ("life_zero", Some(json!(0))),
        ("life_negative", Some(json!(-86_400))),
    ];
    for (name, life) in lives {
        let before = logs::all().len();
        let world = with_life(name, life).await;
        let first = world.newest_access();
        let logs = logs::all();
        let line = logs[before..].lines().find(|l| l.contains("expires_in"));
        assert!(line.is_some_and(|line| line.contains("WARN")), "{name}");

        for _ in 0..5 {
            assert_eq!(world.get(USER).await, first, "{name}");
        }
        world.time.pass(150);
        assert_eq!(world.get(USER).await, first, "{name}");
        assert!(world.refreshes().is_empty(), "{name}");
        world.time.pass(1);
        assert_eq!(world.get(USER).await, world.newest_access());
        assert_eq!(world.refreshes().len(), 1, "{name}");
    }
}

#[tokio::test]
async fn a_refresh_without_a_usable_life_keeps_its_tokens() {
    let world = World::with_still_time("life_of_refresh").await;
    world.logged_in(USER).await;
    let old = world.newest_access();
    world.time.pass(24 * HOUR);
    world.fake.script(Behaviour::OddLife(None));

    let token = world.get(USER).await;

    assert_ne!(token, old);
    assert_eq!(world.get(USER).await, token);
    assert_eq!(world.refreshes().len(), 1);
}

#[tokio::test]
async fn a_short_life_is_refreshed_when_half_of_it_is_over() {
    let cases = [("life_hour", 60 * MINUTE, 30 * MINUTE), ("life_6", 6, 3)];
    for (name, life, half) in cases {
        let world = with_life(name, Some(json!(life))).await;
        let first = world.newest_access();

        world.time.pass(half);
        assert_eq!(world.get(USER).await, first, "{name}");
        assert!(world.refreshes().is_empty(), "{name}");
        world.time.pass(1);

        assert_ne!(world.get(USER).await, first, "{name}");
        assert_eq!(world.refreshes().len(), 1, "{name}");
    }
}
