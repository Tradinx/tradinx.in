//! The rules of the fake, which later tests rely on.

mod common;

use std::time::Duration;

use common::*;
use rust_decimal_macros::dec;
use tradinx_cirrus::{CirrusError, SliceStatus};
use tradinx_core::{OrderState, Product, Side};
use tradinx_fake_cirrus::{Behaviour, FakeCirrus, FakeInstrument};

fn held(fake: &FakeCirrus, account: &str) -> i64 {
    fake.position(account, INSTRUMENT, Product::Mis)
}

#[tokio::test]
async fn the_same_key_and_body_replay_the_first_answer() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    let order = [entry("F1", 75, dec!(103.35))];

    let first = cirrus.place(&token(), "key", &order).await.unwrap();
    let second = cirrus.place(&token(), "key", &order).await.unwrap();

    assert_eq!(first, second);
    assert_eq!(fake.placed(), 1);
    assert_eq!(held(&fake, "F1"), 75);
}

#[tokio::test]
async fn another_body_under_the_same_key_is_refused() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    cirrus
        .place(&token(), "key", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap();

    let error = cirrus
        .place(&token(), "key", &[entry("F1", 150, dec!(103.35))])
        .await
        .unwrap_err();

    assert_eq!(refused(error), (422, "idempotency_key_reused".into()));
    assert_eq!(fake.placed(), 1);
}

#[tokio::test]
async fn a_key_still_running_is_refused_and_can_be_retried() {
    let fake = fake().await;
    fake.script(Behaviour::SlowAnswer(Duration::from_millis(500)));
    let order = [entry("F1", 75, dec!(103.35))];
    let impatient = client_with_total(fake.url(), Duration::from_millis(100));
    impatient.place(&token(), "key", &order).await.unwrap_err();

    let running = client(fake.url())
        .place(&token(), "key", &order)
        .await
        .unwrap_err();

    assert!(running.is_retryable());
    assert_eq!(refused(running), (409, "request_in_progress".into()));
    tokio::time::sleep(Duration::from_millis(600)).await;
    let done = client(fake.url()).place(&token(), "key", &order).await;
    assert_eq!(done.unwrap()[0].status, SliceStatus::Accepted);
    assert_eq!(fake.placed(), 1);
}

#[tokio::test]
async fn a_dropped_answer_leaves_the_order_placed_once() {
    let fake = fake().await;
    fake.script(Behaviour::DropAnswerAfterPlacing);
    let cirrus = client(fake.url());
    let order = [entry("F1", 75, dec!(103.35))];

    let error = cirrus.place(&token(), "key", &order).await.unwrap_err();

    assert!(matches!(error, CirrusError::NoAnswer(_)), "{error:?}");
    assert_eq!(fake.placed(), 1);
    assert_eq!(fake.requests().len(), 1);
    cirrus.place(&token(), "key", &order).await.unwrap();
    assert_eq!(fake.placed(), 1);
}

#[tokio::test]
async fn a_forgotten_key_places_again() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    let order = [entry("F1", 75, dec!(103.35))];
    cirrus.place(&token(), "key", &order).await.unwrap();

    fake.forget_keys();
    cirrus.place(&token(), "key", &order).await.unwrap();

    assert_eq!(fake.placed(), 2);
}

#[tokio::test]
async fn an_exit_never_takes_more_than_is_open() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    fake.lead_fill("F1", INSTRUMENT, Product::Mis, Side::Sell, 150, dec!(100));

    let result = cirrus
        .exit(&token(), "key", &exit("F1", 750))
        .await
        .unwrap();
    let again = cirrus
        .exit(&token(), "key-2", &exit("F1", 75))
        .await
        .unwrap_err();

    assert_eq!((result.net_qty, result.exit_qty), (-150, 150));
    assert_eq!(held(&fake, "F1"), 0);
    assert_eq!(refused(again), (409, "already_flat".into()));
}

#[tokio::test]
async fn working_exits_are_left_out() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    fake.lead_fill("F1", INSTRUMENT, Product::Mis, Side::Buy, 150, dec!(100));
    fake.script(Behaviour::RestUnfilled);
    cirrus.exit(&token(), "one", &exit("F1", 75)).await.unwrap();

    fake.script(Behaviour::RestUnfilled);
    let second = cirrus
        .exit(&token(), "two", &exit("F1", 150))
        .await
        .unwrap();
    let third = cirrus
        .exit(&token(), "three", &exit("F1", 75))
        .await
        .unwrap_err();

    assert_eq!((second.working_exit_qty, second.exit_qty), (75, 75));
    assert_eq!(refused(third), (422, "exit_already_working".into()));
    assert_eq!(held(&fake, "F1"), 150);
}

#[tokio::test]
async fn an_exit_must_be_whole_lots() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    fake.lead_fill("F1", INSTRUMENT, Product::Mis, Side::Buy, 100, dec!(100));

    let asked = cirrus
        .exit(&token(), "one", &exit("F1", 10))
        .await
        .unwrap_err();
    let left = cirrus
        .exit(&token(), "two", &exit("F1", 150))
        .await
        .unwrap_err();

    assert_eq!(refused(asked), (422, "invalid_request".into()));
    assert_eq!(refused(left), (422, "partial_lot_position".into()));
}

#[tokio::test]
async fn part_of_an_order_can_fill() {
    let fake = fake().await;
    fake.script(Behaviour::FillPart(75));

    client(fake.url())
        .place(&token(), "key", &[entry("F1", 225, dec!(103.35))])
        .await
        .unwrap();

    let order = &fake.orders()[0];
    assert_eq!(order.state, OrderState::PartiallyFilled);
    assert_eq!((order.quantity, order.filled), (225, 75));
    assert_eq!(held(&fake, "F1"), 75);
}

#[tokio::test]
async fn an_order_above_the_freeze_quantity_is_split() {
    let fake = fake().await;
    fake.add_instrument(FakeInstrument {
        freeze_qty: Some(150),
        ..FakeInstrument::new(INSTRUMENT, LOT, dec!(103.35))
    });

    let results = client(fake.url())
        .place(&token(), "key", &[entry("F1", 375, dec!(103.35))])
        .await
        .unwrap();

    let quantities: Vec<_> = results.iter().map(|r| r.quantity).collect();
    assert_eq!(quantities, [150, 150, 75]);
    assert_eq!(fake.placed(), 3);
}

#[tokio::test]
async fn quantity_is_rounded_down_to_whole_lots() {
    let fake = fake().await;
    let cirrus = client(fake.url());

    let rounded = cirrus
        .place(&token(), "one", &[entry("F1", 100, dec!(103.35))])
        .await
        .unwrap();
    let under = cirrus
        .place(&token(), "two", &[entry("F1", 74, dec!(103.35))])
        .await
        .unwrap_err();

    assert_eq!(rounded[0].quantity, 75);
    assert_eq!(refused(under), (422, "invalid_request".into()));
}

#[tokio::test]
async fn a_slice_can_be_unknown_with_or_without_an_order_at_the_broker() {
    let fake = fake().await;
    let cirrus = client(fake.url());

    for (key, broker_has_it) in [("one", false), ("two", true)] {
        fake.script(Behaviour::UnknownSlice { broker_has_it });
        let results = cirrus
            .place(&token(), key, &[entry("F1", 75, dec!(103.35))])
            .await
            .unwrap();
        assert_eq!(results[0].status, SliceStatus::Unknown);
    }

    assert_eq!(fake.orders().len(), 1);
    assert_eq!(fake.placed(), 1);
}

#[tokio::test]
async fn a_slice_can_be_refused() {
    let fake = fake().await;
    fake.script(Behaviour::RefuseSlice {
        reason: "broker_rejected",
    });

    let results = client(fake.url())
        .place(&token(), "key", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap();

    assert_eq!(results[0].status, SliceStatus::Rejected);
    assert_eq!(results[0].reason.as_deref(), Some("broker_rejected"));
    assert_eq!(fake.placed(), 0);
}

#[tokio::test]
async fn another_users_account_is_refused_and_nothing_is_placed() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    let mut order = entry("F1", 75, dec!(103.35));
    order.accounts.push(tradinx_core::AccountId("Z1".into()));

    let placed = cirrus.place(&token(), "one", &[order]).await.unwrap_err();
    let exited = cirrus
        .exit(&token(), "two", &exit("Z1", 75))
        .await
        .unwrap_err();
    let listed = cirrus.accounts(&token()).await.unwrap();

    assert_eq!(refused(placed), (404, "account_not_found".into()));
    assert_eq!(refused(exited), (404, "account_not_found".into()));
    assert!(listed.iter().all(|a| a.account.0 != "Z1"));
    assert_eq!(fake.placed(), 0);
}

#[tokio::test]
async fn refusals_run_out() {
    let fake = fake().await;
    fake.script(Behaviour::RefuseTimes {
        code: "service_unavailable",
        times: 2,
    });
    let cirrus = client(fake.url());
    let order = [entry("F1", 75, dec!(103.35))];

    for _ in 0..2 {
        let error = cirrus.place(&token(), "key", &order).await.unwrap_err();
        assert_eq!(refused(error), (503, "service_unavailable".into()));
    }
    cirrus.place(&token(), "key", &order).await.unwrap();

    assert_eq!(fake.placed(), 1);
}

#[tokio::test]
async fn revoked_access_is_unauthorized() {
    let fake = fake().await;
    fake.script(Behaviour::RevokeAccess);

    let error = client(fake.url()).accounts(&token()).await.unwrap_err();

    assert!(matches!(error, CirrusError::Unauthorized), "{error:?}");
}

/// Sent by hand, as the client cannot make these requests.
#[tokio::test]
async fn bodies_the_api_would_not_take_are_refused() {
    let fake = fake().await;
    let http = reqwest::Client::new();
    let good = r#""instrument_token":"CT:TEST:X","side":"BUY","order_type":"LIMIT","product":"MIS","price":1,"accounts":["F1"]"#;
    let cases = [
        (
            None,
            format!(r#"{{"orders":[{{{good},"quantity":75}}]}}"#),
            400,
        ),
        (
            Some("a"),
            format!(r#"{{"orders":[{{{good},"quantity":75,"lots":1}}]}}"#),
            400,
        ),
        (
            Some("b"),
            format!(r#"{{"orders":[{{{good},"quantity":75,"client_tag":"a b"}}]}}"#),
            422,
        ),
    ];

    for (key, body, status) in cases {
        let url = fake.url().join("v1/orders").unwrap();
        let mut request = http.post(url).bearer_auth(TOKEN).body(body);
        if let Some(key) = key {
            request = request.header("Idempotency-Key", key);
        }
        assert_eq!(request.send().await.unwrap().status().as_u16(), status);
    }
    assert_eq!(fake.placed(), 0);
}
