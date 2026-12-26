//! Entries that turn up after they were given up.

use tradinx::alerts::AlertKind;
use tradinx_core::{plan_exit, Copy, CopyKind, CopyState, FollowerState, LeadOrder, OrderState};
use tradinx_core::{SetupState, Side};
use tradinx_fake_cirrus::{Behaviour, Settlement};

use crate::desk::*;

fn order(number: &str, side: Side, filled: i64) -> LeadOrder {
    LeadOrder {
        key: key(SMALL),
        lot_size: 50,
        ..lead_order(number, side, filled)
    }
}

/// The lead has bought 100, and nobody knows what became of the entry.
async fn given_up(name: &str) -> (Desk, Copy, String) {
    let mut desk = Desk::new(name, &["F1"]).await;
    let copies = desk.step(&order("1", Side::Buy, 100)).await.copies;
    desk.fake().script(Behaviour::UnknownSlice {
        state: OrderState::Submitted,
    });
    desk.send(&copies).await;
    desk.follow_for(60).await;
    let copy = desk.copy(&copies[0].id).await;
    assert_eq!(copy.state, CopyState::Unknown);
    let told = [(copy.id.clone(), AlertKind::UnknownResult)];
    assert_eq!(desk.told(), told);
    let tag = desk.orders_of("F1")[0].order_tag.clone();
    (desk, copy, tag)
}

/// The exits that were saved, oldest first.
async fn exits(desk: &Desk) -> Vec<Copy> {
    let copies = desk.ctx.store.open_copies(crate::world::USER).await;
    let is_exit = |copy: &Copy| matches!(copy.kind, CopyKind::Exit { .. });
    copies.unwrap().into_iter().filter(is_exit).collect()
}

#[tokio::test]
async fn a_late_fill_is_kept_while_the_lead_still_holds() {
    let (mut desk, copy, tag) = given_up("late_kept").await;
    desk.fake().settle(&tag, Settlement::Filled);
    desk.snapshot("F1").await;
    let late = desk.copy(&copy.id).await;
    assert_eq!((late.state, late.filled_units), (CopyState::Copied, 100));
    assert_eq!(desk.held("F1").await, 100);
    assert_eq!((exits(&desk).await, desk.told()), (vec![], vec![]));
}

#[tokio::test]
async fn a_late_fill_keeps_only_what_the_lead_still_holds() {
    let (desk, copy, tag) = given_up("late_half").await;
    let closed = desk.step(&order("2", Side::Sell, 50)).await;
    assert_eq!(closed.copies, []);
    desk.fake().settle(&tag, Settlement::Filled);

    desk.snapshot("F1").await;
    desk.snapshot("F1").await;

    assert_eq!(desk.held("F1").await, 100);
    let exits = exits(&desk).await;
    assert_eq!(exits.len(), 1);
    assert_eq!(exits[0].id, format!("{}:late:100", copy.id));
    assert_eq!(exits[0].side, Side::Sell);
    let (_, units) = plan_exit(&desk.book().await, &exits[0]);
    assert_eq!(units, 50, "50 stay");
}

#[tokio::test]
async fn a_late_fill_is_closed_when_the_lead_is_out() {
    let mut desk_and = given_up("late_out").await;
    let (desk, _, tag) = (&mut desk_and.0, &desk_and.1, &desk_and.2);
    desk.step(&order("2", Side::Sell, 100)).await;
    desk.restart();
    desk.fake().settle(tag, Settlement::Filled);
    desk.snapshot("F1").await;
    let exits = exits(desk).await;
    assert_eq!(exits.len(), 1);
    let (_, units) = plan_exit(&desk.book().await, &exits[0]);
    assert_eq!(units, 100);
}

/// It fills in two parts. The first one owes less than a lot.
#[tokio::test]
async fn a_second_late_fill_gets_its_own_exit() {
    let (desk, copy, tag) = given_up("late_twice").await;
    desk.step(&order("2", Side::Sell, 50)).await;
    desk.fake().settle(&tag, Settlement::Resting);
    desk.fake().fill(&tag, 50);
    desk.snapshot("F1").await;
    let partly = desk.copy(&copy.id).await;
    assert_eq!(
        (partly.state, partly.filled_units),
        (CopyState::Unknown, 50)
    );
    assert_eq!(exits(&desk).await, []);

    desk.fake().fill(&tag, 50);
    desk.snapshot("F1").await;

    let exits = exits(&desk).await;
    assert_eq!(exits.len(), 1);
    assert_eq!(exits[0].id, format!("{}:late:100", copy.id));
    assert_eq!(plan_exit(&desk.book().await, &exits[0]).1, 50);
}

#[tokio::test]
async fn a_late_fill_of_a_follower_that_does_not_copy_is_only_told() {
    for (name, is_follower) in [("late_stopped", true), ("late_off", false)] {
        let (mut desk, copy, tag) = given_up(name).await;
        desk.change_setup(|setup| match is_follower {
            true => setup.followers[0].state = FollowerState::Stopped,
            false => setup.state = SetupState::Off,
        })
        .await;
        desk.fake().settle(&tag, Settlement::Filled);
        desk.snapshot("F1").await;
        assert_eq!(desk.held("F1").await, 100, "{name}");
        assert_eq!(exits(&desk).await, []);
        let told = [(copy.id, AlertKind::LateFillNotExited)];
        assert_eq!(desk.told(), told);
    }
}

/// It is too old to be wanted, so it must not fill any more.
#[tokio::test]
async fn an_order_that_turns_up_open_is_cancelled_at_once() {
    let (mut desk, copy, tag) = given_up("late_open").await;
    desk.restart();
    desk.fake().settle(&tag, Settlement::Resting);
    desk.snapshot("F1").await;
    desk.follow().await;
    assert_eq!(desk.cancels(), 1);
    desk.snapshot("F1").await;
    let copy = desk.copy(&copy.id).await;
    assert_eq!(copy.state, CopyState::Skipped);
    assert_eq!((desk.held("F1").await, desk.told()), (0, vec![]));
}
