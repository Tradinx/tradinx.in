//! What the client sends and how it reads the answers.

mod common;

use std::time::Duration;

use common::*;
use rust_decimal_macros::dec;
use tradinx_cirrus::{AccountReadiness, AccountUpdates, AccountView, CirrusError, SliceStatus};
use tradinx_core::{AccountId, InstrumentId, OrderState, Product, Secret, Side};
use tradinx_fake_cirrus::{Behaviour, FakeAccount, Gate};

fn account_id(id: &str) -> AccountId {
    AccountId(id.into())
}

fn instrument_id() -> InstrumentId {
    InstrumentId(INSTRUMENT.into())
}

#[tokio::test]
async fn an_entry_without_a_price_goes_out_at_the_market_price_and_one_at_0_does_not() {
    let fake = fake().await;
    let client = client(fake.url());
    let at_0 = entry("F1", 75, dec!(0));
    let refused = client
        .place(&token(), "key-1", std::slice::from_ref(&at_0))
        .await;
    assert!(refused.is_err());
    assert!(fake.requests().is_empty());

    let at_market = tradinx_cirrus::EntryOrder {
        price: None,
        ..at_0
    };
    let results = client.place(&token(), "key-2", &[at_market]).await;
    assert_eq!(results.unwrap()[0].status, SliceStatus::Accepted);
    let body = fake.requests().pop().unwrap().body;
    let wanted = r#""order_type":"MARKET","product":"MIS","quantity":75,"accounts":"#;
    assert!(body.contains(wanted), "{body}");
}

#[tokio::test]
async fn entry_body_is_exact() {
    let fake = fake().await;

    let results = client(fake.url())
        .place(&token(), "key-1", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap();

    let sent = fake.requests().pop().unwrap();
    assert_eq!(sent.method, "POST");
    assert_eq!(sent.path, "/v1/orders");
    assert_eq!(
        sent.body,
        r#"{"orders":[{"instrument_token":"CT:TEST:X","side":"BUY","order_type":"LIMIT","product":"MIS","quantity":75,"price":103.35,"accounts":["F1"],"client_tag":"tdx-01J..."}]}"#
    );
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].status, SliceStatus::Accepted);
    assert_eq!(results[0].quantity, 75);
    assert_eq!(results[0].client_tag.as_deref(), Some("tdx-01J..."));
}

#[tokio::test]
async fn prices_are_sent_and_read_as_their_decimal_text() {
    let fake = fake().await;
    let cirrus = client(fake.url());

    for (key, price) in [dec!(0.05), dec!(103.35), dec!(24567.10)]
        .into_iter()
        .enumerate()
    {
        let results = cirrus
            .place(&token(), &format!("key-{key}"), &[entry("F1", 75, price)])
            .await
            .unwrap();

        let sent = fake.requests().pop().unwrap();
        assert!(sent.body.contains(&format!("\"price\":{price},")));
        assert_eq!(results[0].price.to_string(), price.to_string());
    }
}

#[tokio::test]
async fn an_entry_at_0_or_without_units_is_never_sent() {
    let fake = fake().await;
    let cirrus = client(fake.url());

    for order in [
        entry("F1", 75, dec!(0)),
        entry("F1", 75, dec!(-1)),
        entry("F1", 0, dec!(103.35)),
    ] {
        let error = cirrus.place(&token(), "key", &[order]).await.unwrap_err();
        assert!(matches!(error, CirrusError::Invalid(_)), "{error:?}");
        assert!(!error.is_retryable());
    }
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn exit_body_always_has_quantity() {
    let fake = fake().await;
    fake.lead_fill("F1", INSTRUMENT, Product::Mis, Side::Buy, 150, dec!(100));

    let result = client(fake.url())
        .exit(&token(), "key-1", &exit("F1", 75))
        .await
        .unwrap();

    let sent = fake.requests().pop().unwrap();
    assert_eq!(sent.path, "/v1/positions/exit");
    assert_eq!(
        sent.body,
        r#"{"account":"F1","instrument_token":"CT:TEST:X","product":"MIS","market_protection":true,"quantity":75}"#
    );
    assert_eq!(result.exit_qty, 75);
    assert_eq!(result.net_qty, 150);
    assert_eq!(result.results[0].status, SliceStatus::Accepted);
    assert_eq!(fake.position("F1", INSTRUMENT, Product::Mis), 75);
}

#[tokio::test]
async fn changing_calls_send_an_idempotency_key() {
    let fake = fake().await;
    let cirrus = client(fake.url());

    cirrus
        .place(&token(), "place-key", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap();
    cirrus
        .exit(&token(), "exit-key", &exit("F1", 75))
        .await
        .unwrap();

    let sent = fake.requests();
    let keys: Vec<_> = sent.iter().map(|r| r.idempotency_key.as_deref()).collect();
    assert_eq!(keys, [Some("place-key"), Some("exit-key")]);
    assert_eq!(sent[0].authorization.as_deref(), Some("Bearer token-a"));
}

#[tokio::test]
async fn a_key_that_cannot_be_a_header_is_never_sent() {
    let fake = fake().await;

    for key in ["", "a\nb", &"k".repeat(129)] {
        let error = client(fake.url())
            .exit(&token(), key, &exit("F1", 75))
            .await
            .unwrap_err();
        assert!(matches!(error, CirrusError::Invalid(_)), "{error:?}");
    }
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn a_401_is_unauthorized() {
    let fake = fake().await;

    let error = client(fake.url())
        .accounts(&Secret::new("token-unknown"))
        .await
        .unwrap_err();

    assert!(matches!(error, CirrusError::Unauthorized), "{error:?}");
    assert!(!error.is_retryable());
}

#[tokio::test]
async fn a_403_is_a_refusal() {
    let fake = fake().await;
    fake.script(Behaviour::RefuseTimes {
        code: "forbidden",
        times: 1,
    });

    let error = client(fake.url())
        .place(&token(), "key", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap_err();

    assert_eq!(refused(error), (403, "forbidden".into()));
}

#[tokio::test]
async fn a_refusal_keeps_the_message_and_the_wait() {
    let fake = fake().await;
    fake.script(Behaviour::RefuseTimes {
        code: "rate_limited",
        times: 1,
    });

    let error = client(fake.url())
        .place(&token(), "key", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap_err();

    assert!(error.is_retryable());
    match error {
        CirrusError::Refused {
            status,
            code,
            message,
            retry_after_ms,
            ..
        } => {
            assert_eq!((status, code.as_str()), (429, "rate_limited"));
            assert_eq!(message, "refused by the script: rate_limited");
            assert_eq!(retry_after_ms, Some(1000));
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
    assert_eq!(fake.placed(), 0);
}

#[test]
fn retryable_codes() {
    let with_code = |code: &str| CirrusError::Refused {
        status: 409,
        code: code.into(),
        message: String::new(),
        reason: None,
        retry_after_ms: None,
    };

    for code in [
        "rate_limited",
        "stale_quote",
        "service_unavailable",
        "unavailable",
        "exit_already_working",
        "trigger_busy",
        "request_in_progress",
    ] {
        assert!(with_code(code).is_retryable(), "{code}");
    }
    for code in [
        "already_flat",
        "partial_lot_position",
        "broker_login_required",
        "idempotency_key_reused",
        "forbidden",
    ] {
        assert!(!with_code(code).is_retryable(), "{code}");
    }
    assert!(CirrusError::NotSent(String::new()).is_retryable());
    assert!(!CirrusError::NoAnswer(String::new()).is_retryable());
    assert!(!CirrusError::Unauthorized.is_retryable());
}

#[tokio::test]
async fn polling_accounts_cannot_lead() {
    let fake = fake().await;
    let variants = [
        ("A-postback", "ready", Some("postback"), true),
        ("A-polling", "ready", Some("polling"), true),
        ("A-none", "ready", None, true),
        ("A-login", "login_required", Some("stream"), true),
        ("A-unsupported", "ready", Some("stream"), false),
        ("A-new", "ready", Some("carrier_pigeon"), true),
    ];
    for (id, status, updates, supported) in variants {
        let account = FakeAccount {
            status,
            updates,
            supported,
            ..FakeAccount::ready(id)
        };
        fake.add_account(USER, account);
    }

    let accounts = client(fake.url()).accounts(&token()).await.unwrap();

    let leads: Vec<_> = accounts
        .iter()
        .filter(|a| a.can_lead())
        .map(|a| a.account.0.as_str())
        .collect();
    assert_eq!(leads, ["A-postback", "F1", "L1"]);
    let find = |id: &str| accounts.iter().find(|a| a.account.0 == id).unwrap();
    assert_eq!(find("A-new").updates, Some(AccountUpdates::Other));
    assert_eq!(find("A-login").status, AccountReadiness::LoginRequired);
}

/// Whatever is not said to be a paper account is one with real money.
#[tokio::test]
async fn only_the_exact_word_makes_a_paper_account() {
    let fake = fake().await;
    let brokers = [
        ("A-paper", Some("paper")),
        ("A-real", Some("some-broker")),
        ("A-upper", Some("Paper")),
        ("A-longer", Some("paper ")),
        ("A-empty", Some("")),
        ("A-missing", None),
    ];
    for (id, broker) in brokers {
        let account = FakeAccount {
            broker: broker.map(String::from),
            ..FakeAccount::ready(id)
        };
        fake.add_account(USER, account);
    }

    let accounts = client(fake.url()).accounts(&token()).await.unwrap();

    let papers = accounts.iter().filter(|row| row.is_paper());
    let papers: Vec<_> = papers.map(|row| row.account.0.as_str()).collect();
    assert_eq!(papers, ["A-paper"]);
    let nobody = AccountView {
        broker: None,
        ..accounts[0].clone()
    };
    let mut row = serde_json::to_value(&nobody).unwrap();
    assert_eq!(row["broker"], serde_json::Value::Null);
    row.as_object_mut().unwrap().remove("broker");
    assert_eq!(serde_json::from_value::<AccountView>(row).unwrap(), nobody);
}

#[tokio::test]
async fn an_instrument_is_read() {
    let fake = fake().await;

    let row = client(fake.url())
        .instrument(&token(), &instrument_id())
        .await
        .unwrap();

    assert_eq!(row.lot_size, LOT);
    assert_eq!(row.tick_size, Some(dec!(0.05)));
    assert_eq!(row.instrument_token, instrument_id());
}

#[tokio::test]
async fn an_instrument_id_with_reserved_characters_stays_one_path_part() {
    let fake = fake().await;
    let odd = "CT:TEST:A&B /?#%";
    fake.add_instrument(tradinx_fake_cirrus::FakeInstrument::new(odd, 1, dec!(10)));

    let row = client(fake.url())
        .instrument(&token(), &InstrumentId(odd.into()))
        .await
        .unwrap();

    assert_eq!(row.instrument_token.0, odd);
}

#[tokio::test]
async fn an_order_is_found_by_client_tag() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    cirrus
        .place(&token(), "key", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap();

    let order = cirrus
        .order(&token(), &account_id("F1"), "tdx-01J...")
        .await
        .unwrap()
        .unwrap();

    assert_eq!(order.state, OrderState::Filled);
    assert_eq!(order.filled_qty, 75);
    assert_eq!(order.average_price, Some(dec!(103.35)));
    assert_eq!(order.account, account_id("F1"));
}

#[tokio::test]
async fn only_order_not_found_means_there_is_no_order() {
    let fake = fake().await;
    let cirrus = client(fake.url());

    let none = cirrus.order(&token(), &account_id("F1"), "nothing").await;
    let other = cirrus.order(&token(), &account_id("Z1"), "nothing").await;

    assert!(none.unwrap().is_none());
    assert_eq!(
        refused(other.unwrap_err()),
        (404, "account_not_found".into())
    );
}

#[tokio::test]
async fn several_orders_under_one_tag_are_a_refusal() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    for key in ["one", "two"] {
        cirrus
            .place(&token(), key, &[entry("F1", 75, dec!(103.35))])
            .await
            .unwrap();
    }

    let error = cirrus
        .order(&token(), &account_id("F1"), "tdx-01J...")
        .await
        .unwrap_err();

    assert_eq!(refused(error), (409, "ambiguous_order".into()));
}

#[tokio::test]
async fn an_order_id_that_would_change_the_path_is_never_sent() {
    let fake = fake().await;
    let cirrus = client(fake.url());

    for id in ["", ".", "..", "a/b", "a b"] {
        let error = cirrus
            .cancel(&token(), &account_id("F1"), &instrument_id(), id, 75)
            .await
            .unwrap_err();
        assert!(matches!(error, CirrusError::Invalid(_)), "{id}: {error:?}");
    }
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn a_cancel_without_open_units_is_never_sent() {
    let fake = fake().await;

    for units in [0, -75] {
        let error = client(fake.url())
            .cancel(&token(), &account_id("F1"), &instrument_id(), "1", units)
            .await
            .unwrap_err();
        assert!(matches!(error, CirrusError::Invalid(_)), "{error:?}");
    }
    assert!(fake.requests().is_empty());
}

#[tokio::test]
async fn an_open_order_is_cancelled_once() {
    let fake = fake().await;
    let cirrus = client(fake.url());
    fake.script(Behaviour::RestUnfilled);
    let placed = cirrus
        .place(&token(), "key", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap();
    let id = placed[0].order_id.clone().unwrap();
    let account = account_id("F1");

    cirrus
        .cancel(&token(), &account, &instrument_id(), &id, 75)
        .await
        .unwrap();
    let again = cirrus
        .cancel(&token(), &account, &instrument_id(), &id, 75)
        .await
        .unwrap_err();

    let sent = fake.requests()[1].query.clone().unwrap();
    assert!(sent.ends_with("&quantity=75"), "{sent}");
    assert_eq!(fake.orders()[0].state, OrderState::Cancelled);
    assert_eq!(refused(again), (409, "order_not_open".into()));
}

#[tokio::test]
async fn a_held_answer_is_no_answer_although_the_order_is_placed() {
    let fake = fake().await;
    let gate = Gate::new();
    fake.script(Behaviour::HoldAnswer(gate.clone()));
    let cirrus = client_with_total(fake.url(), Duration::from_secs(1));

    let error = cirrus
        .place(&token(), "key", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap_err();

    gate.reached().await;
    assert!(matches!(error, CirrusError::NoAnswer(_)), "{error:?}");
    assert_eq!(fake.placed(), 1);
    assert_eq!(fake.requests().len(), 1);
}

#[tokio::test]
async fn a_slow_answer_still_arrives_in_time() {
    let fake = fake().await;
    fake.script(Behaviour::SlowAnswer(Duration::from_millis(20)));

    let results = client(fake.url())
        .place(&token(), "key", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap();

    assert_eq!(results[0].status, SliceStatus::Accepted);
}
