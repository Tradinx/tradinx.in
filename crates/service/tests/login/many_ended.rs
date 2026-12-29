//! Refresh tokens that Cirrus refuses count against all users of this service.

use futures_util::future::join_all;
use tradinx::tokens::TokenError;
use tradinx_cirrus::Need;
use tradinx_core::Secret;
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::world::{World, DAY, HOUR, MINUTE, USER};

const USERS: usize = 25;
/// Those that are refused and those under way.
const MOST: usize = 22;

/// Cirrus has refused so many calls of others.
async fn refuse(world: &World, times: usize) {
    for n in 0..times {
        let token = Secret::new(format!("another-{n}"));
        let pass = world.tokens.budget().begin(Need::Exit, Some(&token)).await;
        pass.ok().unwrap().refused();
    }
}

/// The service was off for a day, and meanwhile they have all ended the access.
#[tokio::test]
async fn not_all_ended_refresh_tokens_are_sent_at_once() {
    let world = World::with_still_time("many_refreshes").await;
    let users: Vec<_> = (0..USERS).map(|n| format!("user-{n}")).collect();
    for user in &users {
        world.logged_in(user).await;
        world.fake.disconnect(user);
        world.time.pass(MINUTE);
    }
    world.time.pass(DAY);

    let tokens = join_all(users.iter().map(|user| world.tokens.get(user))).await;

    assert_eq!(world.refreshes().len(), MOST);
    let count = |error| tokens.iter().filter(|token| **token == Err(error)).count();
    assert_eq!(count(TokenError::AccessRemoved), MOST);
    // They keep their tokens, and it is asked again later.
    assert_eq!(count(TokenError::Unavailable), USERS - MOST);
}

/// It lasts another hour, so nobody notices.
#[tokio::test]
async fn a_good_token_is_used_while_no_refresh_may_be_sent() {
    let world = World::new("refresh_waits").await;
    world.logged_in(USER).await;
    let old = world.newest_access();
    world.time.pass(23 * HOUR + MINUTE);
    refuse(&world, MOST).await;

    assert_eq!(world.get(USER).await, old);

    assert!(world.refreshes().is_empty());
}

/// The answer to the first one is lost. When the second comes too late, the
/// access is lost too.
#[tokio::test]
async fn the_second_try_of_a_refresh_always_goes() {
    let world = World::new("second_try").await;
    world.logged_in(USER).await;
    world.time.pass(DAY);
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    let tokens = world.tokens.clone();
    let token = tokio::spawn(async move { tokens.get(USER).await });
    gate.reached().await;

    refuse(&world, MOST).await;
    world.fake.close().await;
    world.fake.open_again().await;

    let token = token.await.unwrap().unwrap();
    assert!(world.works(token.expose()).await);
    assert_eq!(world.refreshes().len(), 2);
}
