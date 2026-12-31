//! Turns order updates of the lead into fills.

use chrono::{DateTime, TimeDelta, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::book::{Book, LeadOrder, LeadProgress};
use crate::layers::{closed, opened, Part};
use crate::types::{AccountId, PositionKey, Side};

/// Start of the client tag on orders that TradinX places.
const OWN_TAG_PREFIX: &str = "tdx-";
/// The clock of a broker can be ahead of ours by this much.
const CLOCKS_DIFFER: TimeDelta = TimeDelta::seconds(60);

/// How an update reached us.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Seen {
    Live,
    AfterReconnect,
}

/// Units of a lead order that filled since the last update.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    pub id: String,
    pub order_id: String,
    pub key: PositionKey,
    pub side: Side,
    pub units: i64,
    pub price: Option<Decimal>,
    pub at: Option<DateTime<Utc>>,
    /// Units that reduce the lead's position.
    pub closes: i64,
    /// Units that add to it.
    pub opens: i64,
    /// The lead orders whose units were closed, the most recent first. Units
    /// from before the start are not in it.
    pub parts: Vec<Part>,
    pub net_before: i64,
    pub net_after: i64,
}

/// Takes one order update and returns the new book and the fill in it, if any.
pub fn see(
    book: &Book,
    lead: &AccountId,
    order: &LeadOrder,
    own_app: &str,
    seen: Seen,
    now: DateTime<Utc>,
) -> (Book, Option<Fill>) {
    let order_id = match &order.order_id {
        // An empty ID says as little as a missing one.
        Some(id) if !id.is_empty() && !is_own(order, own_app) => id,
        _ => return (book.clone(), None),
    };
    let net = book.net(&order.key);
    let saved = saved_progress(book, order_id, net);
    let progress = LeadProgress {
        is_done: saved.is_done || order.state.is_final(),
        ..saved
    };
    let units = order.filled_units - progress.filled_units;
    if units <= 0 {
        return (book.with_order(order_id, progress), None);
    }

    let (closes, opens) = split_of(&order.key, net, order.side, units);
    let (progress, price) = count_fill(&progress, order, closes, opens);
    let (kept, parts) = closed(&book.lead_layers, &order.key, closes);
    let fill = Fill {
        id: format!("{}:{}:{}", lead.0, order_id, order.filled_units),
        order_id: order_id.clone(),
        key: order.key.clone(),
        side: order.side,
        units,
        price,
        at: fill_time(order.broker_updated_at, seen, now),
        closes,
        opens,
        parts,
        net_before: net,
        net_after: net + order.side.sign() * (closes + opens),
    };
    let book = Book {
        lead_layers: opened(&kept, &order.key, order_id, opens),
        ..book
            .with_order(order_id, progress)
            .with_net(&order.key, fill.net_after)
            .with_trade(&order.key.instrument, order_id)
    };
    (book, Some(fill))
}

/// The price of counted units that had none, once the broker reports the
/// average. Call it when `see` gave no fill.
pub fn late_price(book: &Book, order: &LeadOrder, own_app: &str) -> Option<(Book, Decimal)> {
    let order_id = order.order_id.as_deref()?;
    if is_own(order, own_app) {
        return None;
    }
    let saved = book.progress(order_id)?;
    if order.filled_units != saved.filled_units {
        return None;
    }
    let (price, progress) = saved.priced(order.known_average())?;
    Some((book.with_order(order_id, progress), price))
}

pub(crate) fn is_own(order: &LeadOrder, own_app: &str) -> bool {
    let has_own_tag = order
        .client_tag
        .as_deref()
        .is_some_and(|tag| tag.starts_with(OWN_TAG_PREFIX));
    let is_from_own_app =
        !own_app.is_empty() && order.partner_client_id.as_deref() == Some(own_app);
    has_own_tag || is_from_own_app
}

/// The order's saved progress. Until it fills, it starts at the current net.
fn saved_progress(book: &Book, order_id: &str, net: i64) -> LeadProgress {
    match book.progress(order_id) {
        Some(saved) if saved.filled_units > 0 => saved.clone(),
        Some(saved) => LeadProgress {
            net_at_start: net,
            ..saved.clone()
        },
        None => LeadProgress::unfilled(net),
    }
}

/// The progress after the new units, and their price. Without a price the
/// last known value is kept.
fn count_fill(
    saved: &LeadProgress,
    order: &LeadOrder,
    closes: i64,
    opens: i64,
) -> (LeadProgress, Option<Decimal>) {
    let counted = LeadProgress {
        filled_units: order.filled_units,
        opened_units: saved.opened_units + opens,
        closed_units: saved.closed_units + closes,
        ..saved.clone()
    };
    match counted.priced(order.known_average()) {
        Some((price, priced)) => (priced, Some(price)),
        None => (counted, None),
    }
}

/// The same for this position. Shares are only sold as far as they were bought: the rest
/// is of the lead's own from before.
fn split_of(key: &PositionKey, net: i64, side: Side, units: i64) -> (i64, i64) {
    let (closes, opens) = split(net, side, units);
    match side == Side::Sell && key.product.is_owned() {
        true => (closes, 0),
        false => (closes, opens),
    }
}

/// Splits a fill into the units that close the position and those that open.
pub(crate) fn split(net: i64, side: Side, units: i64) -> (i64, i64) {
    let is_against = net.signum() == -side.sign();
    let closes = if is_against { units.min(net.abs()) } else { 0 };
    (closes, units - closes)
}

/// What a broker said as the time of an order, as far as it is a time. One that
/// is far ahead says nothing: some brokers have sent such times for fills of any
/// age.
pub fn broker_time(said: Option<DateTime<Utc>>, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    said.filter(|at| *at <= now + CLOCKS_DIFFER)
}

/// None when it is not known.
fn fill_time(
    broker: Option<DateTime<Utc>>,
    seen: Seen,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    match (broker, seen) {
        (Some(_), _) => broker_time(broker, now).map(|at| at.min(now)),
        (None, Seen::Live) => Some(now),
        (None, Seen::AfterReconnect) => None,
    }
}
