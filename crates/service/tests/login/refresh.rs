use std::time::Duration;

use mongodb::bson::{doc, Document};
use tradinx::tokens::{TokenError, Tokens};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::process::Process;
use crate::world::{World, DAY, HOUR, MINUTE, USER};

/// Far longer than it takes to save something.
const LONGEST_WAIT: Duration = Duration::from_secs(20);

fn get_later(world: &World) -> tokio::task::JoinHandle<Result<String, TokenError>> {
    let tokens: Tokens = world.tokens.clone();
    tokio::spawn(async move { tokens.get(USER).await.map(|t| t.expose().to_string()) })
}

/// MongoDB refuses the write and says so.
fn refused_write() -> Document {
    doc! { "errorCode": 8000 }
}

#[tokio::test]
async fn a_token_is_refreshed_when_less_than_an_hour_is_left() {
    let world = World::new("hour_left").await;
    world.logged_in(USER).await;
    let first = world.newest_access();

    world.time.pass(23 * HOUR);
    assert_eq!(world.get(USER).await, first);
    assert!(world.refreshes().is_empty());
    world.time.pass(1);
    let second = world.get(USER).await;

    assert_ne!(second, first);
    assert!(world.works(&second).await);
    assert_eq!(world.get(USER).await, second);
    assert_eq!(world.refreshes().len(), 1);
    // The new pair is refreshed in its turn.
    world.time.pass(23 * HOUR + 1);
    assert_ne!(world.get(USER).await, second);
}

#[tokio::test]
async fn ten_calls_at_once_refresh_only_once() {
    let world = World::new("ten_calls").await;
    world.logged_in(USER).await;
    world.time.pass(DAY);
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));

    let calls: Vec<_> = (0..10).map(|_| get_later(&world)).collect();
    gate.reached().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    gate.open();

    for call in calls {
        assert_eq!(call.await.unwrap(), Ok(world.newest_access()));
    }
    assert_eq!(world.refreshes().len(), 1);
}

#[tokio::test]
async fn two_processes_refresh_only_once() {
    let world = World::with_still_time("two_processes").await;
    world.logged_in(USER).await;
    let other = Process::start(&world, world.time.still()).await;
    world.time.pass(DAY);
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));

    let calls = [other.get(USER), other.get(USER)];
    let own = get_later(&world);
    gate.reached().await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    gate.open();

    let newest = world.newest_access();
    assert_eq!(own.await.unwrap(), Ok(newest.clone()));
    for call in calls {
        assert_eq!(call.await.unwrap().unwrap().expose(), newest);
    }
    assert_eq!(world.refreshes().len(), 1);
}

/// Both have read that nobody is trying before either of them has saved its
/// mark. MongoDB lets only one of the two marks through.
#[tokio::test]
async fn two_processes_that_start_together_refresh_only_once() {
    let world = World::with_still_time("start_together").await;
    world.logged_in(USER).await;
    let other = Process::start(&world, world.time.still()).await;
    world.time.pass(DAY);
    let slow = doc! { "blockConnection": true, "blockTimeMS": 300 };
    let turn = world.db.fail(doc! { "times": 2 }, "update", slow).await;

    let (own, others) = tokio::join!(get_later(&world), other.get(USER));
    world.db.stop_failing(turn).await;

    let newest = world.newest_access();
    assert_eq!(own.unwrap(), Ok(newest.clone()));
    assert_eq!(others.unwrap().unwrap().expose(), newest);
    assert_eq!(world.refreshes().len(), 1);
}

/// Trading must not wait for a refresh that is not urgent.
#[tokio::test]
async fn a_slow_refresh_does_not_hold_up_a_good_token() {
    let world = World::with_still_time("slow_refresh").await;
    world.logged_in(USER).await;
    let old = world.newest_access();
    world.time.pass(23 * HOUR + MINUTE);
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));

    assert_eq!(world.get(USER).await, old);
    gate.open();

    assert_eq!(world.get_newer_than(&old).await, world.newest_access());
    assert_eq!(world.refreshes().len(), 1);
}

#[tokio::test]
async fn new_tokens_are_saved_before_use() {
    let world = World::with_still_time("saved_before_use").await;
    world.logged_in(USER).await;
    let old = world.newest_access();
    world.time.pass(23 * HOUR + MINUTE);
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    let first = get_later(&world);
    gate.reached().await;
    let turn = world.db.fail("alwaysOn", "update", refused_write()).await;
    gate.open();
    world.db.until_failed(&turn).await;

    assert_eq!(first.await.unwrap(), Ok(old.clone()));
    assert_eq!(world.get(USER).await, old);
    // Longer than Cirrus would give the same answer again.
    world.time.pass(MINUTE);
    assert_eq!(world.get(USER).await, old);
    assert_ne!(world.newest_access(), old);

    world.db.stop_failing(turn).await;
    assert_eq!(world.get_newer_than(&old).await, world.newest_access());
    assert_eq!(world.refreshes().len(), 1);
}

#[tokio::test]
async fn unsaved_tokens_are_not_used_even_when_the_old_ones_are_over() {
    let world = World::with_still_time("unsaved_and_over").await;
    world.logged_in(USER).await;
    let old = world.newest_access();
    world.time.pass(DAY);
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    let first = get_later(&world);
    gate.reached().await;
    let turn = world.db.fail("alwaysOn", "update", refused_write()).await;
    gate.open();
    world.db.until_failed(&turn).await;
    world.time.pass(MINUTE);

    assert_eq!(first.await.unwrap(), Err(TokenError::Unavailable));
    assert_eq!(world.tokens.get(USER).await, Err(TokenError::Unavailable));

    world.db.stop_failing(turn).await;
    let saved = async {
        while world.tokens.get(USER).await.is_err() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let saved = tokio::time::timeout(LONGEST_WAIT, saved).await;
    saved.expect("the new tokens were never saved");
    assert_ne!(world.get(USER).await, old);
    assert_eq!(world.refreshes().len(), 1);
}

/// This copy has new tokens and cannot save them. Another one shows the old
/// refresh token too late, so Cirrus ends the connection, and saves that. When
/// this copy can save again, its tokens are dead.
#[tokio::test]
async fn a_removed_access_does_not_come_back() {
    let world = World::with_still_time("removed_stays").await;
    world.logged_in(USER).await;
    let other = Process::start_apart(&world, world.time.still()).await;
    world.time.pass(DAY);
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    let first = get_later(&world);
    gate.reached().await;
    let turn = world.db.fail("alwaysOn", "update", refused_write()).await;
    gate.open();
    world.db.until_failed(&turn).await;
    world.time.pass(MINUTE);
    assert_eq!(first.await.unwrap(), Err(TokenError::Unavailable));

    let there = other.get(USER).await.unwrap();
    assert_eq!(there, Err(TokenError::AccessRemoved));
    world.db.stop_failing(turn).await;

    // Long enough for many tries to save.
    for _ in 0..30 {
        let token = world.tokens.get(USER).await;
        assert_eq!(token, Err(TokenError::AccessRemoved));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // A login may write over it.
    world.logged_in(USER).await;
    assert_eq!(world.get(USER).await, world.newest_access());
}

#[tokio::test]
async fn a_caller_that_goes_away_does_not_stop_the_refresh() {
    let world = World::with_still_time("caller_goes").await;
    world.logged_in(USER).await;
    let old = world.newest_access();
    world.time.pass(23 * HOUR + MINUTE);
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    let caller = get_later(&world);
    gate.reached().await;

    caller.abort();
    assert!(caller.await.is_err());
    gate.open();

    assert_eq!(world.get_newer_than(&old).await, world.newest_access());
    assert_eq!(world.refreshes().len(), 1);
}

#[tokio::test]
async fn a_login_during_a_refresh_wins() {
    let world = World::with_still_time("login_wins").await;
    world.logged_in(USER).await;
    world.time.pass(DAY);
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    let refreshing = get_later(&world);
    gate.reached().await;

    world.logged_in(USER).await;
    let of_the_login = world.newest_access();
    gate.open();

    assert_eq!(refreshing.await.unwrap(), Ok(of_the_login.clone()));
    assert_eq!(world.get(USER).await, of_the_login);
}

#[tokio::test]
async fn a_late_refusal_does_not_delete_the_tokens_of_a_new_login() {
    let world = World::with_still_time("late_refusal").await;
    world.logged_in(USER).await;
    world.time.pass(DAY);
    world.fake.disconnect(USER);
    let gate = Gate::new();
    world.fake.script(Behaviour::HoldTokens(gate.clone()));
    let refreshing = get_later(&world);
    gate.reached().await;

    world.logged_in(USER).await;
    let of_the_login = world.newest_access();
    gate.open();

    assert_eq!(refreshing.await.unwrap(), Ok(of_the_login.clone()));
    assert_eq!(world.get(USER).await, of_the_login);
}

#[tokio::test]
async fn invalid_grant_is_access_removed() {
    let world = World::new("access_removed").await;
    let browser = world.logged_in(USER).await;
    world.time.pass(23 * HOUR + MINUTE);
    world.fake.disconnect(USER);

    let removed = world.tokens.get(USER).await;
    let again = world.tokens.get(USER).await;

    assert_eq!(removed, Err(TokenError::AccessRemoved));
    assert_eq!(again, Err(TokenError::AccessRemoved));
    assert_eq!(world.refreshes().len(), 1);
    // Another copy of the service knows it too.
    let other = Process::start(&world, world.time.moving()).await;
    let there = other.get(USER).await.unwrap();
    assert_eq!(there, Err(TokenError::AccessRemoved));
    let row = world.db.raw.collection::<Document>("connections");
    let row = row.find_one(doc! {}).await.unwrap().unwrap();
    assert!(!row.to_string().contains("v1."), "{row}");
    // The session is still good, so the site can ask for a new login.
    let user = world.login.user(&browser.cookie()).await.unwrap();
    assert_eq!(user.as_deref(), Some(USER));

    world.logged_in(USER).await;
    assert_eq!(world.get(USER).await, world.newest_access());
}

#[tokio::test]
async fn a_user_who_never_logged_in_has_no_access() {
    let world = World::new("never_logged_in").await;
    world.logged_in(USER).await;

    for user in ["user-c", "", "$ne"] {
        let token = world.tokens.get(user).await;
        assert_eq!(token, Err(TokenError::AccessRemoved));
    }
}

#[tokio::test]
async fn tokens_of_another_user_do_not_open() {
    let world = World::new("moved_tokens").await;
    world.logged_in(USER).await;
    let rows = world.db.raw.collection::<Document>("connections");
    let mut row = rows.find_one(doc! {}).await.unwrap().unwrap();
    row.insert("_id", "user-b");
    rows.insert_one(row).await.unwrap();

    let token = world.tokens.get("user-b").await;

    assert_eq!(token, Err(TokenError::Unavailable));
}

#[tokio::test]
async fn without_the_database_there_are_no_tokens() {
    let world = World::new("no_database").await;
    world.logged_in(USER).await;
    let turn = world.db.fail("alwaysOn", "find", refused_write()).await;

    let token = world.tokens.get(USER).await;
    world.db.stop_failing(turn).await;

    assert_eq!(token, Err(TokenError::Unavailable));
    assert_eq!(world.get(USER).await, world.newest_access());
}
