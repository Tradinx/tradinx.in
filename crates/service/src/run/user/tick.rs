//! What is looked at once a second, so that nothing depends on one event.

use std::collections::BTreeSet;

use tradinx_core::{AccountId, Setup, SetupState};

use super::super::hours::{is_open, Purpose};
use super::access_back::removals;
use super::state::UserLoop;
use super::sweep::is_open_exit;
use crate::alerts::{Alert, AlertKind};
use crate::store::StoreError;

impl UserLoop {
    pub(super) async fn tick(&mut self) -> Result<(), StoreError> {
        self.turn_off_again().await;
        self.look_for_a_login().await;
        if self.feed.is_none() && !self.is_out {
            self.open_feed();
        }
        if let Err(error) = self.look_at_setups().await {
            tracing::error!(%error, "the setups were not read");
            return match error {
                // The next look comes soon. Who waits is answered all the same.
                StoreError::Unavailable => {
                    self.go_on_waiting();
                    Ok(())
                }
                error => Err(error),
            };
        }
        self.look_at_the_next_login().await;
        self.look_at_accounts_when_due();
        self.tell_who_must_log_in().await;
        self.sweep().await?;
        if self.is_ready() {
            self.try_failing_again().await?;
            self.ask_again().await;
            self.look_at_the_markets().await;
            self.give_what_is_owed().await?;
            self.go_on_leaving().await?;
        }
        self.look_at_the_day().await?;
        let is_needed = self.is_copying || !self.running.is_empty();
        self.look_at_the_feed(is_needed).await;
        self.go_on_waiting();
        Ok(())
    }

    /// Who leads, and who is followed. An account of an open alert is followed too,
    /// and one with a copy whose order can still fill or show up, although the setup
    /// may be gone.
    pub(super) async fn look_at_setups(&mut self) -> Result<(), StoreError> {
        let (store, user) = (&self.ctx.store, &self.ctx.user);
        let found = store.found_setups(user).await?;
        let copies = store.found_copies(user, self.ctx.clock.now()).await?;
        let alerts = store.open_alerts(user).await?;
        let of_setups = found.rows.iter().flat_map(|setup| &setup.followers);
        let of_setups = of_setups.map(|row| row.account.clone());
        let open = copies.rows.iter().filter(|copy| is_open_exit(copy));
        let open = open.map(|copy| (copy.follower.clone(), copy.key.clone()));
        let told: Vec<_> = alerts.iter().map(|row| &row.alert).collect();
        self.removals = removals(&told);
        self.remember_failing(&told, &found);
        self.tell_unreadable_setups(&found).await;
        self.tell_unreadable_copies(&copies.unreadable, &told).await;
        let failed = told
            .into_iter()
            .filter(|alert| alert.kind == AlertKind::ExitNeeded);
        let failed = failed.filter_map(|alert| alert.account.clone().zip(alert.key.clone()));
        self.exits_due = open.chain(failed).collect();
        let of_copies = copies.rows.iter().map(|copy| copy.follower.clone());
        let is_of_a_follower = |alert: &Alert| alert.kind != AlertKind::CopyingFailed;
        let of_alerts = alerts.into_iter().map(|row| row.alert);
        let of_alerts = of_alerts.filter(is_of_a_follower);
        let of_alerts = of_alerts.filter_map(|alert| alert.account);
        let accounts: BTreeSet<AccountId> = of_setups.chain(of_copies).chain(of_alerts).collect();
        let is_on = |setup: &Setup| setup.state != SetupState::Off;
        self.is_copying = found.rows.iter().any(is_on) || !found.unreadable.is_empty();
        let leads = found.rows.into_iter().map(|setup| setup.lead);
        let unreadable = found.unreadable.into_iter();
        self.leads = leads
            .chain(unreadable.filter_map(|setup| setup.account))
            .collect();
        self.follow(accounts);
        Ok(())
    }

    /// An exit that waited for a market is asked for when it opens.
    async fn look_at_the_markets(&mut self) {
        let now = self.ctx.clock.now();
        let are_open = (
            is_open(None, Purpose::Exit, now),
            is_open(None, Purpose::Entry, now),
        );
        let has_opened = are_open.0 && !self.were_open.0 || are_open.1 && !self.were_open.1;
        if has_opened {
            self.ask_what_is_owed(None).await;
        }
        self.were_open = are_open;
    }
}
