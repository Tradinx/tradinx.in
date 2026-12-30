//! Entries that wait for the price of the lead.

use mongodb::bson::doc;
use rust_decimal_macros::dec;
use tradinx::run::entries::{price_entries, saved_price};
use tradinx_core::{Copy, CopyKind, CopyState, LeadOrder, OrderState, Side, SkipReason};

use crate::desk::*;

fn without_a_price() -> LeadOrder {
    LeadOrder {
        average_price: None,
        ..lead_order("1", Side::Buy, 75)
    }
}

#[tokio::test]
async fn an_entry_waits_for_the_price_of_the_lead() {
    let desk = Desk::new("late_price", &["F1"]).await;
    let copies = desk.step(&without_a_price()).await.copies;
    assert_eq!(desk.send(&copies).await, copies);
    assert_eq!(desk.requests().len(), 0);

    let step = desk.step(&lead_order("1", Side::Buy, 75)).await;
    let (order_id, price) = step.late_price.unwrap();
    let priced = price_entries(&desk.ctx, "S1", &order_id, price, TICK).await;
    let priced = priced.unwrap();

    assert_eq!(priced[0].kind, CopyKind::Entry { limit: Some(LIMIT) });
    let sent = desk.send(&priced).await;
    assert_eq!(states(&sent), [CopyState::Sent]);
    assert_eq!(desk.orders_of("F1")[0].price, LIMIT);
}

/// Cirrus takes a limit of 0 as an order at the market price.
#[tokio::test]
async fn without_a_price_limit_an_entry_does_not_wait_for_the_price() {
    let desk = Desk::new("any_price", &["F1"]).await;
    desk.change_setup(|setup| setup.followers[0].max_gap_pct = None)
        .await;
    let copies = desk.step(&without_a_price()).await.copies;
    let sent = desk.send(&copies).await;
    assert_eq!(states(&sent), [CopyState::Sent], "{:?}", sent[0].message);
    assert_eq!(desk.orders_of("F1")[0].price, PRICE);
    let body = &desk.requests()[0].body;
    assert!(body.contains(r#""order_type":"MARKET""#), "{body}");
}

/// The service stopped after the price was saved and before the entry had it.
#[tokio::test]
async fn after_a_restart_the_price_comes_from_the_book() {
    let mut desk = Desk::new("saved_price", &["F1"]).await;
    let first = desk.step(&without_a_price()).await;
    let order_id = &first.copies[0].lead_order_id;
    assert_eq!(saved_price(&desk.book().await, order_id), None);
    desk.step(&lead_order("1", Side::Buy, 75)).await;
    desk.restart();

    let price = saved_price(&desk.book().await, order_id).unwrap();
    assert_eq!(price, PRICE);
    let priced = price_entries(&desk.ctx, "S1", order_id, price, TICK).await;
    assert_eq!(
        states(&desk.send(&priced.unwrap()).await),
        [CopyState::Sent]
    );
}

#[tokio::test]
async fn an_entry_without_a_usable_price_is_skipped() {
    let desk = Desk::new("no_price", &["F1"]).await;
    let order = LeadOrder {
        side: Side::Buy,
        state: OrderState::PartiallyFilled,
        ..without_a_price()
    };
    let copies = desk.step(&order).await.copies;
    let left = price_entries(&desk.ctx, "S1", &copies[0].lead_order_id, dec!(0), TICK).await;
    assert_eq!(left, Ok(vec![]));
    let skipped = desk.copy(&copies[0].id).await;
    assert_eq!(skipped.state, CopyState::Skipped);
    assert_eq!(skipped.reason, Some(SkipReason::NoPrice));
    assert_eq!(desk.waiting().await, 0);
}

const MANY: [&str; 20] = [
    "F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15",
    "F16", "F17", "F18", "F19", "F20",
];

async fn price(desk: &Desk) -> Vec<Copy> {
    let priced = price_entries(&desk.ctx, "S1", "20270115-1", PRICE, TICK).await;
    priced.unwrap()
}

fn have_the_limit(copies: &[Copy]) -> bool {
    let limit = CopyKind::Entry { limit: Some(LIMIT) };
    let is_ready = |copy: &Copy| copy.state == CopyState::Pending && copy.kind == limit;
    copies.iter().all(is_ready)
}

/// Two calls change the same entries, so each loses some of the races.
#[tokio::test]
async fn an_entry_that_somebody_else_has_priced_does_not_hide_the_others() {
    let desk = Desk::new("priced_twice", &MANY).await;
    desk.step(&without_a_price()).await;

    let (one, two) = tokio::join!(price(&desk), price(&desk));

    for copies in [one, two, price(&desk).await] {
        assert_eq!(copies.len(), MANY.len());
        assert!(have_the_limit(&copies), "{copies:?}");
    }
}

#[tokio::test]
async fn an_entry_whose_price_cannot_be_saved_does_not_stop_the_others() {
    let desk = Desk::new("price_unsaved", &["F1", "F2", "F3"]).await;
    let copies = desk.step(&without_a_price()).await.copies;
    let refuse = |validator| doc! { "collMod": "copies", "validator": validator };
    let bad = doc! { "copy.id": { "$ne": &copies[1].id } };
    let raw = &desk.world.db.raw;
    raw.run_command(refuse(bad)).await.unwrap();

    let priced = price(&desk).await;
    assert_eq!(priced.len(), 2);
    assert!(have_the_limit(&priced));
    assert_eq!(desk.copy(&copies[1].id).await, copies[1]);

    raw.run_command(refuse(doc! {})).await.unwrap();
    assert_eq!(price(&desk).await.len(), 3, "the next call gives it too");
}

/// Two setups can follow the same lead.
#[tokio::test]
async fn only_the_entries_of_this_setup_get_a_price() {
    let desk = Desk::new("price_other_setup", &["F1"]).await;
    let copies = desk.step(&without_a_price()).await.copies;
    let other = price_entries(&desk.ctx, "S2", "20270115-1", PRICE, TICK).await;
    assert_eq!(other, Ok(vec![]));
    assert_eq!(desk.copy(&copies[0].id).await, copies[0]);
}
