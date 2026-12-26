//! Cirrus did not take an access token that looks good here.

use std::time::Duration;

use mongodb::bson::doc;
use tokio::task::JoinHandle;
use tradinx::tokens::TokenError;
use tradinx_core::Secret;
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::process::Process;
use crate::world::{World, DAY, HOUR, MINUTE, USER};

/// Longer than anything here takes.
const SOON: Duration = Duration::from_secs(5);

type Renewed = Result<String, TokenError>;

fn renew_later(world: &World, refused: &str) -> JoinHandle<Renewed> {
    let (tokens, refused) = (world.tokens.clone(), Secret::new(refused));
    tokio::spawn(async move {
        let token = tokens.renew(USER, &refused).await;
        token.map(|token| token.expose().to_string())
    })
}

async fn renew(world: &World, refused: &str) -> Renewed {
    renew_later(world, refused).await.unwrap()
}

#[tokio::test]
async fn a_user_who_disconnected_is_noticed_at_once() {
    let world = World::new("renew_disconnected").await;
    world.logged_in(USER).await;
    let access = world.get(USER).await;
    world.fake.disconnect(USER);
    assert_eq!(world.get(USER).await, access, "nobody knows it yet");

    let renewed = renew(&world, &access).await;

    assert_eq!(renewed, Err(TokenError::AccessRemoved));
    let after = world.tokens.get(USER).await;
    assert_eq!(after, Err(TokenError::AccessRemoved));
    assert_eq!(renew(&world, &access).await, Err(TokenError::AccessRemoved));
    assert_eq!(world.refreshes().len(), 1);
}

#[tokio::test]
async fn callers_with_the_same_refused_token_refresh_only_once() {
    let world = World::with_still_time("renew_together").await;
    world.logged_in(USER).await;
    let access = world.get(USER).await;
    let other = Process::start(&world, world.time.still()).await;
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));

    let calls = [renew_later(&world, &access), renew_later(&world, &access)];
    let there = other.renew(USER, &access);
    let is_reached = tokio::time::timeout(SOON, gate.reached()).await;
    assert!(is_reached.is_ok(), "a refresh");
    tokio::time::sleep(Duration::from_millis(50)).await;
    gate.open();

    let newest = world.newest_access();
    assert_ne!(newest, access);
    for call in calls {
        assert_eq!(call.await.unwrap(), Ok(newest.clone()));
    }
    assert_eq!(there.await.unwrap().unwrap().expose(), newest);
    assert_eq!(world.refreshes().len(), 1);
}

#[tokio::test]
async fn a_caller_with_an_old_token_gets_the_newer_one() {
    let world = World::new("renew_old").await;
    world.logged_in(USER).await;
    let old = world.get(USER).await;
    world.time.pass(23 * HOUR + MINUTE);
    let newer = world.get(USER).await;
    assert_ne!(newer, old);

    assert_eq!(renew(&world, &old).await, Ok(newer));

    assert_eq!(world.refreshes().len(), 1);
}

/// If Cirrus refused every token, each request would cost a refresh.
#[tokio::test]
async fn a_user_is_renewed_at_most_once_a_minute() {
    let world = World::with_still_time("renew_limit").await;
    world.logged_in(USER).await;
    let first = world.get(USER).await;
    let second = renew(&world, &first).await.unwrap();
    assert_ne!(second, first);

    assert_eq!(renew(&world, &second).await, Err(TokenError::Unavailable));
    let other = Process::start(&world, world.time.still()).await;
    let there = other.renew(USER, &second).await.unwrap();
    assert_eq!(there, Err(TokenError::Unavailable));
    world.time.pass(MINUTE - 1);
    assert_eq!(renew(&world, &second).await, Err(TokenError::Unavailable));
    assert_eq!(world.refreshes().len(), 1);

    world.time.pass(1);
    let third = renew(&world, &second).await.unwrap();
    assert_eq!(third, world.newest_access());
    assert_eq!(world.refreshes().len(), 2);
}

/// A try that never left counts too.
#[tokio::test]
async fn without_a_connection_it_is_tried_once_a_minute() {
    let world = World::with_still_time("renew_no_connection").await;
    world.logged_in(USER).await;
    let access = world.get(USER).await;
    // So that the addresses are known.
    let access = renew(&world, &access).await.unwrap();
    world.time.pass(MINUTE);
    world.fake.close().await;
    assert_eq!(renew(&world, &access).await, Err(TokenError::Unavailable));
    world.fake.open_again().await;

    world.time.pass(30);
    assert_eq!(renew(&world, &access).await, Err(TokenError::Unavailable));
    assert_eq!(world.refreshes().len(), 1);
    world.time.pass(30);
    assert_eq!(renew(&world, &access).await, Ok(world.newest_access()));
}

#[tokio::test]
async fn it_waits_for_a_refresh_that_is_under_way() {
    let world = World::with_still_time("renew_under_way").await;
    world.logged_in(USER).await;
    let old = world.get(USER).await;
    world.time.pass(23 * HOUR + MINUTE);
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    let tokens = world.tokens.clone();
    let refresh = tokio::spawn(async move { tokens.get(USER).await });
    gate.reached().await;

    let renewed = renew_later(&world, &old);
    tokio::time::sleep(Duration::from_millis(50)).await;
    gate.open();

    assert_eq!(renewed.await.unwrap(), Ok(world.newest_access()));
    assert!(refresh.await.unwrap().is_ok());
    assert_eq!(world.refreshes().len(), 1);
}

/// This copy has new tokens that it cannot save. The old refresh token would
/// end them.
#[tokio::test]
async fn it_does_not_end_tokens_that_are_not_saved_yet() {
    let world = World::with_still_time("renew_unsaved").await;
    world.logged_in(USER).await;
    let old = world.get(USER).await;
    world.time.pass(DAY);
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    let tokens = world.tokens.clone();
    let refresh = tokio::spawn(async move { tokens.get(USER).await });
    gate.reached().await;
    // Only the new tokens cannot be saved. That another try begins could be.
    refuse_new_tokens(&world, true).await;
    gate.open();
    tokio::time::sleep(Duration::from_millis(50)).await;
    world.time.pass(MINUTE);
    assert_eq!(refresh.await.unwrap(), Err(TokenError::Unavailable));

    let renewed = renew_later(&world, &old);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(world.refreshes().len(), 1);
    refuse_new_tokens(&world, false).await;

    assert_eq!(renewed.await.unwrap(), Ok(world.newest_access()));
    assert_eq!(world.refreshes().len(), 1);
    assert!(world.works(&world.newest_access()).await);
}

/// New tokens were never used for a refresh, and MongoDB can check that.
async fn refuse_new_tokens(world: &World, is_refused: bool) {
    let used = doc! { "marks.first_try_at": { "$ne": null } };
    let validator = if is_refused {
        used
    } else {
        doc! {}
    };
    let command = doc! { "collMod": "connections", "validator": validator };
    world.db.raw.run_command(command).await.unwrap();
}

/// The new tokens were lost, and then the user disconnected. While the old
/// access token works the refresh token is not sent again, but now it does not.
#[tokio::test]
async fn a_refused_token_is_no_reason_to_wait() {
    let world = World::new("renew_after_loss").await;
    world.logged_in(USER).await;
    let old = world.get(USER).await;
    world.time.pass(23 * HOUR + MINUTE);
    world.fake.script(Behaviour::LoseTokens);
    world.no_tokens_today();
    assert_eq!(world.get(USER).await, old);
    world.fake.clear_script();
    world.fake.disconnect(USER);
    world.time.pass(MINUTE);
    assert_eq!(world.get(USER).await, old);

    assert_eq!(renew(&world, &old).await, Err(TokenError::AccessRemoved));
}

#[tokio::test]
async fn a_user_without_tokens_has_nothing_to_renew() {
    let world = World::new("renew_nobody").await;
    assert_eq!(renew(&world, "").await, Err(TokenError::AccessRemoved));
}
