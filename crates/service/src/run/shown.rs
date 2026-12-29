//! What the task of a user knows and nothing saves, for whoever shows it. Nothing is
//! ever decided by it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use tradinx_cirrus::{AccountView, PositionRow};
use tradinx_core::{broker_time, AccountId, InstrumentId};

use super::known::{nets_of, Nets};

#[derive(Clone, Default)]
pub struct Shown(Arc<Mutex<Now>>);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Now {
    /// None while nobody follows what goes on: there is no live feed.
    pub followed: Option<Followed>,
    /// As Cirrus listed them last. None until then.
    pub accounts: Option<Vec<AccountView>>,
    /// As they were told last. Without a feed they can be over.
    pub positions: BTreeMap<AccountId, Positions>,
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

    pub fn follows(&self, followed: Followed) {
        self.inner().followed = Some(followed);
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
        let priced = rows
            .iter()
            .filter(|row| row.ltp.is_some_and(|price| price > Decimal::ZERO));
        // A price without a time is one of now.
        let times = priced.map(|row| {
            let at = broker_time(row.ltp_at, now).unwrap_or(now);
            (row.instrument_token.clone(), at)
        });
        let mut inner = self.inner();
        inner.positions.insert(account.clone(), positions);
        inner.prices_at.extend(times);
    }

    pub fn forget_positions(&self, account: &AccountId) {
        self.inner().positions.remove(account);
    }
}
