//! A session ends with the access that it was made with. Otherwise an old cookie
//! would open what a later login brings.

use mongodb::bson::{doc, Document};
use tradinx::tokens::TokenError;
use tradinx_fake_cirrus::Behaviour;

use crate::browser::Browser;
use crate::world::{Time, World, DAY, HOUR, OTHER_USER, PUBLIC, USER};

async fn is_open(world: &World, browser: &Browser) -> bool {
    let user = world.login.user(&browser.cookie()).await.unwrap();
    user.is_some()
}

/// The service hears that the access is over.
async fn hear_of_it(world: &World) {
    world.time.pass(DAY);
    let token = world.tokens.get(USER).await;
    assert_eq!(token, Err(TokenError::AccessRemoved));
}

#[tokio::test]
async fn sessions_end_with_the_access_and_stay_ended() {
    let world = World::new("sessions_end").await;
    let old = world.logged_in(USER).await;
    let other = world.logged_in(OTHER_USER).await;
    world.fake.disconnect(USER);

    hear_of_it(&world).await;

    assert!(!is_open(&world, &old).await);
    assert_eq!(world.db.count("sessions").await, 1);
    let new = world.logged_in(USER).await;
    assert!(is_open(&world, &new).await);
    assert!(!is_open(&world, &old).await);
    assert!(is_open(&world, &other).await);
}

/// The user ends the access and logs in again before the service has noticed.
#[tokio::test]
async fn a_login_after_an_end_that_nobody_noticed_ends_the_old_sessions() {
    let world = World::new("sessions_unnoticed").await;
    let old = world.logged_in(USER).await;
    world.fake.disconnect(USER);

    let new = world.logged_in(USER).await;

    assert!(is_open(&world, &new).await);
    assert!(!is_open(&world, &old).await);
}

/// A refresh is no new access, and neither is a login in a second browser.
#[tokio::test]
async fn sessions_go_on_while_the_access_lasts() {
    let world = World::new("sessions_go_on").await;
    let first = world.logged_in(USER).await;
    let second = world.logged_in(USER).await;
    let old = world.newest_access();
    world.time.pass(23 * HOUR + 1800);
    assert_ne!(world.get(USER).await, old);
    let third = world.logged_in(USER).await;

    for browser in [&first, &second, &third] {
        assert!(is_open(&world, browser).await);
    }
}

/// When nobody can say whether the old access lasts, the old sessions end.
#[tokio::test]
async fn without_a_proof_of_the_old_access_the_old_sessions_end() {
    let world = World::new("sessions_unproven").await;
    let old = world.logged_in(USER).await;
    world.time.pass(2 * DAY);

    let new = world.logged_in(USER).await;

    assert!(is_open(&world, &new).await);
    assert!(!is_open(&world, &old).await);
}

#[tokio::test]
async fn logging_out_everywhere_ends_all_sessions_of_one_user() {
    let world = World::new("sessions_everywhere").await;
    let own = [world.logged_in(USER).await, world.logged_in(USER).await];
    let other = world.logged_in(OTHER_USER).await;
    let rows = world.db.raw.collection::<Document>("sessions");
    let of_user = || rows.find_one(doc! { "user": USER });
    let row = of_user().await.unwrap().unwrap();

    world.login.log_out_everywhere(USER).await.unwrap();

    assert_eq!(of_user().await.unwrap(), None);
    // A login that was under way saves its session only now.
    rows.insert_one(row).await.unwrap();
    for browser in &own {
        assert!(!is_open(&world, browser).await);
    }
    assert!(is_open(&world, &other).await);
    // The copying goes on.
    assert!(world.tokens.get(USER).await.is_ok());
    let again = world.logged_in(USER).await;
    assert!(is_open(&world, &again).await);
    assert!(!is_open(&world, &own[0]).await);
}

/// The tokens change hands while a refresh is under way.
#[tokio::test]
async fn a_refresh_that_ends_later_brings_no_session_back() {
    let world = World::at("sessions_refresh", PUBLIC, Time::still).await;
    let old = world.logged_in(USER).await;
    world.time.pass(23 * HOUR + 1800);
    let gate = tradinx_fake_cirrus::Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    let tokens = world.tokens.clone();
    let refresh = tokio::spawn(async move { tokens.get(USER).await });
    gate.reached().await;

    world.login.log_out_everywhere(USER).await.unwrap();
    gate.open();
    refresh.await.unwrap().unwrap();

    world.get_newer_than("").await;
    assert!(!is_open(&world, &old).await);
}

/// The sessions are gone from the database only a moment after the access. Until
/// then, and after a crash in between, they open nothing.
#[tokio::test]
async fn a_session_that_was_left_behind_opens_nothing() {
    let world = World::new("sessions_left").await;
    let old = world.logged_in(USER).await;
    let rows = world.db.raw.collection::<Document>("sessions");
    let row = rows.find_one(Document::new()).await.unwrap().unwrap();
    world.fake.disconnect(USER);
    hear_of_it(&world).await;
    rows.insert_one(&row).await.unwrap();

    assert!(!is_open(&world, &old).await);
    let new = world.logged_in(USER).await;
    assert!(is_open(&world, &new).await);
    assert!(!is_open(&world, &old).await);
}
