//! What is looked at once a second because time or prices go on, not because
//! an order arrives: a new day, contracts that are over, and the daily loss.
//!
//! What an account has made today stays when its book ends (`crate::days`). A
//! book ends for an account when its setup is turned on again or deleted, or
//! when the account leaves it. Nobody has to say so: a book that has results of
//! today for an account that does not follow it any more has ended for it.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Days as Later, NaiveDate};
use rust_decimal::Decimal;
use tradinx_core::{
    day_pnls, kept_today, prune, resume, stop_for_loss, AccountId, Book, Follower, FollowerState,
    Held, Setup, SetupState, Step,
};

use super::super::quotes::Prices;
use super::super::shown::Followed;
use super::cover::Watch;
use super::kept_prices::Keeping;
use super::lead_position::Differs;
use super::state::UserLoop;
use super::texts;
use super::today::{book_of_today, contracts_of, has_begun, prices_that_count};
use crate::alerts::{AlertKind, SavedAlert, Solved};
use crate::days::{BookId, Day, Days};
use crate::india;
use crate::open::holds_copied;
use crate::store::{StoreError, UserBook};

/// Lives in the task of one user.
#[derive(Default)]
pub struct Daily {
    /// By setup, also those of setups that were deleted, as they were read last.
    books: BTreeMap<String, UserBook>,
    /// What was kept on this day. None when it must be read.
    pub days: Option<(NaiveDate, Days)>,
    pub differs: Differs,
    /// Seen at the last look and not told yet.
    pub without_cover: Watch,
    pub prices: Keeping,
    /// The user was told that their day cannot be read.
    pub told_unreadable: BTreeSet<AccountId>,
    /// On which day the book of a setup was pruned last.
    pruned_on: BTreeMap<String, NaiveDate>,
}

/// What is kept of a book that ends.
pub struct LastDay {
    /// Of the book that this was worked out from, None when there is none.
    pub book_version: Option<u64>,
    pub date: NaiveDate,
    /// Those of all accounts, and the ones that must be saved.
    pub days: Days,
    pub changed: Vec<Day>,
    pub without_price: Vec<AccountId>,
    /// Accounts that have made something in this book, and whose row of today is broken.
    pub day_unreadable: Vec<AccountId>,
}

impl Daily {
    fn id_of(&self, setup_id: &str) -> Option<BookId> {
        let row = self.books.get(setup_id)?;
        Some(BookId {
            setup_id: setup_id.to_string(),
            began_at: row.began_at,
        })
    }

    pub fn book(&self, setup_id: &str) -> Option<&Book> {
        self.books.get(setup_id).map(|row| &row.book)
    }

    pub fn all_books(&self) -> impl Iterator<Item = &Book> {
        self.books.values().map(|row| &row.book)
    }
}

impl UserLoop {
    pub(super) fn today(&self) -> NaiveDate {
        india::day(self.ctx.clock.now())
    }

    /// An error is tried again at the next look. Only a lost lease ends the loop.
    pub(super) async fn look_at_the_day(&mut self) -> Result<(), StoreError> {
        let looked = self.try_the_day().await;
        self.unless_lost("the day", looked)
    }

    pub(super) fn unless_lost(
        &self,
        what: &str,
        looked: Result<(), StoreError>,
    ) -> Result<(), StoreError> {
        match looked {
            Err(error @ StoreError::LeaseLost) => Err(error),
            // Something was changed at the same moment.
            Err(StoreError::Conflict | StoreError::NotFound) | Ok(()) => Ok(()),
            Err(error) => {
                tracing::error!(what, %error, "it is looked at again");
                Ok(())
            }
        }
    }

    async fn try_the_day(&mut self) -> Result<(), StoreError> {
        let (store, user, today) = (self.ctx.store.clone(), self.ctx.user.clone(), self.today());
        for setup in store.found_setups(&user).await?.rows {
            let (resumed, names) = resume(&setup, today);
            if !names.is_empty() {
                let resumed = store.change_setup(&user, &setup, &resumed).await;
                self.unless_lost(&setup.id, resumed)?;
            }
        }
        let alerts = store.open_alerts(&user).await?;
        let alerts = self.without_old_losses(alerts, today).await?;
        self.read_kept_prices();
        self.look_at_unreadable_days(&alerts, today).await?;
        if !self.is_ready() {
            // Nobody can say that they have stayed the same meanwhile.
            self.daily.differs.clear();
            return Ok(());
        }
        let setups = store.found_setups(&user).await?;
        self.read_books(&setups.rows).await?;
        self.keep_prices();
        self.keep_results(&setups.rows, today).await?;
        for setup in &setups.rows {
            let looked = self.look_at_book(setup, &alerts, today).await;
            self.unless_lost(&setup.id, looked)?;
        }
        let looked = self.look_at_cover(&setups, &alerts).await;
        self.unless_lost("the cover", looked)?;
        self.show(&setups.rows, today).await?;
        self.look_at_leads(&setups, &alerts, today).await
    }

    /// The alert of a daily loss is over with its day. Gives those that are still
    /// open, so that a loss of today is told next to one of yesterday.
    async fn without_old_losses(
        &self,
        alerts: Vec<SavedAlert>,
        today: NaiveDate,
    ) -> Result<Vec<SavedAlert>, StoreError> {
        let is_old =
            |row: &SavedAlert| row.alert.kind == AlertKind::DailyLoss && india::day(row.at) < today;
        let (old, open): (Vec<_>, Vec<_>) = alerts.into_iter().partition(is_old);
        for old in old {
            let solved = Solved {
                kinds: vec![AlertKind::DailyLoss],
                account: old.alert.account.clone(),
                key: None,
                setup_id: None,
                copy_id: None,
            };
            self.ctx.store.solve_alerts(&self.ctx.user, &solved).await?;
        }
        Ok(open)
    }

    /// One that cannot be read is told about its setup, and the others go on. What
    /// was read of it before still counts for an account that leaves the setup.
    async fn read_books(&mut self, setups: &[Setup]) -> Result<(), StoreError> {
        let known = self.daily.books.iter();
        let known = known.map(|(id, row)| (id.clone(), row.book.version));
        let newer = self.ctx.store.newer_books(&self.ctx.user, known.collect());
        let newer = newer.await?;
        for row in newer.rows {
            self.daily.books.insert(row.book.setup_id.clone(), row);
        }
        for setup_id in newer.unreadable.into_iter().filter_map(|row| row.setup_id) {
            let setup = setups.iter().find(|setup| setup.id == setup_id);
            if let Some(setup) = setup.filter(|_| !self.is_failing(&setup_id)) {
                self.has_failed(setup, &[]).await;
            }
        }
        Ok(())
    }

    /// What is kept of today. Nobody else changes it, so it is read once a day,
    /// and again after a save that may have failed. A row that cannot be read is
    /// asked for again at each look.
    pub(super) async fn days_of(&mut self, today: NaiveDate) -> Result<Days, StoreError> {
        let known = self.daily.days.as_ref();
        if let Some((_, days)) = known.filter(|(date, _)| *date == today) {
            return Ok(days.clone());
        }
        let days = self.ctx.store.days(&self.ctx.user, today).await?;
        self.daily.days = Some((today, days.clone()));
        Ok(days)
    }

    async fn save_days(&mut self, today: NaiveDate, after: Days) -> Result<(), StoreError> {
        let changed = after.changed(&self.days_of(today).await?);
        // It may be saved, whatever the error says.
        self.daily.days = None;
        self.ctx.save_days(today, &changed).await?;
        self.daily.days = Some((today, after));
        Ok(())
    }

    /// Keeps the results of books that have ended for an account, and forgets
    /// those of a book that an account follows again.
    async fn keep_results(&mut self, setups: &[Setup], today: NaiveDate) -> Result<(), StoreError> {
        let mut days = self.days_of(today).await?;
        for (setup_id, row) in &self.daily.books {
            let Some(id) = self.daily.id_of(setup_id) else {
                continue;
            };
            let setup = setups.iter().find(|setup| setup.id == *setup_id);
            let prices = prices_that_count(&self.ctx, &row.book);
            days = kept_of(days, &id, results(&row.book, &prices, today), setup);
        }
        self.save_days(today, days).await
    }

    /// The setup is about to get a new book. What its followers have made in the
    /// old one is kept first. When no new book comes after all, the old one goes
    /// on counting for itself. Gives the accounts of which not all is kept.
    pub(super) async fn end_book(&mut self, setup: &Setup) -> Result<Vec<AccountId>, StoreError> {
        let last = self.last_day(setup).await?;
        if !last.without_price.is_empty() {
            tracing::warn!(setup = setup.id, "an open loss of today is not known");
        }
        let accounts = last.without_price.into_iter().chain(last.day_unreadable);
        let not_kept: BTreeSet<_> = accounts.collect();
        self.save_days(last.date, last.days).await?;
        Ok(not_kept.into_iter().collect())
    }

    /// What is kept when the book of this setup ends now.
    pub(super) async fn last_day(&mut self, setup: &Setup) -> Result<LastDay, StoreError> {
        let today = self.today();
        let before = self.days_of(today).await?;
        let (store, user) = (&self.ctx.store, &self.ctx.user);
        let Some(row) = store.user_book(user, &setup.id).await? else {
            return Ok(LastDay {
                book_version: None,
                date: today,
                changed: Vec::new(),
                days: before,
                without_price: Vec::new(),
                day_unreadable: Vec::new(),
            });
        };
        let id = BookId {
            setup_id: setup.id.clone(),
            began_at: row.began_at,
        };
        let book = book_of_today(&row.book, &contracts_of(&self.ctx, &row.book), today);
        let results = results(&book, &prices_that_count(&self.ctx, &book), today);
        // An account that has left the setup before keeps what it had by then.
        let days = kept_of(before.clone(), &id, results.clone(), Some(setup));
        let days = kept_of(days, &id, results.clone(), None);
        let has_made_some = results.iter().filter(|(_, result)| !result.is_zero());
        let broken = has_made_some.filter(|(account, _)| before.has_broken_row(account));
        let day_unreadable = broken.map(|(account, _)| account.clone()).collect();
        Ok(LastDay {
            book_version: Some(row.book.version),
            day_unreadable,
            date: today,
            changed: days.changed(&before),
            days,
            without_price: without_price(&book, &self.ctx.quotes.last(), today),
        })
    }

    /// From now on the setup has another book, which is read at the next look.
    pub(super) fn has_new_book(&mut self, setup_id: &str) {
        self.daily.books.remove(setup_id);
    }

    /// What every follower has made today, with other books that have ended.
    pub(super) fn day_results(
        &self,
        setup: &Setup,
        book: &Book,
        (today, days): (NaiveDate, &Days),
    ) -> BTreeMap<AccountId, Decimal> {
        let id = self.daily.id_of(&setup.id).unwrap_or(BookId {
            // Of a book that was not read yet nothing can be kept.
            setup_id: setup.id.clone(),
            began_at: u64::MAX,
        });
        let prices = prices_that_count(&self.ctx, book);
        day_pnls(book, setup, &days.kept(&id), &prices, today)
    }

    async fn look_at_book(
        &mut self,
        setup: &Setup,
        alerts: &[SavedAlert],
        today: NaiveDate,
    ) -> Result<(), StoreError> {
        // Whatever has filled must be counted before a contract is over.
        if self.is_failing(&setup.id) {
            return Ok(());
        }
        let book = self.daily.book(&setup.id).cloned();
        if let Some(before) = book.filter(|book| self.is_counted(setup, book)) {
            let book = book_of_today(&before, &contracts_of(&self.ctx, &before), today);
            // Not more often: every exit of the lead leaves something to take
            // out, and then the next order would wait for one more write.
            let book = match self.daily.pruned_on.get(&setup.id) == Some(&today) {
                true => book,
                false => prune(&book, today),
            };
            // With a save the alerts would go by the state that is saved.
            if book != before && !self.ctx.removed.is_not_off(&setup.id) {
                let step = Step {
                    book: book.clone(),
                    fill: None,
                    copies: Vec::new(),
                    late_price: None,
                };
                self.ctx.save_step(setup, before.version, &step).await?;
            }
            self.daily.pruned_on.insert(setup.id.clone(), today);
            self.look_at_losses(setup, &book, today).await?;
        }
        self.pause_stopped(setup, alerts, today).await
    }

    /// False for a setup that copies nothing and holds nothing.
    pub(super) fn is_counted(&self, setup: &Setup, book: &Book) -> bool {
        let is_off = setup.state == SetupState::Off || self.ctx.removed.is_not_off(&setup.id);
        !is_off || holds_copied(book)
    }

    /// Remembers who has reached the daily loss, also of those that the user has
    /// paused: turned on again today, they are paused again. The rest follows from
    /// that.
    async fn look_at_losses(
        &mut self,
        setup: &Setup,
        book: &Book,
        today: NaiveDate,
    ) -> Result<(), StoreError> {
        let days = self.days_of(today).await?;
        let results = self.day_results(setup, book, (today, &days));
        let (_, stopped) = stop_for_loss(&all_on(setup), &results, today);
        let known = days.stopped();
        if stopped.iter().all(|account| known.contains(account)) {
            return Ok(());
        }
        let days = stopped
            .iter()
            .fold(days, |days, account| days.with_stop(account));
        self.save_days(today, days).await
    }

    /// The alert comes first: when the pause is not saved, both are looked at
    /// again.
    async fn pause_stopped(
        &mut self,
        setup: &Setup,
        alerts: &[SavedAlert],
        today: NaiveDate,
    ) -> Result<(), StoreError> {
        let after = with_stops(setup, &self.days_of(today).await?, today);
        if after == *setup {
            return Ok(());
        }
        self.tell_stopped(setup, &after, alerts).await;
        let store = &self.ctx.store;
        store.change_setup(&self.ctx.user, setup, &after).await
    }

    /// The same for a change that the user has asked for.
    pub(super) async fn tell_stops(&self, before: &Setup, after: &Setup) -> Result<(), StoreError> {
        let alerts = self.ctx.store.open_alerts(&self.ctx.user).await?;
        self.tell_stopped(before, after, &alerts).await;
        Ok(())
    }

    async fn tell_stopped(&self, before: &Setup, after: &Setup, alerts: &[SavedAlert]) {
        let both = before.followers.iter().zip(&after.followers);
        let is_new = |(before, after): &(&Follower, &Follower)| {
            before != after && matches!(after.state, FollowerState::Paused { until: Some(_) })
        };
        for (follower, _) in both.filter(is_new) {
            let is_told = |row: &SavedAlert| {
                row.alert.kind == AlertKind::DailyLoss
                    && row.alert.account.as_ref() == Some(&follower.account)
            };
            if !alerts.iter().any(is_told) {
                self.ctx.raise(texts::daily_loss(before, follower)).await;
            }
        }
    }
}

impl UserLoop {
    /// Tells whoever shows it what is known now. An account of which something is not
    /// known has no result at all.
    async fn show(&mut self, setups: &[Setup], today: NaiveDate) -> Result<(), StoreError> {
        let days = self.days_of(today).await?;
        let results = setups.iter().flat_map(|setup| {
            let known = self.known_results(setup, (today, &days)).into_iter();
            known.map(|(account, result)| ((setup.id.clone(), account), result))
        });
        let on = setups.iter().filter(|setup| setup.state != SetupState::Off);
        let followers = on.flat_map(|setup| &setup.followers);
        let away = followers
            .map(|row| &row.account)
            .filter(|id| !self.is_logged_in(id));
        let followed = Followed {
            heard: self.heard.clone(),
            not_logged_in: away.cloned().collect(),
            results: results.collect(),
        };
        self.ctx.shown.follows(followed, self.ctx.clock.now());
        Ok(())
    }

    fn known_results(
        &self,
        setup: &Setup,
        (today, days): (NaiveDate, &Days),
    ) -> BTreeMap<AccountId, Decimal> {
        if self.is_failing(&setup.id) {
            return BTreeMap::new();
        }
        let none_yet = || Book::begin(&setup.id, &[], &[]);
        let book = self.daily.book(&setup.id).cloned().unwrap_or_else(none_yet);
        let book = book_of_today(&book, &contracts_of(&self.ctx, &book), today);
        let unknown = without_price(&book, &self.ctx.quotes.last(), today);
        let results = self.day_results(setup, &book, (today, days)).into_iter();
        results
            .filter(|(id, _)| !unknown.contains(id) && !days.is_unreadable(id))
            .collect()
    }
}

/// Accounts with open units of which nobody knows a price, or with units whose loss of
/// this day has no base, also when they are sold.
fn without_price(book: &Book, prices: &Prices, today: NaiveDate) -> Vec<AccountId> {
    let is_known = |row: &Held| has_begun(row, today) && prices.contains_key(&row.key.instrument);
    let rows = book.held.iter().chain(&book.by_hand);
    let was_sold = |row: &Held| row.units == 0 && row.day == today && !row.has_known_base();
    let rows = rows.filter(|row| row.units != 0 && !is_known(row) || was_sold(row));
    let accounts: BTreeSet<_> = rows.map(|row| row.account.clone()).collect();
    accounts.into_iter().collect()
}

/// The setup as if the user had paused nobody.
fn all_on(setup: &Setup) -> Setup {
    let followers = setup.followers.iter().map(|follower| Follower {
        state: FollowerState::On,
        ..follower.clone()
    });
    Setup {
        followers: followers.collect(),
        ..setup.clone()
    }
}

/// The setup with those paused that were stopped today, in whatever setup that
/// was.
pub(super) fn with_stops(setup: &Setup, days: &Days, today: NaiveDate) -> Setup {
    paused(setup, &days.stopped(), today)
}

/// Keeps the results of one book for the accounts that do not follow `setup` any
/// more. What an account made after it had left does not count. When it follows
/// again, the book counts for itself again.
fn kept_of(
    days: Days,
    id: &BookId,
    results: BTreeMap<AccountId, Decimal>,
    setup: Option<&Setup>,
) -> Days {
    let follows = |account: &AccountId| setup.is_some_and(|setup| has(setup, account));
    results.into_iter().fold(days, |days, (account, result)| {
        match (follows(&account), days.has_kept(id, &account)) {
            (true, true) => days.without_result(id, &account),
            (false, false) => days.with_results(id, &[(account, result)].into()),
            _ => days,
        }
    })
}

fn has(setup: &Setup, account: &AccountId) -> bool {
    let mut followers = setup.followers.iter();
    followers.any(|follower| follower.account == *account)
}

/// A pause that the user chose, and a stop, stay as they are.
fn paused(setup: &Setup, stopped: &BTreeSet<AccountId>, today: NaiveDate) -> Setup {
    let until = Some(today + Later::new(1));
    let (resumed, _) = resume(setup, today);
    let followers = setup.followers.iter().zip(resumed.followers);
    let followers = followers.map(|(follower, resumed)| {
        let is_on = resumed.state == FollowerState::On;
        match is_on && stopped.contains(&follower.account) {
            true => tradinx_core::Follower {
                state: FollowerState::Paused { until },
                ..resumed
            },
            false => follower.clone(),
        }
    });
    Setup {
        followers: followers.collect(),
        ..setup.clone()
    }
}

/// What each account has made today in this book. A row that is still on an
/// earlier day belongs to a book that ended before today.
fn results(book: &Book, prices: &Prices, today: NaiveDate) -> BTreeMap<AccountId, Decimal> {
    let of_today = |rows: &[Held]| -> Vec<Held> {
        let rows = rows.iter().filter(|row| row.day == today);
        rows.cloned().collect()
    };
    let book = Book {
        held: of_today(&book.held),
        by_hand: of_today(&book.by_hand),
        ..book.clone()
    };
    kept_today(&BTreeMap::new(), &book, prices, today)
}

#[cfg(test)]
#[path = "daily_tests.rs"]
mod tests;
