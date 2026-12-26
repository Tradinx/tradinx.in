//! The reads, and the cancel.

use std::collections::HashMap;

use rust_decimal::Decimal;
use serde::Serialize;
use tradinx_core::{OrderState, Product, Side};

use crate::model::FakeOrder;
use crate::reply::{failure, success, Reply};
use crate::world::World;

#[derive(Serialize)]
struct AccountRow<'a> {
    account: &'a str,
    broker: &'a str,
    broker_name: Option<&'a str>,
    tag: Option<&'a str>,
    multiplier: u32,
    supported: bool,
    status: &'a str,
    missing: [String; 0],
    updates: Option<&'a str>,
    static_ip: Option<&'a str>,
    last_login_at: Option<&'a str>,
    session_expires_at: Option<&'a str>,
    seat_assigned: Option<bool>,
    last_update_at: Option<&'a str>,
    warnings: [String; 0],
}

#[derive(Serialize)]
struct Accounts<'a> {
    items: Vec<AccountRow<'a>>,
}

pub fn accounts(world: &World, token: &str) -> Reply {
    let items = world
        .accounts
        .values()
        .filter(|(owner, _)| owner == token)
        .map(|(_, account)| AccountRow {
            account: &account.id,
            broker: &account.broker,
            broker_name: None,
            tag: None,
            multiplier: 1,
            supported: account.supported,
            status: account.status,
            missing: [],
            updates: account.updates,
            static_ip: None,
            last_login_at: None,
            session_expires_at: None,
            seat_assigned: None,
            last_update_at: None,
            warnings: [],
        });
    success(Accounts {
        items: items.collect(),
    })
}

#[derive(Serialize)]
struct Instrument<'a> {
    instrument_token: &'a str,
    tradingsymbol: &'a str,
    exchange: &'a str,
    instrument: Option<&'a str>,
    underlying_symbol: Option<&'a str>,
    expiry: Option<&'a str>,
    lot_size: i64,
    #[serde(with = "crate::number")]
    tick_size: Decimal,
    freeze_qty: Option<i64>,
}

pub fn instrument(world: &World, id: &str) -> Result<Reply, Reply> {
    let found = world.instruments.get(id).ok_or_else(|| {
        failure(
            "instrument_not_found",
            "unknown or expired instrument",
            None,
        )
    })?;
    Ok(success(Instrument {
        instrument_token: &found.id,
        tradingsymbol: &found.id,
        exchange: "TEST",
        instrument: None,
        underlying_symbol: None,
        expiry: None,
        lot_size: found.lot_size,
        tick_size: found.tick_size,
        freeze_qty: found.freeze_qty,
    }))
}

/// The places in the book of this user's orders with this ID or tag.
fn matching(world: &World, token: &str, id: &str, account: Option<&str>) -> Vec<usize> {
    let named = |o: &FakeOrder| {
        o.order_id == id || o.order_tag == id || o.client_tag.as_deref() == Some(id)
    };
    world
        .orders
        .iter()
        .enumerate()
        .filter(|(_, o)| world.owned(token, &o.account).is_ok())
        .filter(|(_, o)| account.is_none_or(|a| a == o.account) && named(o))
        .map(|(index, _)| index)
        .collect()
}

#[derive(Serialize)]
struct OrderRow<'a> {
    order_tag: &'a str,
    order_id: &'a str,
    client_tag: Option<&'a str>,
    account: &'a str,
    instrument_token: &'a str,
    side: &'static str,
    order_type: &'a str,
    product: &'static str,
    quantity: i64,
    #[serde(with = "crate::number")]
    price: Decimal,
    state: &'static str,
    filled_qty: i64,
    #[serde(with = "crate::number::option")]
    average_price: Option<Decimal>,
    status_message: Option<&'a str>,
    created_at: String,
}

fn state_name(state: OrderState) -> &'static str {
    match state {
        OrderState::Submitted => "SUBMITTED",
        OrderState::Open => "OPEN",
        OrderState::TriggerPending => "TRIGGER_PENDING",
        OrderState::PartiallyFilled => "PARTIALLY_FILLED",
        OrderState::Filled => "FILLED",
        OrderState::Cancelled => "CANCELLED",
        OrderState::Rejected => "REJECTED",
        OrderState::Expired => "EXPIRED",
        OrderState::Unknown => "UNKNOWN",
    }
}

fn row(order: &FakeOrder) -> OrderRow<'_> {
    OrderRow {
        order_tag: &order.order_tag,
        order_id: &order.order_id,
        client_tag: order.client_tag.as_deref(),
        account: &order.account,
        instrument_token: &order.instrument,
        side: match order.side {
            Side::Buy => "BUY",
            Side::Sell => "SELL",
        },
        order_type: order.order_type,
        product: match order.product {
            Product::Mis => "MIS",
            Product::Carryforward => "CARRYFORWARD",
            Product::Delivery => "DELIVERY",
            Product::Mtf => "MTF",
        },
        quantity: order.quantity,
        price: order.price,
        state: state_name(order.state),
        filled_qty: order.filled,
        // The fake fills at the price of the order.
        average_price: (order.filled > 0).then_some(order.price),
        status_message: None,
        created_at: order.created_at.to_rfc3339(),
    }
}

pub fn order(
    world: &World,
    token: &str,
    id: &str,
    query: &HashMap<String, String>,
) -> Result<Reply, Reply> {
    if query.keys().any(|k| k != "account") {
        return Err(failure("invalid_query", "unknown parameter", None));
    }
    let account = query.get("account").map(String::as_str);
    if let Some(account) = account {
        world.owned(token, account)?;
    }
    match matching(world, token, id, account)[..] {
        [] => Err(failure("order_not_found", "not in today's book", None)),
        [index] => Ok(success(row(&world.orders[index]))),
        _ => Err(failure("ambiguous_order", "several orders", None)),
    }
}

#[derive(Serialize)]
struct Amended<'a> {
    account: &'a str,
    order_id: &'a str,
    status: &'static str,
    message: Option<&'a str>,
}

pub fn cancel(
    world: &mut World,
    token: &str,
    id: &str,
    query: &HashMap<String, String>,
) -> Result<Reply, Reply> {
    let (Some(account), Some(instrument)) = (query.get("account"), query.get("instrument_token"))
    else {
        return Err(failure("invalid_query", "a parameter is missing", None));
    };
    world.owned(token, account)?;
    let found = matching(world, token, id, Some(account));
    let index = match found[..] {
        [index] if &world.orders[index].instrument == instrument => index,
        _ => {
            let message = "not one order of this account and instrument";
            return Err(failure("invalid_request", message, Some("order_id")));
        }
    };
    let order = &mut world.orders[index];
    if order.state.is_final() {
        return Err(failure("order_not_open", "the order is finished", None));
    }
    order.state = OrderState::Cancelled;
    Ok(success(Amended {
        account,
        order_id: &order.order_id,
        status: "accepted",
        message: None,
    }))
}
