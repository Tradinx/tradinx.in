//! Orders as the API writes them.

use chrono::SecondsFormat;
use rust_decimal::Decimal;
use serde::Serialize;
use tradinx_core::{OrderState, Product, Side};

use crate::model::FakeOrder;
use crate::world::{BrokerClock, World};

#[derive(Serialize)]
pub struct OrderRow<'a> {
    order_tag: &'a str,
    order_id: Option<&'a str>,
    client_tag: Option<&'a str>,
    partner_client_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    split_from: Option<SplitRow<'a>>,
    username: &'a str,
    account: &'a str,
    broker: &'a str,
    instrument_token: &'a str,
    tradingsymbol: &'a str,
    instrument_type: Option<&'a str>,
    lot_size: Option<i64>,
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
    broker_updated_at: Option<String>,
    created_at: String,
    status_history: [String; 0],
}

#[derive(Serialize)]
struct SplitRow<'a> {
    order_id: Option<&'a str>,
    order_tag: &'a str,
    quantity: i64,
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

pub fn product_name(product: Product) -> &'static str {
    match product {
        Product::Mis => "MIS",
        Product::Carryforward => "CARRYFORWARD",
        Product::Delivery => "DELIVERY",
        Product::Mtf => "MTF",
    }
}

/// The price it filled at, which is the price of the order. A broker that does
/// not know it says 0.
fn average_price(order: &FakeOrder) -> Option<Decimal> {
    match order {
        _ if order.filled == 0 => None,
        _ if order.hides_price => Some(Decimal::ZERO),
        _ => Some(order.price),
    }
}

/// With the parts of a second in which two changes can differ.
fn broker_time(order: &FakeOrder, clock: BrokerClock) -> Option<String> {
    let at = match clock {
        BrokerClock::Right => order.updated_at,
        BrokerClock::Ahead(by) => order.updated_at + by,
        BrokerClock::Silent => return None,
    };
    Some(at.to_rfc3339_opts(SecondsFormat::Micros, true))
}

impl World {
    pub fn order_row<'a>(&'a self, order: &'a FakeOrder) -> OrderRow<'a> {
        let (user, account) = &self.accounts[&order.account];
        let instrument = self.instruments.get(&order.instrument);
        OrderRow {
            order_tag: &order.order_tag,
            order_id: order.order_id.as_deref(),
            client_tag: order.client_tag.as_deref(),
            partner_client_id: order.app.as_deref(),
            split_from: order.split_from.as_ref().map(|placed| SplitRow {
                order_id: placed.order_id.as_deref(),
                order_tag: &placed.order_tag,
                quantity: placed.quantity,
            }),
            username: user,
            account: &order.account,
            broker: account.broker.as_deref().unwrap_or_default(),
            instrument_token: &order.instrument,
            tradingsymbol: &order.instrument,
            instrument_type: Some("OPTIDX"),
            lot_size: instrument.map(|found| found.lot_size),
            side: match order.side {
                Side::Buy => "BUY",
                Side::Sell => "SELL",
            },
            order_type: order.order_type,
            product: product_name(order.product),
            quantity: order.quantity,
            price: order.price,
            state: state_name(order.state),
            filled_qty: order.filled,
            average_price: average_price(order),
            status_message: (order.state == OrderState::Rejected).then_some("rejected later"),
            broker_updated_at: broker_time(order, self.broker_clock),
            created_at: order.created_at.to_rfc3339(),
            status_history: [],
        }
    }

    /// The newest first, as the API lists them.
    pub fn order_rows(&self, account: &str) -> Vec<OrderRow<'_>> {
        let orders = self.orders.iter().rev();
        let orders = orders.filter(|order| order.account == account && !order.is_unseen);
        orders.map(|order| self.order_row(order)).collect()
    }
}
