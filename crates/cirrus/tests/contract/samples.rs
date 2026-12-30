//! One full and one empty sample of each answer, in its envelope, and of each
//! request. The structs are written out in full, so a new field does not
//! compile until it is listed here.

use chrono::{DateTime, Utc};
use rust_decimal_macros::dec;
use serde::Serialize;
use serde_json::{json, Value};
use tradinx_cirrus::wire::*;
use tradinx_cirrus::{
    LOGIN_NEEDED, NOTHING_DONE, NO_SESSION, OUR_FAULT, RETRYABLE, RETRYABLE_SLICES,
};
use tradinx_core::{AccountId, InstrumentId, OrderState, Secret};

use crate::check::Mode;
use crate::stream_samples;

/// A schema name, a body and how to compare them.
pub type Sample = (&'static str, Value, Mode);

fn text() -> Option<String> {
    Some("x".into())
}

pub fn epoch() -> DateTime<Utc> {
    DateTime::from_timestamp(0, 0).expect("time")
}

fn account(full: bool) -> AccountView {
    AccountView {
        account: AccountId("A1".into()),
        broker: full.then(|| "paper".into()),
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
        last_update_at: full.then(epoch),
        warnings: full.then(|| "x".into()).into_iter().collect(),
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
        option_type: full.then(|| "x".into()),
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

fn exit_result(full: bool) -> ExitResult {
    ExitResult {
        account: AccountId("x".into()),
        instrument_token: InstrumentId("x".into()),
        product: ProductCode::Mis,
        net_qty: -1,
        working_exit_qty: 0,
        exit_qty: 1,
        side: OrderSide::Sell,
        protection_errors: full.then(|| "x".into()).into_iter().collect(),
        results: vec![slice(full)],
    }
}

pub fn order(full: bool) -> OrderData {
    OrderData {
        order_tag: "x".into(),
        order_id: full.then(|| "x".into()),
        client_tag: full.then(|| "x".into()),
        partner_client_id: full.then(|| "x".into()),
        split_from: full.then(|| SplitFrom {
            order_id: text(),
            order_tag: "x".into(),
            quantity: 1,
        }),
        account: AccountId("x".into()),
        instrument_token: InstrumentId("x".into()),
        instrument_type: full.then(|| "x".into()),
        lot_size: full.then_some(1),
        side: OrderSide::Buy,
        product: ProductCode::Mis,
        quantity: 1,
        price: dec!(1.5),
        state: OrderState::Open,
        filled_qty: 0,
        average_price: full.then_some(dec!(1.5)),
        status_message: full.then(|| "x".into()),
        broker_updated_at: full.then(epoch),
        created_at: epoch(),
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

fn calendar(full: bool) -> CalendarPage {
    CalendarPage {
        events: vec![CalendarEvent {
            date: "2027-01-26".into(),
            kind: "holiday".into(),
            // The API does not describe what is in it, not even `exchanges`.
            detail: match full {
                true => json!({}),
                false => Value::Null,
            },
        }],
    }
}

fn success<T: Serialize>(schema: &'static str, data: fn(bool) -> T) -> [Sample; 2] {
    [(true, Mode::Full), (false, Mode::Empty)].map(|(full, mode)| {
        let body = json!({"status": "success", "data": data(full), "error": null});
        (schema, body, mode)
    })
}

fn failure(full: bool) -> Sample {
    let error = ErrorBody {
        code: "rate_limited".into(),
        message: "x".into(),
        reason: full.then(|| "x".into()),
        retry_after_ms: full.then_some(1),
    };
    let body = json!({"status": "error", "data": null, "error": error});
    let mode = if full { Mode::Full } else { Mode::Empty };
    ("ErrorResponse", body, mode)
}

/// What we read.
pub fn answers() -> Vec<Sample> {
    let accounts = |full| AccountList {
        items: vec![account(full)],
    };
    let placed = |full| Placed {
        results: vec![slice(full)],
    };
    [
        success("Success_AccountList", accounts),
        success("Success_InstrumentRow", instrument),
        success("Success_PlaceOrdersResponse", placed),
        success("Success_ExitResult", exit_result),
        success("Success_OrderData", order),
        success("Success_PortfolioResponse", stream_samples::books),
        success("Success_PortfolioResponse", stream_samples::positions),
        success("Success_PortfolioResponse", stream_samples::holdings),
        success("Success_AmendResult", amend),
        success("Success_PortfolioRefresh", |_| Refreshing { requested: 1 }),
        success("Success_CalendarResult", calendar),
        success("Success_UserProfile", |full| Profile {
            username: "x".into(),
            email: full.then(|| "x".into()),
        }),
        [failure(true), failure(false)],
        login_answers(),
    ]
    .concat()
    .into_iter()
    .chain(stream_samples::messages())
    .collect()
}

/// These have no envelope.
fn login_answers() -> [Sample; 2] {
    let tokens = TokenAnswer {
        access_token: "x".into(),
        refresh_token: "x".into(),
        expires_in: 1.into(),
        scope: "x".into(),
    };
    let metadata = ServerMetadata {
        issuer: "x".into(),
        authorization_endpoint: "x".into(),
        token_endpoint: "x".into(),
    };
    [
        ("OAuthTokenResponse", json!(tokens), Mode::Empty),
        ("OAuthServerMetadata", json!(metadata), Mode::Empty),
    ]
}

/// What we send, as the client writes it.
pub fn requests() -> Vec<Sample> {
    let entry = crate::common::entry("F1", 75, dec!(103.35));
    let at_market = tradinx_cirrus::EntryOrder {
        price: None,
        ..entry.clone()
    };
    let exit = crate::common::exit("F1", 75);
    let body = |schema, text: String| {
        let value = serde_json::from_str::<Value>(&text).expect("body");
        (schema, value, Mode::Request)
    };
    vec![
        body(
            "PlaceOrdersRequest",
            place_body(&[entry, at_market]).expect("place body"),
        ),
        body("ExitRequest", exit_body(&exit).expect("exit body")),
        body("StreamAuth", auth_message(&Secret::new("x"))),
        body("StreamSubscribe", subscribe_message()),
        body("StreamResync", resync_message()),
        token_request(&code_grant("x", "x", "x")),
        token_request(&refresh_grant("x")),
        token_request(&[&refresh_grant("x")[..], &app_fields("x", "x")].concat()),
    ]
}

fn token_request(grant: &[(&str, &str)]) -> Sample {
    let fields = grant.iter().map(|(k, v)| (k.to_string(), json!(v)));
    let fields: serde_json::Map<_, _> = fields.collect();
    ("OAuthTokenRequest", Value::Object(fields), Mode::Request)
}

fn values(all: impl Serialize) -> Vec<Value> {
    match serde_json::to_value(all).expect("values") {
        Value::Array(values) => values,
        other => vec![other],
    }
}

fn order_states() -> Vec<Value> {
    use OrderState as S;
    values(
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
        .map(state_name),
    )
}

/// The codes the client decides by, from its own lists.
fn codes() -> Vec<Value> {
    let decided = ["order_not_found", "already_flat", "idempotency_key_reused"];
    values(
        [
            &RETRYABLE[..],
            &NOTHING_DONE[..],
            &LOGIN_NEEDED[..],
            &decided[..],
        ]
        .concat(),
    )
}

/// Every value of each enum we read or send.
pub fn enum_values() -> Vec<(&'static str, Vec<Value>)> {
    use AccountReadiness as R;
    use AccountUpdates as U;
    use ProductCode as P;
    use SliceStatus as S;
    vec![
        (
            "AccountReadiness",
            values([
                R::Ready,
                R::LoginRequired,
                R::SetupIncomplete,
                R::Unsupported,
            ]),
        ),
        (
            "AccountUpdates",
            values([U::Stream, U::Postback, U::Polling]),
        ),
        (
            "SliceStatus",
            values([S::Accepted, S::Rejected, S::Unknown]),
        ),
        ("Side", values([OrderSide::Buy, OrderSide::Sell])),
        (
            "Product",
            values([P::Mis, P::Carryforward, P::Delivery, P::Mtf]),
        ),
        ("OrderState", order_states()),
        ("OrderType", values(["LIMIT", "MARKET"])),
        ("EventType", values([HOLIDAY, SPECIAL_SESSION])),
        ("SnapshotKind", values([ORDERS, POSITIONS])),
        ("PortfolioKind", values([POSITIONS])),
        ("SliceReason", values(RETRYABLE_SLICES)),
        ("SliceReason", values([NO_SESSION])),
        ("ErrorCode", codes()),
        ("OAuthErrorCode", values(OUR_FAULT)),
        (
            "OAuthErrorCode",
            values(["invalid_grant", "slow_down", "temporarily_unavailable"]),
        ),
    ]
}
