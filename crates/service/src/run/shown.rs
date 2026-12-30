//! What the task of a user knows and nothing saves, for whoever shows it. Nothing is
//! ever decided by it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use tradinx_cirrus::{AccountView, HoldingRow, PositionRow};
use tradinx_core::{broker_time, AccountId, InstrumentId};

use super::known::{nets_of, Nets};

#[derive(Clone, Default)]
pub struct Shown(Arc<Mutex<Now>>);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Now {
    /// None while nobody follows what goes on: there is no live feed.
    pub followed: Option<Followed>,
    /// When the orders of each account were last known to be heard.
    pub heard_at: BTreeMap<AccountId, DateTime<Utc>>,
    /// As Cirrus listed them last. None until then.
    pub accounts: Option<Vec<AccountView>>,
    /// As they were told last. Without a feed they can be over.
    pub positions: BTreeMap<AccountId, Positions>,
    /// The shares that each account has from before today, as they were told last.
    pub holdings: BTreeMap<AccountId, BTreeMap<InstrumentId, i64>>,
    /// Of the last price of each contract.
    pub prices_at: BTreeMap<InstrumentId, DateTime<Utc>>,
}

/// At the last look, which is not longer ago than a second or two.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Followed {
    /// Whose orders are heard.
    pub heard: BTreeSet<AccountId>,
    /// Followers of setups that are on.
    pub not_logged_in: BTreeSet<AccountId>,
    /// Of today, by setup and account. Missing when it is not known.
    pub results: BTreeMap<(String, AccountId), Decimal>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Positions {
    pub nets: Nets,
    /// What the account has made today, as Cirrus says. None when it does not say it
    /// for each position.
    pub day_pnl: Option<Decimal>,
}

impl Shown {
    fn inner(&self) -> MutexGuard<'_, Now> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn now(&self) -> Now {
        self.inner().clone()
    }

    pub fn follows(&self, followed: Followed, now: DateTime<Utc>) {
        let heard_at = followed.heard.iter().map(|account| (account.clone(), now));
        let mut inner = self.inner();
        inner.heard_at.extend(heard_at);
        inner.followed = Some(followed);
    }

    pub fn not_ready(&self) {
        self.inner().followed = None;
    }

    pub fn take_accounts(&self, views: &[AccountView]) {
        self.inner().accounts = Some(views.to_vec());
    }

    /// `rows` are all positions of the account.
    pub fn take_positions(&self, account: &AccountId, rows: &[PositionRow], now: DateTime<Utc>) {
        let positions = Positions {
            nets: nets_of(rows),
            day_pnl: rows.iter().map(|row| row.day_pnl).sum(),
        };
        let prices = rows
            .iter()
            .map(|row| (&row.instrument_token, row.ltp, row.ltp_at));
        let times = times_of(prices, now);
        let mut inner = self.inner();
        inner.positions.insert(account.clone(), positions);
        inner.prices_at.extend(times);
    }

    /// `rows` are all of the account.
    pub fn take_holdings(&self, account: &AccountId, rows: &[HoldingRow], now: DateTime<Utc>) {
        let prices = rows
            .iter()
            .map(|row| (&row.instrument_token, row.ltp, row.ltp_at));
        let times = times_of(prices, now);
        let units = rows.iter();
        let units = units.map(|row| (row.instrument_token.clone(), row.quantity));
        let mut inner = self.inner();
        inner.holdings.insert(account.clone(), units.collect());
        inner.prices_at.extend(times);
    }

    pub fn forget_positions(&self, account: &AccountId) {
        let mut inner = self.inner();
        inner.positions.remove(account);
        inner.holdings.remove(account);
    }
}

/// When each price was the last one. A price without a time is one of now.
fn times_of<'a>(
    prices: impl Iterator<Item = (&'a InstrumentId, Option<Decimal>, Option<DateTime<Utc>>)>,
    now: DateTime<Utc>,
) -> BTreeMap<InstrumentId, DateTime<Utc>> {
    let known = prices.filter(|(_, price, _)| price.is_some_and(|price| price > Decimal::ZERO));
    let times = known.map(|(id, _, at)| (id.clone(), broker_time(at, now).unwrap_or(now)));
    times.collect()
}
