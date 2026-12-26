//! `POST /v1/positions/exit`: never more than is open less the exits working.

use serde::{Deserialize, Serialize};
use tradinx_core::{Product, Side};

use crate::model::{FakeAccount, FakeInstrument};
use crate::place::{product_of, send_slice, slices, Plan, Slice, Terms};
use crate::reply::{failure, success, Reply};
use crate::script::Behaviour;
use crate::world::World;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    account: String,
    instrument_token: String,
    product: String,
    quantity: Option<i64>,
    // Market protection only changes the price, which this fake does not.
    #[serde(rename = "market_protection")]
    _market_protection: Option<bool>,
}

#[derive(Serialize)]
struct Exited<'a> {
    account: &'a str,
    instrument_token: &'a str,
    product: &'a str,
    net_qty: i64,
    working_exit_qty: i64,
    exit_qty: i64,
    side: &'static str,
    cancelled_triggers: [String; 0],
    cancelled_brackets: [String; 0],
    protection_errors: Vec<&'static str>,
    results: Vec<Slice>,
}

/// The position to close, as the broker has it.
struct Position {
    account: FakeAccount,
    instrument: FakeInstrument,
    product: Product,
    net: i64,
    working: i64,
}

impl Position {
    fn exit_side(&self) -> Side {
        if self.net > 0 {
            Side::Sell
        } else {
            Side::Buy
        }
    }
}

fn read_position(world: &World, user: &str, body: &Body) -> Result<Position, Reply> {
    let account = world.owned(user, &body.account)?.clone();
    let instrument = world
        .instruments
        .get(&body.instrument_token)
        .ok_or_else(|| {
            failure(
                "invalid_request",
                "unknown instrument",
                Some("instrument_token"),
            )
        })?
        .clone();
    if !account.can_trade() {
        let message = "the positions of the broker cannot be read";
        return Err(failure("service_unavailable", message, None));
    }
    let product = product_of(&body.product)?;
    let net = world.position(&account.id, &instrument.id, product);
    let side = if net > 0 { Side::Sell } else { Side::Buy };
    let working = world
        .orders
        .iter()
        .filter(|o| o.account == account.id && o.instrument == instrument.id)
        .filter(|o| o.product == product && o.side == side)
        .map(|o| o.open_units())
        .sum();
    Ok(Position {
        account,
        instrument,
        product,
        net,
        working,
    })
}

/// The units to send.
fn size(position: &Position, asked: Option<i64>) -> Result<i64, Reply> {
    let lot = position.instrument.lot_size;
    let quantity_refused = |message| failure("invalid_request", message, Some("quantity"));
    if asked.is_some_and(|q| q < 1 || lot < 1 || q % lot != 0) {
        return Err(quantity_refused("not whole lots"));
    }
    if position.net == 0 {
        return Err(failure("already_flat", "no open position", None));
    }
    let left = position.net.abs() - position.working;
    if left <= 0 {
        let code = match asked {
            Some(_) => "exit_already_working",
            None => "already_flat",
        };
        return Err(failure(code, "exits already working cover it", None));
    }
    match asked {
        Some(quantity) if quantity < left => Ok(quantity),
        _ if left % lot == 0 => Ok(left),
        _ => Err(failure(
            "partial_lot_position",
            &format!("{left} units are not whole lots"),
            None,
        )),
    }
}

pub fn exit(
    world: &mut World,
    user: &str,
    body: &[u8],
    behaviour: Option<&Behaviour>,
) -> Result<Reply, Reply> {
    let body: Body = serde_json::from_slice(body)
        .map_err(|e| failure("malformed_json", &e.to_string(), None))?;
    let position = read_position(world, user, &body)?;
    let units = size(&position, body.quantity)?;
    let terms = Terms {
        instrument: &position.instrument,
        side: position.exit_side(),
        product: position.product,
        order_type: "MARKET",
        price: Default::default(),
        client_tag: None,
    };
    let mut results = Vec::new();
    for quantity in slices(units, &position.instrument) {
        let plan = Plan {
            order_index: 0,
            account: &position.account,
            quantity,
            behaviour,
            is_first: results.is_empty(),
        };
        results.push(send_slice(world, &terms, &plan));
    }
    Ok(success(Exited {
        account: &body.account,
        instrument_token: &body.instrument_token,
        product: &body.product,
        net_qty: position.net,
        working_exit_qty: position.working,
        exit_qty: units,
        side: match terms.side {
            Side::Buy => "BUY",
            Side::Sell => "SELL",
        },
        cancelled_triggers: [],
        cancelled_brackets: [],
        protection_errors: match behaviour {
            Some(Behaviour::LeaveProtection) => vec!["the stop could not be removed"],
            _ => vec![],
        },
        results,
    }))
}
