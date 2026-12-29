//! What was kept of today for an account cannot be read. Only its entries need it, so
//! they stop, and everything else goes on.

use std::collections::BTreeSet;

use chrono::NaiveDate;
use tradinx_core::{AccountId, Setup, SetupState};

use super::state::UserLoop;
use super::texts;
use crate::alerts::{AlertKind, SavedAlert, Solved};
use crate::store::StoreError;

impl UserLoop {
    /// Reads them again, and tells whose cannot be read. `alerts` are all that are
    /// open. What cannot be saved is tried again at the next look, and hides no loss
    /// of the others.
    pub(super) async fn look_at_unreadable_days(
        &mut self,
        alerts: &[SavedAlert],
        today: NaiveDate,
    ) -> Result<(), StoreError> {
        let known = self.daily.days.as_ref();
        if known.is_some_and(|(_, days)| days.has_unreadable()) {
            self.daily.days = None;
        }
        let days = self.days_of(today).await?;
        let followers = match days.has_unreadable() {
            true => followers_of(&self.ctx.store.found_setups(&self.ctx.user).await?.rows),
            false => BTreeSet::new(),
        };
        let broken = followers.iter().filter(|name| days.is_unreadable(name));
        let broken: BTreeSet<AccountId> = broken.cloned().collect();
        let is_it = |row: &&SavedAlert| {
            row.alert.kind == AlertKind::CopyingFailed && row.alert.setup_id.is_none()
        };
        let open = alerts.iter().filter(is_it);
        let open: BTreeSet<AccountId> = open.filter_map(|row| row.alert.account.clone()).collect();
        for account in broken.difference(&open) {
            let told = self.tell_unreadable_day(account).await;
            self.unless_lost(&account.0, told)?;
        }
        for account in open.difference(&broken) {
            let solved = self.day_is_readable_again(account).await;
            self.unless_lost(&account.0, solved)?;
        }
        self.daily
            .told_unreadable
            .retain(|name| broken.contains(name));
        Ok(())
    }

    /// Once. An alert that could not be saved, or that the user has closed, is only
    /// saved again.
    async fn tell_unreadable_day(&mut self, account: &AccountId) -> Result<(), StoreError> {
        let alert = texts::day_unreadable(account);
        if self.daily.told_unreadable.insert(account.clone()) {
            self.ctx.raise(alert).await;
            return Ok(());
        }
        self.ctx.store.raise_alert(&self.ctx.user, &alert).await
    }

    async fn day_is_readable_again(&self, account: &AccountId) -> Result<(), StoreError> {
        let solved = Solved {
            kinds: vec![AlertKind::CopyingFailed],
            account: Some(account.clone()),
            key: None,
            setup_id: None,
            copy_id: None,
        };
        self.ctx.store.solve_alerts(&self.ctx.user, &solved).await
    }
}

/// Of setups that are not off.
fn followers_of(setups: &[Setup]) -> BTreeSet<AccountId> {
    let setups = setups.iter().filter(|row| row.state != SetupState::Off);
    let followers = setups.flat_map(|setup| &setup.followers);
    followers.map(|row| row.account.clone()).collect()
}
