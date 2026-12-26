//! The reads, and the cancel.

use std::collections::HashMap;

use rust_decimal::Decimal;
use serde::Serialize;
use tradinx_core::{OrderState, Product, Side};

use crate::model::FakeOrder;
use crate::reply::{failure, success, Reply};
use crate::script::Behaviour;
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

pub fn accounts(world: &World, user: &str) -> Reply {
    let items = world
        .accounts
        .values()
        .filter(|(owner, _)| owner == user)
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
fn matching(world: &World, user: &str, id: &str, account: Option<&str>) -> Vec<usize> {
    let named = |o: &FakeOrder| {
        o.order_id.as_deref() == Some(id)
            || o.order_tag == id
            || o.client_tag.as_deref() == Some(id)
    };
    world
        .orders
        .iter()
        .enumerate()
        .filter(|(_, o)| world.owned(user, &o.account).is_ok())
        .filter(|(_, o)| account.is_none_or(|a| a == o.account) && named(o))
        .map(|(index, _)| index)
        .collect()
}

#[derive(Serialize)]
struct OrderRow<'a> {
    order_tag: &'a str,
    order_id: Option<&'a str>,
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
        order_id: order.order_id.as_deref(),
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
    world: &mut World,
    user: &str,
    id: &str,
    query: &HashMap<String, String>,
) -> Result<Reply, Reply> {
    if query.keys().any(|k| k != "account") {
        return Err(failure("invalid_query", "unknown parameter", None));
    }
    let account = query.get("account").map(String::as_str);
    if let Some(account) = account {
        world.owned(user, account)?;
    }
    let mut found = matching(world, user, id, account);
    found.retain(|index| !world.is_missed(*index));
    match found[..] {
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
    message: Option<String>,
    reason: Option<&'static str>,
}

fn invalid(message: &str, field: &str) -> Reply {
    failure("invalid_request", message, Some(field))
}

/// The one order the cancel names, checked as far as the API checks it.
fn cancellable(
    world: &World,
    user: &str,
    id: &str,
    query: &HashMap<String, String>,
) -> Result<usize, Reply> {
    let (Some(account), Some(instrument)) = (query.get("account"), query.get("instrument_token"))
    else {
        return Err(failure("invalid_query", "a parameter is missing", None));
    };
    world.owned(user, account)?;
    let index = match matching(world, user, id, Some(account))[..] {
        [index] if &world.orders[index].instrument == instrument => index,
        _ => return Err(invalid("not one order of this account", "order_id")),
    };
    let order = &world.orders[index];
    if order.order_id.is_none() {
        return Err(invalid("not yet acknowledged by the broker", "order_id"));
    }
    if order.state.is_final() {
        return Err(failure("order_not_open", "the order is finished", None));
    }
    // Not compared with the open units, as the API does not do it either.
    let units: Option<i64> = query.get("quantity").and_then(|q| q.parse().ok());
    if units.is_none_or(|units| !(1..=order.quantity).contains(&units)) {
        return Err(invalid("not units of this order", "quantity"));
    }
    Ok(index)
}

/// The status and reason of the answer, and whether the order is cancelled.
fn verdict(
    can_trade: bool,
    behaviour: Option<&Behaviour>,
) -> (&'static str, Option<&'static str>, bool) {
    match behaviour {
        _ if !can_trade => ("rejected", Some("no_session"), false),
        Some(Behaviour::RefuseCancel { reason }) => ("rejected", Some(reason), false),
        Some(Behaviour::UnknownCancel { done }) => ("unknown", Some("broker_timeout"), *done),
        _ => ("accepted", None, true),
    }
}

pub fn cancel(
    world: &mut World,
    user: &str,
    id: &str,
    query: &HashMap<String, String>,
    behaviour: Option<&Behaviour>,
) -> Result<Reply, Reply> {
    let index = cancellable(world, user, id, query)?;
    let account = world.orders[index].account.clone();
    let can_trade = world.owned(user, &account)?.can_trade();
    let (status, reason, done) = verdict(can_trade, behaviour);
    let order = &mut world.orders[index];
    if done {
        order.state = OrderState::Cancelled;
    }
    Ok(success(Amended {
        account: &account,
        order_id: order.order_id.as_deref().unwrap_or_default(),
        status,
        message: reason.map(|r| format!("the cancel was not confirmed: {r}")),
        reason,
    }))
}
