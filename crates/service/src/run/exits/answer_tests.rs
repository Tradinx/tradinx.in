use rust_decimal::Decimal;
use tradinx_cirrus::ProductCode;
use tradinx_core::{AccountId, InstrumentId};

use super::super::samples::exit;
use super::*;

fn slice(status: SliceStatus, tag: Option<&str>, reason: Option<&str>) -> SliceResult {
    SliceResult {
        order_index: 0,
        account: AccountId("F".into()),
        instrument_token: InstrumentId("I1".into()),
        order_tag: tag.map(String::from),
        quantity: 75,
        status,
        order_id: None,
        message: reason.map(|reason| format!("text of {reason}")),
        price: Decimal::ONE,
        reason: reason.map(String::from),
        retry_after_ms: None,
        client_tag: None,
    }
}

fn result(results: Vec<SliceResult>) -> ExitResult {
    ExitResult {
        account: AccountId("F".into()),
        instrument_token: InstrumentId("I1".into()),
        product: ProductCode::Mis,
        net_qty: 150,
        working_exit_qty: 0,
        exit_qty: 150,
        side: OrderSide::Sell,
        protection_errors: vec![],
        results,
    }
}

fn next(answer: &Answer) -> Option<Then> {
    answer.refusal.as_ref().map(|refusal| then(&refusal.code))
}

fn refused(code: &str) -> CirrusError {
    CirrusError::Refused {
        status: 409,
        code: code.into(),
        message: "why".into(),
        reason: None,
        retry_after_ms: Some(7000),
    }
}

#[test]
fn every_code_leads_to_one_thing() {
    let again = [
        "rate_limited",
        "stale_quote",
        "static_ip_unavailable",
        "service_unavailable",
        "unavailable",
        "exit_already_working",
        "trigger_busy",
        "not_sent",
    ];
    for code in again {
        assert_eq!(then(code), Then::TryAgain, "{code}");
    }
    for code in [
        "partial_lot_position",
        "invalid_request",
        "connection_limits",
        "margin_exceeded",
        "",
    ] {
        assert_eq!(then(code), Then::GiveUp, "{code}");
    }
    assert_eq!(then("broker_rejected"), Then::Rejected);
    for code in ["no_session", "broker_login_required"] {
        assert_eq!(then(code), Then::LogIn, "{code}");
    }
    assert_eq!(then("already_flat"), Then::Flat);
}

#[test]
fn accepted_slices_are_followed_by_tag_or_by_id() {
    let by_id = SliceResult {
        order_id: Some("B2".into()),
        ..slice(SliceStatus::Accepted, None, None)
    };
    let rows = vec![slice(SliceStatus::Accepted, Some("T1"), None), by_id];
    let copy = Answer::of(&exit(), &result(rows)).on(&exit());
    let last = &copy.tries[0];
    assert!(last.is_answered);
    assert_eq!(
        (&last.order_tags[..], &last.order_ids[..]),
        (&["T1".into()][..], &["B2".into()][..])
    );
    assert_eq!((last.placed_units, &last.refusal), (150, &None));
}

/// It was asked to sell, and Cirrus bought: the position was not the copied one.
#[test]
fn an_answer_for_the_other_side_is_not_followed() {
    let rows = || vec![slice(SliceStatus::Accepted, Some("T1"), None)];
    let bought = ExitResult {
        side: OrderSide::Buy,
        ..result(rows())
    };
    let was_short = ExitResult {
        side: OrderSide::Other,
        net_qty: -150,
        ..result(rows())
    };
    for odd in [bought, was_short] {
        let answer = Answer::of(&exit(), &odd);
        assert_eq!(next(&answer), Some(Then::Turned { was_sent: true }));
        assert!(!answer.has_orders());
    }
}

#[test]
fn the_worst_refusal_decides() {
    let busy = || slice(SliceStatus::Rejected, None, Some("rate_limited"));
    let last = |other| Answer::of(&exit(), &result(vec![busy(), other, busy()]));
    let limits = slice(SliceStatus::Rejected, None, Some("connection_limits"));
    assert_eq!(next(&last(limits)), Some(Then::GiveUp));
    let login = slice(SliceStatus::Rejected, None, Some("no_session"));
    assert_eq!(next(&last(login)), Some(Then::LogIn));
    // It may be placed, and nothing says how to find it.
    let lost = slice(SliceStatus::Unknown, None, None);
    assert_eq!(next(&last(lost)), Some(Then::NobodyKnows));
    // This one can be followed.
    let unknown = slice(SliceStatus::Unknown, Some("T1"), None);
    let answer = last(unknown);
    assert_eq!(next(&answer), Some(Then::TryAgain));
    assert!(answer.has_orders());
}

#[test]
fn cirrus_can_ask_for_a_longer_wait() {
    let Asked::Answered(answer) = asked(&exit(), Err(refused("trigger_busy")), false) else {
        panic!("a clear answer");
    };
    assert_eq!(answer.refusal.unwrap().wait, Duration::from_secs(7));
}

/// Longer than a minute is too long for an exit, and the user reads how long.
#[test]
fn a_wait_that_is_too_long_ends_the_exit() {
    let after = |wait: u64| {
        let slice = SliceResult {
            retry_after_ms: Some(wait),
            ..slice(SliceStatus::Rejected, None, Some("rate_limited"))
        };
        let refusal = Answer::of(&exit(), &result(vec![slice])).refusal.unwrap();
        (then(&refusal.code), refusal.text)
    };
    assert_eq!(after(60_000).0, Then::TryAgain);
    let cases = [
        (60_001, "61 seconds"),
        (119_000, "119 seconds"),
        (120_001, "3 minutes"),
        (1_800_000, "30 minutes"),
    ];
    for (wait, words) in cases {
        let (then, text) = after(wait);
        let wanted = format!("Cirrus asked to wait {words}: text of rate_limited");
        assert_eq!((then, text), (Then::GiveUp, wanted));
    }
}

/// After a request without an answer only an answer about the key is clear.
#[test]
fn a_repeat_is_unclear_longer_than_a_first_request() {
    let is_clear = |error, is_repeat| {
        let asked = asked(&exit(), Err(error), is_repeat);
        matches!(asked, Asked::Answered(_))
    };
    for is_repeat in [false, true] {
        assert!(!is_clear(CirrusError::NoAnswer("lost".into()), is_repeat));
        assert!(!is_clear(refused("request_in_progress"), is_repeat));
        assert!(!is_clear(refused("idempotency_key_reused"), is_repeat));
        assert!(is_clear(refused("already_flat"), is_repeat));
        assert!(is_clear(refused("stale_quote"), is_repeat));
    }
    let early = [
        || refused("rate_limited"),
        || refused("service_unavailable"),
        || refused("unavailable"),
        || CirrusError::NotSent("no connection".into()),
        || CirrusError::Unauthorized,
    ];
    for error in early {
        assert!(is_clear(error(), false), "{}", error());
        assert!(!is_clear(error(), true), "{}", error());
    }
}

#[test]
fn stops_that_stay_are_told() {
    let left = ExitResult {
        protection_errors: vec!["stop at 95".into()],
        ..result(vec![slice(SliceStatus::Accepted, Some("T1"), None)])
    };
    let copy = Answer::of(&exit(), &left).on(&exit());
    assert!(copy.tries[0].has_protection_left);
    assert!(copy.message.unwrap().ends_with("still fire: stop at 95"));
}
