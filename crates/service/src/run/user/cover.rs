//! Sold options that a follower holds without the cover that the lead has: an entry of a
//! bought option was refused, was left out or filled in part, or the size of the follower
//! gives too few of them. This is worked out from the book once a second, so it makes no
//! difference how the entry ended, and a restart changes nothing. Nothing is exited because
//! of it: only the user can weigh that.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use tradinx_core::{
    contracts_of_sold, is_same_series, uncovered, AccountId, Book, Contracts, InAccount,
    PositionKey, Setup, Uncovered, WhyBare,
};

use super::super::known::has_passed;
use super::super::market::contracts_now;
use super::state::UserLoop;
use crate::alerts::{Alert, AlertChanges, AlertKind, SavedAlert, Solved};
use crate::open::{copied_units, cover_missing};
use crate::store::{Found, StoreError};

/// For so long after a fill of our own an account can still show what it held before.
const POSITIONS_LAG: Duration = Duration::from_secs(60);

/// A series without cover: setup, account and the first of the sold contracts.
type Bare = (String, AccountId, PositionKey);

/// The series that were without cover at the last look, and those of this one.
#[derive(Debug, Default)]
pub struct Watch {
    before: BTreeSet<Bare>,
    now: BTreeSet<Bare>,
}

impl Watch {
    fn begin_look(&mut self) {
        self.before = std::mem::take(&mut self.now);
    }

    /// Whether it was so at the last look too.
    fn is_still(&mut self, place: Bare) -> bool {
        let is_still = self.before.contains(&place);
        self.now.insert(place);
        is_still
    }
}

impl UserLoop {
    /// `alerts` are all that are open. A new problem is told when it is there at two looks
    /// in a row: entries that belong together do not end at the same moment.
    pub(super) async fn look_at_cover(
        &mut self,
        setups: &Found<Setup>,
        alerts: &[SavedAlert],
    ) -> Result<(), StoreError> {
        let told = alerts.iter().flat_map(|row| &row.parts);
        let told: Vec<&Alert> = told
            .filter(|part| part.kind == AlertKind::CoverMissing)
            .collect();
        let books: Vec<Book> = self.daily.all_books().cloned().collect();
        self.daily.without_cover.begin_look();
        for (setup_id, account) in places(&books, &told) {
            let is_unreadable = |id: &str| {
                let mut rows = setups.unreadable.iter();
                rows.any(|row| row.setup_id.as_deref() == Some(id))
            };
            if is_unreadable(&setup_id) {
                continue;
            }
            let is_here = |alert: &&&Alert| {
                alert.setup_id.as_ref() == Some(&setup_id)
                    && alert.account.as_ref() == Some(&account)
            };
            let told: Vec<&Alert> = told.iter().filter(is_here).copied().collect();
            let setup = setups.rows.iter().find(|setup| setup.id == setup_id);
            let book = books.iter().find(|book| book.setup_id == setup_id);
            let Some((setup, book)) = setup.zip(book) else {
                // What it had is named by an alert about units that were left behind.
                self.end_all(&told).await?;
                continue;
            };
            let look = self.cover_look(setup, (book, &books), &account, &told);
            self.tell_cover(&look, &told).await?;
        }
        Ok(())
    }

    fn cover_look(
        &self,
        setup: &Setup,
        (book, books): (&Book, &[Book]),
        account: &AccountId,
        told: &[&Alert],
    ) -> CoverLook {
        let held = self.in_account(books, account);
        let told = told.iter().filter_map(|alert| alert.key.as_ref());
        let own = held.keys().chain(told).map(|key| key.instrument.clone());
        let asked: BTreeSet<_> = contracts_of_sold(book, account)
            .into_iter()
            .chain(own)
            .collect();
        let asked: Vec<_> = asked.into_iter().collect();
        let contracts = contracts_now(&self.ctx, &asked);
        let mut followers = setup.followers.iter();
        let size = followers.find(|row| row.account == *account);
        let of = (account, size.map(|row| &row.size));
        CoverLook {
            setup_id: setup.id.clone(),
            account: account.clone(),
            found: uncovered(book, of, &contracts, &held, self.today()),
            contracts,
        }
    }

    /// What the account holds, as far as that is certain. Nothing while nobody knows it.
    fn in_account(&self, books: &[Book], account: &AccountId) -> BTreeMap<PositionKey, InAccount> {
        let (known, now) = (&self.ctx.known, self.ctx.clock.now());
        let Some(nets) = known.nets(account) else {
            return BTreeMap::new();
        };
        let rows = books
            .iter()
            .flat_map(|book| book.held.iter().chain(&book.by_hand));
        let copied = rows.filter(|row| row.account == *account && row.units != 0);
        let keys: BTreeSet<PositionKey> = copied
            .map(|row| row.key.clone())
            .chain(nets.keys().cloned())
            .collect();
        let is_new_enough = |key: &PositionKey| {
            let filled_at = known.last_fill(account, key, now);
            filled_at.is_none_or(|at| has_passed(at, POSITIONS_LAG, now))
        };
        let certain = keys.into_iter().filter(is_new_enough).map(|key| {
            let copied = books.iter().map(|book| copied_units(book, account, &key));
            let position = InAccount {
                net: nets.get(&key).copied().unwrap_or(0),
                copied: copied.sum(),
            };
            (key, position)
        });
        certain.collect()
    }

    async fn tell_cover(&mut self, look: &CoverLook, told: &[&Alert]) -> Result<(), StoreError> {
        for alert in told {
            self.tell_change(look, alert).await?;
        }
        let is_told = |found: &&Uncovered| {
            let mut told = told.iter();
            told.any(|alert| look.is_about(alert, found) != Some(false))
        };
        let new = look
            .found
            .iter()
            .filter(|found| found.why != WhyBare::AsTheLead);
        for found in new.filter(|found| !is_told(found)) {
            let key = &found.sold[0].0;
            let place = (look.setup_id.clone(), look.account.clone(), key.clone());
            if self.daily.without_cover.is_still(place) {
                self.ctx.raise(look.alert(key, found)).await;
            }
        }
        Ok(())
    }

    /// Of an open alert. The user is not told once more: it is the same problem.
    async fn tell_change(&self, look: &CoverLook, told: &Alert) -> Result<(), StoreError> {
        let about: Vec<_> = look
            .found
            .iter()
            .map(|one| look.is_about(told, one))
            .collect();
        if !look.knows(told) || about.contains(&None) {
            return Ok(());
        }
        let found = look.found.iter().zip(about);
        let mut found = found.filter(|(_, is_it)| *is_it == Some(true));
        let new = found.next().map(|(found, _)| {
            let own = found.sold.iter().map(|(key, _)| key);
            let same = own.clone().find(|key| Some(*key) == told.key.as_ref());
            look.alert(same.unwrap_or(&found.sold[0].0), found)
        });
        if new.as_ref().is_some_and(|new| new == told) {
            return Ok(());
        }
        let is_other = new.as_ref().is_none_or(|new| new.key != told.key);
        let changes = AlertChanges {
            solved: is_other.then(|| over(told)).into_iter().collect(),
            raised: new.into_iter().collect(),
        };
        self.ctx.store.change_alerts(&self.ctx.user, &changes).await
    }

    async fn end_all(&self, told: &[&Alert]) -> Result<(), StoreError> {
        for alert in told {
            let store = &self.ctx.store;
            store.solve_alerts(&self.ctx.user, &over(alert)).await?;
        }
        Ok(())
    }
}

/// What one follower has without cover.
struct CoverLook {
    setup_id: String,
    account: AccountId,
    found: Vec<Uncovered>,
    contracts: Contracts,
}

impl CoverLook {
    fn alert(&self, key: &PositionKey, found: &Uncovered) -> Alert {
        cover_missing(
            (&self.setup_id, &self.account),
            key,
            (&found.sold, found.why),
        )
    }

    fn knows(&self, alert: &Alert) -> bool {
        let key = alert.key.as_ref();
        key.is_some_and(|key| self.contracts.contains_key(&key.instrument))
    }

    /// None while nobody knows the contract of the alert.
    fn is_about(&self, alert: &Alert, found: &Uncovered) -> Option<bool> {
        let (key, sold) = (alert.key.as_ref()?, &found.sold[0].0);
        let told = self.contracts.get(&key.instrument)?.as_ref();
        let sold_one = self.contracts.get(&sold.instrument)?.as_ref();
        let both = told.zip(sold_one);
        let is_same = both.is_some_and(|(told, sold)| is_same_series(told, sold));
        Some(is_same && key.product == sold.product)
    }
}

/// The followers that have sold something, and those with an alert.
fn places(books: &[Book], told: &[&Alert]) -> BTreeSet<(String, AccountId)> {
    let of_book = |book: &Book| {
        let held = book.held.iter().chain(&book.by_hand);
        let held = held.filter(|row| row.units < 0).map(|row| &row.account);
        let waiting = book.waiting.iter().map(|row| &row.account);
        let accounts = held.chain(waiting);
        let places = accounts.map(|account| (book.setup_id.clone(), account.clone()));
        places.collect::<Vec<_>>()
    };
    let of_alerts = told.iter();
    let of_alerts = of_alerts.filter_map(|alert| alert.setup_id.clone().zip(alert.account.clone()));
    books.iter().flat_map(of_book).chain(of_alerts).collect()
}

fn over(alert: &Alert) -> Solved {
    Solved {
        kinds: vec![AlertKind::CoverMissing],
        account: alert.account.clone(),
        key: alert.key.clone(),
        setup_id: alert.setup_id.clone(),
        copy_id: None,
    }
}

#[cfg(test)]
mod tests {
    use tradinx_core::{InstrumentId, Product};

    use super::*;

    #[test]
    fn a_series_is_told_at_the_second_look_in_a_row() {
        let key = PositionKey {
            instrument: InstrumentId("I1".into()),
            product: Product::Carryforward,
        };
        let place = || ("S1".to_string(), AccountId("F1".into()), key.clone());
        let mut watch = Watch::default();
        let mut look = |is_there: bool| {
            watch.begin_look();
            is_there && watch.is_still(place())
        };
        let looks = [true, true, true, false, true, true];
        let told = looks.map(&mut look);
        assert_eq!(told, [false, true, true, false, false, true]);
    }
}
