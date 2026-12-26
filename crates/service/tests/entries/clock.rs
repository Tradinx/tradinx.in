//! The clock is read last: whatever takes long comes before the check, and an
//! entry that got too old meanwhile never leaves.

use std::collections::BTreeSet;
use std::time::Duration;

use mongodb::bson::doc;
use serde_json::json;
use tradinx_core::{CopyState, FollowerState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::desk::*;
use crate::world::{HOUR, USER};

/// Longer than an entry may wait.
const TOO_LONG: u64 = 25;

/// The access token has just expired, so the next call needs a new one.
async fn without_a_token(name: &str, followers: &[&str]) -> Desk {
    let mut desk = Desk::new(name, followers).await;
    desk.fake().script(Behaviour::OddLife(Some(json!(HOUR))));
    desk.world.logged_in(USER).await;
    desk.jump(HOUR).await;
    desk
}

#[tokio::test]
async fn an_entry_that_gets_too_old_during_a_refresh_is_not_sent() {
    let desk = without_a_token("slow_refresh", &["F1", "F2"]).await;
    desk.change_setup(|setup| setup.followers[1].max_delay_secs = 60)
        .await;
    let copies = desk.buy(75).await;
    let gate = Gate::new();
    desk.fake().script(Behaviour::HoldTokens(gate.clone()));

    let (sent, ()) = tokio::join!(desk.send(&copies), async {
        gate.reached().await;
        desk.pass(TOO_LONG).await;
        gate.open();
    });

    assert_eq!(states(&sent), [CopyState::Skipped, CopyState::Sent]);
    assert_eq!(sent[0].reason, Some(SkipReason::TooLate));
    assert_eq!(sent[1].sent_at, Some(desk.ctx.clock.now()));
    assert_eq!(desk.requests().len(), 1);
    assert!(desk.orders_of("F1").is_empty());
}

/// The user stops a follower while the login is refreshed.
#[tokio::test]
async fn the_newest_setup_counts_after_a_refresh() {
    let desk = without_a_token("stopped_in_refresh", &["F1"]).await;
    let copies = desk.buy(75).await;
    let gate = Gate::new();
    desk.fake().script(Behaviour::HoldTokens(gate.clone()));

    let (sent, ()) = tokio::join!(desk.send(&copies), async {
        gate.reached().await;
        desk.change_setup(|setup| setup.followers[0].state = FollowerState::Stopped)
            .await;
        gate.open();
    });

    assert_eq!(states(&sent), [CopyState::Skipped]);
    assert_eq!(sent[0].reason, Some(SkipReason::FollowerStopped));
    assert_eq!(desk.requests().len(), 0);
}

#[tokio::test]
async fn an_entry_that_gets_too_old_during_a_forced_refresh_is_not_sent_again() {
    let desk = Desk::new("slow_renewal", &["F1"]).await;
    let copies = desk.buy(75).await;
    let code = "unauthorized";
    desk.fake()
        .script(Behaviour::RefuseTimes { code, times: 2 });
    let gate = Gate::new();
    desk.fake().script(Behaviour::HoldTokens(gate.clone()));

    let (sent, ()) = tokio::join!(desk.send(&copies), async {
        gate.reached().await;
        desk.pass(TOO_LONG).await;
        gate.open();
    });

    assert_eq!(states(&sent), [CopyState::Skipped]);
    assert_eq!(sent[0].reason, Some(SkipReason::TooLate));
    assert_eq!((desk.requests().len(), desk.waiting().await), (2, 0));
}

#[tokio::test]
async fn an_entry_that_gets_too_old_while_its_instrument_is_read_is_not_sent() {
    let desk = Desk::new("slow_instrument", &["F1"]).await;
    let copies = desk.buy(75).await;
    let gate = Gate::new();
    desk.fake().script(Behaviour::HoldRead(gate.clone()));

    let (sent, ()) = tokio::join!(desk.send(&copies), async {
        gate.reached().await;
        desk.pass(TOO_LONG).await;
        gate.open();
    });

    assert_eq!(states(&sent), [CopyState::Skipped]);
    assert_eq!(sent[0].reason, Some(SkipReason::TooLate));
    assert_eq!(desk.requests().len(), 0);
}

/// The save takes long. F1 allows 10 seconds and the others a minute, so they
/// go without it, and not under the key of all.
#[tokio::test]
async fn an_entry_that_gets_too_old_while_it_is_saved_is_not_sent() {
    let names = ["F1", "F2", "F3"];
    let desk = Desk::new("slow_save", &names).await;
    desk.change_setup(|setup| {
        for row in &mut setup.followers[1..] {
            row.max_delay_secs = 60;
        }
    })
    .await;
    let copies = desk.buy(75).await;
    let how = doc! { "blockConnection": true, "blockTimeMS": 500 };
    let db = &desk.world.db;
    let turn = db.fail(doc! { "times": 1 }, "commitTransaction", how).await;

    let (sent, ()) = tokio::join!(desk.send(&copies), async {
        db.until_failed(&turn).await;
        // The lease is not taken again here.
        desk.world.time.pass(11);
    });
    db.stop_failing(turn).await;

    let wanted = [CopyState::Skipped, CopyState::Sent, CopyState::Sent];
    assert_eq!(states(&sent), wanted);
    assert_eq!(sent[0].reason, Some(SkipReason::TooLate));
    assert!(desk.orders_of("F1").is_empty());
    let ends: BTreeSet<_> = desk.requests().iter().map(key_end).collect();
    assert_eq!(ends, BTreeSet::from(["-e2".into(), "-e3".into()]));
    assert_eq!((desk.fake().placed(), desk.waiting().await), (2, 2));
}

#[tokio::test]
async fn an_instrument_is_read_once_for_all_followers_and_fills() {
    let desk = Desk::new("one_lookup", &["F1", "F2", "F3"]).await;
    let first = desk.buy(75).await;
    let second = desk.lead("2", Side::Buy, 150).await;

    let sent = desk.send(&[first, second].concat()).await;
    desk.send(&desk.lead("3", Side::Buy, 75).await).await;

    assert_eq!(states(&sent), [CopyState::Sent; 6]);
    assert_eq!(desk.lookups(), 1);
}

/// Cirrus asks for a pause that no clock can hold.
#[tokio::test]
async fn a_wait_that_is_no_time_ends_the_entry() {
    let mut desk = Desk::new("endless_wait", &["F1"]).await;
    desk.parts.timings.retry_wait = Duration::MAX;
    desk.restart();
    let copies = desk.buy(75).await;
    let code = "rate_limited";
    desk.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });

    let sent = desk.send(&copies).await;

    assert_eq!(states(&sent), [CopyState::Skipped]);
    assert_eq!(sent[0].reason, Some(SkipReason::TooLate));
    assert_eq!((desk.requests().len(), desk.waiting().await), (1, 0));
}
