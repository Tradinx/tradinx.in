//! What the feed has said about the orders that TradinX placed. It is kept in
//! memory only: after a restart the first snapshots bring all of it again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use rust_decimal::Decimal;
use tokio::sync::OwnedMutexGuard;
use tradinx_cirrus::{OrderData, PositionRow};
use tradinx_core::{AccountId, InstrumentId};

use super::entries::joined;
use super::ids::PREFIX;
use crate::india;

/// The cancels of one entry.
#[derive(Clone, Copy)]
struct Cancels {
    count: u32,
    last_at: DateTime<Utc>,
}

/// The reads of the order book of one account.
#[derive(Default)]
struct Reads {
    /// Held while one is running.
    running: Arc<tokio::sync::Mutex<()>>,
    /// When the last timed one began.
    began_at: Option<DateTime<Utc>>,
}

/// Keep it until the read is over.
pub type Reading = OwnedMutexGuard<()>;

/// The rows of one account, by order tag.
type Rows = BTreeMap<String, OrderData>;

#[derive(Default)]
struct Inner {
    rows: BTreeMap<AccountId, Rows>,
    multipliers: BTreeMap<(AccountId, InstrumentId), Decimal>,
    /// Client tags whose orders could not be counted yet.
    uncounted: BTreeMap<AccountId, BTreeSet<String>>,
    cancels: BTreeMap<String, Cancels>,
    reads: BTreeMap<AccountId, Reads>,
    /// Entries that were given up.
    given_up: BTreeSet<String>,
}

#[derive(Default)]
pub struct Known(Mutex<Inner>);

impl Known {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Remembers these orders and gives the client tags for which that changed
    /// something. With `is_all`, `orders` is the whole order book.
    pub fn take(
        &self,
        account: &AccountId,
        orders: &[OrderData],
        is_all: bool,
        today: NaiveDate,
    ) -> BTreeSet<String> {
        let mut inner = self.inner();
        let before = inner.rows.remove(account).unwrap_or_default();
        let kept = match is_all {
            true => before_snapshot(&before, orders, today),
            false => before.clone(),
        };
        let after = orders.iter().filter(|row| is_own(row)).fold(kept, with_row);
        let changed = changed_tags(&before, &after);
        inner.rows.insert(account.clone(), after);
        changed
    }

    /// The orders of an account that can belong to an entry.
    pub fn orders(&self, account: &AccountId) -> Vec<OrderData> {
        let inner = self.inner();
        let rows = inner.rows.get(account);
        rows.map_or_else(Vec::new, |rows| rows.values().cloned().collect())
    }

    pub fn take_positions(&self, account: &AccountId, rows: &[PositionRow]) {
        let known = rows.iter().filter_map(|row| {
            let multiplier = row.multiplier.filter(|factor| *factor > Decimal::ZERO)?;
            Some(((account.clone(), row.instrument_token.clone()), multiplier))
        });
        self.inner().multipliers.extend(known);
    }

    /// The factor of a contract's price. 1 until a position shows it.
    pub fn multiplier(&self, account: &AccountId, instrument: &InstrumentId) -> Decimal {
        let key = (account.clone(), instrument.clone());
        let known = self.inner().multipliers.get(&key).copied();
        known.unwrap_or(Decimal::ONE)
    }

    pub fn count_later(&self, account: &AccountId, client_tag: &str) {
        let mut inner = self.inner();
        let tags = inner.uncounted.entry(account.clone()).or_default();
        tags.insert(client_tag.to_string());
    }

    pub fn to_count(&self, account: &AccountId) -> BTreeSet<String> {
        self.inner().uncounted.remove(account).unwrap_or_default()
    }

    /// Asks to cancel an entry now. Gives how often it was cancelled before, or
    /// None when the last time was not long enough ago. `wait` says how long
    /// that is after so many cancels.
    pub fn cancel_now(
        &self,
        copy_id: &str,
        now: DateTime<Utc>,
        wait: impl Fn(u32) -> Duration,
    ) -> Option<u32> {
        let mut inner = self.inner();
        let earlier = inner.cancels.get(copy_id).copied();
        let count = earlier.map_or(0, |cancels| cancels.count);
        if earlier.is_some_and(|cancels| !has_passed(cancels.last_at, wait(count), now)) {
            return None;
        }
        let cancels = Cancels {
            count: count.saturating_add(1),
            last_at: now,
        };
        inner.cancels.insert(copy_id.to_string(), cancels);
        Some(count)
    }

    /// True once per entry.
    pub fn is_first_give_up(&self, copy_id: &str) -> bool {
        self.inner().given_up.insert(copy_id.to_string())
    }

    /// None while the order book of the account is being read.
    pub fn read_alone(&self, account: &AccountId) -> Option<Reading> {
        let mut inner = self.inner();
        let reads = inner.reads.entry(account.clone()).or_default();
        reads.running.clone().try_lock_owned().ok()
    }

    /// None also when the last read that was asked for here began less than
    /// `every` ago.
    pub fn read_now(
        &self,
        account: &AccountId,
        every: Duration,
        now: DateTime<Utc>,
    ) -> Option<Reading> {
        let reading = self.read_alone(account)?;
        let mut inner = self.inner();
        let reads = inner.reads.entry(account.clone()).or_default();
        if reads.began_at.is_some_and(|at| !has_passed(at, every, now)) {
            return None;
        }
        reads.began_at = Some(now);
        Some(reading)
    }
}

/// A time after `now` counts as passed: somebody set the clock back.
pub fn has_passed(since: DateTime<Utc>, time: Duration, now: DateTime<Utc>) -> bool {
    let passed = now - since;
    let time = TimeDelta::from_std(time).unwrap_or(TimeDelta::MAX);
    passed >= time || passed < TimeDelta::zero()
}

/// Our tag, or a part of an order that may have it.
fn is_own(row: &OrderData) -> bool {
    let tag = row.client_tag.as_deref();
    tag.is_some_and(|tag| tag.starts_with(PREFIX)) || tag.is_none() && row.split_from.is_some()
}

fn with_row(mut rows: Rows, row: &OrderData) -> Rows {
    let saved = rows.get(&row.order_tag);
    let known = saved.map_or_else(|| row.clone(), |saved| joined(row, saved));
    rows.insert(row.order_tag.clone(), known);
    rows
}

/// The rows that stay when a whole order book arrives. An order that the broker
/// never confirmed and that is gone now was not placed. One that it did confirm
/// is kept, because an older book can arrive late.
fn before_snapshot(rows: &Rows, orders: &[OrderData], today: NaiveDate) -> Rows {
    let listed: BTreeSet<&str> = orders.iter().map(|row| row.order_tag.as_str()).collect();
    let stays = |row: &OrderData| {
        let is_confirmed = row.order_id.is_some() || row.filled_qty > 0;
        listed.contains(row.order_tag.as_str())
            || is_confirmed && india::day(row.created_at) == today
    };
    let rows = rows.iter().filter(|(_, row)| stays(row));
    rows.map(|(tag, row)| (tag.clone(), row.clone())).collect()
}

fn changed_tags(before: &Rows, after: &Rows) -> BTreeSet<String> {
    let differs = |tag: &&String| before.get(*tag) != after.get(*tag);
    let tags = before.keys().chain(after.keys()).filter(differs);
    let rows = tags.filter_map(|tag| after.get(tag).or_else(|| before.get(tag)));
    let client_tag = |row: &OrderData| {
        let parent = || after.get(&row.split_from.as_ref()?.order_tag);
        let own = row.client_tag.clone();
        own.or_else(|| parent()?.client_tag.clone())
    };
    rows.filter_map(client_tag).collect()
}
