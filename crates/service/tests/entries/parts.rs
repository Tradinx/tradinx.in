//! Entries that are more than one order.

use rust_decimal_macros::dec;
use tradinx::alerts::AlertKind;
use tradinx::run::entries::take_orders;
use tradinx_core::CopyState;
use tradinx_fake_cirrus::{Behaviour, FakeInstrument};

use crate::desk::*;

/// The exchange takes at most 75 units at once.
async fn in_slices(name: &str) -> Desk {
    let desk = Desk::new(name, &["F1"]).await;
    desk.fake().add_instrument(FakeInstrument {
        freeze_qty: Some(75),
        ..FakeInstrument::new(INSTRUMENT, LOT, PRICE)
    });
    desk
}

#[tokio::test]
async fn a_split_order_is_added_up() {
    let desk = in_slices("slices").await;
    let sent = desk.sent(150).await;
    assert_eq!(sent[0].order_ids.len(), 2);
    let rows = desk.rows("F1").await;
    assert_eq!(rows.len(), 2);

    desk.update("F1", rows[0].clone()).await;
    let half = desk.copy(&sent[0].id).await;
    assert_eq!((half.state, half.filled_units), (CopyState::Sent, 75));
    desk.update("F1", rows[1].clone()).await;

    let copy = desk.copy(&sent[0].id).await;
    assert_eq!((copy.state, copy.filled_units), (CopyState::Copied, 150));
    assert_eq!(copy.average_price, Some(LIMIT));
    assert_eq!((desk.held("F1").await, desk.waiting().await), (150, 0));
}

/// The first slice looks open again, but it is not.
#[tokio::test]
async fn an_old_state_of_one_slice_does_not_keep_the_entry_open() {
    let desk = in_slices("old_slice").await;
    let sent = desk.sent(150).await;
    let rows = desk.rows("F1").await;
    let old = tradinx_cirrus::OrderData {
        state: tradinx_core::OrderState::Open,
        filled_qty: 0,
        average_price: None,
        ..rows[0].clone()
    };
    for row in [rows[0].clone(), old, rows[1].clone()] {
        desk.update("F1", row).await;
    }
    assert_eq!(desk.copy(&sent[0].id).await.state, CopyState::Copied);
    assert_eq!((desk.held("F1").await, desk.waiting().await), (150, 0));
}

/// The refused slice is in no order book, and the entry ends all the same.
#[tokio::test]
async fn a_refused_slice_does_not_keep_the_entry_open() {
    let desk = in_slices("refused_slice").await;
    let reason = "rate_limited";
    desk.fake().script(Behaviour::RefuseSlice { reason });
    let sent = desk.sent(150).await;
    assert_eq!(sent[0].state, CopyState::Sent);
    assert_eq!(sent[0].refused.len(), 1);

    desk.snapshot("F1").await;

    let copy = desk.copy(&sent[0].id).await;
    assert_eq!(
        (copy.state, copy.filled_units),
        (CopyState::PartlyCopied, 75)
    );
    assert!(copy.message.is_some(), "the text of the refusal");
    assert_eq!((desk.held("F1").await, desk.waiting().await), (75, 0));
}

/// The refused slice is kept, so a restart changes nothing.
#[tokio::test]
async fn a_refused_slice_is_remembered_after_a_restart() {
    let mut desk = in_slices("refused_restart").await;
    let reason = "rate_limited";
    desk.fake().script(Behaviour::RefuseSlice { reason });
    let sent = desk.sent(150).await;
    desk.restart();
    desk.snapshot("F1").await;
    let state = desk.copy(&sent[0].id).await.state;
    assert_eq!(state, CopyState::PartlyCopied);
}

/// Cirrus never says what became of the second slice.
#[tokio::test]
async fn units_that_never_add_up_are_given_up_after_60_seconds() {
    let mut desk = in_slices("missing_units").await;
    let sent = desk.sent(150).await;
    let row = desk.rows("F1").await.remove(0);
    take_orders(&desk.ctx, &account("F1"), &[row], true).await;
    let other = desk.orders_of("F1");
    assert_eq!(other.len(), 2);
    // The broker's own book has lost it too.
    let logged_out = tradinx_fake_cirrus::FakeAccount {
        status: "login_required",
        ..tradinx_fake_cirrus::FakeAccount::ready("F1")
    };
    desk.fake().add_account(crate::world::USER, logged_out);

    desk.follow_for(59).await;
    assert_eq!(desk.copy(&sent[0].id).await.state, CopyState::Sent);
    desk.follow_for(1).await;

    let copy = desk.copy(&sent[0].id).await;
    assert_eq!((copy.state, copy.filled_units), (CopyState::Unknown, 75));
    assert_eq!((desk.held("F1").await, desk.waiting().await), (75, 0));
    let told = [(copy.id, AlertKind::UnknownResult)];
    assert_eq!(desk.told(), told);
}

/// An order of 840 becomes 500 and 340 at the broker, in every order in which
/// the feed can tell it.
#[tokio::test]
async fn an_order_that_the_broker_splits_is_added_up() {
    for (name, order) in [
        ("split_first_first", [0, 1]),
        ("split_second_first", [1, 0]),
    ] {
        let desk = Desk::new(name, &["F1"]).await;
        desk.fake().script(Behaviour::RestUnfilled);
        desk.change_setup(|setup| setup.followers[0].max_lots = Some(100))
            .await;
        let sent = desk.sent(825).await;
        desk.snapshot("F1").await;
        let tag = desk.orders_of("F1")[0].order_tag.clone();
        let second = desk.fake().split(&tag, 525);
        for (tag, units) in [(&tag, 525), (&second, 300)] {
            desk.fake().fill(tag, units);
        }
        let rows = desk.rows("F1").await;
        let part = |tag: &str| {
            rows.iter()
                .find(|row| row.order_tag == tag)
                .unwrap()
                .clone()
        };
        let parts = [part(&tag), part(&second)];

        desk.update("F1", parts[order[0]].clone()).await;
        let between = desk.copy(&sent[0].id).await;
        assert_eq!(between.state, CopyState::Sent, "{name}");
        assert_eq!(between.filled_units, parts[order[0]].quantity);
        desk.update("F1", parts[order[1]].clone()).await;

        let copy = desk.copy(&sent[0].id).await;
        assert_eq!((copy.state, copy.filled_units), (CopyState::Copied, 825));
        assert_eq!((desk.held("F1").await, desk.waiting().await), (825, 0));
    }
}

/// The whole order has filled 400, and then it shows up in parts that fill less
/// at first.
#[tokio::test]
async fn a_split_never_takes_back_what_has_filled() {
    let desk = Desk::new("split_partly", &["F1"]).await;
    desk.change_setup(|setup| setup.followers[0].max_lots = Some(100))
        .await;
    desk.fake().script(Behaviour::RestUnfilled);
    let sent = desk.sent(825).await;
    let tag = desk.orders_of("F1")[0].order_tag.clone();
    let whole = desk.rows("F1").await.remove(0);
    let half = tradinx_cirrus::OrderData {
        filled_qty: 400,
        average_price: Some(dec!(100)),
        ..whole
    };
    desk.update("F1", half).await;
    assert_eq!(desk.held("F1").await, 400);

    desk.fake().split(&tag, 525);
    desk.fake().fill(&tag, 100);
    desk.snapshot("F1").await;

    assert_eq!(desk.copy(&sent[0].id).await.filled_units, 400);
    assert_eq!(desk.held("F1").await, 400);
}

/// The cancel names the parts, since the placed order is gone.
#[tokio::test]
async fn both_parts_of_a_split_order_are_cancelled() {
    let desk = Desk::new("cancel_parts", &["F1"]).await;
    desk.fake().script(Behaviour::RestUnfilled);
    let sent = desk.sent(150).await;
    desk.snapshot("F1").await;
    let tag = desk.orders_of("F1")[0].order_tag.clone();
    desk.fake().split(&tag, 75);
    desk.snapshot("F1").await;

    desk.follow_for(10).await;
    desk.snapshot("F1").await;

    assert_eq!(desk.cancels(), 2);
    let copy = desk.copy(&sent[0].id).await;
    assert_eq!(copy.state, CopyState::Skipped);
    assert_eq!(desk.waiting().await, 0);
}
