//! The updates of one lead account, as the feed gives them, and how the feed
//! can bring them: one by one, or as a whole order book after a break.

use std::collections::BTreeMap;
use std::fmt;

use chrono::{DateTime, NaiveDate, Utc};
use tradinx_core::{LeadOrder, PositionKey, Seen};

use crate::chance::Chance;

/// An ID like those of the service, which begin with the day of the order.
pub fn order_id(day: NaiveDate, number: u32) -> String {
    let day = day.to_string().replace('-', "");
    format!("{day}-{number}")
}

pub fn is_of(id: &str, day: NaiveDate) -> bool {
    id.starts_with(&day.to_string().replace('-', ""))
}

/// One update. The feed names a row by its tag, and two rows can be about the
/// same order of the broker.
#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub at: DateTime<Utc>,
    pub tag: u32,
    pub created: DateTime<Utc>,
    pub order: LeadOrder,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct History {
    /// Orders that had filled something before the first update.
    pub earlier: Vec<LeadOrder>,
    /// Oldest first.
    pub updates: Vec<Update>,
}

impl History {
    pub fn told(&self, feed: Feed) -> Told {
        Told {
            earlier: self.earlier.clone(),
            arrivals: arrivals(self, feed),
        }
    }
}

/// A history the way that the feed brings it.
#[derive(Clone, Debug)]
pub struct Told {
    pub earlier: Vec<LeadOrder>,
    pub arrivals: Vec<Arrival>,
}

/// What the lead holds from its earlier orders.
pub fn positions(earlier: &[LeadOrder]) -> Vec<(PositionKey, i64)> {
    let orders = earlier.iter();
    orders
        .map(|order| (order.key.clone(), order.side.sign() * order.filled_units))
        .collect()
}

/// What arrives at one moment, in the order in which it is counted.
#[derive(Clone, Debug)]
pub struct Arrival {
    pub now: DateTime<Utc>,
    pub seen: Seen,
    pub orders: Vec<LeadOrder>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feed {
    /// Every update at its time.
    Live,
    /// Sometimes the connection is lost for a while. Then the whole order book
    /// comes, with the last row of each tag.
    WithBreaks(u64),
}

/// One in so many updates is the first that is missed, and then at most so many.
const BREAK_EVERY: u64 = 10;
const LONGEST_BREAK: u64 = 20;

fn arrivals(history: &History, feed: Feed) -> Vec<Arrival> {
    let Feed::WithBreaks(seed) = feed else {
        return history.updates.iter().map(live).collect();
    };
    let (mut chance, mut missing) = (Chance::new(seed), 0);
    let mut rows: BTreeMap<u32, &Update> = BTreeMap::new();
    let mut arrivals = Vec::new();
    for (place, update) in history.updates.iter().enumerate() {
        rows.insert(update.tag, update);
        if missing == 0 && !chance.one_in(BREAK_EVERY) {
            arrivals.push(live(update));
            continue;
        }
        if missing == 0 {
            missing = 1 + chance.below(LONGEST_BREAK);
        }
        missing -= 1;
        if missing == 0 || place + 1 == history.updates.len() {
            arrivals.push(whole_book(&rows, update.at));
        }
    }
    arrivals
}

fn live(update: &Update) -> Arrival {
    Arrival {
        now: update.at,
        seen: Seen::Live,
        orders: vec![update.order.clone()],
    }
}

/// Sorted like in the service, by the broker's time and then the creation. Rows
/// with the same of both stay as they are listed, and no list promises an order
/// for them. Here the newest comes first, so a close can come before its open.
fn whole_book(rows: &BTreeMap<u32, &Update>, now: DateTime<Utc>) -> Arrival {
    let mut rows: Vec<&&Update> = rows.values().rev().collect();
    rows.sort_by_key(|row| {
        let at = row.order.broker_updated_at.unwrap_or(row.created);
        (at, row.created)
    });
    Arrival {
        now,
        seen: Seen::AfterReconnect,
        orders: rows.into_iter().map(|row| row.order.clone()).collect(),
    }
}

impl fmt::Display for Told {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for order in &self.earlier {
            writeln!(f, "  earlier: {}", described(order))?;
        }
        for arrival in &self.arrivals {
            writeln!(f, "  {} {:?}", arrival.now.time(), arrival.seen)?;
            for order in &arrival.orders {
                writeln!(f, "    {}", described(order))?;
            }
        }
        Ok(())
    }
}

fn described(order: &LeadOrder) -> String {
    format!(
        "order {} {:?} {} {:?} {}, lots of {}, broker {}",
        order.order_id.as_deref().unwrap_or("-"),
        order.side,
        order.key.instrument.0,
        order.state,
        order.filled_units,
        order.lot_size,
        order
            .broker_updated_at
            .map_or("-".to_string(), |at| at.to_string()),
    )
}
