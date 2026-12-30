//! What the feed has said about the orders that TradinX placed, and about
//! positions. It is kept in memory only: after a restart the first snapshots
//! bring all of it again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use rust_decimal::Decimal;
use tokio::sync::OwnedMutexGuard;
use tradinx_cirrus::{HoldingRow, OrderData, PositionRow};
use tradinx_core::{broker_time, AccountId, InstrumentId, PositionKey, Side};

use super::before_exit::{BeforeExit, LONGEST_LAG};
use super::entries::joined;
use super::ids::PREFIX;
use super::orders::{product, product_of, side as side_of};
use super::others::Others;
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

/// Positive long, negative short.
pub type Nets = BTreeMap<PositionKey, i64>;

/// The rows of one account, by order tag.
pub(super) type Rows = BTreeMap<String, OrderData>;

#[derive(Default)]
struct Inner {
    rows: BTreeMap<AccountId, Rows>,
    /// The orders that are not ours.
    others: BTreeMap<AccountId, Others>,
    multipliers: BTreeMap<(AccountId, InstrumentId), Decimal>,
    /// What each account holds, as Cirrus told it last.
    positions: BTreeMap<AccountId, Nets>,
    /// The shares that each account has from before today.
    holdings: BTreeMap<AccountId, BTreeSet<InstrumentId>>,
    /// Until the account shows what an exit has closed.
    before_exits: BTreeMap<AccountId, BTreeMap<PositionKey, BeforeExit>>,
    /// When the last fill of each order was heard, by our clock.
    filled_at: BTreeMap<AccountId, BTreeMap<String, DateTime<Utc>>>,
    /// The accounts of which a whole order book was heard.
    complete: BTreeSet<AccountId>,
    /// Client tags whose orders could not be counted yet.
    uncounted: BTreeMap<AccountId, BTreeSet<String>>,
    cancels: BTreeMap<String, Cancels>,
    reads: BTreeMap<AccountId, Reads>,
    /// Entries that were given up.
    given_up: BTreeSet<String>,
    /// When it was last tried to find out what became of a lost exit.
    looked_into: BTreeMap<String, DateTime<Utc>>,
}

impl Inner {
    fn net(&self, account: &AccountId, key: &PositionKey) -> Option<i64> {
        let nets = self.positions.get(account)?;
        Some(nets.get(key).copied().unwrap_or(0))
    }

    /// When we last heard of a fill of our own.
    fn last_heard(&self, account: &AccountId, key: &PositionKey) -> Option<DateTime<Utc>> {
        let heard = self.filled_at.get(account)?;
        let rows = self.rows.get(account)?.values();
        let rows = rows.filter(|row| is_about(row, key));
        rows.filter_map(|row| heard.get(&row.order_tag))
            .max()
            .copied()
    }
}

#[derive(Default)]
pub struct Known(Mutex<Inner>);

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
        (now, own_app): (DateTime<Utc>, &str),
    ) -> BTreeSet<String> {
        let mut inner = self.inner();
        let before = inner.rows.remove(account).unwrap_or_default();
        let kept = match is_all {
            true => before_snapshot(&before, orders, india::day(now)),
            false => before.clone(),
        };
        // One that was ours stays ours, also when Cirrus lists it without the app.
        let is_ours =
            |row: &&OrderData| is_own(row, own_app) || before.contains_key(&row.order_tag);
        let (own, others): (Vec<_>, Vec<_>) = orders.iter().partition(is_ours);
        let after = own.into_iter().fold(kept, with_row);
        let earlier = inner.others.remove(account).unwrap_or_default();
        let others = earlier.without(&after).with(&others, is_all, now);
        inner.others.insert(account.clone(), others);
        let changed = changed_tags(&before, &after);
        let heard = inner.filled_at.remove(account).unwrap_or_default();
        let heard = fills_heard(&heard, &before, &after, now);
        inner.filled_at.insert(account.clone(), heard);
        inner.rows.insert(account.clone(), after);
        if is_all {
            inner.complete.insert(account.clone());
        }
        changed
    }

    /// The orders of an account that can belong to an entry or an exit.
    pub fn orders(&self, account: &AccountId) -> Vec<OrderData> {
        let inner = self.inner();
        let rows = inner.rows.get(account);
        rows.map_or_else(Vec::new, |rows| rows.values().cloned().collect())
    }

    /// Units of a position that orders which are not ours have closed today, and not
    /// before `since`. `side` is that of the orders.
    pub fn closed_by_others(
        &self,
        account: &AccountId,
        (key, side): (&PositionKey, Side),
        since: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> i64 {
        let inner = self.inner();
        let others = inner.others.get(account);
        others.map_or(0, |others| others.filled(key, side, since, now))
    }

    pub fn take_positions(&self, account: &AccountId, rows: &[PositionRow]) {
        let known = rows.iter().filter_map(|row| {
            let multiplier = row.multiplier.filter(|factor| *factor > Decimal::ZERO)?;
            Some(((account.clone(), row.instrument_token.clone()), multiplier))
        });
        let mut inner = self.inner();
        inner.multipliers.extend(known);
        let nets = nets_of(rows);
        if let Some(exits) = inner.before_exits.get_mut(account) {
            exits.retain(|key, exit| exit.may_be_late(nets.get(key).copied().unwrap_or(0)));
        }
        inner.positions.insert(account.clone(), nets);
    }

    pub fn take_holdings(&self, account: &AccountId, rows: &[HoldingRow]) {
        let own = rows.iter().map(|row| row.instrument_token.clone());
        let mut inner = self.inner();
        inner.holdings.insert(account.clone(), own.collect());
    }

    /// True when the account was told to have it, as a position or since before today.
    pub fn lists(&self, account: &AccountId, key: &PositionKey) -> bool {
        let inner = self.inner();
        let nets = inner.positions.get(account);
        let holdings = inner.holdings.get(account);
        let is_held = || holdings.is_some_and(|own| own.contains(&key.instrument));
        nets.is_some_and(|nets| nets.contains_key(key)) || key.product.is_owned() && is_held()
    }

    /// From now on nobody knows what the account holds.
    pub fn forget_positions(&self, account: &AccountId) {
        let mut inner = self.inner();
        inner.positions.remove(account);
        inner.holdings.remove(account);
        inner.before_exits.remove(account);
    }

    /// The same for every account.
    pub fn forget_all_positions(&self) {
        let mut inner = self.inner();
        inner.positions.clear();
        inner.holdings.clear();
        inner.before_exits.clear();
    }

    /// Call it before the first request of an exit leaves. Without `is_all_shown`, or right
    /// after a fill of our own, the account may not show all that we have bought there.
    /// What it shows can then be units of the user, so nothing is worked out from it.
    pub fn exit_leaves(
        &self,
        (account, key): (&AccountId, &PositionKey),
        is_all_shown: bool,
        now: DateTime<Utc>,
    ) {
        let last_fill = self.last_fill(account, key, now);
        let mut inner = self.inner();
        let is_long_ago = last_fill.is_none_or(|at| now - at > long(LONGEST_LAG));
        let net = inner.net(account, key);
        let net = net.filter(|_| is_all_shown && is_long_ago);
        let nothing = Rows::new();
        let rows = inner.rows.get(account).unwrap_or(&nothing);
        let exit = net.map(|net| BeforeExit::new(net, key, rows, now));
        let exits = inner.before_exits.entry(account.clone()).or_default();
        match exit {
            Some(exit) => exits.insert(key.clone(), exit),
            None => exits.remove(key),
        };
    }

    /// What the account must hold right after an exit of our own, whatever it shows. None
    /// when that is not known: for example when the user has just traded there too.
    pub fn net_after_exit(
        &self,
        account: &AccountId,
        key: &PositionKey,
        now: DateTime<Utc>,
    ) -> Option<i64> {
        let inner = self.inner();
        let exit = inner.before_exits.get(account)?.get(key)?;
        if exit.is_over(inner.last_heard(account, key), now) {
            return None;
        }
        let since = exit.at - long(LONGEST_LAG);
        let others = inner.others.get(account);
        let traded = |side| others.map_or(0, |others| others.filled(key, side, since, now));
        if traded(Side::Buy) + traded(Side::Sell) > 0 {
            return None;
        }
        Some(exit.net_now(key, inner.rows.get(account)?))
    }

    /// None when nobody knows the positions of the account. That is not flat. It
    /// can be old,
    /// also when it was told just now: Cirrus sends old quantities again with
    /// each move of a price.
    pub fn net(&self, account: &AccountId, key: &PositionKey) -> Option<i64> {
        self.inner().net(account, key)
    }

    /// All of them. None when nobody knows them.
    pub fn nets(&self, account: &AccountId) -> Option<Nets> {
        self.inner().positions.get(account).cloned()
    }

    /// False until a whole order book of the account was heard, for example
    /// after a restart.
    pub fn has_order_book(&self, account: &AccountId) -> bool {
        self.inner().complete.contains(account)
    }

    /// When the last fill of a position was, by the clock of the broker. None
    /// when none is known. It was no later than when we heard of it, so that counts
    /// when the clock is ahead or says no time that can be.
    pub fn last_fill(
        &self,
        account: &AccountId,
        key: &PositionKey,
        now: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        self.last_fill_of(account, now, |row| is_about(row, key))
    }

    /// The same of orders of one side.
    fn last_fill_on(
        &self,
        account: &AccountId,
        (key, side): (&PositionKey, Side),
        now: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        self.last_fill_of(account, now, |row| {
            side_of(row.side).ok() == Some(side) && is_about(row, key)
        })
    }

    /// Since when the units of a position that an exit of this side closes were copied:
    /// the last ones of today, or else from before today.
    pub fn copied_since(
        &self,
        account: &AccountId,
        (key, closing): (&PositionKey, Side),
        now: DateTime<Utc>,
    ) -> DateTime<Utc> {
        let opening = match closing {
            Side::Sell => Side::Buy,
            Side::Buy => Side::Sell,
        };
        let last = self.last_fill_on(account, (key, opening), now);
        last.unwrap_or_else(|| india::midnight(now))
    }

    fn last_fill_of(
        &self,
        account: &AccountId,
        now: DateTime<Utc>,
        is_meant: impl Fn(&OrderData) -> bool,
    ) -> Option<DateTime<Utc>> {
        let inner = self.inner();
        let rows = inner.rows.get(account)?.values();
        let filled = rows.filter(|row| row.filled_qty > 0 && is_meant(row));
        let heard = inner.filled_at.get(account);
        let at = |row: &OrderData| {
            let heard = heard.and_then(|heard| heard.get(&row.order_tag));
            let heard = *heard.unwrap_or(&now);
            broker_time(row.broker_updated_at, now).map_or(heard, |at| at.min(heard))
        };
        filled.map(at).max()
    }

    /// The factor of a contract's price. 1 until a position shows it.
    pub fn multiplier(&self, account: &AccountId, instrument: &InstrumentId) -> Decimal {
        let known = self.known_multiplier(account, instrument);
        known.unwrap_or(Decimal::ONE)
    }

    /// The same, but None until then.
    pub fn known_multiplier(
        &self,
        account: &AccountId,
        instrument: &InstrumentId,
    ) -> Option<Decimal> {
        let key = (account.clone(), instrument.clone());
        self.inner().multipliers.get(&key).copied()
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

    /// True when a lost exit should be looked into now, which is at most once
    /// in `every`.
    pub fn look_into_now(&self, copy_id: &str, every: Duration, now: DateTime<Utc>) -> bool {
        let mut inner = self.inner();
        let last = inner.looked_into.get(copy_id).copied();
        let is_due = last.is_none_or(|at| has_passed(at, every, now));
        if is_due {
            inner.looked_into.insert(copy_id.to_string(), now);
        }
        is_due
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

/// What an account holds of each position.
pub fn nets_of(rows: &[PositionRow]) -> Nets {
    let nets = rows.iter().filter_map(|row| {
        let key = PositionKey {
            instrument: row.instrument_token.clone(),
            product: product(row.product).ok()?,
        };
        Some((key, row.net_qty))
    });
    nets.fold(Nets::new(), |mut nets, (key, net)| {
        *nets.entry(key).or_insert(0) += net;
        nets
    })
}

fn long(time: Duration) -> TimeDelta {
    TimeDelta::from_std(time).unwrap_or(TimeDelta::MAX)
}

/// A time after `now` counts as passed: somebody set the clock back.
pub fn has_passed(since: DateTime<Utc>, time: Duration, now: DateTime<Utc>) -> bool {
    let passed = now - since;
    passed >= long(time) || passed < TimeDelta::zero()
}

/// An entry, which has our tag, or an exit, which can have none but was placed
/// by this app. A part of a split order may have lost both.
fn is_own(row: &OrderData, own_app: &str) -> bool {
    match row.client_tag.as_deref() {
        Some(tag) => tag.starts_with(PREFIX),
        None => row.split_from.is_some() || row.partner_client_id.as_deref() == Some(own_app),
    }
}

pub(super) fn is_about(row: &OrderData, key: &PositionKey) -> bool {
    row.instrument_token == key.instrument && product_of(row).ok() == Some(key.product)
}

pub(super) fn with_row(mut rows: Rows, row: &OrderData) -> Rows {
    let saved = rows.get(&row.order_tag);
    let known = saved.map_or_else(|| row.clone(), |saved| joined(row, saved));
    rows.insert(row.order_tag.clone(), known);
    rows
}

/// The rows that stay when a whole order book arrives. An order that the broker
/// never confirmed and that is gone now was not placed. One that it did confirm
/// is kept, because an older book can arrive late.
pub(super) fn before_snapshot<'a>(
    rows: &Rows,
    orders: impl IntoIterator<Item = &'a OrderData>,
    today: NaiveDate,
) -> Rows {
    let listed = orders.into_iter().map(|row| row.order_tag.as_str());
    let listed: BTreeSet<&str> = listed.collect();
    let stays = |row: &OrderData| {
        let is_confirmed = row.order_id.is_some() || row.filled_qty > 0;
        listed.contains(row.order_tag.as_str())
            || is_confirmed && india::day(row.created_at) == today
    };
    let rows = rows.iter().filter(|(_, row)| stays(row));
    rows.map(|(tag, row)| (tag.clone(), row.clone())).collect()
}

/// Those of `after`: what was heard before, and `now` for what has filled since.
pub(super) fn fills_heard(
    heard: &BTreeMap<String, DateTime<Utc>>,
    before: &Rows,
    after: &Rows,
    now: DateTime<Utc>,
) -> BTreeMap<String, DateTime<Utc>> {
    let filled = |rows: &Rows, tag: &str| rows.get(tag).map_or(0, |row| row.filled_qty);
    let tags = after.keys().filter(|tag| filled(after, tag) > 0);
    let times = tags.map(|tag| {
        let known = heard.get(tag).copied();
        let known = known.filter(|_| filled(before, tag) == filled(after, tag));
        (tag.clone(), known.unwrap_or(now))
    });
    times.collect()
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

#[cfg(test)]
#[path = "known_tests.rs"]
mod tests;
