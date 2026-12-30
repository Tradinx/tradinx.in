//! What is sealed in the database, and what a request must look like before the
//! database is asked at all.

use mongodb::bson::{doc, DateTime, Document};
use sha2::{Digest, Sha256};
use tradinx::tokens::TokenError;

use crate::browser::Browser;
use crate::world::{sealer, World, HOUR, OTHER_USER, SITE, USER};

const SESSION: &str = "__Host-tradinx_session";

/// Each of the two opens only in its own place.
#[tokio::test]
async fn a_refresh_token_is_never_given_out_as_the_access_token() {
    let world = World::new("sealed_swapped").await;
    world.logged_in(USER).await;
    let rows = world.db.raw.collection::<Document>("connections");
    let swap = doc! { "$set": {
        "tokens.access": "$tokens.refresh",
        "tokens.refresh": "$tokens.access",
    } };
    rows.update_one(doc! {}, vec![swap]).await.unwrap();

    assert_eq!(world.tokens.get(USER).await, Err(TokenError::Unavailable));
}

/// Nobody has to log in again after an update.
#[tokio::test]
async fn tokens_that_an_older_version_has_sealed_still_open() {
    let world = World::new("sealed_before").await;
    world.logged_in(USER).await;
    let access = world.newest_access();
    let issued = world.fake.issued();
    let refresh = issued.iter().rfind(|text| text.starts_with("pr_"));
    let sealer = sealer();
    let rows = world.db.raw.collection::<Document>("connections");
    let before = doc! { "$set": {
        "tokens.access": sealer.seal(&access, USER),
        "tokens.refresh": sealer.seal(refresh.unwrap(), USER),
    } };
    rows.update_one(doc! {}, before).await.unwrap();

    assert_eq!(world.get(USER).await, access);
    world.time.pass(23 * HOUR + 1800);
    let new = world.get(USER).await;
    assert_ne!(new, access);
    assert!(world.works(&new).await);
}

async fn log_in_again(world: &World, browser: &mut Browser, user: &str) {
    let login = browser.open("/auth/start").await.to();
    let back = world.fake.approve(user, &login);
    assert_eq!(browser.open(back.as_str()).await.to().as_str(), SITE);
}

/// Two tabs: the login of the second one had begun before the first one was logged in.
#[tokio::test]
async fn a_login_as_somebody_else_ends_the_session_of_this_browser_before() {
    let world = World::new("sealed_somebody").await;
    let first_tab = world.logged_in(USER).await;
    let elsewhere = world.logged_in(USER).await;
    let old = first_tab.cookie();
    let mut browser = world.browser();
    let login = browser.open("/auth/start").await.to();
    browser.cookies.extend(first_tab.cookies.clone());

    // One that does not work changes nothing.
    browser.open("/auth/callback?code=x&state=y").await;
    assert_eq!(world.login.user(&old).await.unwrap().as_deref(), Some(USER));
    let back = world.fake.approve(OTHER_USER, &login);
    assert_eq!(browser.open(back.as_str()).await.to().as_str(), SITE);

    assert_eq!(world.login.user(&old).await, Ok(None));
    let now = world.login.user(&browser.cookie()).await.unwrap();
    assert_eq!(now.as_deref(), Some(OTHER_USER));
    let there = world.login.user(&elsewhere.cookie()).await.unwrap();
    assert_eq!(there.as_deref(), Some(USER));
}

/// All that this service gives out has 43 characters. Anything else is refused
/// without a look, which rows that would fit show here.
#[tokio::test]
async fn the_database_is_not_asked_for_what_cannot_be_right() {
    use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};

    let hash = |text: &str| BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(text));
    let world = World::new("sealed_length").await;
    let mut browser = world.logged_in(USER).await;
    let good = browser.cookies[SESSION].clone();
    let sessions = world.db.raw.collection::<Document>("sessions");
    let row = sessions.find_one(doc! {}).await.unwrap().unwrap();
    let logins = world.db.raw.collection::<Document>("logins");
    for text in ["x".to_string(), good[1..].into(), format!("{good}x")] {
        let mut as_good = row.clone();
        as_good.insert("_id", hash(&text));
        sessions.insert_one(as_good).await.unwrap();
        browser.cookies.insert(SESSION.into(), text.clone());
        assert_eq!(world.login.user(&browser.cookie()).await, Ok(None));

        browser.open("/auth/start").await;
        let login = doc! { "$set": { "_id": hash(&text), "expires_at": DateTime::MAX } };
        let mut under_way = logins.find_one(doc! {}).await.unwrap().unwrap();
        logins.delete_one(doc! {}).await.unwrap();
        under_way.extend(login.get_document("$set").unwrap().clone());
        logins.insert_one(under_way).await.unwrap();
        browser
            .open(&format!("/auth/callback?code=x&state={text}"))
            .await;
        assert_eq!(world.db.count("logins").await, 1, "{text}");
        logins.delete_many(doc! {}).await.unwrap();
    }
}
