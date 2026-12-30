//! `POST /v1/orders`: the whole request is checked first, then each order is
//! placed in each account, in slices.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use tradinx_core::{OrderState, Product, Side};

use crate::model::{FakeAccount, FakeInstrument};
use crate::reply::{failure, success, Reply};
use crate::script::Behaviour;
use crate::world::{NewOrder, World};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    orders: Vec<Input>,
    #[serde(default)]
    use_multiplier: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    instrument_token: String,
    side: String,
    order_type: String,
    product: String,
    quantity: i64,
    #[serde(default, with = "crate::number")]
    price: Decimal,
    accounts: Vec<String>,
    client_tag: Option<String>,
    // The real API takes it; this fake does nothing with it.
    #[serde(rename = "market_protection")]
    _market_protection: Option<bool>,
}

#[derive(Serialize)]
pub struct Slice {
    pub order_index: usize,
    pub account: String,
    pub instrument_token: String,
    pub order_tag: Option<String>,
    pub quantity: i64,
    pub status: &'static str,
    pub order_id: Option<String>,
    pub message: Option<String>,
    pub order_type: &'static str,
    #[serde(with = "crate::number")]
    pub price: Decimal,
    pub reason: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client_tag: Option<String>,
}

#[derive(Serialize)]
struct Placed {
    results: Vec<Slice>,
    accepted: usize,
    rejected: usize,
    unknown: usize,
}

fn invalid(message: &str, field: &str) -> Reply {
    failure("invalid_request", message, Some(field))
}

pub fn side_of(text: &str) -> Result<Side, Reply> {
    match text {
        "BUY" => Ok(Side::Buy),
        "SELL" => Ok(Side::Sell),
        _ => Err(failure("malformed_json", "not a side", None)),
    }
}

pub fn product_of(text: &str) -> Result<Product, Reply> {
    match text {
        "MIS" => Ok(Product::Mis),
        "CARRYFORWARD" => Ok(Product::Carryforward),
        "DELIVERY" => Ok(Product::Delivery),
        "MTF" => Ok(Product::Mtf),
        _ => Err(failure("malformed_json", "not a product", None)),
    }
}

fn order_type_of(text: &str) -> Result<&'static str, Reply> {
    match text {
        "LIMIT" => Ok("LIMIT"),
        "MARKET" => Ok("MARKET"),
        _ => Err(failure("malformed_json", "not an order type here", None)),
    }
}

fn is_tag(text: &str) -> bool {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "_.:-".contains(c);
    (1..=64).contains(&text.len()) && text.chars().all(allowed)
}

/// One checked order of the request.
struct Order {
    input: Input,
    instrument: FakeInstrument,
    side: Side,
    product: Product,
    order_type: &'static str,
    /// Whole lots.
    units: i64,
}

fn check(world: &World, user: &str, input: Input) -> Result<Order, Reply> {
    let instrument = world
        .instruments
        .get(&input.instrument_token)
        .ok_or_else(|| invalid("unknown instrument", "instrument_token"))?
        .clone();
    if input.accounts.is_empty() {
        return Err(invalid("no account", "accounts"));
    }
    for account in &input.accounts {
        world.owned(user, account)?;
    }
    if input.client_tag.as_deref().is_some_and(|tag| !is_tag(tag)) {
        return Err(invalid("not a client tag", "client_tag"));
    }
    if input.price < Decimal::ZERO {
        return Err(invalid("below 0", "price"));
    }
    if !(input.price % instrument.tick_size).is_zero() {
        return Err(invalid("not on the tick", "price"));
    }
    let lot = instrument.lot_size;
    let units = if lot > 0 {
        input.quantity / lot * lot
    } else {
        0
    };
    if units <= 0 {
        return Err(invalid("less than one lot", "quantity"));
    }
    Ok(Order {
        side: side_of(&input.side)?,
        product: product_of(&input.product)?,
        order_type: order_type_of(&input.order_type)?,
        input,
        instrument,
        units,
    })
}

/// The sizes of the slices of an order.
pub fn slices(units: i64, instrument: &FakeInstrument) -> Vec<i64> {
    let lot = instrument.lot_size;
    let size = instrument
        .freeze_qty
        .map(|freeze| freeze / lot * lot)
        .filter(|size| *size > 0)
        .unwrap_or(units);
    let mut left = units;
    let mut sizes = Vec::new();
    while left > 0 {
        sizes.push(left.min(size));
        left -= size;
    }
    sizes
}

/// What one slice gets: the order, its account and size, and the script.
pub struct Plan<'a> {
    pub order_index: usize,
    pub account: &'a FakeAccount,
    pub quantity: i64,
    pub behaviour: Option<&'a Behaviour>,
    pub is_first: bool,
}

pub struct Terms<'a> {
    pub instrument: &'a FakeInstrument,
    pub side: Side,
    pub product: Product,
    pub order_type: &'static str,
    pub price: Decimal,
    pub client_tag: Option<&'a str>,
}

/// The answer for one slice, before anything happens to it.
fn blank(terms: &Terms<'_>, plan: &Plan<'_>) -> Slice {
    let market = terms.order_type == "MARKET" || terms.price.is_zero();
    Slice {
        order_index: plan.order_index,
        account: plan.account.id.clone(),
        instrument_token: terms.instrument.id.clone(),
        order_tag: None,
        quantity: plan.quantity,
        status: "rejected",
        order_id: None,
        message: None,
        order_type: "LIMIT",
        price: if market {
            terms.instrument.last_price
        } else {
            terms.price
        },
        reason: None,
        client_tag: terms.client_tag.map(String::from),
    }
}

/// Why the slice never gets to the broker, if it does not.
fn refusal(plan: &Plan<'_>) -> Option<(&'static str, String)> {
    if !plan.account.can_trade() {
        return Some(("no_session", "the account cannot trade".into()));
    }
    match plan.behaviour {
        Some(Behaviour::RefuseSlice { reason }) if plan.is_first => {
            Some((reason, format!("refused by the script: {reason}")))
        }
        _ => None,
    }
}

/// Nobody can sell more shares than there are, less those that open orders sell.
fn not_owned(world: &World, terms: &Terms<'_>, plan: &Plan<'_>) -> Option<(&'static str, String)> {
    if terms.product != Product::Delivery || terms.side != Side::Sell {
        return None;
    }
    let (account, id) = (&plan.account.id, &terms.instrument.id);
    let open = world.orders.iter().filter(|order| {
        order.account == *account
            && order.instrument == *id
            && order.product == terms.product
            && order.side == terms.side
    });
    let open: i64 = open.map(|order| order.open_units()).sum();
    let is_enough = world.owned_shares(account, id) - open >= plan.quantity;
    (!is_enough).then(|| ("broker_rejected", "Insufficient holdings".into()))
}

fn add_to_book(world: &mut World, terms: &Terms<'_>, plan: &Plan<'_>, price: Decimal) -> usize {
    let index = world.open_order(NewOrder {
        account: &plan.account.id,
        instrument: &terms.instrument.id,
        product: terms.product,
        side: terms.side,
        order_type: "LIMIT",
        quantity: plan.quantity,
        price,
        client_tag: terms.client_tag,
    });
    world.orders[index].app = world.app_id();
    index
}

/// The broker has the order and fills it as scripted.
fn reach_broker(world: &mut World, plan: &Plan<'_>, index: usize) {
    world.placed += 1;
    match plan.behaviour {
        Some(Behaviour::RestUnfilled | Behaviour::RestUnseen) => {}
        Some(Behaviour::FillPart(units)) => world.fill(index, *units),
        _ => world.fill(index, plan.quantity),
    }
}

/// Whether the scripted slice is answered `unknown`, and if so what its order
/// stays as; None for an order that the broker has already.
fn unknown(plan: &Plan<'_>) -> Option<Option<OrderState>> {
    match plan.behaviour {
        Some(Behaviour::UnknownSlice { state }) if plan.is_first => Some(Some(*state)),
        Some(Behaviour::LateLookup { .. }) if plan.is_first => Some(None),
        _ => None,
    }
}

/// Sends one slice to the broker, or does not.
pub fn send_slice(world: &mut World, terms: &Terms<'_>, plan: &Plan<'_>) -> Slice {
    let mut slice = blank(terms, plan);
    let refused = refusal(plan).or_else(|| not_owned(world, terms, plan));
    if let Some((reason, message)) = refused {
        slice.reason = Some(reason);
        slice.message = Some(message);
        return slice;
    }
    let index = add_to_book(world, terms, plan, slice.price);
    let unsettled = unknown(plan);
    match unsettled {
        Some(Some(state)) => {
            world.alter(index, |order| (order.state, order.order_id) = (state, None));
        }
        _ => reach_broker(world, plan, index),
    }
    slice.order_tag = Some(world.orders[index].order_tag.clone());
    if unsettled.is_some() {
        slice.status = "unknown";
        slice.reason = Some("broker_timeout");
        slice.message = Some("the broker did not answer".into());
        if let Some(Behaviour::LateLookup { misses }) = plan.behaviour {
            let tag = world.orders[index].order_tag.clone();
            world.hide(&tag, *misses);
        }
    } else {
        slice.status = "accepted";
        slice.order_id = world.orders[index].order_id.clone();
    }
    slice
}

/// The units for this account, in whole lots.
fn scaled(order: &Order, account: &FakeAccount, use_multiplier: bool) -> i64 {
    if !use_multiplier {
        return order.units;
    }
    let lot = Decimal::from(order.instrument.lot_size);
    let lots = (Decimal::from(order.units) / lot * account.multiplier).floor();
    i64::try_from(lots * lot).expect("units")
}

fn place_order(
    world: &mut World,
    index: usize,
    order: &Order,
    use_multiplier: bool,
    behaviour: Option<&Behaviour>,
) -> Vec<Slice> {
    let terms = Terms {
        instrument: &order.instrument,
        side: order.side,
        product: order.product,
        order_type: order.order_type,
        price: order.input.price,
        client_tag: order.input.client_tag.as_deref(),
    };
    let mut results = Vec::new();
    for account_id in &order.input.accounts {
        let Some((_, account)) = world.accounts.get(account_id).cloned() else {
            continue;
        };
        let units = scaled(order, &account, use_multiplier);
        for quantity in slices(units, &order.instrument) {
            let plan = Plan {
                order_index: index,
                account: &account,
                quantity,
                behaviour,
                is_first: index == 0 && results.is_empty(),
            };
            results.push(send_slice(world, &terms, &plan));
        }
    }
    results
}

pub fn place(
    world: &mut World,
    user: &str,
    body: &[u8],
    behaviour: Option<&Behaviour>,
) -> Result<Reply, Reply> {
    let body: Body = serde_json::from_slice(body)
        .map_err(|e| failure("malformed_json", &e.to_string(), None))?;
    if body.orders.is_empty() {
        return Err(invalid("no order", "orders"));
    }
    let use_multiplier = body.use_multiplier;
    let checked = body
        .orders
        .into_iter()
        .map(|input| check(world, user, input))
        .collect::<Result<Vec<_>, _>>()?;
    let mut results = Vec::new();
    for (index, order) in checked.iter().enumerate() {
        results.extend(place_order(world, index, order, use_multiplier, behaviour));
    }
    let count = |status| results.iter().filter(|s| s.status == status).count();
    let (accepted, rejected, unknown) = (count("accepted"), count("rejected"), count("unknown"));
    Ok(success(Placed {
        results,
        accepted,
        rejected,
        unknown,
    }))
}
