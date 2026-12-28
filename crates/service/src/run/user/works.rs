//! When the task of a user counts as working again.

use tradinx_core::Setup;

use super::super::again::LONG_RUN;
use super::state::UserLoop;
use super::texts;
use crate::alerts::{AlertKind, Solved};
use crate::india;
use crate::store::{Found, StoreError};

impl UserLoop {
    /// Called after everything was looked at. Some things are done only every
    /// half a minute, so the task has to go on for longer than that. Without the
    /// feed it has not done its work yet, unless there can be none.
    pub(super) async fn has_worked(&mut self) {
        let ran = self.ctx.clock.steady().saturating_sub(self.began);
        let is_working = ran >= LONG_RUN && (self.is_ready() || self.is_out);
        if self.is_told_to_work || !is_working {
            return;
        }
        match self.tell_that_it_works().await {
            Ok(()) => {
                self.ctx.failures.are_over();
                self.is_told_to_work = true;
            }
            Err(error) => tracing::error!(%error, "nobody was told that copying works again"),
        }
    }

    /// The order books of today still have what was missed today, and by now it is
    /// copied. What was missed before is in none of them, so the user has to
    /// look. A restart forgets the failures, and then only the alert says since
    /// when there were some.
    async fn tell_that_it_works(&self) -> Result<(), StoreError> {
        let (store, user) = (&self.ctx.store, &self.ctx.user);
        let open = store.open_alerts(user).await?;
        let mut open = open.iter();
        let told = open.find(|row| row.alert.kind == AlertKind::CopyingStopped);
        let first = [
            told.map(|row| row.first_at),
            self.ctx.failures.failing_since(),
        ];
        let first = first.into_iter().flatten().min();
        let today = india::day(self.ctx.clock.now());
        let accounts = accounts_of(&store.found_setups(user).await?);
        if first.is_none_or(|at| india::day(at) == today) || accounts.is_empty() {
            let solved = Solved {
                kinds: vec![AlertKind::CopyingStopped],
                account: None,
                key: None,
                setup_id: None,
                copy_id: None,
            };
            return store.solve_alerts(user, &solved).await;
        }
        if told.is_some_and(|row| texts::is_told_as_working(&row.alert)) {
            return Ok(());
        }
        let alert = texts::copying_works_again(&accounts);
        store.raise_alert(user, &alert).await?;
        self.ctx.tell(&alert);
        Ok(())
    }
}

/// The followers of each setup with their lead. A setup can have been on when
/// copying stopped, whatever it is now.
fn accounts_of(setups: &Found<Setup>) -> Vec<String> {
    let known = setups.rows.iter().map(|setup| {
        let followers = setup.followers.iter().map(|row| row.account.0.as_str());
        let followers: Vec<&str> = followers.collect();
        format!("{} with the lead {}", followers.join(", "), setup.lead.0)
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
