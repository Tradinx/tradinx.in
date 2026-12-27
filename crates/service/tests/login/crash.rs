//! The service is killed in the middle of a refresh, and another copy goes on.

use mongodb::bson::doc;
use tradinx::tokens::TokenError;
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::process::Process;
use crate::world::{World, DAY, HOUR, MINUTE, USER};

/// Kills a copy of the service after Cirrus gave the new tokens and before
/// their answer arrived.
async fn killed_before_the_answer(world: &World) {
    let doomed = Process::start(world, world.time.still()).await;
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    doomed.get(USER);
    gate.reached().await;
    doomed.kill().await;
}

#[tokio::test]
async fn a_crash_before_the_answer_is_made_good() {
    let world = World::new("crash_no_answer").await;
    world.logged_in(USER).await;
    world.time.pass(DAY);
    killed_before_the_answer(&world).await;
    let lost = world.newest_access();
    world.time.pass(5);

    let token = world.get(USER).await;

    assert_eq!(token, lost, "the same answer came again");
    assert!(world.works(&token).await);
    let sent = world.refreshes();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1]);
}

/// Nobody asked for a token in the first 30 seconds after the crash.
#[tokio::test]
async fn a_crash_that_is_noticed_late_costs_nothing_while_the_token_is_good() {
    let world = World::new("crash_noticed_late").await;
    world.logged_in(USER).await;
    let old = world.newest_access();
    world.time.pass(23 * HOUR + MINUTE);
    killed_before_the_answer(&world).await;
    world.time.pass(MINUTE);

    assert_eq!(world.get(USER).await, old);
    assert_eq!(world.refreshes().len(), 1);
    assert!(world.works(&old).await);

    world.time.pass(HOUR);
    let over = world.tokens.get(USER).await;
    assert_eq!(over, Err(TokenError::AccessRemoved));
}

#[tokio::test]
async fn a_crash_before_the_save_is_made_good() {
    let world = World::new("crash_no_save").await;
    world.logged_in(USER).await;
    world.time.pass(DAY);
    let doomed = Process::start(&world, world.time.still()).await;
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    let call = doomed.get(USER);
    gate.reached().await;
    let how = doc! { "errorCode": 8000 };
    let turn = world.db.fail("alwaysOn", "update", how).await;
    gate.open();
    world.db.until_failed(&turn).await;
    doomed.kill().await;
    world.db.stop_failing(turn).await;
    assert!(call.await.is_err(), "it was killed");
    let lost = world.newest_access();
    world.time.pass(5);

    let token = world.get(USER).await;

    assert_eq!(token, lost);
    assert!(world.works(&token).await);
    // A save that was on its way to MongoDB when the copy was killed can still
    // arrive. Then the new tokens are there, and nobody has to ask again.
    let sent = world.refreshes().len();
    assert!((1..=2).contains(&sent), "{sent} refreshes");
}

/// This copy wanted to refresh too, but the other one was faster and then died.
#[tokio::test]
async fn whoever_waits_for_a_killed_copy_takes_over() {
    let world = World::new("takes_over").await;
    world.logged_in(USER).await;
    world.time.pass(DAY);
    let doomed = Process::start_apart(&world, world.time.still()).await;
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    let slow = doc! { "blockConnection": true, "blockTimeMS": 500 };
    let turn = world.db.fail(doc! { "times": 1 }, "update", slow).await;
    let tokens = world.tokens.clone();
    let waiting = tokio::spawn(async move { tokens.get(USER).await });
    world.db.until_failed(&turn).await;
    world.time.pass(1);

    doomed.get(USER);
    gate.reached().await;
    doomed.kill().await;
    let token = waiting.await.unwrap().unwrap();
    world.db.stop_failing(turn).await;

    assert_eq!(token.expose(), world.newest_access());
    assert!(world.works(token.expose()).await);
    assert_eq!(world.refreshes().len(), 2);
}
