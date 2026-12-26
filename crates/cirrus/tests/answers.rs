//! What the client makes of an answer that did arrive.

mod common;
#[path = "common/server.rs"]
mod server;

use common::*;
use rust_decimal_macros::dec;
use server::{answer, error_body, Server};
use tradinx_cirrus::{CirrusError, ExitResult, SliceResult, SliceStatus};
use tradinx_core::{AccountId, InstrumentId, Secret};

async fn answering(data: &str) -> Server {
    let body = format!(r#"{{"status":"success","data":{data},"error":null}}"#);
    Server::start(answer("200 OK", &body)).await
}

async fn cancel_answered(data: &str) -> Result<(), CirrusError> {
    let body = format!(r#"{{"status":"success","data":{data},"error":null}}"#);
    let server = Server::start(answer("200 OK", &body)).await;
    client(server.url.clone())
        .cancel(
            &token(),
            &AccountId("F1".into()),
            &InstrumentId(INSTRUMENT.into()),
            "77",
            75,
        )
        .await
}

#[tokio::test]
async fn the_token_is_not_in_any_error() {
    let secret = Secret::new("made-up-secret-123");
    let body = error_body("forbidden", "bad token made-up-secret-123 here");
    let server = Server::start(answer("403 Forbidden", &body)).await;

    let error = client(server.url.clone())
        .accounts(&secret)
        .await
        .unwrap_err();

    let shown = format!("{error:?} {error}");
    assert!(!shown.contains("made-up-secret-123"), "{shown}");
    assert!(shown.contains("bad token *** here"), "{shown}");
}

#[tokio::test]
async fn new_fields_and_values_do_not_break_reading() {
    let body = r#"{"status":"success","new":1,"error":null,"data":{"results":[{
        "order_index":0,"account":"F1","instrument_token":"CT:TEST:X","quantity":75,
        "status":"queued_somewhere","order_id":null,"message":null,"order_type":"ICEBERG",
        "price":0.1000000000000000000000000001,"reason":"brand_new","extra":{"a":1}}]}}"#;
    let server = Server::start(answer("200 OK", body)).await;

    let results = client(server.url.clone())
        .place(&token(), "key", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap();

    assert_eq!(results[0].status, SliceStatus::Unknown);
    assert_eq!(results[0].reason.as_deref(), Some("brand_new"));
    assert_eq!(
        results[0].price.to_string(),
        "0.1000000000000000000000000001"
    );
}

#[tokio::test]
async fn a_cancel_is_done_only_when_the_broker_took_it() {
    let amend = |status: &str| {
        format!(
            r#"{{"account":"F1","order_id":"77","status":"{status}","message":"why","reason":"rate_limited","retry_after_ms":200}}"#
        )
    };

    let accepted = cancel_answered(&amend("accepted")).await;
    let rejected = cancel_answered(&amend("rejected")).await.unwrap_err();
    let unknown = cancel_answered(&amend("unknown")).await.unwrap_err();
    let part = cancel_answered(
        r#"{"account":"F1","order_id":"77","status":"accepted","message":null,
            "split_orders":[{"order_id":"78","status":"unknown","message":"no answer"}]}"#,
    )
    .await
    .unwrap_err();

    assert!(accepted.is_ok());
    assert!(rejected.is_retryable());
    assert_eq!(refused(rejected), (200, "rate_limited".into()));
    assert!(matches!(unknown, CirrusError::NoAnswer(_)), "{unknown:?}");
    assert!(matches!(part, CirrusError::NoAnswer(_)), "{part:?}");
}

const ACCEPTED_F1: &str = r#"{"order_index":0,"account":"F1","instrument_token":"CT:TEST:X",
    "quantity":75,"status":"accepted","order_id":"1","message":null,"price":103.35}"#;

async fn place_for_two(results: &str) -> Result<Vec<SliceResult>, CirrusError> {
    let server = answering(&format!(r#"{{"results":[{results}]}}"#)).await;
    let mut order = entry("F1", 75, dec!(103.35));
    order.accounts.push(AccountId("L1".into()));
    let second = entry("F1", 150, dec!(24567.10));
    client(server.url.clone())
        .place(&token(), "key", &[order, second])
        .await
}

#[tokio::test]
async fn an_answer_with_no_results_is_no_answer() {
    let result = place_for_two("").await;

    assert!(
        matches!(result, Err(CirrusError::NoAnswer(_))),
        "{result:?}"
    );
}

#[tokio::test]
async fn an_order_and_account_without_a_result_is_unknown() {
    let results = place_for_two(ACCEPTED_F1).await.unwrap();

    let seen: Vec<_> = results
        .iter()
        .map(|r| (r.order_index, r.account.0.as_str(), r.status))
        .collect();
    use SliceStatus::{Accepted, Unknown};
    assert_eq!(
        seen,
        [(0, "F1", Accepted), (0, "L1", Unknown), (1, "F1", Unknown)]
    );
    assert_eq!(results[2].quantity, 150);
    assert_eq!(results[2].price.to_string(), "24567.10");
    assert_eq!(results[2].client_tag.as_deref(), Some("tdx-01J..."));
    let message = results[2].message.as_deref().unwrap();
    assert!(message.contains("no answer"), "{message}");
}

async fn exit_answered(exit_qty: i64) -> Result<ExitResult, CirrusError> {
    let server = answering(&format!(
        r#"{{"account":"F1","instrument_token":"CT:TEST:X","product":"MIS","net_qty":75,
        "working_exit_qty":0,"exit_qty":{exit_qty},"side":"SELL","protection_errors":[],
        "results":[]}}"#
    ))
    .await;
    client(server.url.clone())
        .exit(&token(), "key", &exit("F1", 75))
        .await
}

#[tokio::test]
async fn an_exit_that_sent_units_without_results_is_no_answer() {
    let sent = exit_answered(75).await;
    let nothing = exit_answered(0).await;

    assert!(matches!(sent, Err(CirrusError::NoAnswer(_))), "{sent:?}");
    assert!(nothing.is_ok(), "{nothing:?}");
}

#[tokio::test]
async fn a_cancel_of_which_only_part_was_taken_is_no_answer() {
    let data = |first: &str, second: &str| {
        format!(
            r#"{{"account":"F1","order_id":"77","status":"{first}","message":null,
            "split_orders":[{{"order_id":"78","status":"{second}","message":"why"}}]}}"#
        )
    };

    for (first, second) in [("accepted", "rejected"), ("rejected", "accepted")] {
        let error = cancel_answered(&data(first, second)).await.unwrap_err();
        assert!(matches!(error, CirrusError::NoAnswer(_)), "{error:?}");
    }
    let none = cancel_answered(&data("rejected", "rejected"))
        .await
        .unwrap_err();
    assert_eq!(refused(none), (200, "rejected".into()));
}

const SECRET: &str = "made-up-secret-456";

#[tokio::test]
async fn the_token_is_not_in_a_refusal_code_or_reason() {
    let body = format!(
        r#"{{"status":"error","data":null,"error":{{"code":"x-{SECRET}","message":"m",
        "reason":"r-{SECRET}","field":null}}}}"#
    );
    let server = Server::start(answer("403 Forbidden", &body)).await;

    let error = client(server.url.clone())
        .accounts(&Secret::new(SECRET))
        .await
        .unwrap_err();

    let shown = format!("{error:?}");
    assert!(!shown.contains(SECRET), "{shown}");
}

#[tokio::test]
async fn the_token_is_not_in_a_successful_answer() {
    let result = ACCEPTED_F1.replace(
        r#""message":null"#,
        &format!(r#""message":"{SECRET}","reason":"{SECRET}""#),
    );
    let server = answering(&format!(r#"{{"results":[{result}]}}"#)).await;

    let results = client(server.url.clone())
        .place(
            &Secret::new(SECRET),
            "key",
            &[entry("F1", 75, dec!(103.35))],
        )
        .await
        .unwrap();

    assert_eq!(results[0].message.as_deref(), Some("***"));
    assert_eq!(results[0].reason.as_deref(), Some("***"));
}

/// JSON may write the same text in several ways.
#[tokio::test]
async fn a_token_written_with_escapes_is_hidden_too() {
    let secret = Secret::new("ab/cd-made-up");
    for written in [r"ab\/cd-made-up", r"\u0061b\u002Fcd-made-up"] {
        let message = format!(r#"a \"bad\" token {written} here"#);
        let body = error_body("forbidden", &message);
        let server = Server::start(answer("403 Forbidden", &body)).await;

        let error = client(server.url.clone())
            .accounts(&secret)
            .await
            .unwrap_err();

        let CirrusError::Refused { message, .. } = error else {
            panic!("expected a refusal, got {error:?}");
        };
        assert_eq!(message, r#"a "bad" token *** here"#);
    }
}

/// No wait that a server names can overflow, and none is read as no wait.
#[tokio::test]
async fn a_wait_without_end_is_a_day() {
    const DAY_MS: Option<u64> = Some(24 * 60 * 60 * 1000);
    for (wait, expected) in [
        ("7", Some(7_000)),
        ("90000", DAY_MS),
        ("18446744073709551615", DAY_MS),
        ("99999999999999999999999999", DAY_MS),
        ("soon", None),
        ("-1", None),
    ] {
        let status = format!("429 Too Many Requests\r\nRetry-After: {wait}");
        let body = error_body("rate_limited", "slow down");
        let server = Server::start(answer(&status, &body)).await;
        let error = client(server.url.clone()).accounts(&token()).await;
        match error.unwrap_err() {
            CirrusError::Refused { retry_after_ms, .. } => {
                assert_eq!(retry_after_ms, expected, "{wait}");
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    }
}
