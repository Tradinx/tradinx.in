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
    day_pnls, kept_today, prune, resume, stop_for_loss, AccountId, Book, FollowerState, Held,
    Setup, SetupState, Step,
};

use super::super::quotes::Prices;
use super::lead_position::Differs;
use super::state::UserLoop;
use super::texts;
use super::today::{book_of_today, contracts_of};
use crate::alerts::{AlertKind, SavedAlert, Solved};
use crate::days::{BookId, Days};
use crate::india;
use crate::open::holds_copied;
use crate::store::{StoreError, UserBook};

/// Lives in the task of one user.
#[derive(Default)]
pub struct Daily {
    /// By setup, also those of setups that were deleted, as they were read last.
    books: BTreeMap<String, UserBook>,
    /// What was kept on this day. None when it must be read.
    days: Option<(NaiveDate, Days)>,
    /// On which day the whole order book of an account was heard last.
    pub heard_on: BTreeMap<AccountId, NaiveDate>,
    pub differs: Differs,
    /// On which day the book of a setup was pruned last.
    pruned_on: BTreeMap<String, NaiveDate>,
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

    fn days(&self, today: NaiveDate) -> Days {
        let of_today = self.days.as_ref().filter(|(date, _)| *date == today);
        of_today.map(|(_, days)| days.clone()).unwrap_or_default()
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

    fn unless_lost(&self, what: &str, looked: Result<(), StoreError>) -> Result<(), StoreError> {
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
        for setup in store.setups(&user).await? {
            let (resumed, names) = resume(&setup, today);
            if !names.is_empty() {
                let resumed = store.change_setup(&user, &setup, &resumed).await;
                self.unless_lost(&setup.id, resumed)?;
            }
        }
        let alerts = store.open_alerts(&user).await?;
        self.end_losses(&alerts, today).await?;
        if !self.is_ready() {
            // Nobody can say that they have stayed the same meanwhile.
            self.daily.differs.clear();
            return Ok(());
        }
        let setups = store.setups(&user).await?;
        self.read_books().await?;
        self.read_days(today).await?;
        self.keep_results(&setups, today).await?;
        for setup in &setups {
            let looked = self.look_at_book(setup, &alerts, today).await;
            self.unless_lost(&setup.id, looked)?;
        }
        self.look_at_leads(&setups, &alerts, today).await
    }

    /// The alert of a daily loss is over with its day.
    async fn end_losses(&self, alerts: &[SavedAlert], today: NaiveDate) -> Result<(), StoreError> {
        let losses = alerts
            .iter()
            .filter(|row| row.alert.kind == AlertKind::DailyLoss);
        for old in losses.filter(|row| india::day(row.at) < today) {
            let solved = Solved {
                kinds: vec![AlertKind::DailyLoss],
                account: old.alert.account.clone(),
                key: None,
                setup_id: None,
                copy_id: None,
            };
            self.ctx.store.solve_alerts(&self.ctx.user, &solved).await?;
        }
        Ok(())
    }

    async fn read_books(&mut self) -> Result<(), StoreError> {
        let known = self.daily.books.iter();
        let known = known.map(|(id, row)| (id.clone(), row.book.version));
        let newer = self.ctx.store.newer_books(&self.ctx.user, known.collect());
        for row in newer.await? {
            self.daily.books.insert(row.book.setup_id.clone(), row);
        }
        Ok(())
    }

    /// Nobody else changes them, so they are read once a day.
    pub(super) async fn read_days(&mut self, today: NaiveDate) -> Result<(), StoreError> {
        if !self
            .daily
            .days
            .as_ref()
            .is_some_and(|(date, _)| *date == today)
        {
            let days = self.ctx.store.days(&self.ctx.user, today).await?;
            self.daily.days = Some((today, days));
        }
        Ok(())
    }

    async fn save_days(&mut self, today: NaiveDate, after: Days) -> Result<(), StoreError> {
        let changed = after.changed(&self.daily.days(today));
        // It may be saved, whatever the error says.
        self.daily.days = None;
        self.ctx.save_days(today, &changed).await?;
        self.daily.days = Some((today, after));
        Ok(())
    }

    /// Keeps the results of books that have ended for an account, and forgets
    /// those of a book that an account follows again.
    async fn keep_results(&mut self, setups: &[Setup], today: NaiveDate) -> Result<(), StoreError> {
        let (mut days, prices) = (self.daily.days(today), self.ctx.quotes.last());
        for (setup_id, row) in &self.daily.books {
            let Some(id) = self.daily.id_of(setup_id) else {
                continue;
            };
            let setup = setups.iter().find(|setup| setup.id == *setup_id);
            days = kept_of(days, &id, results(&row.book, &prices, today), setup);
        }
        self.save_days(today, days).await
    }

    /// The setup is about to get a new book. What its followers have made in the
    /// old one is kept first. When no new book comes after all, the old one goes
    /// on counting for itself.
    pub(super) async fn end_book(&mut self, setup: &Setup) -> Result<(), StoreError> {
        let today = self.today();
        let setups = self.ctx.store.setups(&self.ctx.user).await?;
        self.read_books().await?;
        self.read_days(today).await?;
        self.keep_results(&setups, today).await?;
        let Some((id, book)) = self.daily.id_of(&setup.id).zip(self.daily.book(&setup.id)) else {
            return Ok(());
        };
        let results = results(book, &self.ctx.quotes.last(), today);
        let days = self.daily.days(today).with_results(&id, &results);
        self.save_days(today, days).await
    }

    /// From now on the setup has another book, which is read at the next look.
    pub(super) fn has_new_book(&mut self, setup_id: &str) {
        self.daily.books.remove(setup_id);
    }

    /// What every follower has made today, with other books that have ended.
    /// Call `read_days` before.
    pub(super) fn day_results(
        &self,
        setup: &Setup,
        book: &Book,
        today: NaiveDate,
    ) -> BTreeMap<AccountId, Decimal> {
        let days = self.daily.days(today);
        let id = self.daily.id_of(&setup.id).unwrap_or(BookId {
            // Of a book that was not read yet nothing can be kept.
            setup_id: setup.id.clone(),
            began_at: u64::MAX,
        });
        let prices = self.ctx.quotes.last();
        day_pnls(book, setup, &days.kept(&id), &prices, today)
    }

    /// The setup with those paused that were stopped today, in whatever setup
    /// that was. Call `read_days` before.
    pub(super) fn with_stops(&self, setup: &Setup, today: NaiveDate) -> Setup {
        paused(setup, &self.daily.days(today).stopped(), today)
    }

    async fn look_at_book(
        &mut self,
        setup: &Setup,
        alerts: &[SavedAlert],
        today: NaiveDate,
    ) -> Result<(), StoreError> {
        // Whatever has filled must be counted before a contract is over.
        if self.failing.contains_key(&setup.id) {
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
            if book != before {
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
        let is_off = setup.state == SetupState::Off || self.not_off.contains(&setup.id);
        !is_off || holds_copied(book)
    }

    /// Remembers who has reached the daily loss. The rest follows from that.
    async fn look_at_losses(
        &mut self,
        setup: &Setup,
        book: &Book,
        today: NaiveDate,
    ) -> Result<(), StoreError> {
        let results = self.day_results(setup, book, today);
        let (_, stopped) = stop_for_loss(setup, &results, today);
        if stopped.is_empty() {
            return Ok(());
        }
        let days = self.daily.days(today);
        let days = stopped
            .iter()
            .fold(days, |days, account| days.with_stop(account));
        self.save_days(today, days).await
    }

    /// The alert comes first: when the pause is not saved, both are looked at
    /// again.
    async fn pause_stopped(
        &self,
        setup: &Setup,
        alerts: &[SavedAlert],
        today: NaiveDate,
    ) -> Result<(), StoreError> {
        let after = self.with_stops(setup, today);
        if after == *setup {
            return Ok(());
        }
        let both = setup.followers.iter().zip(&after.followers);
        for (follower, _) in both.filter(|(before, after)| before != after) {
            let is_told = |row: &SavedAlert| {
                row.alert.kind == AlertKind::DailyLoss
                    && row.alert.account.as_ref() == Some(&follower.account)
            };
            if !alerts.iter().any(is_told) {
                self.ctx.raise(texts::daily_loss(setup, follower)).await;
            }
        }
        let store = &self.ctx.store;
        store.change_setup(&self.ctx.user, setup, &after).await
    }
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
