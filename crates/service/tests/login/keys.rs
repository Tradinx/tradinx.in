//! Our own keys are wrong. That is the same for every user, so asking for each
//! of them only makes noise.

use std::time::Duration;

use tradinx::tokens::TokenError;
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::world::{World, DAY, HOUR, MINUTE, OTHER_USER, USER};

fn wrong_keys(world: &World, times: u32) {
    let error = "invalid_client";
    world.fake.script(Behaviour::RefuseTokens { error, times });
}

#[tokio::test]
async fn wrong_keys_are_tried_once_a_minute_for_all_users() {
    let world = World::new("keys_all_users").await;
    for user in [USER, OTHER_USER] {
        world.logged_in(user).await;
    }
    world.time.pass(DAY);
    wrong_keys(&world, u32::MAX);

    for minute in 1..=3 {
        for _ in 0..2 {
            for user in [USER, OTHER_USER] {
                let token = world.tokens.get(user).await;
                assert_eq!(token, Err(TokenError::Unavailable));
            }
        }
        assert_eq!(world.refreshes().len(), minute);
        world.time.pass(MINUTE - 1);
        assert!(world.tokens.get(OTHER_USER).await.is_err());
        assert_eq!(world.refreshes().len(), minute, "after 59 seconds");
        world.time.pass(1);
    }

    world.fake.clear_script();
    for user in [USER, OTHER_USER] {
        let token = world.get(user).await;
        assert!(world.works(&token).await);
    }
}

/// Also when it is not the first try.
#[tokio::test]
async fn wrong_keys_after_a_lost_answer_wait_too() {
    let world = World::new("keys_after_loss").await;
    world.logged_in(USER).await;
    let old = world.newest_access();
    world.time.pass(23 * HOUR + MINUTE);
    world.fake.script(Behaviour::LoseTokens);
    wrong_keys(&world, u32::MAX);

    assert_eq!(world.get(USER).await, old);

    assert_eq!(world.refreshes().len(), 2);
}

#[tokio::test]
async fn a_good_token_is_given_out_while_the_keys_are_wrong() {
    let world = World::with_still_time("keys_good_token").await;
    for user in [USER, OTHER_USER] {
        world.logged_in(user).await;
    }
    world.time.pass(23 * HOUR + MINUTE);
    wrong_keys(&world, u32::MAX);

    for user in [USER, OTHER_USER] {
        let token = world.get(user).await;
        assert!(world.works(&token).await);
    }

    assert_eq!(world.refreshes().len(), 1);
}

/// It has only seconds to do that, so the pause for the others is not for it.
#[tokio::test]
async fn a_lost_answer_is_asked_for_again_while_the_keys_are_in_doubt() {
    let world = World::new("keys_in_doubt").await;
    world.logged_in(USER).await;
    world.time.pass(DAY);
    wrong_keys(&world, 1);
    let token = world.tokens.get(USER).await;
    assert_eq!(token, Err(TokenError::Unavailable));
    world.time.pass(MINUTE);
    world.fake.script(Behaviour::LoseTokens);

    let token = world.get(USER).await;

    assert!(world.works(&token).await);
    assert_eq!(world.refreshes().len(), 3);
}

/// Another user's try finds the keys wrong while the answer is on its way.
#[tokio::test]
async fn a_lost_answer_is_asked_for_again_when_others_find_the_keys_wrong() {
    let world = World::with_still_time("keys_wrong_for_others").await;
    for user in [USER, OTHER_USER] {
        world.logged_in(user).await;
    }
    world.time.pass(DAY);
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    let tokens = world.tokens.clone();
    let call = tokio::spawn(async move { tokens.get(USER).await });
    gate.reached().await;
    wrong_keys(&world, 1);
    let other = world.tokens.get(OTHER_USER).await;
    assert_eq!(other, Err(TokenError::Unavailable));

    world.fake.close().await;
    world.fake.open_again().await;
    // It is asked for again a second after the loss was noticed.
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        if world.refreshes().len() == 3 {
            break;
        }
        world.time.pass(1);
    }

    let token = call.await.unwrap().expect("the answer it lost");
    assert!(world.works(token.expose()).await);
    assert_eq!(world.refreshes().len(), 3);
    // It says that the keys are right, so nobody waits any more.
    assert!(world.tokens.get(OTHER_USER).await.is_err(), "its own pause");
    world.time.pass(MINUTE);
    assert!(world.works(&world.get(OTHER_USER).await).await);
}
