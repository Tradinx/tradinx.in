//! A setup for which the orders of its lead cannot be saved. The others go on
//! meanwhile.
//!
//! None of its orders is passed over: until it works again no single order is
//! counted, and all that are known of the lead are given again in their order.
//! Counting twice changes nothing.

use std::time::Duration;

use tradinx_core::{AccountId, LeadOrder, Seen, Setup};

use super::lead::usable;
use super::rows::oldest_first;
use super::state::UserLoop;
use super::texts;
use super::unsaved::{not_in, with_new, Unsaved};
use crate::alerts::{Alert, AlertKind, Solved};
use crate::store::{Found, StoreError, Unreadable};

const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);

pub(super) struct Failing {
    /// As the user was told it last. It names the orders that are not saved.
    alert: Alert,
    /// The alert is told once, but it is saved as often as that needs.
    is_saved: bool,
    /// None when saving works again and some of the orders never came again.
    /// Then only the alert is left.
    tries: Option<Tries>,
}

#[derive(Clone, Copy)]
struct Tries {
    wait: Duration,
    /// By the steady clock.
    next_at: Duration,
}

impl UserLoop {
    /// Counts these orders in one setup. An error stays with this setup, but a
    /// lost lease ends everything.
    pub(super) async fn count_in(
        &mut self,
        setup: &Setup,
        orders: &[LeadOrder],
        seen: Seen,
    ) -> Result<(), StoreError> {
        let is_whole = seen == Seen::AfterReconnect;
        if !is_whole && self.is_failing(&setup.id) {
            self.keep_for_later(setup, orders).await;
            return Ok(());
        }
        if self.not_off.contains(&setup.id) {
            // It must not copy, and is saved as on. So it has to wait.
            if self.is_failing(&setup.id)
                || !self
                    .unsaved_of(&setup.id, &setup.lead, orders)
                    .await
                    .is_empty()
            {
                self.has_failed(setup, orders).await;
            }
            return Ok(());
        }
        match self.copy_orders(&setup.id, orders, seen).await {
            Ok(()) => self.look_at_unsaved(setup).await,
            Err(error @ StoreError::LeaseLost) => return Err(error),
            Err(error) => {
                tracing::error!(setup = setup.id, %error, "the orders of a lead were not saved");
                self.has_failed(setup, orders).await;
            }
        }
        Ok(())
    }

    /// False when only its alert is left and copying works.
    pub(super) fn is_failing(&self, setup_id: &str) -> bool {
        let row = self.failing.get(setup_id);
        row.is_some_and(|row| row.tries.is_some())
    }

    pub(super) async fn has_failed(&mut self, setup: &Setup, orders: &[LeadOrder]) {
        let before = self.failing.get(&setup.id).and_then(|row| row.tries);
        let wait = before.map_or(FIRST_WAIT, |row| (row.wait * 2).min(LONGEST_WAIT));
        let tries = Tries {
            wait,
            next_at: self.ctx.clock.steady() + wait,
        };
        let alert = Alert {
            unsaved: self.unsaved_of(&setup.id, &setup.lead, orders).await,
            ..texts::copying_failed(setup)
        };
        self.tell_failing(&setup.id, alert, Some(tries)).await;
    }

    /// These orders are not tried before the one that failed. When they are not
    /// given again, only the alert knows them.
    async fn keep_for_later(&mut self, setup: &Setup, orders: &[LeadOrder]) {
        let unsaved = self.unsaved_of(&setup.id, &setup.lead, orders).await;
        let Some(row) = self.failing.get(&setup.id) else {
            return;
        };
        let alert = Alert {
            unsaved,
            ..row.alert.clone()
        };
        self.keep_failing(&setup.id, alert).await;
    }

    /// The next try comes when it was to come before, or at once.
    pub(super) async fn keep_failing(&mut self, setup_id: &str, alert: Alert) {
        let tries = self.failing.get(setup_id).and_then(|row| row.tries);
        let tries = tries.unwrap_or_else(|| self.ctx.clock.steady().into());
        self.tell_failing(setup_id, alert, Some(tries)).await;
    }

    /// With those that were not saved before. A book that cannot be read may
    /// have none of them.
    pub(super) async fn unsaved_of(
        &self,
        setup_id: &str,
        lead: &AccountId,
        orders: &[LeadOrder],
    ) -> Unsaved {
        let before = self.failing.get(setup_id);
        let before = before.map_or_else(Vec::new, |row| row.alert.unsaved.clone());
        let book = self.ctx.store.book(&self.ctx.user, setup_id).await;
        let book = book.ok().flatten();
        let of = (lead, self.ctx.own_app.as_str());
        with_new(&before, orders, book.as_ref(), of, self.ctx.clock.now())
    }

    /// The user is told when the text is new. Other changes are only saved.
    async fn tell_failing(&mut self, setup_id: &str, alert: Alert, tries: Option<Tries>) {
        let before = self.failing.get(setup_id);
        // The account belongs to what makes it one alert. It can be unknown at
        // first, when the setup cannot be read.
        let account = before.map_or(&alert.account, |row| &row.alert.account);
        let alert = Alert {
            account: account.clone(),
            ..alert.clone()
        };
        let is_saved = match before {
            Some(row) if row.is_saved && row.alert == alert => true,
            Some(row) if row.alert.text == alert.text => {
                let raise = self.ctx.store.raise_alert(&self.ctx.user, &alert);
                raise.await.is_ok()
            }
            _ => self.ctx.raise(alert.clone()).await,
        };
        let row = Failing {
            alert,
            is_saved,
            tries,
        };
        self.failing.insert(setup_id.to_string(), row);
    }

    /// Saving works. The alert closes when each order was saved, and stays when
    /// one of them did not come again: an exit may be missing then.
    async fn look_at_unsaved(&mut self, setup: &Setup) {
        let Some(row) = self.failing.get(&setup.id) else {
            return;
        };
        let unsaved = row.alert.unsaved.clone();
        let left = match self.view(&setup.id).await {
            Ok(Some((_, book))) => not_in(&book, &unsaved),
            // It was deleted, or it is off and holds nothing.
            Ok(None) => Vec::new(),
            Err(error) => {
                tracing::error!(setup = setup.id, %error, "a book was not read");
                self.has_failed(setup, &[]).await;
                return;
            }
        };
        if left.is_empty() {
            self.works_again(&setup.id).await;
            return;
        }
        let alert = Alert {
            unsaved: left,
            ..texts::exit_may_be_missing(setup)
        };
        self.tell_failing(&setup.id, alert, None).await;
    }

    /// Nothing is missing any more.
    pub(super) async fn works_again(&mut self, setup_id: &str) {
        if !self.failing.contains_key(setup_id) {
            return;
        }
        let solved = Solved {
            kinds: vec![AlertKind::CopyingFailed],
            account: None,
            key: None,
            setup_id: Some(setup_id.to_string()),
            copy_id: None,
        };
        match self.ctx.store.solve_alerts(&self.ctx.user, &solved).await {
            Ok(()) => {
                self.failing.remove(setup_id);
            }
            // It is tried again with the orders.
            Err(error) => {
                tracing::error!(setup_id, %error, "an alert was not closed");
                if let Some(row) = self.failing.get_mut(setup_id) {
                    row.alert.unsaved.clear();
                    row.tries = Some(self.ctx.clock.steady().into());
                }
            }
        }
    }

    /// The open alerts say which setups failed before a restart. One that the
    /// user has closed is over, unless saving still fails: then it comes back.
    pub(super) fn remember_failing(&mut self, open: &[&Alert], setups: &Found<Setup>) {
        let now = self.ctx.clock.steady();
        // One without a setup is about the day of an account.
        let failed = open
            .iter()
            .filter(|alert| alert.kind == AlertKind::CopyingFailed && alert.setup_id.is_some());
        let failed: Vec<&Alert> = failed.copied().collect();
        let is_closed = |row: &Failing| {
            let is_open = failed.iter().any(|open| open.account == row.alert.account);
            row.is_saved && !is_open
        };
        self.failing
            .retain(|_, row| !is_closed(row) || row.tries.is_some());
        for row in self.failing.values_mut() {
            row.is_saved = row.is_saved && !is_closed(row);
        }
        let is_there = |id: &String| {
            let mut unreadable = setups.unreadable.iter();
            setups.rows.iter().any(|setup| setup.id == *id)
                || unreadable.any(|row| row.setup_id.as_ref() == Some(id))
        };
        for (id, row) in &mut self.failing {
            if row.tries.is_none() && !is_there(id) {
                // It was deleted.
                row.tries = Some(now.into());
            }
        }
        for alert in failed {
            let Some(setup_id) = alert.setup_id.clone() else {
                continue;
            };
            self.failing.entry(setup_id).or_insert_with(|| Failing {
                alert: alert.clone(),
                is_saved: true,
                tries: Some(now.into()),
            });
        }
    }

    /// Gives the orders of the lead again to each setup whose wait is over.
    pub(super) async fn try_failing_again(&mut self) -> Result<(), StoreError> {
        let now = self.ctx.clock.steady();
        let is_due = |row: &Failing| match row.tries {
            Some(tries) => tries.next_at <= now,
            // Only its alert is still to be saved.
            None => !row.is_saved,
        };
        let due = self.failing.iter().filter(|(_, row)| is_due(row));
        let due: Vec<String> = due.map(|(id, _)| id.clone()).collect();
        if due.is_empty() {
            return Ok(());
        }
        // This logs a setup that cannot be read only once.
        let found = match self.ctx.store.found_setups(&self.ctx.user).await {
            Ok(found) => found,
            Err(error) => {
                tracing::error!(%error, "the setups were not read");
                return Ok(());
            }
        };
        for setup_id in due {
            let mut rows = found.rows.iter();
            let Some(setup) = rows.find(|setup| setup.id == setup_id) else {
                let mut unreadable = found.unreadable.iter();
                let is_it = |row: &Unreadable| row.id.as_ref().is_none_or(|id| *id == setup_id);
                if !unreadable.any(is_it) {
                    // It was deleted, so nothing has to be saved any more.
                    self.works_again(&setup_id).await;
                }
                continue;
            };
            if self.heard.contains(&setup.lead) {
                let orders = self.known_orders(&setup.lead);
                self.count_in(setup, &orders, Seen::AfterReconnect).await?;
            }
        }
        Ok(())
    }

    fn known_orders(&self, lead: &AccountId) -> Vec<LeadOrder> {
        let rows: Vec<_> = self.rows.of(lead).cloned().collect();
        usable(lead, &oldest_first(&rows))
    }
}

/// The first try, at this time.
impl From<Duration> for Tries {
    fn from(next_at: Duration) -> Tries {
        Tries {
            wait: FIRST_WAIT,
            next_at,
        }
    }
}
