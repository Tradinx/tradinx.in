//! The fake's orders after they were placed, its users and its refusals.

mod common;

use std::time::Duration;

use common::*;
use rust_decimal_macros::dec;
use tradinx_cirrus::{Cirrus, CirrusError, OrderView, SliceResult, SliceStatus};
use tradinx_core::{AccountId, InstrumentId, OrderState, Product, Side};
use tradinx_fake_cirrus::{Behaviour, FakeAccount, FakeCirrus, FakeInstrument, Settlement};

const TAG: &str = "tdx-01J...";

async fn place(cirrus: &Cirrus, key: &str) -> SliceResult {
    let order = [entry("F1", 75, dec!(103.35))];
    cirrus.place(&token(), key, &order).await.unwrap().remove(0)
}

async fn find(cirrus: &Cirrus) -> Option<OrderView> {
    let account = AccountId("F1".into());
    cirrus.order(&token(), &account, TAG).await.unwrap()
}

async fn cancel(cirrus: &Cirrus, id: &str, units: i64) -> Result<(), CirrusError> {
    let account = AccountId("F1".into());
    let instrument = InstrumentId(INSTRUMENT.into());
    cirrus
        .cancel(&token(), &account, &instrument, id, units)
        .await
}

fn held(fake: &FakeCirrus) -> i64 {
    fake.position("F1", INSTRUMENT, Product::Mis)
}

/// Places an order that the broker has not answered for.
async fn unsettled(state: OrderState) -> (FakeCirrus, Cirrus, String) {
    let fake = fake().await;
    let cirrus = client(fake.url());
    fake.script(Behaviour::UnknownSlice { state });
    let slice = place(&cirrus, "key").await;
    assert_eq!(slice.status, SliceStatus::Unknown);
    assert_eq!(slice.order_id, None);
    let tag = slice.order_tag.expect("order tag");
    (fake, cirrus, tag)
}

#[tokio::test]
async fn an_unknown_order_stays_unsettled() {
    for state in [OrderState::Unknown, OrderState::Submitted] {
        let (fake, cirrus, tag) = unsettled(state).await;

        let seen = find(&cirrus).await.unwrap();
        let cancelled = cancel(&cirrus, &tag, 75).await.unwrap_err();

        assert_eq!((seen.state, seen.order_id), (state, None));
        assert_eq!(refused(cancelled), (422, "invalid_request".into()));
        assert_eq!((fake.placed(), held(&fake)), (0, 0));
    }
}

#[tokio::test]
async fn an_unknown_order_is_settled_by_the_test() {
    let cases = [
        (Settlement::Filled, Some(OrderState::Filled), 1, 75),
        (Settlement::Resting, Some(OrderState::Open), 1, 0),
        (Settlement::Rejected, Some(OrderState::Rejected), 1, 0),
        (Settlement::NeverPlaced, None, 0, 0),
    ];
    for (settlement, state, placed, units) in cases {
        let (fake, cirrus, tag) = unsettled(OrderState::Unknown).await;

        fake.settle(&tag, settlement);

        let seen = find(&cirrus).await;
        assert_eq!(seen.as_ref().map(|o| o.state), state, "{settlement:?}");
        assert!(seen.is_none_or(|o| o.order_id.is_some()));
        assert_eq!((fake.placed(), held(&fake)), (placed, units));
    }
}

#[tokio::test]
async fn an_order_can_be_found_only_after_some_misses() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    fake.script(Behaviour::LateLookup { misses: 2 });

    let slice = place(&cirrus, "key").await;

    assert_eq!(slice.status, SliceStatus::Unknown);
    assert!(slice.order_tag.is_some());
    assert!(find(&cirrus).await.is_none());
    assert!(find(&cirrus).await.is_none());
    assert_eq!(find(&cirrus).await.unwrap().state, OrderState::Filled);
    assert_eq!(fake.placed(), 1);
}

#[tokio::test]
async fn an_order_with_a_lost_answer_can_be_hidden_from_lookups() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    fake.script(Behaviour::DropAnswerAfterPlacing);
    let order = [entry("F1", 75, dec!(103.35))];
    cirrus.place(&token(), "key", &order).await.unwrap_err();

    fake.hide_from_lookup(&fake.orders()[0].order_tag, 1);

    assert!(find(&cirrus).await.is_none());
    assert!(find(&cirrus).await.is_some());
}

#[tokio::test]
async fn a_working_order_can_fill_or_be_rejected_later() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    fake.script(Behaviour::RestUnfilled);
    let resting = place(&cirrus, "one").await.order_tag.unwrap();
    fake.script(Behaviour::RestUnfilled);
    let doomed = place(&cirrus, "two").await.order_tag.unwrap();

    fake.fill(&resting, 75);
    fake.reject(&doomed);

    let states: Vec<_> = fake.orders().iter().map(|o| o.state).collect();
    assert_eq!(states, [OrderState::Filled, OrderState::Rejected]);
    assert_eq!(held(&fake), 75);
}

/// An order of 225 units of which 75 are filled. Returns its ID.
async fn partly_filled(fake: &FakeCirrus) -> String {
    fake.script(Behaviour::FillPart(75));
    let order = [entry("F1", 225, dec!(103.35))];
    let placed = client(fake.url()).place(&token(), "key", &order).await;
    placed.unwrap()[0].order_id.clone().unwrap()
}

/// Sent by hand: the client refuses most of these itself.
async fn cancel_status(fake: &FakeCirrus, id: &str, quantity: &str) -> u16 {
    let path = format!("v1/orders/{id}?account=F1&instrument_token={INSTRUMENT}{quantity}");
    let url = fake.url().join(&path).unwrap();
    let request = by_hand().delete(url).bearer_auth(TOKEN);
    request.send().await.unwrap().status().as_u16()
}

#[tokio::test]
async fn a_cancel_needs_units_that_the_order_can_have() {
    let fake = fake().await;
    let id = partly_filled(&fake).await;

    for wrong in ["", "&quantity=0", "&quantity=-1", "&quantity=226"] {
        assert_eq!(cancel_status(&fake, &id, wrong).await, 422, "{wrong:?}");
    }
    assert_eq!(fake.orders()[0].state, OrderState::PartiallyFilled);
}

/// Cirrus does not compare the units with those still open.
#[tokio::test]
async fn a_cancel_may_name_other_units_than_the_open_ones() {
    for units in [1, 150, 225] {
        let fake = fake().await;
        let id = partly_filled(&fake).await;

        cancel(&client(fake.url()), &id, units).await.unwrap();

        assert_eq!(fake.orders()[0].state, OrderState::Cancelled);
        let query = fake.requests().pop().unwrap().query.unwrap();
        assert!(query.ends_with(&format!("quantity={units}")), "{query}");
    }
}

#[tokio::test]
async fn a_behaviour_does_not_block_the_ones_behind_it() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    fake.script(Behaviour::RefuseCancel {
        reason: "broker_rejected",
    });
    fake.script(Behaviour::RestUnfilled);

    let slice = place(&cirrus, "key").await;
    let refusal = cancel(&cirrus, &slice.order_id.unwrap(), 75).await;

    assert_eq!(held(&fake), 0);
    assert_eq!(
        refused(refusal.unwrap_err()),
        (200, "broker_rejected".into())
    );
}

async fn cancel_scripted(behaviour: Behaviour) -> (CirrusError, OrderState) {
    let fake = fake().await;
    let cirrus = client(fake.url());
    fake.script(Behaviour::RestUnfilled);
    let id = place(&cirrus, "key").await.order_id.unwrap();
    fake.script(behaviour);
    let error = cancel(&cirrus, &id, 75).await.unwrap_err();
    (error, fake.orders()[0].state)
}

#[tokio::test]
async fn a_cancel_can_be_rejected_or_left_unknown() {
    let (rejected, state) = cancel_scripted(Behaviour::RefuseCancel {
        reason: "broker_rejected",
    })
    .await;
    assert_eq!(refused(rejected), (200, "broker_rejected".into()));
    assert_eq!(state, OrderState::Open);

    for (done, left) in [(false, OrderState::Open), (true, OrderState::Cancelled)] {
        let (unknown, state) = cancel_scripted(Behaviour::UnknownCancel { done }).await;
        assert!(matches!(unknown, CirrusError::NoAnswer(_)), "{unknown:?}");
        assert_eq!(state, left);
    }
}

#[tokio::test]
async fn an_account_that_needs_a_login_reaches_no_broker() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    fake.script(Behaviour::RestUnfilled);
    let id = place(&cirrus, "one").await.order_id.unwrap();
    fake.add_account(
        USER,
        FakeAccount {
            status: "login_required",
            ..FakeAccount::ready("F1")
        },
    );

    let placed = place(&cirrus, "two").await;
    let exited = cirrus.exit(&token(), "three", &exit("F1", 75)).await;
    let cancelled = cancel(&cirrus, &id, 75).await.unwrap_err();

    assert_eq!(placed.reason.as_deref(), Some("no_session"));
    assert_eq!(
        refused(exited.unwrap_err()),
        (503, "service_unavailable".into())
    );
    assert_eq!(refused(cancelled), (200, "no_session".into()));
    assert_eq!(fake.orders()[0].state, OrderState::Open);
    assert_eq!(fake.placed(), 1);
}

#[tokio::test]
async fn a_price_off_the_tick_is_refused() {
    let fake = fake().await;

    let error = client(fake.url())
        .place(&token(), "key", &[entry("F1", 75, dec!(103.37))])
        .await
        .unwrap_err();

    assert_eq!(refused(error), (422, "invalid_request".into()));
    assert_eq!(fake.placed(), 0);
}

#[tokio::test]
async fn a_user_keeps_accounts_and_keys_across_tokens() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    let first = place(&cirrus, "key").await;
    fake.add_token(USER, "token-a2");
    fake.revoke_token(TOKEN);
    let newer = tradinx_core::Secret::new("token-a2");

    let replay = cirrus
        .place(&newer, "key", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap();
    let old = cirrus.accounts(&token()).await.unwrap_err();

    assert_eq!(replay[0], first);
    assert_eq!(fake.placed(), 1);
    assert!(matches!(old, CirrusError::Unauthorized), "{old:?}");
}

#[tokio::test]
async fn an_answer_is_remembered_for_24_hours_even_when_all_was_rejected() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    fake.script(Behaviour::RefuseSlice {
        reason: "broker_rejected",
    });
    place(&cirrus, "key").await;

    fake.pass_time(Duration::from_secs(23 * 60 * 60));
    let kept = place(&cirrus, "key").await;
    fake.pass_time(Duration::from_secs(60 * 60));
    let again = place(&cirrus, "key").await;

    assert_eq!(kept.status, SliceStatus::Rejected);
    assert_eq!(again.status, SliceStatus::Accepted);
    assert_eq!(fake.placed(), 1);
}

/// Sent by hand: the client always writes the fields in one order.
#[tokio::test]
async fn the_order_of_fields_does_not_make_another_body() {
    let fake = fake().await;
    let http = by_hand();
    let a = r#"{"account":"F1","instrument_token":"CT:TEST:X","product":"MIS","quantity":75}"#;
    let b = r#"{"quantity":75, "product":"MIS","instrument_token":"CT:TEST:X","account":"F1"}"#;
    fake.lead_fill("F1", INSTRUMENT, Product::Mis, Side::Buy, 150, dec!(100));

    let mut answers = Vec::new();
    for body in [a, b] {
        let url = fake.url().join("v1/positions/exit").unwrap();
        let request = http.post(url).bearer_auth(TOKEN).body(body);
        let answer = request.header("Idempotency-Key", "key").send().await;
        answers.push(answer.unwrap().text().await.unwrap());
    }

    assert_eq!(answers[0], answers[1]);
    assert_eq!(held(&fake), 75);
}

#[tokio::test]
async fn a_partial_exit_of_one_lot_with_part_of_a_lot_over() {
    let fake = fake().await;
    fake.lead_fill("F1", INSTRUMENT, Product::Mis, Side::Buy, 100, dec!(100));

    let result = client(fake.url())
        .exit(&token(), "key", &exit("F1", 75))
        .await
        .unwrap();

    assert_eq!(result.exit_qty, 75);
    assert_eq!(held(&fake), 25);
}

#[tokio::test]
async fn refusals_have_the_status_of_the_description() {
    let cases = [
        ("limit_unavailable", 503),
        ("trigger_worker_down", 503),
        ("oms_not_enabled", 403),
        ("bad_request", 400),
        ("not_supported_by_broker", 422),
    ];
    for (code, status) in cases {
        let fake = fake().await;
        fake.script(Behaviour::RefuseTimes { code, times: 1 });

        let error = client(fake.url())
            .exit(&token(), "key", &exit("F1", 75))
            .await
            .unwrap_err();

        assert_eq!(refused(error), (status, code.into()));
    }
}

#[tokio::test]
#[should_panic(expected = "the API has no error code rate_limit")]
async fn an_unknown_scripted_code_panics() {
    fake().await.script(Behaviour::RefuseTimes {
        code: "rate_limit",
        times: 1,
    });
}

#[tokio::test]
#[should_panic(expected = "the API has no slice reason margin")]
async fn an_unknown_scripted_reason_panics() {
    fake()
        .await
        .script(Behaviour::RefuseSlice { reason: "margin" });
}

#[tokio::test]
#[should_panic(expected = "the tick size of CT:TEST:X must be above 0")]
async fn an_instrument_without_a_tick_size_panics() {
    fake().await.add_instrument(FakeInstrument {
        tick_size: dec!(0),
        ..FakeInstrument::new(INSTRUMENT, 75, dec!(100))
    });
}
