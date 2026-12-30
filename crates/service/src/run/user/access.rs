//! The user has taken the access back, or the login has ended for good. Nothing
//! can be sent any more, so copying ends and the user is told what is open.

use tradinx_core::{CopyKind, CopyState, Setup, SetupState, SkipReason};

use super::super::calendar::is_any_open;
use super::super::entries::save::skip;
use super::super::hours::Purpose;
use super::access_back::LeftOver;
use super::conflicts::Conflicts;
use super::lead::Waits;
use super::state::UserLoop;
use super::texts;
use crate::alerts::{Alert, AlertKind};
use crate::store::{Found, StoreError};

impl UserLoop {
    pub(super) async fn on_access_removed(&mut self) -> Result<(), StoreError> {
        self.is_out = true;
        self.feed = None;
        self.end_waiting();
        let mut waits = Waits::default();
        let (mut was_on, mut conflicts) = (false, Conflicts::default());
        let left = loop {
            match self.end_copying(&mut was_on, &conflicts).await {
                Ok(left) => break left,
                Err(StoreError::Conflict | StoreError::NotFound) => conflicts.wait().await,
                Err(StoreError::Unavailable) => self.wait(&mut waits).await?,
                Err(error) => return Err(error),
            }
        };
        self.is_copying = false;
        self.owed.clear();
        if (was_on || !left.open.is_empty()) && !self.is_removal_told().await {
            match self.ctx.raise(texts::access_removed(&left)).await {
                true => self.ctx.removed.is_saved_with(left.ids()),
                false => self.ctx.removed.set_untold(),
            }
        }
        Ok(())
    }

    /// Turns everything off, ends what waits, and gives what is left.
    async fn end_copying(
        &mut self,
        was_on: &mut bool,
        conflicts: &Conflicts,
    ) -> Result<LeftOver, StoreError> {
        let (store, user) = (self.ctx.store.clone(), self.ctx.user.clone());
        let Found {
            rows: setups,
            unreadable,
        } = store.found_setups(&user).await?;
        // They are turned off as soon as they can be read.
        *was_on |= !unreadable.is_empty();
        let removed = self.ctx.removed.clone();
        removed.add(unreadable.into_iter().filter_map(|row| row.setup_id));
        for setup in setups.iter().filter(|setup| setup.state != SetupState::Off) {
            let off = Setup {
                state: SetupState::Off,
                ..setup.clone()
            };
            match store.change_setup(&user, setup, &off).await {
                Ok(()) => {}
                Err(error) if is_passing(&error, conflicts) => return Err(error),
                // The others are turned off all the same.
                Err(error) => {
                    tracing::error!(setup = setup.id, %error, "a setup was not turned off");
                    removed.add([setup.id.clone()]);
                    self.stop_in_alerts(&off).await;
                }
            }
            *was_on = true;
        }
        let open = store.open_copies(&user).await?;
        let waiting = open.iter().filter(|copy| copy.state == CopyState::Pending);
        let (exits, entries): (Vec<_>, Vec<_>) =
            waiting.partition(|copy| matches!(copy.kind, CopyKind::Exit { .. }));
        for entry in entries {
            skip(&self.ctx, entry, SkipReason::LoginNeeded).await;
        }
        // Their setup is off, so they end without a request.
        let exits: Vec<_> = exits.into_iter().cloned().collect();
        self.hand_on(&exits);
        self.left_over().await
    }

    /// Each stays among them until the alert about them says so too. Otherwise the
    /// next service would turn it off again, whatever the user has done since.
    pub(super) async fn turn_off_again(&mut self) {
        let (store, user) = (self.ctx.store.clone(), self.ctx.user.clone());
        for setup_id in self.ctx.removed.not_off() {
            let turned_off = match store.setup(&user, &setup_id).await {
                Ok(Some(setup)) if setup.state != SetupState::Off => {
                    let off = Setup {
                        state: SetupState::Off,
                        ..setup.clone()
                    };
                    let saved = store.change_setup(&user, &setup, &off).await;
                    if saved.is_err() {
                        self.stop_in_alerts(&off).await;
                    }
                    saved
                }
                Ok(_) => Ok(()),
                Err(error) => Err(error),
            };
            if let Err(error) = turned_off {
                tracing::error!(setup_id, %error, "a setup was not turned off");
            }
        }
    }

    /// The setup is not saved as off, but what is told of its units goes by that.
    async fn stop_in_alerts(&self, off: &Setup) {
        if let Err(error) = self.ctx.store.stop_in_alerts(&self.ctx.user, off).await {
            tracing::error!(setup = off.id, %error, "alerts still tell of later exits");
        }
    }

    /// False when the open alert says that the login works again.
    async fn is_removal_told(&self) -> bool {
        let is_it = |alert: &Alert| {
            alert.kind == AlertKind::AccessRemoved
                && alert.account.is_none()
                && !texts::is_told_as_back(alert)
        };
        match self.ctx.store.open_alerts(&self.ctx.user).await {
            Ok(open) => open.iter().any(|row| is_it(&row.alert)),
            Err(_) => false,
        }
    }

    /// True when an alert of this kind is open that is about no single account.
    async fn has_alert(&self, kind: AlertKind) -> bool {
        let is_it = |alert: &Alert| alert.kind == kind && alert.account.is_none();
        match self.ctx.store.open_alerts(&self.ctx.user).await {
            Ok(open) => open.iter().any(|row| is_it(&row.alert)),
            Err(_) => false,
        }
    }

    /// A new login gives tokens again. The setups stay off until the user turns
    /// them on.
    pub(super) async fn look_for_a_login(&mut self) {
        if !self.is_out || self.ctx.tokens.get(&self.ctx.user).await.is_err() {
            return;
        }
        self.is_out = false;
        self.open_feed();
    }

    /// The user is told once when there is no feed for long while a market is
    /// open and something depends on it.
    pub(super) async fn look_at_the_feed(&mut self, is_needed: bool) {
        let now = self.ctx.clock.steady();
        let is_market_open = is_any_open(&self.ctx, Purpose::Exit);
        if self.is_ready() || self.is_out || !is_market_open || !is_needed {
            self.lost_since = None;
            return;
        }
        let since = *self.lost_since.get_or_insert(now);
        let is_long = now.saturating_sub(since) >= self.ctx.timings.feed_lost;
        if !is_long || self.is_loss_told {
            return;
        }
        self.is_loss_told = true;
        if !self.has_alert(AlertKind::FeedLost).await {
            self.ctx.raise(texts::feed_lost()).await;
        }
    }

    pub(super) async fn feed_is_back(&mut self) {
        (self.lost_since, self.is_loss_told) = (None, false);
        self.solve(AlertKind::FeedLost, None).await;
    }
}

/// Another try can work, or this loop is to end.
fn is_passing(error: &StoreError, conflicts: &Conflicts) -> bool {
    match error {
        StoreError::Conflict | StoreError::NotFound => conflicts.can_go_on(),
        StoreError::Unavailable | StoreError::LeaseLost => true,
        _ => false,
    }
}
