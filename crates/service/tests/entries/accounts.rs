//! Each account is followed on its own, so a slow one holds up nobody else.

use std::time::Duration;

use tokio::time::timeout;
use tradinx::alerts::AlertKind;
use tradinx::run::entries::follow_entries;
use tradinx_core::CopyState;
use tradinx_fake_cirrus::{Behaviour, FakeInstrument, Gate};

use crate::desk::*;

/// Far longer than it takes when nothing is held.
const LONGEST_WAIT: Duration = Duration::from_secs(10);
/// Longer than a call takes that waits for nobody.
const SHORT_WAIT: Duration = Duration::from_secs(2);

#[tokio::test]
async fn a_held_read_of_one_account_does_not_delay_another() {
    let desk = Desk::new("held_read", &["F1", "F2"]).await;
    let sent = desk.sent(75).await;
    let gate = Gate::new();
    desk.fake().script(Behaviour::HoldRead(gate.clone()));
    let (f1, f2) = (account("F1"), account("F2"));
    let held = follow_entries(&desk.ctx, &f1, false);
    tokio::join!(held, async {
        gate.reached().await;
        let free = follow_entries(&desk.ctx, &f2, false);
        let done = timeout(LONGEST_WAIT, free).await;
        assert_eq!(desk.copy(&sent[1].id).await.state, CopyState::Copied);
        assert_eq!(desk.copy(&sent[0].id).await.state, CopyState::Sent);
        gate.open();
        done.expect("F2 does not wait for F1");
    });
    assert_eq!(desk.copy(&sent[0].id).await.state, CopyState::Copied);
    assert_eq!(desk.reads(), 2, "only its own order book");
}

#[tokio::test]
async fn a_held_cancel_of_one_account_does_not_delay_another() {
    let desk = Desk::new("held_cancel", &["F1", "F2"]).await;
    desk.fake().script(Behaviour::RestUnfilled);
    desk.sent(75).await;
    for name in ["F1", "F2"] {
        desk.snapshot(name).await;
    }
    desk.pass(10).await;
    let gate = Gate::new();
    desk.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let (f1, f2) = (account("F1"), account("F2"));

    tokio::join!(follow_entries(&desk.ctx, &f1, true), async {
        gate.reached().await;
        let free = follow_entries(&desk.ctx, &f2, true);
        let done = timeout(LONGEST_WAIT, free).await;
        gate.open();
        done.expect("F2 does not wait for F1");
    });

    assert_eq!(desk.cancels(), 2);
}

#[tokio::test]
async fn a_call_for_one_account_leaves_the_others_alone() {
    let desk = Desk::new("one_account", &["F1", "F2"]).await;
    desk.fake().script(Behaviour::RestUnfilled);
    let sent = desk.sent(75).await;
    for name in ["F1", "F2"] {
        desk.snapshot(name).await;
    }
    desk.pass(10).await;

    follow_entries(&desk.ctx, &account("F1"), false).await;

    assert_eq!((desk.reads(), desk.cancels()), (3, 1));
    assert_eq!(desk.copy(&sent[1].id).await, sent[1]);
}

/// The exchange takes at most 75 units at once, so there are two orders.
#[tokio::test]
async fn the_cancels_of_one_account_do_not_wait_for_each_other() {
    let desk = Desk::new("held_slice", &["F1"]).await;
    desk.fake().add_instrument(FakeInstrument {
        freeze_qty: Some(75),
        ..FakeInstrument::new(INSTRUMENT, LOT, PRICE)
    });
    desk.fake().script(Behaviour::RestUnfilled);
    desk.sent(150).await;
    desk.snapshot("F1").await;
    desk.pass(10).await;
    let (first, second) = (Gate::new(), Gate::new());
    for gate in [&first, &second] {
        desk.fake().script(Behaviour::HoldAnswer(gate.clone()));
    }
    let f1 = account("F1");
    tokio::join!(follow_entries(&desk.ctx, &f1, true), async {
        first.reached().await;
        let both = timeout(LONGEST_WAIT, second.reached()).await;
        first.open();
        second.open();
        both.expect("the second cancel does not wait for the first");
    });
}

async fn follow_twice_at_once(desk: &Desk, is_feed_ready: bool) {
    desk.renew_lease().await;
    let f1 = account("F1");
    tokio::join!(
        follow_entries(&desk.ctx, &f1, is_feed_ready),
        follow_entries(&desk.ctx, &f1, is_feed_ready)
    );
}

#[tokio::test]
async fn two_calls_for_one_account_at_once_cancel_and_count_once() {
    let desk = Desk::new("twice_cancel", &["F1"]).await;
    desk.fake().script(Behaviour::RestUnfilled);
    let sent = desk.sent(150).await.remove(0);
    let tag = desk.orders_of("F1")[0].order_tag.clone();
    desk.fake().fill(&tag, 75);
    follow_twice_at_once(&desk, false).await;
    assert_eq!((desk.reads(), desk.held("F1").await), (1, 75));
    desk.pass(10).await;

    follow_twice_at_once(&desk, false).await;
    assert_eq!(desk.cancels(), 1);
    desk.pass(3).await;
    follow_twice_at_once(&desk, false).await;

    let copy = desk.copy(&sent.id).await;
    let end = (copy.state, copy.filled_units);
    assert_eq!(end, (CopyState::PartlyCopied, 75));
    assert_eq!((desk.held("F1").await, desk.waiting().await), (75, 0));
}

#[tokio::test]
async fn two_calls_for_one_account_at_once_give_up_and_tell_once() {
    let mut desk = Desk::new("twice_give_up", &["F1"]).await;
    let code = "broker_outcome_unknown";
    desk.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    let sent = desk.sent(75).await.remove(0);
    desk.pass(60).await;

    follow_twice_at_once(&desk, true).await;

    assert_eq!(desk.copy(&sent.id).await.state, CopyState::Unknown);
    let told = [(sent.id, AlertKind::UnknownResult)];
    assert_eq!(desk.told(), told);
}

/// The order book is slow, and the entry is looked at every second.
#[tokio::test]
async fn an_account_never_has_two_reads_running() {
    for (name, is_feed_ready) in [("one_read_ready", true), ("one_read_lost", false)] {
        let mut desk = Desk::new(name, &["F1"]).await;
        let code = "broker_outcome_unknown";
        desk.fake()
            .script(Behaviour::RefuseTimes { code, times: 1 });
        let sent = desk.sent(75).await.remove(0);
        desk.pass(60).await;
        let gates: [Gate; 5] = Default::default();
        for gate in &gates {
            desk.fake().script(Behaviour::HoldRead(gate.clone()));
        }
        let f1 = account("F1");

        let first = follow_entries(&desk.ctx, &f1, is_feed_ready);
        let reads = tokio::join!(first, async {
            gates[0].reached().await;
            let mut done = true;
            for _ in 0..4 {
                desk.pass(5).await;
                let next = follow_entries(&desk.ctx, &f1, is_feed_ready);
                done &= timeout(SHORT_WAIT, next).await.is_ok();
            }
            let state = desk.copy(&sent.id).await.state;
            gates.iter().for_each(Gate::open);
            (done, desk.reads(), state)
        });

        // Nobody gives it up before the read is over, and then the first call does.
        assert_eq!(reads.1, (true, 1, CopyState::Sent), "{name}");
        assert_eq!(desk.copy(&sent.id).await.state, CopyState::Unknown);
        assert_eq!((desk.reads(), desk.told().len()), (1, 1), "{name}");
    }
}

#[tokio::test]
async fn two_lost_entries_of_one_account_share_the_last_read() {
    let desk = Desk::new("shared_read", &["F1"]).await;
    let code = "broker_outcome_unknown";
    desk.fake()
        .script(Behaviour::RefuseTimes { code, times: 2 });
    let first = desk.buy(75).await;
    let second = desk.lead("2", tradinx_core::Side::Buy, 75).await;
    let sent = desk.send(&[first, second].concat()).await;

    desk.follow_for(62).await;

    for copy in &sent {
        assert_eq!(desk.copy(&copy.id).await.state, CopyState::Unknown);
    }
    assert_eq!(desk.reads(), 1);
}
