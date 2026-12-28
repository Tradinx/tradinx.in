//! Entries while the service stops, and when it loses the lease.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tradinx::clock::Clock;
use tradinx::run::entries::send_entries;
use tradinx::run::Gate;
use tradinx_core::CopyState;
use tradinx_fake_cirrus::{Behaviour, Recorded};

use crate::desk::*;

#[tokio::test]
async fn nothing_begins_once_the_sends_are_closed() {
    let mut desk = Desk::new("gate_closed", &["F1"]).await;
    let copies = desk.buy(75).await;
    desk.parts.gate.close_sends();

    let left = desk.send(&copies).await;

    assert_eq!((states(&left), desk.requests().len()), (states(&copies), 0));
    assert_eq!(desk.copy(&copies[0].id).await, copies[0]);

    // The next start takes them up as they are.
    desk.parts.gate = Gate::default();
    desk.restart();
    let sent = desk.send(&left).await;
    assert_eq!(states(&sent), [CopyState::Sent]);
    assert_eq!(desk.orders_of("F1").len(), 1);
}

/// A stop between the save and the request would leave an entry of which nobody
/// knows whether it was placed.
#[tokio::test]
async fn a_request_that_has_begun_is_waited_for_with_its_answer() {
    let desk = Desk::new("gate_begun", &["F1"]).await;
    let copies = desk.buy(75).await;
    let held = tradinx_fake_cirrus::Gate::new();
    desk.fake().script(Behaviour::HoldAnswer(held.clone()));
    let (ctx, given) = (desk.ctx.clone(), copies.clone());
    let sending = tokio::spawn(async move { send_entries(&ctx, &given).await });
    held.reached().await;

    let gate = desk.parts.gate.clone();
    gate.close_sends();
    let over = tokio::spawn(async move { gate.sends_over().await });
    assert!(!over.is_finished());
    held.open();
    over.await.unwrap();

    // The answer is saved by the time that the request is over.
    let copy = desk.copy(&copies[0].id).await;
    assert_eq!((copy.state, copy.order_ids.len()), (CopyState::Sent, 1));
    sending.await.unwrap();
    assert_eq!(desk.orders_of("F1").len(), 1);
}

/// The lease is lost at the `number`th look at the clock. Gives the requests
/// that left, the state of the entry, and how often the clock was looked at
/// before a request left.
async fn lost_at(number: usize) -> (usize, CopyState, usize) {
    let mut desk = Desk::new(&format!("gate_lost_{number}"), &["F1"]).await;
    let copies = desk.buy(75).await;
    let looks = Arc::new(AtomicUsize::new(0));
    let (time, steady) = (desk.parts.clock.clone(), desk.parts.clock.clone());
    let (gate, counted) = (desk.parts.gate.clone(), looks.clone());
    let fake = desk.world.fake.clone();
    desk.parts.clock = Clock::new(
        move || {
            let is_order = |row: &Recorded| row.method == "POST" && row.path == "/v1/orders";
            let has_left = fake.requests().iter().any(is_order);
            if !has_left && counted.fetch_add(1, Ordering::SeqCst) + 1 == number {
                gate.lose();
            }
            time.now()
        },
        move || steady.steady(),
        |_| async {},
    );
    desk.restart();
    desk.send(&copies).await;
    let state = desk.copy(&copies[0].id).await.state;
    (desk.requests().len(), state, looks.load(Ordering::SeqCst))
}

/// The last look is the one right before the request, when the entry is saved
/// already. Before that it stays as it was, for the next holder.
#[tokio::test]
async fn no_request_leaves_after_the_lease_was_lost() {
    let (sent, _, looks) = lost_at(usize::MAX).await;
    assert_eq!(sent, 1);
    assert!(looks >= 3, "{looks}");
    for number in 1..=looks {
        let (sent, state, _) = lost_at(number).await;
        let wanted = match number == looks {
            true => CopyState::Sent,
            false => CopyState::Pending,
        };
        assert_eq!((sent, state), (0, wanted), "{number} of {looks}");
    }
}

#[tokio::test]
async fn nothing_is_cancelled_once_the_sends_are_closed() {
    let desk = Desk::new("gate_cancel", &["F1"]).await;
    desk.fake().script(Behaviour::RestUnfilled);
    desk.sent(75).await;
    desk.snapshot("F1").await;
    desk.parts.gate.close_sends();

    desk.follow_for(12).await;

    assert_eq!(desk.cancels(), 0);
}
