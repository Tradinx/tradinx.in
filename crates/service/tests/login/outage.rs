//! What happens to a refresh when Cirrus does not answer as it should. The
//! wrong choice here ends a person's connection.

use tradinx::tokens::TokenError;
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::logs;
use crate::world::{World, DAY, HOUR, MINUTE, USER};

/// A user whose access token has less than an hour left.
async fn refresh_is_due(name: &str) -> (World, String) {
    let world = World::new(name).await;
    world.logged_in(USER).await;
    let access = world.newest_access();
    world.time.pass(23 * HOUR + MINUTE);
    (world, access)
}

#[tokio::test]
async fn a_lost_refresh_answer_is_retried_within_30_seconds() {
    let (world, old) = refresh_is_due("lost_answer").await;
    world.fake.script(Behaviour::LoseTokens);

    let token = world.get(USER).await;

    assert_ne!(token, old);
    assert_eq!(token, world.newest_access());
    let sent = world.refreshes();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1], "the same refresh token");
    assert!(world.works(&token).await);
}

/// Cirrus gave new tokens that never arrived. The old access token still works,
/// so the used refresh token must not be shown again.
#[tokio::test]
async fn a_good_token_is_used_when_an_outage_is_longer_than_30_seconds() {
    let (world, old) = refresh_is_due("long_outage").await;
    world.fake.script(Behaviour::LoseTokens);
    world.no_tokens_today();

    assert_eq!(world.get(USER).await, old);
    let sent = world.refreshes().len();
    assert!(sent > 2, "{sent}");
    world.fake.clear_script();
    for _ in 0..5 {
        world.time.pass(MINUTE);
        assert_eq!(world.get(USER).await, old);
    }

    assert_eq!(world.refreshes().len(), sent);
    assert!(world.works(&old).await);
}

#[tokio::test]
async fn the_last_try_after_a_lost_answer_ends_the_connection() {
    let (world, old) = refresh_is_due("last_try_over").await;
    world.fake.script(Behaviour::LoseTokens);
    world.no_tokens_today();
    assert_eq!(world.get(USER).await, old);
    let sent = world.refreshes().len();
    world.fake.clear_script();
    world.time.pass(HOUR);

    assert_eq!(world.tokens.get(USER).await, Err(TokenError::AccessRemoved));
    assert_eq!(world.tokens.get(USER).await, Err(TokenError::AccessRemoved));

    assert_eq!(world.refreshes().len(), sent + 1);
}

/// The same outage, but Cirrus never did anything: the last try works.
#[tokio::test]
async fn the_last_try_after_an_outage_saves_the_connection() {
    let (world, old) = refresh_is_due("last_try_works").await;
    world.no_tokens_today();
    assert_eq!(world.get(USER).await, old);
    world.fake.clear_script();
    world.time.pass(HOUR);

    let token = world.get(USER).await;

    assert_ne!(token, old);
    assert!(world.works(&token).await);
}

#[tokio::test]
async fn a_cirrus_outage_is_unavailable_and_keeps_the_tokens() {
    let world = World::new("outage").await;
    world.logged_in(USER).await;
    world.time.pass(DAY);
    world.no_tokens_today();

    // Longer than any window, and every call may be the last one.
    for _ in 0..3 {
        assert_eq!(world.tokens.get(USER).await, Err(TokenError::Unavailable));
        world.time.pass(MINUTE);
    }
    world.fake.clear_script();

    let token = world.get(USER).await;
    assert!(world.works(&token).await);
}

#[tokio::test]
async fn nothing_was_sent_when_there_was_no_connection() {
    let (world, old) = refresh_is_due("no_connection").await;
    world.fake.close().await;

    assert_eq!(world.get(USER).await, old);
    world.time.pass(MINUTE);
    assert_eq!(world.get(USER).await, old);
    world.fake.open_again().await;
    world.time.pass(MINUTE);

    assert_ne!(world.get(USER).await, old);
    assert_eq!(world.refreshes().len(), 1);
}

#[tokio::test]
async fn no_connection_and_no_good_token_is_unavailable() {
    let world = World::new("no_connection_expired").await;
    world.logged_in(USER).await;
    world.time.pass(DAY);
    world.fake.close().await;

    assert_eq!(world.tokens.get(USER).await, Err(TokenError::Unavailable));
    world.fake.open_again().await;
    world.time.pass(MINUTE);

    assert!(world.works(&world.get(USER).await).await);
}

/// The first try arrived and its answer was lost. The next ones find no
/// connection. That they sent nothing says nothing about the first one, so a
/// minute later the used refresh token must not be shown.
#[tokio::test]
async fn no_connection_after_a_lost_answer_does_not_clear_the_mark() {
    let (world, old) = refresh_is_due("lost_then_closed").await;
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    let tokens = world.tokens.clone();
    let call = tokio::spawn(async move { tokens.get(USER).await });
    gate.reached().await;
    world.fake.close().await;
    assert_eq!(call.await.unwrap().unwrap().expose(), old);
    world.fake.open_again().await;

    for _ in 0..3 {
        world.time.pass(MINUTE);
        assert_eq!(world.get(USER).await, old);
    }

    assert_eq!(world.refreshes().len(), 1);
    assert!(world.works(&old).await, "the connection is still there");
}

#[tokio::test]
async fn wrong_keys_of_ours_are_unavailable_and_loud() {
    logs::collect();
    let world = World::new("wrong_keys").await;
    world.logged_in(USER).await;
    world.time.pass(DAY);
    world.fake.script(Behaviour::RefuseTokens {
        error: "invalid_client",
        times: 1,
    });

    let refused = world.tokens.get(USER).await;
    world.time.pass(5 * MINUTE);

    assert_eq!(refused, Err(TokenError::Unavailable));
    let logs = logs::all();
    let line = logs.lines().find(|line| line.contains("invalid_client"));
    assert!(line.expect("a log line").contains("ERROR"));
    let token = world.get(USER).await;
    assert!(world.works(&token).await);
}

/// Each more try would make the wait longer.
#[tokio::test]
async fn after_too_many_tries_cirrus_is_left_alone_for_a_while() {
    let (world, old) = refresh_is_due("slow_down").await;
    world.fake.script(Behaviour::RefuseTokens {
        error: "slow_down",
        times: 1,
    });

    assert_eq!(world.get(USER).await, old);
    assert_eq!(world.get(USER).await, old);
    assert_eq!(world.refreshes().len(), 1);
    world.time.pass(1);

    assert_ne!(world.get(USER).await, old);
}

/// The login has its new tokens, but they are not saved yet. If the old, used
/// refresh token were shown now, the new connection would end with the old one.
#[tokio::test]
async fn the_last_try_waits_for_a_login_that_is_under_way() {
    let world = World::with_still_time("try_during_login").await;
    world.logged_in(USER).await;
    let old = world.newest_access();
    world.time.pass(23 * HOUR + MINUTE);
    let lost = Gate::new();
    world.fake.script(Behaviour::HoldTokens(lost.clone()));
    let tokens = world.tokens.clone();
    let call = tokio::spawn(async move { tokens.get(USER).await });
    lost.reached().await;
    // The time is over when the connection breaks, so it is not tried again.
    world.time.pass(HOUR - 2 * MINUTE);
    world.fake.close().await;
    assert_eq!(call.await.unwrap().unwrap().expose(), old);
    world.fake.open_again().await;
    world.time.pass(2 * MINUTE);

    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    let mut browser = world.browser();
    let login = browser.open("/auth/start").await.to();
    let back = world.fake.approve(USER, &login);
    let finish = tokio::spawn(async move { browser.open(back.as_str()).await.status });
    gate.reached().await;
    let tokens = world.tokens.clone();
    let late = tokio::spawn(async move { tokens.get(USER).await });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(world.refreshes().len(), 1, "it waits");
    gate.open();

    assert_eq!(finish.await.unwrap(), 303);
    let token = late.await.unwrap().unwrap();
    assert_eq!(token.expose(), world.newest_access());
    assert!(world.works(token.expose()).await);
    assert_eq!(world.refreshes().len(), 1);
}
