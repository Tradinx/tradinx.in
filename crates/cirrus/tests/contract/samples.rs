//! One full and one empty sample of each wire struct. The structs are written
//! out in full, so a new field does not compile until it is listed here.

use chrono::DateTime;
use rust_decimal_macros::dec;
use serde::Serialize;
use serde_json::{json, Value};
use tradinx_cirrus::wire::*;
use tradinx_core::{AccountId, InstrumentId, OrderState};

pub struct Sample {
    pub schema: &'static str,
    /// Every field has a value.
    pub full: Value,
    /// Every field that may be absent is absent.
    pub empty: Value,
}

fn sample<T: Serialize>(schema: &'static str, full: T, empty: T) -> Sample {
    let value = |t: T| serde_json::to_value(t).expect("sample");
    Sample {
        schema,
        full: value(full),
        empty: value(empty),
    }
}

fn text() -> Option<String> {
    Some("x".into())
}

fn account(full: bool) -> AccountView {
    AccountView {
        account: AccountId("A1".into()),
        broker: "paper".into(),
        broker_name: full.then(|| "x".into()),
        tag: full.then(|| "x".into()),
        supported: true,
        status: AccountReadiness::Ready,
        missing: if full {
            vec![MissingField {
                field: "x".into(),
                label: "x".into(),
                required: true,
            }]
        } else {
            vec![]
        },
        updates: full.then_some(AccountUpdates::Stream),
        warnings: vec![],
    }
}

fn instrument(full: bool) -> InstrumentRow {
    InstrumentRow {
        instrument_token: InstrumentId("x".into()),
        tradingsymbol: "x".into(),
        exchange: "x".into(),
        instrument: full.then(|| "x".into()),
        underlying_symbol: full.then(|| "x".into()),
        expiry: full.then(|| "x".into()),
        lot_size: 1,
        tick_size: full.then_some(dec!(0.05)),
        freeze_qty: full.then_some(1),
    }
}

fn slice(full: bool) -> SliceResult {
    SliceResult {
        order_index: 0,
        account: AccountId("x".into()),
        instrument_token: InstrumentId("x".into()),
        order_tag: full.then(|| "x".into()),
        quantity: 1,
        status: SliceStatus::Accepted,
        order_id: full.then(|| "x".into()),
        message: full.then(|| "x".into()),
        price: dec!(1.5),
        reason: full.then(|| "rate_limited".into()),
        retry_after_ms: full.then_some(1),
        client_tag: full.then(|| "x".into()),
    }
}

fn exit_result() -> ExitResult {
    ExitResult {
        account: AccountId("x".into()),
        instrument_token: InstrumentId("x".into()),
        product: ProductCode::Mis,
        net_qty: -1,
        working_exit_qty: 0,
        exit_qty: 1,
        side: OrderSide::Sell,
        protection_errors: vec![],
        results: vec![],
    }
}

fn order(full: bool) -> OrderView {
    OrderView {
        order_tag: "x".into(),
        order_id: full.then(|| "x".into()),
        client_tag: full.then(|| "x".into()),
        account: AccountId("x".into()),
        instrument_token: InstrumentId("x".into()),
        side: OrderSide::Buy,
        product: ProductCode::Mis,
        quantity: 1,
        price: dec!(1.5),
        state: OrderState::Open,
        filled_qty: 0,
        average_price: full.then_some(dec!(1.5)),
        status_message: full.then(|| "x".into()),
        created_at: DateTime::from_timestamp(0, 0).expect("time"),
    }
}

fn amend(full: bool) -> AmendResult {
    AmendResult {
        status: SliceStatus::Accepted,
        message: full.then(|| "x".into()),
        reason: full.then(|| "rate_limited".into()),
        retry_after_ms: full.then_some(1),
        split_orders: if full {
            vec![PartResult {
                status: SliceStatus::Accepted,
                message: text(),
                reason: None,
            }]
        } else {
            vec![]
        },
    }
}

/// What we read.
pub fn answers() -> Vec<Sample> {
    vec![
        sample("AccountView", account(true), account(false)),
        sample("InstrumentRow", instrument(true), instrument(false)),
        sample("SliceResult", slice(true), slice(false)),
        sample("ExitResult", exit_result(), exit_result()),
        sample("OrderData", order(true), order(false)),
        sample("AmendResult", amend(true), amend(false)),
    ]
}

/// What we send, as the client writes it.
pub fn requests() -> Vec<(&'static str, Value)> {
    let entry = crate::common::entry("F1", 75, dec!(103.35));
    let exit = crate::common::exit("F1", 75);
    let body = |text: String| serde_json::from_str::<Value>(&text).expect("body");
    vec![
        (
            "PlaceOrdersRequest",
            body(place_body(&[entry]).expect("place body")),
        ),
        ("ExitRequest", body(exit_body(&exit).expect("exit body"))),
    ]
}

/// Every value of each enum we read or send.
pub fn enum_values() -> Vec<(&'static str, Value)> {
    use AccountReadiness as R;
    use OrderState as S;
    vec![
        (
            "AccountReadiness",
            json!([
                R::Ready,
                R::LoginRequired,
                R::SetupIncomplete,
                R::Unsupported
            ]),
        ),
        (
            "AccountUpdates",
            json!([
                AccountUpdates::Stream,
                AccountUpdates::Postback,
                AccountUpdates::Polling
            ]),
        ),
        (
            "SliceStatus",
            json!([
                SliceStatus::Accepted,
                SliceStatus::Rejected,
                SliceStatus::Unknown
            ]),
        ),
        ("Side", json!([OrderSide::Buy, OrderSide::Sell])),
        (
            "Product",
            json!([
                ProductCode::Mis,
                ProductCode::Carryforward,
                ProductCode::Delivery,
                ProductCode::Mtf
            ]),
        ),
        (
            "OrderState",
            Value::Array(
                [
                    S::Submitted,
                    S::Open,
                    S::TriggerPending,
                    S::PartiallyFilled,
                    S::Filled,
                    S::Cancelled,
                    S::Rejected,
                    S::Expired,
                    S::Unknown,
                ]
                .map(state_name)
                .map(Value::from)
                .to_vec(),
            ),
        ),
        ("OrderType", json!(["LIMIT"])),
        // The codes the client decides by.
        (
            "ErrorCode",
            json!([
                "order_not_found",
                "request_in_progress",
                "rate_limited",
                "stale_quote",
                "service_unavailable",
                "unavailable",
                "exit_already_working",
                "trigger_busy",
                "instruments_unavailable",
                "limit_unavailable",
                "trigger_worker_down",
                "broker_refused"
            ]),
        ),
        ("SliceReason", json!(["rate_limited", "stale_quote"])),
    ]
}
