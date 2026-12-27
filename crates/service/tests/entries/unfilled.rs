//! Entries that do not fill, and how they end.

use tradinx::alerts::AlertKind;
use tradinx::run::entries::settle_entry;
use tradinx_core::{CopyState, FollowerState, Side, SkipReason};
use tradinx_fake_cirrus::Behaviour;

use crate::desk::*;
use crate::world::USER;

/// An entry that rests at the broker, and the tag of its order.
async fn resting(name: &str, units: i64) -> (Desk, tradinx_core::Copy, String) {
    let desk = Desk::new(name, &["F1"]).await;
    desk.fake().script(Behaviour::RestUnfilled);
    let sent = desk.sent(units).await.remove(0);
    assert_eq!(sent.state, CopyState::Sent);
    desk.snapshot("F1").await;
    let tag = desk.orders_of("F1")[0].order_tag.clone();
    (desk, sent, tag)
}

#[tokio::test]
async fn unfilled_after_10_seconds_is_cancelled() {
    let (mut desk, sent, _) = resting("unfilled", 75).await;

    desk.follow_for(9).await;
    assert_eq!(desk.cancels(), 0);
    desk.follow_for(1).await;
    assert_eq!(desk.cancels(), 1);
    desk.snapshot("F1").await;

    let copy = desk.copy(&sent.id).await;
    assert_eq!(copy.state, CopyState::Skipped);
    assert_eq!(copy.reason, Some(SkipReason::PriceMoved));
    assert_eq!(copy.message.as_deref(), Some("Price moved"));
    assert_eq!((desk.held("F1").await, desk.waiting().await), (0, 0));
    desk.follow_for(20).await;
    assert_eq!((desk.cancels(), desk.told().len()), (1, 0));
}

/// Otherwise a crash between the two would leave nobody to say it.
#[tokio::test]
async fn a_lost_entry_is_given_up_together_with_its_alert() {
    let mut desk = Desk::new("lost_with_alert", &["F1"]).await;
    let state = tradinx_core::OrderState::Submitted;
    desk.fake().script(Behaviour::UnknownSlice { state });
    let sent = desk.sent(75).await.remove(0);
    let db = &desk.world.db;
    db.refuse_inserts("alerts", true).await;
    desk.follow_for(61).await;
    assert_eq!(desk.copy(&sent.id).await.state, CopyState::Sent);

    desk.world.db.refuse_inserts("alerts", false).await;
    desk.follow_for(5).await;

    assert_eq!(desk.copy(&sent.id).await.state, CopyState::Unknown);
    assert_eq!(desk.waiting().await, 0);
    let open = desk.ctx.store.open_alerts(USER).await.unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(desk.told(), [(sent.id, AlertKind::UnknownResult)]);
}

#[tokio::test]
async fn an_entry_that_filled_in_part_is_partly_copied() {
    let (desk, sent, tag) = resting("unfilled_part", 150).await;
    desk.fake().fill(&tag, 75);
    desk.follow_for(10).await;
    desk.snapshot("F1").await;
    let copy = desk.copy(&sent.id).await;
    assert_eq!(
        (copy.state, copy.filled_units),
        (CopyState::PartlyCopied, 75)
    );
    assert_eq!((desk.held("F1").await, desk.waiting().await), (75, 0));
}

/// The cancel is on its way while the broker fills another part.
#[tokio::test]
async fn a_cancel_that_crosses_with_a_fill_keeps_the_fill() {
    let (desk, sent, tag) = resting("crossing", 150).await;
    desk.fake().fill(&tag, 25);
    desk.snapshot("F1").await;
    let before = desk.rows("F1").await.remove(0);
    desk.fake().fill(&tag, 50);
    // The feed has not said so yet.
    desk.follow_for(10).await;
    assert_eq!(desk.cancels(), 1);
    assert_eq!(desk.copy(&sent.id).await.state, CopyState::Sent);

    desk.snapshot("F1").await;
    desk.update("F1", before).await;

    let copy = desk.copy(&sent.id).await;
    assert_eq!(
        (copy.state, copy.filled_units),
        (CopyState::PartlyCopied, 75)
    );
    assert_eq!((desk.held("F1").await, desk.waiting().await), (75, 0));
}

/// The broker forgets in its last word what has filled.
#[tokio::test]
async fn a_cancelled_entry_ends_with_what_was_counted() {
    let (desk, sent, tag) = resting("forgotten_fill", 150).await;
    desk.fake().fill(&tag, 75);
    let partly = desk.rows("F1").await.remove(0);
    let later = partly.broker_updated_at.unwrap() + chrono::TimeDelta::seconds(1);
    let cancelled = tradinx_cirrus::OrderData {
        state: tradinx_core::OrderState::Cancelled,
        filled_qty: 0,
        average_price: None,
        broker_updated_at: Some(later),
        ..partly.clone()
    };
    // The feed can say the older one again.
    for row in [partly.clone(), cancelled, partly] {
        desk.update("F1", row).await;
    }
    let copy = desk.copy(&sent.id).await;
    assert_eq!(
        (copy.state, copy.filled_units),
        (CopyState::PartlyCopied, 75)
    );
    assert_eq!((desk.held("F1").await, desk.waiting().await), (75, 0));
}

/// It filled just before the cancel arrived, and the feed is slow.
#[tokio::test]
async fn a_cancel_that_is_not_possible_reads_the_order_again() {
    let (desk, sent, tag) = resting("not_open", 75).await;
    desk.fake().fill(&tag, 75);
    desk.follow_for(10).await;
    assert_eq!((desk.cancels(), desk.reads()), (1, 2));
    assert_eq!(desk.copy(&sent.id).await.state, CopyState::Copied);
    assert_eq!(desk.held("F1").await, 75);
}

#[tokio::test]
async fn a_cancel_without_an_answer_reads_the_order_again() {
    for (name, behaviour) in [
        ("cancel_unknown", Behaviour::UnknownCancel { done: true }),
        ("cancel_dropped", Behaviour::DropAnswerAfterPlacing),
    ] {
        let (desk, sent, _) = resting(name, 75).await;
        desk.fake().script(behaviour);
        desk.follow_for(10).await;
        assert_eq!(desk.cancels(), 1, "{name}");
        let copy = desk.copy(&sent.id).await;
        assert_eq!(copy.state, CopyState::Skipped, "{name}");
        assert_eq!(desk.waiting().await, 0);
    }
}

#[tokio::test]
async fn an_entry_that_cannot_be_cancelled_stays_and_is_told_once() {
    let (mut desk, sent, tag) = resting("cannot_cancel", 75).await;
    for _ in 0..20 {
        let reason = "rate_limited";
        desk.fake().script(Behaviour::RefuseCancel { reason });
    }
    desk.follow_for(16).await;
    assert_eq!(desk.cancels(), 3);
    assert_eq!(desk.told(), []);
    desk.follow_for(4).await;
    let told = [(sent.id.clone(), AlertKind::StillOpen)];
    assert_eq!(desk.told(), told);
    let saved = desk.ctx.store.open_alerts(USER).await.unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].alert.kind, AlertKind::StillOpen);
    assert!(saved[0].alert.text.contains("75 units of I1 in account F1"));

    desk.follow_for(60).await;

    let copy = desk.copy(&sent.id).await;
    assert_eq!(copy.state, CopyState::Sent, "it can still fill");
    assert_eq!((desk.waiting().await, desk.told().len()), (1, 0));
    assert!((5..=7).contains(&desk.cancels()), "{}", desk.cancels());

    // It fills after all, and the alert ends with it.
    desk.fake().fill(&tag, 75);
    desk.snapshot("F1").await;
    let saved = desk.ctx.store.open_alerts(USER).await.unwrap();
    assert_eq!(saved, []);
}

/// The user stops the follower while its order is on the way.
#[tokio::test]
async fn an_entry_of_a_stopped_follower_is_cancelled_at_once() {
    let (desk, sent, _) = resting("stopped_on_the_way", 75).await;
    desk.change_setup(|setup| setup.followers[0].state = FollowerState::Stopped)
        .await;
    desk.follow().await;
    assert_eq!(desk.cancels(), 1);
    desk.snapshot("F1").await;
    let copy = desk.copy(&sent.id).await;
    assert_eq!(copy.state, CopyState::Skipped);
    assert_eq!(copy.reason, Some(SkipReason::FollowerStopped));
    assert_eq!(desk.waiting().await, 0);
}

/// Whoever gave it up did not wait for it to be 10 seconds old.
#[tokio::test]
async fn an_open_entry_that_was_given_up_is_cancelled_at_once() {
    let (desk, sent, _) = resting("given_up_early", 75).await;
    let unknown = tradinx_core::Copy {
        state: CopyState::Unknown,
        ..sent.clone()
    };
    let (store, user) = (&desk.ctx.store, crate::world::USER);
    let saved = store.save_copy(&desk.lease, user, &sent, &unknown, None);
    saved.await.unwrap();
    desk.follow().await;
    assert_eq!(desk.cancels(), 1);
}

/// Before the answer is there.
#[tokio::test]
async fn an_entry_that_is_stopped_during_its_request_is_followed_to_its_end() {
    let desk = Desk::new("stopped_in_request", &["F1"]).await;
    let copies = desk.buy(75).await;
    let gate = tradinx_fake_cirrus::Gate::new();
    desk.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let (sent, ()) = tokio::join!(desk.send(&copies), async {
        gate.reached().await;
        desk.change_setup(|setup| setup.followers[0].state = FollowerState::Stopped)
            .await;
        gate.open();
    });
    desk.snapshot("F1").await;
    let copy = desk.copy(&sent[0].id).await;
    assert_eq!((copy.state, copy.filled_units), (CopyState::Copied, 75));
    assert_eq!((desk.held("F1").await, desk.waiting().await), (75, 0));
}

#[tokio::test]
async fn a_settled_entry_is_cancelled_and_counted() {
    let (desk, _, tag) = resting("settled", 150).await;
    desk.fake().fill(&tag, 75);
    let copy = settle_entry(&desk.ctx, &desk.waiting_id().await).await;
    let copy = copy.unwrap();
    assert_eq!(
        (copy.state, copy.filled_units),
        (CopyState::PartlyCopied, 75)
    );
    assert_eq!((desk.held("F1").await, desk.waiting().await), (75, 0));
    // Again, and nothing happens.
    let (cancels, reads) = (desk.cancels(), desk.reads());
    assert_eq!(settle_entry(&desk.ctx, &copy.id).await, Ok(copy));
    assert_eq!((desk.cancels(), desk.reads()), (cancels, reads));
}

#[tokio::test]
async fn an_entry_that_cannot_be_settled_is_still_sent() {
    let (desk, sent, _) = resting("not_settled", 75).await;
    for _ in 0..9 {
        let reason = "rate_limited";
        desk.fake().script(Behaviour::RefuseCancel { reason });
    }
    let copy = settle_entry(&desk.ctx, &sent.id).await.unwrap();
    assert_eq!(copy.state, CopyState::Sent);
    assert_eq!(desk.waiting().await, 1);
}

#[tokio::test]
async fn an_entry_that_was_never_sent_is_settled_without_a_request() {
    let desk = Desk::new("settle_pending", &["F1"]).await;
    let copies = desk.lead("1", Side::Buy, 75).await;
    let copy = settle_entry(&desk.ctx, &copies[0].id).await.unwrap();
    assert_eq!(copy.state, CopyState::Skipped);
    assert_eq!(desk.waiting().await, 0);
    // Whoever still wants to send it cannot.
    assert_eq!(desk.send(&copies).await, [copy]);
    assert_eq!((desk.requests().len(), desk.cancels()), (0, 0));
}

/// It fills just before it would be given up, and nobody has counted that yet.
#[tokio::test]
async fn an_entry_that_is_known_to_have_filled_is_not_given_up() {
    let (mut desk, sent, tag) = resting("known_filled", 75).await;
    desk.pass(61).await;
    desk.fake().fill(&tag, 75);
    desk.make_known("F1");

    desk.follow().await;

    let copy = desk.copy(&sent.id).await;
    assert_eq!((copy.state, copy.filled_units), (CopyState::Copied, 75));
    assert_eq!((desk.held("F1").await, desk.told()), (75, vec![]));
}
