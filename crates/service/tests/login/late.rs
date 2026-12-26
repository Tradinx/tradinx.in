//! Refresh tokens that may be used already: how long they are sent again, and
//! who has to wait for that.

use std::time::Duration;

use tokio::task::JoinHandle;
use tokio::time::timeout;
use tradinx::tokens::TokenError;
use tradinx_core::Secret;
use tradinx_fake_cirrus::Behaviour::HoldTokens;
use tradinx_fake_cirrus::Gate;

use crate::process::Process;
use crate::world::{World, HOUR, MINUTE, OTHER_USER, SITE, USER};

/// Longer than anything here takes when nobody waits for somebody else.
const SOON: Duration = Duration::from_secs(5);

fn get_later(world: &World, user: &'static str) -> JoinHandle<Result<Secret, TokenError>> {
    let tokens = world.tokens.clone();
    tokio::spawn(async move { tokens.get(user).await })
}

fn hold(world: &World) -> Gate {
    let gate = Gate::new();
    world.fake.script(HoldTokens(gate.clone()));
    gate
}

/// Finishes a login up to the answer of the browser.
async fn log_in_later(world: &World, user: &str) -> JoinHandle<String> {
    let mut browser = world.browser();
    let login = browser.open("/auth/start").await.to();
    let back = world.fake.approve(user, &login);
    tokio::spawn(async move { browser.open(back.as_str()).await.to().into() })
}

/// Each user's refresh token was used and the answer was lost. A minute later
/// their access tokens are over, so all that is left is to send it again.
async fn only_a_late_try_is_left(world: &World, users: &[&'static str]) {
    for user in users {
        world.logged_in(user).await;
    }
    world.time.pass(23 * HOUR + MINUTE);
    let mut calls = Vec::new();
    for user in users {
        let gate = hold(world);
        calls.push(get_later(world, user));
        gate.reached().await;
    }
    world.time.pass(HOUR - 2 * MINUTE);
    world.fake.close().await;
    for call in calls {
        call.await.unwrap().unwrap();
    }
    world.fake.open_again().await;
    world.time.pass(2 * MINUTE);
}

/// The answer to the first try never arrives. Returns the old access token.
async fn lost_in_a_killed_copy(world: &World) -> String {
    world.logged_in(USER).await;
    let old = world.newest_access();
    world.time.pass(23 * HOUR + MINUTE);
    let doomed = Process::start(world, world.time.still()).await;
    let gate = hold(world);
    doomed.get(USER);
    gate.reached().await;
    doomed.kill().await;
    old
}

/// 34 seconds after the first try it looks like 24 to the other copy.
#[tokio::test]
async fn a_copy_whose_clock_is_behind_does_not_repeat_too_late() {
    let world = World::with_still_time("clock_behind").await;
    let old = lost_in_a_killed_copy(&world).await;
    let behind = Process::start(&world, world.time.still_and_behind(10)).await;
    world.time.pass(34);

    let token = behind.get(USER).await.unwrap().unwrap();

    assert_eq!(token.expose(), old);
    assert_eq!(world.refreshes().len(), 1);
    assert!(world.works(&old).await, "the connection is still there");
}

/// The other copy may still repeat it when it is in time.
#[tokio::test]
async fn a_copy_whose_clock_is_behind_repeats_in_time() {
    let world = World::with_still_time("behind_in_time").await;
    let old = lost_in_a_killed_copy(&world).await;
    let behind = Process::start(&world, world.time.still_and_behind(10)).await;
    world.time.pass(24);

    let token = behind.get(USER).await.unwrap().unwrap();

    assert_ne!(token.expose(), old);
    assert_eq!(token.expose(), world.newest_access());
    assert_eq!(world.refreshes().len(), 2);
}

/// By the clock on the wall it is 9 seconds after the first try, but 34 have
/// passed.
#[tokio::test]
async fn a_clock_that_is_set_back_gives_no_more_time() {
    let world = World::with_still_time("clock_set_back").await;
    world.logged_in(USER).await;
    let old = world.newest_access();
    world.time.pass(23 * HOUR + MINUTE);
    let gate = hold(&world);
    let call = get_later(&world, USER);
    gate.reached().await;
    world.time.pass(34);
    world.time.set_back(25);

    world.fake.close().await;
    world.fake.open_again().await;

    assert_eq!(call.await.unwrap().unwrap().expose(), old);
    // The pause after a lost answer is over.
    world.time.pass(2);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(world.get(USER).await, old);
    assert_eq!(world.refreshes().len(), 1);
    assert!(world.works(&old).await, "the connection is still there");
}

/// The clock was set back below the time of the first try. Two seconds have
/// passed, so the answer can still be had.
#[tokio::test]
async fn a_clock_that_is_set_back_takes_no_time_away() {
    let world = World::with_still_time("clock_set_far_back").await;
    world.logged_in(USER).await;
    let old = world.newest_access();
    world.time.pass(23 * HOUR + MINUTE);
    let gate = hold(&world);
    let call = get_later(&world, USER);
    gate.reached().await;
    world.time.set_back(20);
    world.fake.close().await;
    world.fake.open_again().await;
    // The pause after a lost answer goes by.
    for _ in 0..10 {
        if world.refreshes().len() < 2 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            world.time.pass(1);
        }
    }

    assert!(call.await.unwrap().is_ok());
    assert_eq!(world.get_newer_than(&old).await, world.newest_access());
    assert_eq!(world.refreshes().len(), 2);
}

#[tokio::test]
async fn late_tries_of_two_users_run_side_by_side() {
    let world = World::with_still_time("side_by_side").await;
    only_a_late_try_is_left(&world, &[USER, OTHER_USER]).await;

    let first = hold(&world);
    let one = get_later(&world, USER);
    first.reached().await;
    let second = hold(&world);
    let other = get_later(&world, OTHER_USER);
    let is_reached = timeout(SOON, second.reached()).await;
    first.open();
    second.open();

    assert!(is_reached.is_ok(), "it does not wait for the other user");
    for call in [one, other] {
        assert_eq!(call.await.unwrap(), Err(TokenError::AccessRemoved));
    }
}

#[tokio::test]
async fn a_login_waits_for_late_tries_that_are_running() {
    let world = World::with_still_time("login_after_try").await;
    only_a_late_try_is_left(&world, &[USER]).await;
    let sent = world.requests_for_tokens();
    let gate = hold(&world);
    let late = get_later(&world, USER);
    gate.reached().await;

    let login = log_in_later(&world, USER).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(world.requests_for_tokens(), sent + 1, "no code is sent yet");
    gate.open();

    assert_eq!(login.await.unwrap(), SITE);
    assert!(late.await.unwrap().is_err());
    let token = world.get(USER).await;
    assert_eq!(token, world.newest_access());
    assert!(world.works(&token).await);
}

#[tokio::test]
async fn two_logins_run_side_by_side() {
    let world = World::with_still_time("two_logins").await;
    let (first, second) = (hold(&world), hold(&world));

    let one = log_in_later(&world, USER).await;
    first.reached().await;
    let other = log_in_later(&world, OTHER_USER).await;
    let is_reached = timeout(SOON, second.reached()).await;
    first.open();
    second.open();

    assert!(is_reached.is_ok(), "a login does not wait for another one");
    assert_eq!(one.await.unwrap(), SITE);
    assert_eq!(other.await.unwrap(), SITE);
}
