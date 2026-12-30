//! What Cirrus can say to a request, other than yes.

use tradinx::alerts::AlertKind;
use tradinx::run::entries::take_orders;
use tradinx_core::{Copy, CopyState, FollowerState, OrderState, SkipReason};
use tradinx_fake_cirrus::{Behaviour, FakeAccount, Recorded};

use crate::desk::*;
use crate::world::{OTHER_USER, USER};

fn refuse(desk: &Desk, code: &'static str, times: u32) {
    desk.fake().script(Behaviour::RefuseTimes { code, times });
}

fn ends(requests: &[Recorded]) -> Vec<String> {
    let mut ends: Vec<_> = requests.iter().map(key_end).collect();
    ends.sort();
    ends
}

#[tokio::test]
async fn one_rejected_follower_does_not_stop_the_others() {
    let desk = Desk::new("one_rejected", &["F1", "F2"]).await;
    let copies = desk.buy(75).await;
    let reason = "rate_limited";
    desk.fake().script(Behaviour::RefuseSlice { reason });

    let sent = desk.send(&copies).await;

    assert_eq!(states(&sent), [CopyState::Rejected, CopyState::Sent]);
    let text = sent[0].message.as_deref().unwrap();
    assert!(!text.is_empty());
    assert_eq!(sent[0].refused[0].units, 75);
    // Its part of the book has ended, the other one goes on.
    assert_eq!(desk.waiting().await, 1);
    desk.snapshot("F2").await;
    assert_eq!(desk.copy(&sent[1].id).await.state, CopyState::Copied);
    assert_eq!(desk.requests().len(), 1);
}

/// Together, and then each one alone.
#[tokio::test]
async fn a_refused_request_marks_every_copy_rejected() {
    let desk = Desk::new("all_refused", &["F1", "F2"]).await;
    let copies = desk.buy(75).await;
    refuse(&desk, "forbidden", 3);

    let sent = desk.send(&copies).await;

    assert_eq!(states(&sent), [CopyState::Rejected; 2]);
    assert_eq!(ends(&desk.requests()), ["-e", "-e1", "-e2"]);
    for copy in &sent {
        assert_eq!(
            copy.message.as_deref(),
            Some("refused by the script: forbidden")
        );
        assert_eq!(*copy, desk.copy(&copy.id).await);
    }
    assert_eq!((desk.fake().placed(), desk.waiting().await), (0, 0));
}

/// The whole request is refused because of one account.
#[tokio::test]
async fn one_bad_account_does_not_stop_the_others() {
    let desk = Desk::new("one_bad", &["F1", "F2", "F3"]).await;
    let copies = desk.buy(75).await;
    // Cirrus refuses the whole request for an account that is not the user's.
    desk.fake()
        .add_account(OTHER_USER, FakeAccount::ready("F2"));

    let sent = desk.send(&copies).await;

    let wanted = [CopyState::Sent, CopyState::Rejected, CopyState::Sent];
    assert_eq!(states(&sent), wanted);
    assert_eq!(desk.fake().placed(), 2);
    let attempts: Vec<_> = sent.iter().map(|copy| copy.attempt).collect();
    assert_eq!(attempts, [1, 2, 3]);
}

#[tokio::test]
async fn a_single_entry_that_is_refused_is_not_sent_again() {
    let desk = Desk::new("single_refused", &["F1"]).await;
    let copies = desk.buy(75).await;
    refuse(&desk, "forbidden", 1);
    let sent = desk.send(&copies).await;
    assert_eq!(states(&sent), [CopyState::Rejected]);
    assert_eq!(desk.requests().len(), 1);
}

/// Nothing was placed, so the very same request goes again.
#[tokio::test]
async fn a_busy_cirrus_gets_the_same_request_again() {
    let desk = Desk::new("busy", &["F1", "F2"]).await;
    let copies = desk.buy(75).await;
    refuse(&desk, "rate_limited", 2);
    let start = desk.ctx.clock.now();

    let sent = desk.send(&copies).await;

    assert_eq!(states(&sent), [CopyState::Sent; 2]);
    let requests = desk.requests();
    assert_eq!(ends(&requests), ["-e", "-e", "-e"]);
    assert_eq!(requests[0].idempotency_key, requests[2].idempotency_key);
    assert_eq!(requests[0].body, requests[2].body);
    assert_eq!(desk.fake().placed(), 2);
    let waited = desk.ctx.clock.now() - start;
    assert!(waited.num_seconds() >= 2, "{waited}");
    assert!(sent[0].sent_at.unwrap() - start == waited);
}

#[tokio::test]
async fn an_entry_is_tried_only_as_long_as_the_follower_allows() {
    let desk = Desk::new("busy_too_long", &["F1"]).await;
    let copies = desk.buy(75).await;
    refuse(&desk, "rate_limited", 1000);

    let sent = desk.send(&copies).await;

    assert_eq!(states(&sent), [CopyState::Skipped]);
    assert_eq!(sent[0].reason, Some(SkipReason::TooLate));
    // At once, and after each of the 10 seconds.
    assert_eq!(desk.requests().len(), 11);
    assert_eq!((desk.fake().placed(), desk.waiting().await), (0, 0));
}

#[tokio::test]
async fn an_address_that_does_not_answer_is_tried_again() {
    let mut desk = Desk::new("not_sent", &["F1"]).await;
    let copies = desk.buy(75).await;
    let fake = desk.world.fake.clone();
    fake.close().await;
    desk.on_pause(move || {
        let fake = fake.clone();
        async move { fake.open_again().await }
    });
    let sent = desk.send(&copies).await;
    assert_eq!(states(&sent), [CopyState::Sent]);
    assert_eq!(desk.fake().placed(), 1);
}

/// F1 allows 1 second. At the third try the request would be another one under
/// the same key, so the others go alone.
#[tokio::test]
async fn a_group_that_gets_smaller_before_a_repeat_is_sent_alone() {
    let desk = Desk::new("smaller_group", &["F1", "F2", "F3"]).await;
    desk.change_setup(|setup| setup.followers[0].max_delay_secs = Some(1))
        .await;
    let copies = desk.buy(75).await;
    refuse(&desk, "rate_limited", 2);

    let sent = desk.send(&copies).await;

    let wanted = [CopyState::Skipped, CopyState::Sent, CopyState::Sent];
    assert_eq!(states(&sent), wanted);
    assert_eq!(sent[0].reason, Some(SkipReason::TooLate));
    assert_eq!(ends(&desk.requests()), ["-e", "-e", "-e2", "-e3"]);
    assert_eq!((sent[1].attempt, sent[2].attempt), (2, 3));
    assert_eq!(desk.fake().placed(), 2);
}

/// The user stops it while Cirrus is busy.
#[tokio::test]
async fn everything_is_checked_again_before_a_repeat() {
    let mut desk = Desk::new("checked_again", &["F1"]).await;
    let copies = desk.buy(75).await;
    refuse(&desk, "rate_limited", 1);
    let store = desk.ctx.store.clone();
    desk.on_pause(move || {
        let store = store.clone();
        async move {
            let before = store.setup(USER, "S1").await.unwrap().unwrap();
            let mut after = before.clone();
            after.followers[0].state = FollowerState::Stopped;
            store.change_setup(USER, &before, &after).await.unwrap();
        }
    });

    let sent = desk.send(&copies).await;

    assert_eq!(states(&sent), [CopyState::Skipped]);
    assert_eq!(sent[0].reason, Some(SkipReason::FollowerStopped));
    assert_eq!((desk.requests().len(), desk.waiting().await), (1, 0));
}

/// Somebody gave the entry up in the meantime.
#[tokio::test]
async fn an_entry_that_has_ended_during_the_wait_is_not_sent_again() {
    let mut desk = Desk::new("ended_meanwhile", &["F1"]).await;
    let copies = desk.buy(75).await;
    refuse(&desk, "rate_limited", 1);
    let (store, lease) = (desk.ctx.store.clone(), desk.lease.clone());
    let id = copies[0].id.clone();
    desk.on_pause(move || {
        let (store, lease, id) = (store.clone(), lease.clone(), id.clone());
        async move {
            let before = store.copy(USER, &id).await.unwrap().unwrap();
            let after = Copy {
                state: CopyState::Unknown,
                ..before.clone()
            };
            let saved = store.save_copy(&lease, USER, &before, &after, None);
            saved.await.unwrap();
        }
    });

    let sent = desk.send(&copies).await;

    assert_eq!(states(&sent), [CopyState::Unknown]);
    assert_eq!(desk.requests().len(), 1);
}

#[tokio::test]
async fn what_may_have_been_placed_is_never_sent_again() {
    for (name, code) in [
        ("in_progress", "request_in_progress"),
        ("key_reused", "idempotency_key_reused"),
        ("outcome_unknown", "broker_outcome_unknown"),
    ] {
        let desk = Desk::new(name, &["F1", "F2"]).await;
        let copies = desk.buy(75).await;
        refuse(&desk, code, 1);
        let sent = desk.send(&copies).await;
        assert_eq!(states(&sent), [CopyState::Sent; 2], "{code}");
        assert_eq!(desk.requests().len(), 1, "{code}");
        assert_eq!(desk.waiting().await, 2);
    }
}

async fn dropped_answer(name: &str) -> (Desk, Copy) {
    let desk = Desk::new(name, &["F1"]).await;
    let copies = desk.buy(75).await;
    desk.fake().script(Behaviour::DropAnswerAfterPlacing);
    let sent = desk.send(&copies).await;
    assert_eq!(states(&sent), [CopyState::Sent]);
    assert_eq!(sent[0].order_ids, Vec::<String>::new());
    (desk, sent[0].clone())
}

#[tokio::test]
async fn no_answer_is_never_sent_again() {
    let (mut desk, sent) = dropped_answer("no_answer").await;

    desk.follow().await;
    assert_eq!(desk.copy(&sent.id).await, sent);
    desk.snapshot("F1").await;

    let copied = desk.copy(&sent.id).await;
    assert_eq!(copied.state, CopyState::Copied);
    assert_eq!(
        (copied.filled_units, copied.average_price),
        (75, Some(LIMIT))
    );
    assert_eq!(copied.order_ids.len(), 1);
    assert_eq!((desk.held("F1").await, desk.waiting().await), (75, 0));
    desk.follow_for(70).await;
    assert_eq!((desk.requests().len(), desk.told().len()), (1, 0));
}

#[tokio::test]
async fn an_order_that_never_shows_up_is_unknown_after_60_seconds() {
    let mut desk = Desk::new("never_shows", &["F1"]).await;
    let copies = desk.buy(75).await;
    // Refused for real, but it looks as if it could have been placed.
    refuse(&desk, "broker_outcome_unknown", 1);
    let sent = desk.send(&copies).await;

    desk.follow_for(59).await;
    assert_eq!(desk.copy(&sent[0].id).await.state, CopyState::Sent);
    assert_eq!(desk.told(), []);
    desk.follow_for(1).await;

    let unknown = desk.copy(&sent[0].id).await;
    assert_eq!(unknown.state, CopyState::Unknown);
    assert_eq!(desk.waiting().await, 0, "exits can go on");
    let told = [(unknown.id, AlertKind::UnknownResult)];
    assert_eq!(desk.told(), told);
    assert!(desk.reads() > 0, "the order book was read before");
    desk.follow_for(30).await;
    assert_eq!((desk.told().len(), desk.requests().len()), (0, 1));
}

/// A wrong refusal of a good token must not cost the entry or the login.
#[tokio::test]
async fn a_refused_login_is_tried_once_more_with_the_same_token() {
    let desk = Desk::new("wrong_401", &["F1"]).await;
    let copies = desk.buy(75).await;
    refuse(&desk, "unauthorized", 1);
    let start = desk.ctx.clock.now();

    let sent = desk.send(&copies).await;

    assert_eq!(states(&sent), [CopyState::Sent]);
    let requests = desk.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].authorization, requests[1].authorization);
    assert_eq!(ends(&requests), ["-e", "-e"]);
    assert_eq!((desk.ctx.clock.now() - start).num_seconds(), 3);
    assert!(desk.world.refreshes().is_empty());
}

#[tokio::test]
async fn a_login_that_is_refused_twice_is_renewed() {
    let desk = Desk::new("renewed", &["F1", "F2"]).await;
    let copies = desk.buy(75).await;
    refuse(&desk, "unauthorized", 2);

    let sent = desk.send(&copies).await;

    assert_eq!(states(&sent), [CopyState::Sent; 2]);
    let requests = desk.requests();
    assert_eq!(requests.len(), 3);
    assert_ne!(requests[1].authorization, requests[2].authorization);
    assert_eq!(desk.world.refreshes().len(), 1);
    assert_eq!(desk.fake().placed(), 2);
}

#[tokio::test]
async fn a_removed_access_ends_the_entries_and_is_passed_on() {
    let mut desk = Desk::new("removed", &["F1", "F2"]).await;
    let copies = desk.buy(75).await;
    desk.fake().disconnect(USER);

    let sent = desk.send(&copies).await;

    assert_eq!(states(&sent), [CopyState::Skipped; 2]);
    for copy in &sent {
        assert_eq!(copy.reason, Some(SkipReason::LoginNeeded));
    }
    let told = desk.told();
    assert_eq!(told.len(), 2);
    assert!(told
        .iter()
        .all(|(_, kind)| *kind == AlertKind::AccessRemoved));
    assert_eq!(desk.waiting().await, 0);
}

/// Cirrus says `unknown` for a slice, and later the broker has it after all.
#[tokio::test]
async fn an_unknown_slice_is_decided_by_the_order_book() {
    use tradinx_fake_cirrus::Settlement;
    for (name, settlement, state, units) in [
        ("settled_filled", Settlement::Filled, CopyState::Copied, 75),
        (
            "settled_rejected",
            Settlement::Rejected,
            CopyState::Rejected,
            0,
        ),
    ] {
        let desk = Desk::new(name, &["F1"]).await;
        let copies = desk.buy(75).await;
        let unsettled = OrderState::Unknown;
        desk.fake()
            .script(Behaviour::UnknownSlice { state: unsettled });
        let sent = desk.send(&copies).await;
        assert_eq!(states(&sent), [CopyState::Sent]);
        desk.snapshot("F1").await;
        assert_eq!(desk.copy(&sent[0].id).await.state, CopyState::Sent);

        desk.fake()
            .settle(&desk.orders_of("F1")[0].order_tag, settlement);
        desk.snapshot("F1").await;

        let copy = desk.copy(&sent[0].id).await;
        assert_eq!((copy.state, copy.filled_units), (state, units), "{name}");
        assert_eq!((desk.held("F1").await, desk.waiting().await), (units, 0));
    }
}

/// It is seen without an ID of the broker, and then it is gone.
#[tokio::test]
async fn an_unconfirmed_order_that_disappears_does_not_block_for_long() {
    use tradinx_fake_cirrus::Settlement;
    let mut desk = Desk::new("disappears", &["F1"]).await;
    let copies = desk.buy(75).await;
    desk.fake().script(Behaviour::UnknownSlice {
        state: OrderState::Submitted,
    });
    let sent = desk.send(&copies).await;
    desk.snapshot("F1").await;
    let tag = desk.orders_of("F1")[0].order_tag.clone();
    desk.fake().settle(&tag, Settlement::NeverPlaced);
    take_orders(&desk.ctx, &account("F1"), &[], true).await;

    desk.follow_for(60).await;

    assert_eq!(desk.copy(&sent[0].id).await.state, CopyState::Unknown);
    assert_eq!(desk.cancels(), 0, "there is nothing to cancel");
    assert_eq!((desk.told().len(), desk.waiting().await), (1, 0));
}
