//! The messages of the live stream and the order books, as the client reads
//! them.

use rust_decimal_macros::dec;
use serde::Serialize;
use serde_json::value::to_raw_value;
use serde_json::{json, Value};
use tradinx_cirrus::wire::*;
use tradinx_core::{AccountId, InstrumentId};

use crate::check::Mode;
use crate::samples::{epoch, order, Sample};

fn account() -> AccountId {
    AccountId("x".into())
}

pub fn books(full: bool) -> OrderBooks {
    OrderBooks {
        accounts: vec![AccountOrders {
            account: account(),
            data: vec![order(full)],
        }],
        missing: vec![MissingAccount {
            account: account(),
            code: "no_session".into(),
        }],
    }
}

fn position(full: bool) -> PositionRow {
    PositionRow {
        account: account(),
        instrument_token: InstrumentId("x".into()),
        tradingsymbol: "x".into(),
        product: ProductCode::Mis,
        net_qty: -1,
        average_price: full.then_some(dec!(1.5)),
        multiplier: full.then_some(dec!(1.5)),
        day_pnl: full.then_some(dec!(1.5)),
        ltp: full.then_some(dec!(1.5)),
        prev_close: full.then_some(dec!(1.5)),
        ltp_at: full.then(epoch),
        expiry: full.then(|| "x".into()),
    }
}

fn holding(full: bool) -> HoldingRow {
    HoldingRow {
        account: account(),
        instrument_token: InstrumentId("x".into()),
        tradingsymbol: "x".into(),
        quantity: 1,
        ltp: full.then_some(dec!(1.5)),
        prev_close: full.then_some(dec!(1.5)),
        ltp_at: full.then(epoch),
    }
}

pub fn holdings(full: bool) -> HoldingBooks {
    HoldingBooks {
        accounts: vec![AccountHoldings {
            account: account(),
            data: vec![holding(full)],
        }],
        missing: books(full).missing,
    }
}

pub fn positions(full: bool) -> PositionBooks {
    PositionBooks {
        accounts: vec![AccountPositions {
            account: account(),
            updated_at: full.then(Default::default),
            data: vec![position(full)],
        }],
        missing: books(full).missing,
    }
}

/// The message with its number and type.
fn message(name: &str, body: impl Serialize) -> Value {
    let head = json!(Head {
        seq: 1,
        name: name.into(),
    });
    let body = json!(body);
    let fields = [head, body].into_iter().flat_map(|part| match part {
        Value::Object(fields) => fields,
        other => panic!("{other} is no object"),
    });
    Value::Object(fields.collect())
}

fn rows(kind: &str, data: impl Serialize) -> Rows {
    Rows {
        account: account(),
        kind: kind.into(),
        data: to_raw_value(&data).expect("JSON"),
    }
}

fn samples(full: bool) -> Vec<(&'static str, Value)> {
    let hello = Hello {
        accounts: vec![StreamAccount { account: account() }],
    };
    let missing = Missing {
        account: account(),
        kind: full.then(|| "orders".into()),
        code: "no_session".into(),
    };
    let update = OrderUpdate {
        account: account(),
        data: order(full),
    };
    let orders = message("snapshot", rows(ORDERS, [order(full)]));
    let positions = message("snapshot", rows(POSITIONS, [position(full)]));
    let holdings = message("snapshot", rows(HOLDINGS, [holding(full)]));
    let moved = message("portfolio", rows(POSITIONS, [position(full)]));
    vec![
        ("StreamHello", message("hello", hello)),
        ("StreamSnapshot", orders),
        ("StreamSnapshot", positions),
        ("StreamSnapshot", holdings),
        ("StreamPortfolio", moved),
        ("StreamMissing", message("missing", missing)),
        ("StreamOrderUpdate", message("order_update", update)),
        ("StreamSnapshotDone", message("snapshot_done", json!({}))),
        ("StreamError", message("error", json!({}))),
    ]
}

pub fn messages() -> Vec<Sample> {
    let all = [(true, Mode::Full), (false, Mode::Empty)];
    let all = all.into_iter().flat_map(|(full, mode)| {
        let samples = samples(full).into_iter();
        samples.map(move |(schema, body)| (schema, body, mode))
    });
    all.collect()
}
