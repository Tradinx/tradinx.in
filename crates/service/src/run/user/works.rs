//! When the task of a user counts as working again.

use tradinx_core::{Book, Setup, SetupState};

use super::super::again::LONG_RUN;
use super::state::UserLoop;
use super::texts;
use crate::alerts::{AlertKind, Solved};
use crate::india;
use crate::open::holds_copied;
use crate::store::{Found, StoreError};

/// Those of all setups.
#[derive(Default)]
struct Books {
    rows: Vec<Book>,
    /// Setups whose book cannot be read.
    unread: Vec<String>,
}

impl UserLoop {
    /// Called after everything was looked at. Some things are done only every
    /// half a minute, so the task has to go on for longer than that. Without the
    /// feed it has not done its work yet, unless there can be none.
    pub(super) async fn has_worked(&mut self) {
        if let Err(error) = self.save_the_stop().await {
            tracing::error!(%error, "a stop of copying was not saved");
            return;
        }
        let ran = self.ctx.clock.steady().saturating_sub(self.began);
        let is_working = ran >= LONG_RUN && (self.is_ready() || self.is_out);
        if self.is_told_to_work || !is_working {
            return;
        }
        self.stopped_at = self.stopped_at.or(self.ctx.failures.failing_since());
        match self.tell_that_it_works().await {
            Ok(is_told) => {
                self.ctx.failures.are_over();
                self.is_told_to_work = is_told;
            }
            Err(error) => tracing::error!(%error, "nobody was told that copying works again"),
        }
    }

    /// The failures are only in memory. When the database was away, nothing else has
    /// saved them, and the next start would know nothing of them. Only the first
    /// look does it: later the user may have marked the alert as done.
    async fn save_the_stop(&mut self) -> Result<(), StoreError> {
        if self.is_stop_saved {
            return Ok(());
        }
        if let Some(since) = self.ctx.failures.failing_since() {
            let (store, user) = (&self.ctx.store, &self.ctx.user);
            let open = store.open_alerts(user).await?;
            let mut open = open.iter();
            let told = open.find(|row| row.alert.kind == AlertKind::CopyingStopped);
            let day = india::day(since);
            let is_of_today = day == india::day(self.ctx.clock.now());
            match told {
                Some(row) if india::day(row.first_at) <= day => {}
                // The user has marked it as done.
                None if is_of_today && self.ctx.failures.is_saved() => {}
                None if is_of_today => {
                    let alert = texts::copying_stopped();
                    let raise = store.raise_alert_since(user, &alert, Some(since));
                    raise.await?;
                }
                // The alert would say that it began today, or it was saved only after
                // midnight and does.
                _ => {
                    self.stopped_at = Some(since);
                    self.tell_that_it_works().await?;
                }
            }
        }
        self.is_stop_saved = true;
        Ok(())
    }

    /// The order books of today still have what was missed today, so it is copied
    /// once that of each lead was read. What was missed before is in none of them,
    /// and the user has to look. A restart forgets the failures, and then only the
    /// alert says since when there were some.
    ///
    /// False while it must be looked at again.
    async fn tell_that_it_works(&self) -> Result<bool, StoreError> {
        let (store, user) = (&self.ctx.store, &self.ctx.user);
        let open = store.open_alerts(user).await?;
        let mut open = open.iter();
        let told = open.find(|row| row.alert.kind == AlertKind::CopyingStopped);
        let first = [told.map(|row| row.first_at), self.stopped_at];
        let first = first.into_iter().flatten().min();
        let today = india::day(self.ctx.clock.now());
        let setups = store.found_setups(user).await?;
        let books = self.books_of(&setups.rows).await?;
        let accounts = accounts_of(&setups, &books);
        // Only the user ends that one. It can be from today when the database was
        // away the day before.
        let is_told = told.is_some_and(|row| texts::is_told_as_working(&row.alert));
        if is_told && !accounts.is_empty() {
            return Ok(true);
        }
        if first.is_none_or(|at| india::day(at) == today) || accounts.is_empty() {
            if first.is_some() && !self.are_leads_heard(&setups, &books) {
                return Ok(false);
            }
            let solved = Solved {
                kinds: vec![AlertKind::CopyingStopped],
                account: None,
                key: None,
                setup_id: None,
                copy_id: None,
            };
            store.solve_alerts(user, &solved).await?;
            return Ok(true);
        }
        let alert = texts::copying_works_again(&accounts, self.is_out);
        store.raise_alert(user, &alert).await?;
        self.ctx.tell(&alert);
        Ok(true)
    }

    async fn books_of(&self, setups: &[Setup]) -> Result<Books, StoreError> {
        let mut books = Books::default();
        for setup in setups {
            let found = self.ctx.store.found_book(&self.ctx.user, &setup.id).await?;
            books.rows.extend(found.rows);
            let is_unread = !found.unreadable.is_empty();
            books.unread.extend(is_unread.then(|| setup.id.clone()));
        }
        Ok(books)
    }

    /// True when the whole order book of each lead was read whose trades can lead
    /// to an exit. Without an access nobody reads them, and the next login does not
    /// say what was missed until then.
    fn are_leads_heard(&self, setups: &Found<Setup>, books: &Books) -> bool {
        let is_needed = |setup: &&Setup| {
            let mut own = books.rows.iter().filter(|book| book.setup_id == setup.id);
            setup.state != SetupState::Off
                || own.any(holds_copied)
                || books.unread.contains(&setup.id)
        };
        let leads = setups.rows.iter().filter(is_needed);
        let leads = leads.map(|setup| &setup.lead);
        let unreadable = setups.unreadable.iter();
        let unreadable = unreadable.filter_map(|setup| setup.account.as_ref());
        let is_heard = |lead| self.heard.contains(lead);
        leads.chain(unreadable).all(is_heard)
    }
}

/// The followers of each setup with their lead, and who else holds units of it. A
/// setup can have been on when copying stopped, whatever it is now.
fn accounts_of(setups: &Found<Setup>, books: &Books) -> Vec<String> {
    let known = setups.rows.iter().map(|setup| {
        let followers = setup.followers.iter().map(|row| &row.account);
        let own = books.rows.iter().filter(|book| book.setup_id == setup.id);
        let held = own.flat_map(|book| book.held.iter().chain(&book.by_hand));
        let holders = held.filter(|row| row.units != 0).map(|row| &row.account);
        let mut names: Vec<&str> = Vec::new();
        for account in followers.chain(holders) {
            if !names.contains(&account.0.as_str()) {
                names.push(&account.0);
            }
        }
        format!("{} with the lead {}", names.join(", "), setup.lead.0)
    });
    let unreadable = setups.unreadable.iter().map(|setup| {
        let of = |lead: &str| format!("the followers of {lead} with that lead");
        match (&setup.account, &setup.setup_id) {
            (Some(lead), _) => of(&lead.0),
            (None, Some(id)) => format!("the followers of the setup {id} with their lead"),
            (None, None) => "the followers of a setup that cannot be read".to_string(),
        }
    });
    known.chain(unreadable).collect()
}
