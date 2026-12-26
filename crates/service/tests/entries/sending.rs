//! From copies to orders.

use rust_decimal_macros::dec;
use serde_json::Value;
use tradinx::run::entries::{price_entries, saved_price, send_entries};
use tradinx::run::ids::client_tag;
use tradinx_core::{Copy, CopyKind, CopyState, LeadOrder, OrderState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, FakeAccount, Gate, Recorded};

use crate::desk::*;
use crate::world::USER;

fn body(request: &Recorded) -> Value {
    serde_json::from_str(&request.body).unwrap()
}

#[tokio::test]
async fn one_request_carries_every_follower() {
    let desk = Desk::new("one_request", &["F1", "F2", "F3"]).await;

    let copies = desk.sent(150).await;

    let requests = desk.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(key_end(&requests[0]), "-e");
    let body = body(&requests[0]);
    let orders = body["orders"].as_array().unwrap();
    assert_eq!(orders.len(), 3);
    for (order, copy) in orders.iter().zip(&copies) {
        assert_eq!(order["accounts"], serde_json::json!([copy.follower.0]));
        assert_eq!(order["quantity"], 150);
        assert_eq!(order["order_type"], "LIMIT");
        assert_eq!(order["side"], "BUY");
        assert_eq!(order["client_tag"], client_tag(USER, &copy.id));
        assert_eq!(copy.client_tag, Some(client_tag(USER, &copy.id)));
        assert_eq!(copy.order_ids.len(), 1);
    }
    assert!(body.get("use_multiplier").is_none());
    assert!(desk
        .fake()
        .orders()
        .iter()
        .all(|order| order.price == LIMIT));
    assert_eq!(states(&copies), [CopyState::Sent; 3]);
    assert_eq!(
        copies,
        [
            desk.copy(&copies[0].id).await,
            desk.copy(&copies[1].id).await,
            desk.copy(&copies[2].id).await,
        ]
    );
}

#[tokio::test]
async fn saved_as_sent_before_the_request_leaves() {
    let desk = Desk::new("saved_first", &["F1", "F2"]).await;
    let copies = desk.buy(75).await;
    let gate = Gate::new();
    desk.fake().script(Behaviour::HoldAnswer(gate.clone()));

    let (sent, ()) = tokio::join!(send_entries(&desk.ctx, &copies), async {
        gate.reached().await;
        for copy in &copies {
            let saved = desk.copy(&copy.id).await;
            assert_eq!(saved.state, CopyState::Sent);
            assert_eq!(saved.client_tag, Some(client_tag(USER, &copy.id)));
            assert_eq!(saved.sent_at, Some(desk.ctx.clock.now()));
            assert_eq!(saved.attempt, 0);
        }
        gate.open();
    });

    assert_eq!(states(&sent), [CopyState::Sent; 2]);
}

/// A crash between the save and the request. Sending it again could double it.
#[tokio::test]
async fn an_entry_that_may_have_left_is_not_sent_after_a_restart() {
    let mut desk = Desk::new("restart", &["F1"]).await;
    let copies = desk.sent(75).await;
    desk.restart();
    let again = desk.send(&copies).await;
    assert_eq!(again, copies);
    // Also when somebody still has the copy from before.
    let old = Copy {
        state: CopyState::Pending,
        ..copies[0].clone()
    };
    assert_eq!(desk.send(&[old]).await, copies);
    assert_eq!(desk.requests().len(), 1);
}

#[tokio::test]
async fn the_same_copies_sent_twice_at_the_same_moment_are_placed_once() {
    let desk = Desk::new("sent_twice", &["F1", "F2"]).await;
    let copies = desk.buy(75).await;

    let (one, two) = tokio::join!(
        send_entries(&desk.ctx, &copies),
        send_entries(&desk.ctx, &copies)
    );

    assert_eq!(desk.fake().placed(), 2);
    assert_eq!(desk.requests().len(), 1);
    assert_eq!((one.len(), two.len()), (2, 2));
}

/// F2 holds the other side, so its entry is sent later than the one of F1.
/// Cirrus remembers the first key with the first request.
#[tokio::test]
async fn an_entry_of_the_same_fill_that_is_sent_later_has_its_own_key() {
    let desk = Desk::new("own_key", &["F1", "F2", "F3"]).await;
    let copies = desk.buy(75).await;

    desk.send(&copies[..1]).await;
    let later = desk.send(&copies[1..2]).await;
    let last = desk.send(&copies[2..]).await;

    let ends: Vec<_> = desk.requests().iter().map(key_end).collect();
    assert_eq!(ends, ["-e", "-e2", "-e3"]);
    assert_eq!((later[0].attempt, last[0].attempt), (2, 3));
    assert_eq!(desk.fake().placed(), 3);
}

#[tokio::test]
async fn two_groups_of_one_fill_at_the_same_moment_never_share_a_key() {
    let desk = Desk::new("two_groups", &["F1", "F2"]).await;
    let copies = desk.buy(75).await;

    let (one, two) = tokio::join!(
        send_entries(&desk.ctx, &copies[..1]),
        send_entries(&desk.ctx, &copies[1..])
    );

    assert_eq!(desk.fake().placed(), 2);
    let sent = [one, two].concat();
    assert!(
        sent.iter().all(|copy| copy.order_ids.len() == 1),
        "{sent:?}"
    );
}

#[tokio::test]
async fn two_fills_are_two_requests() {
    let desk = Desk::new("two_fills", &["F1"]).await;
    let first = desk.buy(75).await;
    let second = desk.lead("2", Side::Buy, 150).await;

    let sent = desk.send(&[first, second].concat()).await;

    let units: Vec<_> = sent.iter().map(|copy| copy.units).collect();
    assert_eq!(units, [75, 150]);
    let requests = desk.requests();
    assert_eq!(requests.len(), 2);
    assert_ne!(requests[0].idempotency_key, requests[1].idempotency_key);
}

/// The user's own factor at Cirrus has nothing to do with the size here.
#[tokio::test]
async fn units_are_not_scaled_by_the_multiplier_of_the_account() {
    let desk = Desk::new("multiplier", &["F1"]).await;
    let doubled = FakeAccount {
        multiplier: dec!(2),
        ..FakeAccount::ready("F1")
    };
    desk.fake().add_account(USER, doubled);

    desk.sent(75).await;
    desk.snapshot("F1").await;

    assert_eq!(desk.orders_of("F1")[0].quantity, 75);
    assert_eq!(desk.held("F1").await, 75);
}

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
    let priced = price_entries(&desk.ctx, &order_id, price, TICK).await;
    let priced = priced.unwrap();

    assert_eq!(priced[0].kind, CopyKind::Entry { limit: Some(LIMIT) });
    let sent = desk.send(&priced).await;
    assert_eq!(states(&sent), [CopyState::Sent]);
    assert_eq!(desk.orders_of("F1")[0].price, LIMIT);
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
    let priced = price_entries(&desk.ctx, order_id, price, TICK).await;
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
    let left = price_entries(&desk.ctx, &copies[0].lead_order_id, dec!(0), TICK).await;
    assert_eq!(left, Ok(vec![]));
    let skipped = desk.copy(&copies[0].id).await;
    assert_eq!(skipped.state, CopyState::Skipped);
    assert_eq!(skipped.reason, Some(SkipReason::NoPrice));
    assert_eq!(desk.waiting().await, 0);
}
