//! What an account held before an exit of our own. The positions of a broker can be behind
//! its orders, and then an account still shows units that the exit has closed.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use tradinx_cirrus::OrderData;
use tradinx_core::{PositionKey, Side};

use super::entries::matching::{filled_of, newest_rows};
use super::known::{has_passed, is_about, Rows};
use super::orders::side as side_of;

/// After so long without a fill of our own, what an account shows is not late any more.
pub const LONGEST_LAG: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct BeforeExit {
    net: i64,
    pub at: DateTime<Utc>,
    /// What our orders had filled by then, with its sign.
    filled: BTreeMap<String, i64>,
}

impl BeforeExit {
    pub fn new(net: i64, key: &PositionKey, rows: &Rows, now: DateTime<Utc>) -> BeforeExit {
        BeforeExit {
            net,
            at: now,
            filled: filled_by(rows, key),
        }
    }

    /// Whether an account that shows this can be one that does not show all of our fills
    /// yet. Any other change is news, and then what was before says nothing any more.
    pub fn may_be_late(&self, net: i64) -> bool {
        net.signum() == self.net.signum() && net.abs() <= self.net.abs()
    }

    /// The units with all that our orders have filled since.
    pub fn net_now(&self, key: &PositionKey, rows: &Rows) -> i64 {
        let now = filled_by(rows, key);
        let before: i64 = now.keys().filter_map(|tag| self.filled.get(tag)).sum();
        self.net + now.values().sum::<i64>() - before
    }

    pub fn is_over(&self, last_fill: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
        let last = last_fill.map_or(self.at, |at| at.max(self.at));
        has_passed(last, LONGEST_LAG, now)
    }
}

/// Of each of our orders for this position. The parts of a split order count for it.
fn filled_by(rows: &Rows, key: &PositionKey) -> BTreeMap<String, i64> {
    let own = rows.values().filter(|row| is_about(row, key));
    let mut filled = BTreeMap::new();
    for row in newest_rows(own) {
        *filled.entry(whole_tag(&row)).or_insert(0) += signed(&row);
    }
    filled
}

fn whole_tag(row: &OrderData) -> String {
    let whole = row.split_from.as_ref().map(|from| &from.order_tag);
    whole.unwrap_or(&row.order_tag).clone()
}

fn signed(row: &OrderData) -> i64 {
    side_of(row.side).map_or(0, |side: Side| side.sign() * filled_of(row))
}

#[cfg(test)]
#[path = "before_exit_tests.rs"]
mod tests;
