//! The reads, and the cancel.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use tradinx_core::OrderState;

use crate::model::FakeOrder;
use crate::reply::{accepted, failure, success, Reply};
use crate::script::Behaviour;
use crate::world::World;

#[derive(Serialize)]
struct AccountRow<'a> {
    account: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    broker: Option<&'a str>,
    broker_name: Option<&'a str>,
    tag: Option<&'a str>,
    #[serde(with = "crate::number")]
    multiplier: Decimal,
    supported: bool,
    status: &'a str,
    missing: [String; 0],
    updates: Option<&'a str>,
    static_ip: Option<&'a str>,
    last_login_at: Option<&'a str>,
    session_expires_at: Option<&'a str>,
    seat_assigned: Option<bool>,
    last_update_at: Option<String>,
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
        .flat_map(|(_, account)| {
            let second = account.second_broker.as_deref();
            let second = second.map(|broker| (account, Some(broker)));
            [(account, account.broker.as_deref())]
                .into_iter()
                .chain(second)
        })
        .map(|(account, broker)| AccountRow {
            account: &account.id,
            broker,
            broker_name: account.broker_name.as_deref(),
            tag: None,
            multiplier: account.multiplier,
            supported: account.supported,
            status: account.status,
            missing: [],
            updates: account.updates,
            static_ip: None,
            last_login_at: None,
            session_expires_at: None,
            seat_assigned: None,
            last_update_at: world.orders_read_at(&account.id).map(|at| at.to_rfc3339()),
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
    option_type: Option<&'a str>,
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
        tradingsymbol: found.symbol.as_ref().unwrap_or(&found.id),
        exchange: &found.exchange,
        instrument: found.kind.as_deref(),
        underlying_symbol: found.underlying_symbol.as_deref(),
        expiry: found.expiry.as_deref(),
        option_type: found.option_type.as_deref(),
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
        .filter(|(_, o)| account.is_none_or(|a| a == o.account) && named(o) && !o.is_unseen)
        .map(|(index, _)| index)
        .collect()
}

#[derive(Serialize)]
struct Book<'a, T> {
    account: &'a str,
    updated_at: Option<String>,
    data: Vec<T>,
}

#[derive(Serialize)]
struct NoBook<'a> {
    account: &'a str,
    code: &'static str,
    reason: &'static str,
}

#[derive(Serialize)]
struct Books<'a, T> {
    accounts: Vec<Book<'a, T>>,
    missing: Vec<NoBook<'a>>,
}

/// `GET /v1/portfolio/orders`, `positions` and `holdings`. The other kinds are not here.
pub fn books(
    world: &World,
    user: &str,
    kind: &str,
    query: &HashMap<String, String>,
) -> Result<Reply, Reply> {
    if !["orders", "positions", "holdings"].contains(&kind) || query.keys().any(|k| k != "account")
    {
        return Err(failure("invalid_query", "not in this fake", None));
    }
    let asked = query.get("account");
    if let Some(account) = asked {
        world.owned(user, account)?;
    }
    let all = world.accounts_of(user);
    let all = all.filter(|account| asked.is_none_or(|id| *id == account.id));
    let (known, unknown): (Vec<_>, Vec<_>) = all.partition(|account| account.can_trade());
    let known = known.into_iter().map(|account| account.id.as_str());
    let missing = unknown.into_iter().map(|account| NoBook {
        account: &account.id,
        code: "no_session",
        reason: "log in to the broker",
    });
    let missing = missing.collect();
    if kind == "orders" {
        let accounts = known.map(|account| Book {
            account,
            updated_at: None,
            data: world.order_rows(account),
        });
        let accounts = accounts.collect();
        return Ok(success(Books { accounts, missing }));
    }
    if kind == "holdings" {
        let accounts = known.map(|account| Book {
            account,
            updated_at: Some(world.positions_read_at(account).to_rfc3339()),
            data: world.holding_rows(account),
        });
        let accounts = accounts.collect();
        return Ok(success(Books { accounts, missing }));
    }
    let accounts = known.map(|account| Book {
        account,
        updated_at: Some(world.positions_read_at(account).to_rfc3339()),
        data: world.position_rows(account),
    });
    let accounts = accounts.collect();
    Ok(success(Books { accounts, missing }))
}

impl World {
    pub fn orders_read_at(&self, account: &str) -> Option<DateTime<Utc>> {
        self.read_orders.get(account).copied()
    }

    /// Reads the order book of an account from the broker, unless a test stops
    /// that. Cirrus then lists what it had missed.
    pub fn read_orders_again(&mut self, account: &str) {
        if self.unread_books.contains(account) {
            return;
        }
        let now = self.time_of_day();
        self.read_orders.insert(account.into(), now);
        let is_book_short = self.is_book_short;
        let own = self.orders.iter_mut().filter(|row| row.account == account);
        own.for_each(|order| order.is_unseen &= is_book_short);
    }
}

/// `POST /v1/portfolio/refresh`. With `is_lost` nothing comes of it.
pub fn refresh(
    world: &mut World,
    user: &str,
    query: &HashMap<String, String>,
    is_lost: bool,
) -> Result<Reply, Reply> {
    if query.keys().any(|k| k != "account") {
        return Err(failure("invalid_query", "unknown parameter", None));
    }
    let asked = query.get("account");
    if let Some(account) = asked {
        world.owned(user, account)?;
    }
    let all = world.accounts_of(user).filter(|row| row.can_trade());
    let all = all.filter(|row| asked.is_none_or(|id| *id == row.id));
    let all: Vec<String> = all.map(|row| row.id.clone()).collect();
    for account in all.iter().filter(|_| !is_lost) {
        world.read_again(account);
    }
    Ok(accepted(Refreshing {
        requested: all.len(),
    }))
}

#[derive(Serialize)]
struct Refreshing {
    requested: usize,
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
        [index] => Ok(success(world.order_row(&world.orders[index]))),
        _ => Err(failure("ambiguous_order", "several orders", None)),
    }
}

#[derive(Serialize)]
struct Amended<'a> {
    account: &'a str,
    order_id: &'a str,
    status: &'static str,
    message: Option<&'a str>,
    reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    split_orders: Vec<PartRow<'a>>,
}

/// One of the orders that the broker made out of the named one.
#[derive(Serialize)]
struct PartRow<'a> {
    order_id: &'a str,
    status: &'static str,
    message: Option<&'a str>,
    reason: Option<&'static str>,
}

fn invalid(message: &str, field: &str) -> Reply {
    failure("invalid_request", message, Some(field))
}

/// True for an order that the broker made out of the one with this ID.
fn is_part_of(order: &FakeOrder, id: &str) -> bool {
    let placed = order.split_from.as_ref();
    placed.is_some_and(|from| from.order_id.as_deref() == Some(id))
}

/// The open orders the cancel is for, checked as far as the API checks it. It
/// is one, or every open part of one that the broker has split.
fn cancellable(
    world: &World,
    user: &str,
    id: &str,
    query: &HashMap<String, String>,
) -> Result<Vec<usize>, Reply> {
    let (Some(account), Some(instrument)) = (query.get("account"), query.get("instrument_token"))
    else {
        return Err(failure("invalid_query", "a parameter is missing", None));
    };
    world.owned(user, account)?;
    let own = matching(world, user, id, Some(account));
    let orders = world.orders.iter().enumerate();
    let parts = orders.filter(|(_, order)| order.account == *account && is_part_of(order, id));
    let parts: Vec<_> = parts.map(|(index, _)| index).collect();
    let all = match own[..] {
        [] if !parts.is_empty() => parts,
        [_] => own,
        _ => vec![],
    };
    let is_right = |index: &usize| &world.orders[*index].instrument == instrument;
    if all.is_empty() || !all.iter().all(is_right) {
        return Err(invalid("not one order of this account", "order_id"));
    }
    let order = &world.orders[all[0]];
    if order.order_id.is_none() {
        return Err(invalid("not yet acknowledged by the broker", "order_id"));
    }
    let is_open = |index: &usize| !world.orders[*index].state.is_final();
    let open: Vec<_> = all.iter().copied().filter(is_open).collect();
    if open.is_empty() {
        return Err(failure("order_not_open", "the order is finished", None));
    }
    // Not compared with the open units, as the API does not do it either.
    let placed = match &order.split_from {
        Some(from) if is_part_of(order, id) => from.quantity,
        _ => order.quantity,
    };
    let units: Option<i64> = query.get("quantity").and_then(|q| q.parse().ok());
    if units.is_none_or(|units| !(1..=placed).contains(&units)) {
        return Err(invalid("not units of this order", "quantity"));
    }
    Ok(open)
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
    let all = cancellable(world, user, id, query)?;
    let account = world.orders[all[0]].account.clone();
    let can_trade = world.owned(user, &account)?.can_trade();
    let (status, reason, done) = verdict(can_trade, behaviour);
    if done {
        for index in &all {
            world.alter(*index, |order| order.state = OrderState::Cancelled);
        }
    }
    let message = reason.map(|r| format!("the cancel was not confirmed: {r}"));
    let first = &world.orders[all[0]];
    let parts = all.iter().map(|index| &world.orders[*index]);
    let parts = parts.filter(|order| is_part_of(order, id));
    let parts = parts.map(|order| PartRow {
        order_id: order.order_id.as_deref().unwrap_or_default(),
        status,
        message: message.as_deref(),
        reason,
    });
    Ok(success(Amended {
        account: &account,
        order_id: match is_part_of(first, id) {
            true => id,
            false => first.order_id.as_deref().unwrap_or_default(),
        },
        status,
        message: message.as_deref(),
        reason,
        split_orders: parts.collect(),
    }))
}
