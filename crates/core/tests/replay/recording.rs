//! Reads recorded order histories: files of JSON lines, one line for one account
//! on one day.
//!
//! A line has `orders` and `events`. An event names its order by `order`, and the
//! order that the broker knows by `broker_order`. All times are times of day in
//! India, and a `_day` counts from the day of the line.
//!
//! What a recording cannot say is filled in like this:
//! - The size of a lot is the largest number that divides all quantities of the
//!   contract on that day.
//! - The broker's time is known for the last change of an order only. An earlier
//!   change was not later than that, and not later than when it was heard.
//! - One order of the broker is for one contract. When two rows of it name the
//!   contract in two ways, the first name counts for both.
//! - The lead starts the day flat, but for orders that had filled before it.

use std::collections::BTreeMap;

use chrono::{DateTime, Days, NaiveDate, NaiveTime, TimeDelta, Utc};
use rust_decimal::Decimal;
use serde::Deserialize;
use tradinx_core::{InstrumentId, LeadOrder, OrderState, PositionKey, Product, Segment, Side};

use crate::history::{order_id, History, Update};

const INDIA_OFFSET_MINUTES: i64 = 5 * 60 + 30;

#[derive(Deserialize)]
pub struct Line {
    pub account: u32,
    pub day: u32,
    orders: Vec<Order>,
    events: Vec<Event>,
}

#[derive(Deserialize)]
struct Order {
    order: u32,
    side: String,
    product: String,
    symbol: String,
    created: NaiveTime,
    created_day: i64,
    broker_time: Option<NaiveTime>,
    broker_time_day: Option<i64>,
    before: Option<Before>,
}

/// How the order stood when the day began.
#[derive(Deserialize)]
struct Before {
    state: String,
    filled: i64,
}

#[derive(Deserialize)]
struct Event {
    t: NaiveTime,
    order: u32,
    broker_order: Option<u32>,
    state: String,
    filled: i64,
    quantity: i64,
    average_price: Option<Decimal>,
}

/// The day that every line is played on.
fn date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2027, 1, 15).unwrap()
}

fn day(offset: i64) -> NaiveDate {
    let days = Days::new(offset.unsigned_abs());
    if offset < 0 {
        date() - days
    } else {
        date() + days
    }
}

fn moment(offset: i64, time: NaiveTime) -> DateTime<Utc> {
    (day(offset).and_time(time) - TimeDelta::minutes(INDIA_OFFSET_MINUTES)).and_utc()
}

impl Line {
    pub fn history(&self) -> Result<History, String> {
        let orders: BTreeMap<u32, &Order> = self.orders.iter().map(|o| (o.order, o)).collect();
        let names = self.names(&orders)?;
        let lots = self.lots(&orders, &names)?;
        let row = |order: &Order, event: &Event| -> Result<LeadOrder, String> {
            let name = names[&order.symbol].as_str();
            lead_order(order, event, name, lots[name])
        };
        let places = self.events.iter().enumerate();
        let last: BTreeMap<u32, usize> =
            places.map(|(place, event)| (event.order, place)).collect();
        let updates = self.events.iter().enumerate().map(|(place, event)| {
            let order = find(&orders, event.order)?;
            let (at, row) = (moment(0, event.t), row(order, event)?);
            let broker_updated_at = match last[&event.order] == place {
                true => row.broker_updated_at,
                false => row.broker_updated_at.map(|time| time.min(at)),
            };
            Ok(Update {
                at,
                tag: event.order,
                created: moment(order.created_day, order.created),
                order: LeadOrder {
                    broker_updated_at,
                    ..row
                },
            })
        });
        let earlier = self.orders.iter().filter_map(|order| {
            let event = self.before(order)?;
            Some(row(order, &event))
        });
        Ok(History {
            earlier: earlier.collect::<Result<_, _>>()?,
            updates: updates.collect::<Result<_, String>>()?,
        })
    }

    /// How an earlier order stood when the day began.
    fn before(&self, order: &Order) -> Option<Event> {
        let before = order.before.as_ref()?;
        let own = self
            .events
            .iter()
            .filter(|event| event.order == order.order);
        Some(Event {
            t: NaiveTime::MIN,
            order: order.order,
            broker_order: own.filter_map(|event| event.broker_order).next_back(),
            state: before.state.clone(),
            filled: before.filled,
            quantity: before.filled,
            average_price: None,
        })
    }

    /// The name that is used for each contract.
    fn names(&self, orders: &BTreeMap<u32, &Order>) -> Result<BTreeMap<String, String>, String> {
        let own = self.orders.iter().map(|order| &order.symbol);
        let mut names: BTreeMap<String, String> = own.map(|id| (id.clone(), id.clone())).collect();
        let mut first: BTreeMap<(i64, u32), String> = BTreeMap::new();
        for event in &self.events {
            let order = find(orders, event.order)?;
            let Some(number) = event.broker_order else {
                continue;
            };
            let name = names[&order.symbol].clone();
            let known = first
                .entry((order.created_day, number))
                .or_insert(name.clone());
            for used in names.values_mut().filter(|used| **used == name) {
                used.clone_from(known);
            }
        }
        Ok(names)
    }

    fn lots(
        &self,
        orders: &BTreeMap<u32, &Order>,
        names: &BTreeMap<String, String>,
    ) -> Result<BTreeMap<String, i64>, String> {
        let mut lots: BTreeMap<String, i64> = BTreeMap::new();
        for order in &self.orders {
            let units = order.before.as_ref().map_or(0, |before| before.filled);
            let lot = lots.entry(names[&order.symbol].clone()).or_default();
            *lot = divisor(*lot, units);
        }
        for event in &self.events {
            let name = &names[&find(orders, event.order)?.symbol];
            let lot = lots.entry(name.clone()).or_default();
            *lot = divisor(divisor(*lot, event.quantity), event.filled);
        }
        Ok(lots.into_iter().map(|(id, lot)| (id, lot.max(1))).collect())
    }
}

fn find<'a>(orders: &BTreeMap<u32, &'a Order>, order: u32) -> Result<&'a Order, String> {
    let found = orders.get(&order).copied();
    found.ok_or_else(|| format!("order {order} is missing"))
}

fn divisor(a: i64, b: i64) -> i64 {
    if b == 0 {
        a.abs()
    } else {
        divisor(b, a % b)
    }
}

/// The form in which the service gives a row to the rules.
fn lead_order(
    order: &Order,
    event: &Event,
    name: &str,
    lot_size: i64,
) -> Result<LeadOrder, String> {
    let created_on = day(order.created_day);
    let last_change = order
        .broker_time
        .zip(order.broker_time_day)
        .map(|(time, offset)| moment(offset, time));
    Ok(LeadOrder {
        order_id: event
            .broker_order
            .map(|number| order_id(created_on, number)),
        key: PositionKey {
            instrument: InstrumentId(name.to_string()),
            product: product(&order.product)?,
        },
        side: side(&order.side)?,
        state: state(&event.state)?,
        filled_units: event.filled,
        average_price: event.average_price,
        broker_updated_at: last_change,
        lot_size,
        segment: Some(Segment::Options),
        client_tag: None,
        partner_client_id: None,
    })
}

fn side(name: &str) -> Result<Side, String> {
    match name {
        "BUY" => Ok(Side::Buy),
        "SELL" => Ok(Side::Sell),
        _ => Err(format!("side {name}")),
    }
}

fn product(name: &str) -> Result<Product, String> {
    match name {
        "MIS" => Ok(Product::Mis),
        "CARRYFORWARD" => Ok(Product::Carryforward),
        "DELIVERY" => Ok(Product::Delivery),
        "MTF" => Ok(Product::Mtf),
        _ => Err(format!("product {name}")),
    }
}

fn state(name: &str) -> Result<OrderState, String> {
    match name {
        "SUBMITTED" => Ok(OrderState::Submitted),
        "OPEN" => Ok(OrderState::Open),
        "TRIGGER_PENDING" => Ok(OrderState::TriggerPending),
        "PARTIALLY_FILLED" => Ok(OrderState::PartiallyFilled),
        "FILLED" => Ok(OrderState::Filled),
        "CANCELLED" => Ok(OrderState::Cancelled),
        "REJECTED" => Ok(OrderState::Rejected),
        "EXPIRED" => Ok(OrderState::Expired),
        "UNKNOWN" => Ok(OrderState::Unknown),
        _ => Err(format!("state {name}")),
    }
}
