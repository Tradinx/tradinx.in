//! What the orders of an account that TradinX has not placed have filled today. The
//! user places them in the app of the broker or of Cirrus. Some brokers tell them late
//! or not at all, so this only leads to a question or to other words: never to units
//! that count as exited, and never to an exit that waits.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use tradinx_cirrus::OrderData;
use tradinx_core::{broker_time, PositionKey, Side};

use super::known::{before_snapshot, fills_heard, with_row, Rows};
use super::orders::{product, side as side_of};
use crate::india;

#[derive(Clone, Default)]
pub struct Others {
    rows: Rows,
    /// When the last fill of each was heard, by our clock.
    filled_at: BTreeMap<String, DateTime<Utc>>,
}

impl Others {
    /// With `is_all`, `orders` are all of the account that are not ours.
    pub fn with(&self, orders: &[&OrderData], is_all: bool, now: DateTime<Utc>) -> Others {
        let kept = match is_all {
            true => before_snapshot(&self.rows, orders.iter().copied(), india::day(now)),
            false => self.rows.clone(),
        };
        let rows = orders.iter().copied().fold(kept, with_row);
        Others {
            filled_at: fills_heard(&self.filled_at, &self.rows, &rows, now),
            rows,
        }
    }

    /// Without those that turned out to be ours.
    pub fn without(&self, ours: &Rows) -> Others {
        let rows = self.rows.iter().filter(|(tag, _)| !ours.contains_key(*tag));
        Others {
            rows: rows.map(|(tag, row)| (tag.clone(), row.clone())).collect(),
            ..self.clone()
        }
    }

    /// The units of a position that orders of this side have filled today and not
    /// before `since`. An order counts with all that it has filled.
    pub fn filled(
        &self,
        key: &PositionKey,
        side: Side,
        since: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> i64 {
        let is_meant = |row: &&OrderData| {
            let at = self.at(row, now);
            side_of(row.side).ok() == Some(side)
                && row.instrument_token == key.instrument
                && product(row.product).ok() == Some(key.product)
                && at >= since
                && india::day(at) == india::day(now)
        };
        let filled = self.rows.values().filter(is_meant);
        filled.map(|row| row.filled_qty).sum()
    }

    /// When its last fill was. It was no later than when we heard of it.
    fn at(&self, row: &OrderData, now: DateTime<Utc>) -> DateTime<Utc> {
        let heard = self.filled_at.get(&row.order_tag).copied().unwrap_or(now);
        broker_time(row.broker_updated_at, now).map_or(heard, |at| at.min(heard))
    }
}
