//! All orders of today of every account, also those that are not ours. Turning
//! on needs those of the lead, and so does an entry that waits for its price.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use tradinx_cirrus::OrderData;
use tradinx_core::{broker_time, AccountId, InstrumentId, LeadOrder};

use super::super::entries::joined;
use super::super::orders::lead_order;
use crate::india::day;

#[derive(Default)]
struct Book {
    /// By order tag.
    rows: BTreeMap<String, OrderData>,
    /// When a fill of it was last heard, by our clock.
    filled_at: Option<DateTime<Utc>>,
}

/// Lives in the task of one user, which changes it in place.
#[derive(Default)]
pub struct OrderRows(BTreeMap<AccountId, Book>);

impl OrderRows {
    /// The whole order book of an account.
    pub fn replace(&mut self, account: &AccountId, orders: &[OrderData], now: DateTime<Utc>) {
        let before = self.0.remove(account).unwrap_or_default();
        let after = Book {
            filled_at: before.filled_at,
            rows: BTreeMap::new(),
        };
        self.0.insert(account.clone(), after);
        for row in orders {
            let known = before.rows.get(&row.order_tag);
            self.put(account, row, known, now);
        }
    }

    /// Whether these tell more of a fill than is known already.
    pub fn has_news(&self, account: &AccountId, orders: &[OrderData]) -> bool {
        let book = self.0.get(account);
        let told = |row: &OrderData| {
            let is_priced = row.average_price.is_some_and(|price| !price.is_zero());
            (row.filled_qty, row.state.is_final(), is_priced)
        };
        orders.iter().filter(|row| row.filled_qty > 0).any(|row| {
            let known = book.and_then(|book| book.rows.get(&row.order_tag));
            let (units, is_final, is_priced) = told(row);
            known.map(told).is_none_or(|known| {
                units > known.0 || is_final && !known.1 || is_priced && !known.2
            })
        })
    }

    pub fn update(&mut self, account: &AccountId, row: &OrderData, now: DateTime<Utc>) {
        let book = self.0.get(account);
        let known = book.and_then(|book| book.rows.get(&row.order_tag)).cloned();
        self.put(account, row, known.as_ref(), now);
    }

    fn put(
        &mut self,
        account: &AccountId,
        row: &OrderData,
        known: Option<&OrderData>,
        now: DateTime<Utc>,
    ) {
        let newest = known.map_or_else(|| row.clone(), |known| joined(row, known));
        let had = known.map_or(0, |known| known.filled_qty);
        let book = self.0.entry(account.clone()).or_default();
        if newest.filled_qty != had {
            book.filled_at = Some(now);
        }
        book.rows.insert(newest.order_tag.clone(), newest);
    }

    pub fn of(&self, account: &AccountId) -> impl Iterator<Item = &OrderData> {
        self.0
            .get(account)
            .into_iter()
            .flat_map(|book| book.rows.values())
    }

    /// The one with this ID, as the rules use it.
    pub fn lead_order(&self, account: &AccountId, id: &str) -> Option<LeadOrder> {
        let orders = self.of(account).filter_map(|row| lead_order(row).ok());
        orders
            .into_iter()
            .find(|order| order.order_id.as_deref() == Some(id))
    }

    /// What has filled on the day of `now`, and when. An order for which the
    /// broker says no time has filled when it was made, or later.
    pub fn filled_on(
        &self,
        account: &AccountId,
        now: DateTime<Utc>,
    ) -> Vec<(InstrumentId, DateTime<Utc>)> {
        let filled = self.of(account).filter(|row| row.filled_qty > 0);
        let is_of_today = |at: &DateTime<Utc>| day(*at) == day(now);
        let filled = filled.filter(|row| is_of_today(&row.created_at));
        let filled = filled.filter_map(|row| {
            let at = broker_time(row.broker_updated_at, now);
            let at = at.or(broker_time(Some(row.created_at), now));
            Some((row.instrument_token.clone(), at.filter(is_of_today)?))
        });
        filled.collect()
    }

    /// When the account last had a fill, by the clock of its broker. When the
    /// broker says no time that can be, the time at which we heard of it.
    /// Only orders that are meant count.
    pub fn last_fill(
        &self,
        account: &AccountId,
        now: DateTime<Utc>,
        is_meant: impl Fn(&OrderData) -> bool,
    ) -> Option<DateTime<Utc>> {
        let heard = self.0.get(account).and_then(|book| book.filled_at);
        let filled = self.of(account).filter(|row| row.filled_qty > 0);
        let filled = filled.filter(|row| is_meant(row));
        filled
            .filter_map(|row| broker_time(row.broker_updated_at, now).or(heard))
            .max()
    }
}

/// The oldest first. A set of snapshots has the newest first.
pub fn oldest_first(orders: &[OrderData]) -> Vec<OrderData> {
    let mut sorted = orders.to_vec();
    sorted.sort_by_key(|row| {
        (
            row.broker_updated_at.unwrap_or(row.created_at),
            row.created_at,
        )
    });
    sorted
}

#[cfg(test)]
mod tests {
    use chrono::TimeDelta;

    use super::*;
    use crate::run::orders::samples::order;

    /// One broker has sent times that were 5.5 hours ahead. No setup of such a
    /// lead could be turned on until then.
    #[test]
    fn a_time_that_is_far_ahead_is_not_the_time_of_the_last_fill() {
        let (lead, now): (_, DateTime<Utc>) = (order().account, order().created_at);
        let last_fill = |ahead: TimeDelta| {
            let row = OrderData {
                broker_updated_at: Some(now + ahead),
                ..order()
            };
            let mut rows = OrderRows::default();
            rows.replace(&lead, &[row], now);
            rows.last_fill(&lead, now, |_| true)
        };
        let little = TimeDelta::seconds(60);
        assert_eq!(last_fill(little), Some(now + little));
        for far in [TimeDelta::seconds(61), TimeDelta::minutes(330)] {
            assert_eq!(last_fill(far), Some(now));
        }
    }
}
