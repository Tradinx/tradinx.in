//! What the feed has said about the orders that TradinX placed, and about
//! positions. It is kept in memory only: after a restart the first snapshots
//! bring all of it again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use rust_decimal::Decimal;
use tokio::sync::OwnedMutexGuard;
use tradinx_cirrus::{OrderData, PositionRow};
use tradinx_core::{AccountId, InstrumentId, PositionKey};

use super::entries::joined;
use super::ids::PREFIX;
use super::orders::product;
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

/// What an account holds, and when that was heard.
struct Heard {
    nets: BTreeMap<PositionKey, i64>,
    at: u64,
}

/// A position as Cirrus told it last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Position {
    /// Positive long, negative short.
    pub net: i64,
    /// True when it came after every fill of it that was counted. It is not
    /// certain for a position without such a fill, so ask `ask_anew` first.
    pub is_new: bool,
}

#[derive(Default)]
struct Inner {
    rows: BTreeMap<AccountId, Rows>,
    multipliers: BTreeMap<(AccountId, InstrumentId), Decimal>,
    positions: BTreeMap<AccountId, Heard>,
    /// When the last fill of a position was counted.
    counted: BTreeMap<(AccountId, PositionKey), u64>,
    /// Goes up with everything that is heard or counted, so it tells what came
    /// first.
    moment: u64,
    /// Client tags whose orders could not be counted yet.
    uncounted: BTreeMap<AccountId, BTreeSet<String>>,
    cancels: BTreeMap<String, Cancels>,
    reads: BTreeMap<AccountId, Reads>,
    /// Entries that were given up.
    given_up: BTreeSet<String>,
}

#[derive(Default)]
pub struct Known(Mutex<Inner>);

impl Inner {
    fn next_moment(&mut self) -> u64 {
        self.moment += 1;
        self.moment
    }
}

impl Known {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Remembers these orders and gives the client tags for which that changed
    /// something. An order without one is named by its own tag, or by that of
    /// the order it is a part of. With `is_all`, `orders` is the whole order
    /// book.
    pub fn take(
        &self,
        account: &AccountId,
        orders: &[OrderData],
        is_all: bool,
        (today, own_app): (NaiveDate, &str),
    ) -> BTreeSet<String> {
        let mut inner = self.inner();
        let before = inner.rows.remove(account).unwrap_or_default();
        let kept = match is_all {
            true => before_snapshot(&before, orders, today),
            false => before.clone(),
        };
        let own = orders.iter().filter(|row| is_own(row, own_app));
        let after = own.fold(kept, with_row);
        let changed = changed_tags(&before, &after);
        inner.rows.insert(account.clone(), after);
        changed
    }

    /// The orders of an account that can belong to an entry or an exit.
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
        let nets = rows.iter().filter_map(|row| {
            let instrument = row.instrument_token.clone();
            let product = product(row.product).ok()?;
            let key = PositionKey {
                instrument,
                product,
            };
            Some((key, row.net_qty))
        });
        let nets = nets.fold(BTreeMap::new(), |mut nets, (key, net)| {
            *nets.entry(key).or_insert(0) += net;
            nets
        });
        let mut inner = self.inner();
        inner.multipliers.extend(known);
        let at = inner.next_moment();
        inner.positions.insert(account.clone(), Heard { nets, at });
    }

    /// None when Cirrus has not told the positions of the account.
    pub fn position(&self, account: &AccountId, key: &PositionKey) -> Option<Position> {
        let inner = self.inner();
        let heard = inner.positions.get(account)?;
        let counted = inner.counted.get(&(account.clone(), key.clone()));
        Some(Position {
            net: heard.nets.get(key).copied().unwrap_or(0),
            is_new: counted.is_some_and(|counted| heard.at > *counted),
        })
    }

    /// Positions that were heard before this say nothing about a fill that was
    /// just counted.
    pub fn fill_counted(&self, account: &AccountId, key: &PositionKey) {
        let mut inner = self.inner();
        let at = inner.next_moment();
        inner.counted.insert((account.clone(), key.clone()), at);
    }

    /// Without a counted fill nobody knows how old a position is: the last fill
    /// can be from just before a restart. Then only what is heard from now on
    /// is new.
    pub fn ask_anew(&self, account: &AccountId, key: &PositionKey) {
        let mut inner = self.inner();
        let at = inner.next_moment();
        let counted = &mut inner.counted;
        counted.entry((account.clone(), key.clone())).or_insert(at);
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

/// An entry, which has our tag, or an exit, which can have none but was placed
/// by this app. A part of a split order may have lost both.
fn is_own(row: &OrderData, own_app: &str) -> bool {
    match row.client_tag.as_deref() {
        Some(tag) => tag.starts_with(PREFIX),
        None => row.split_from.is_some() || row.partner_client_id.as_deref() == Some(own_app),
    }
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
    let tag = |row: &OrderData| {
        let whole = row.split_from.as_ref().map(|from| &from.order_tag);
        let parent = whole.and_then(|tag| after.get(tag));
        let client_tag = row.client_tag.as_ref();
        let client_tag = client_tag.or_else(|| parent?.client_tag.as_ref());
        client_tag.or(whole).unwrap_or(&row.order_tag).clone()
    };
    rows.map(tag).collect()
}
