//! The user has taken the access back, or the login has ended for good. Nothing
//! can be sent any more, so copying ends and the user is told what is open.

use std::collections::BTreeSet;

use tradinx_core::{Book, CopyKind, CopyState, Setup, SetupState, SkipReason};

use super::super::entries::save::skip;
use super::super::hours::{is_open, Purpose};
use super::conflicts::Conflicts;
use super::lead::Waits;
use super::state::UserLoop;
use super::texts;
use crate::alerts::{Alert, AlertKind};
use crate::open::{copied_units, units_at};
use crate::store::{Found, StoreError};

impl UserLoop {
    pub(super) async fn on_access_removed(&mut self) -> Result<(), StoreError> {
        self.is_out = true;
        self.feed = None;
        self.end_turning();
        let mut waits = Waits::default();
        let (mut was_on, mut conflicts) = (false, Conflicts::default());
        let held = loop {
            match self.end_copying(&mut was_on, &conflicts).await {
                Ok(held) => break held,
                Err(StoreError::Conflict | StoreError::NotFound) => conflicts.wait().await,
                Err(StoreError::Unavailable) => self.wait(&mut waits).await?,
                Err(error) => return Err(error),
            }
        };
        self.is_copying = false;
        self.owed.clear();
        if (was_on || !held.is_empty()) && !self.has_alert(AlertKind::AccessRemoved).await {
            self.ctx.raise(texts::access_removed(&held)).await;
        }
        Ok(())
    }

    /// Turns everything off, ends what waits, and gives the copied units that
    /// are open.
    async fn end_copying(
        &mut self,
        was_on: &mut bool,
        conflicts: &Conflicts,
    ) -> Result<Vec<String>, StoreError> {
        let (store, user) = (self.ctx.store.clone(), self.ctx.user.clone());
        let Found {
            rows: setups,
            unreadable,
        } = store.found_setups(&user).await?;
        let unreadable = unreadable.into_iter().filter_map(|row| row.setup_id);
        let unreadable: Vec<String> = unreadable.collect();
        // They are turned off as soon as they can be read.
        *was_on |= !unreadable.is_empty();
        self.not_off.extend(unreadable.iter().cloned());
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
                    self.not_off.insert(setup.id.clone());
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
        let mut held = Vec::new();
        for setup_id in setups.iter().map(|setup| &setup.id).chain(&unreadable) {
            let book = match store.book(&user, setup_id).await {
                Err(error) if !is_passing(&error, conflicts) => {
                    tracing::error!(setup_id, %error, "a book was not read");
                    continue;
                }
                book => book?,
            };
            held.extend(book.iter().flat_map(open_places));
        }
        Ok(held)
    }

    pub(super) async fn turn_off_again(&mut self) {
        let (store, user) = (self.ctx.store.clone(), self.ctx.user.clone());
        for setup_id in self.not_off.clone() {
            let turned_off = match store.setup(&user, &setup_id).await {
                Ok(Some(setup)) if setup.state != SetupState::Off => {
                    let off = Setup {
                        state: SetupState::Off,
                        ..setup.clone()
                    };
                    store.change_setup(&user, &setup, &off).await
                }
                Ok(_) => Ok(()),
                Err(error) => Err(error),
            };
            match turned_off {
                Ok(()) => {
                    self.not_off.remove(&setup_id);
                }
                Err(error) => tracing::error!(setup_id, %error, "a setup was not turned off"),
            }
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
        self.solve(AlertKind::AccessRemoved, None).await;
        self.open_feed();
    }

    /// The user is told once when there is no feed for long while a market is
    /// open and something depends on it.
    pub(super) async fn look_at_the_feed(&mut self, is_needed: bool) {
        let now = self.ctx.clock.steady();
        let is_market_open = is_open(None, Purpose::Exit, self.ctx.clock.now());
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

/// Each position with copied units, also with those that go only by hand.
pub(crate) fn open_places(book: &Book) -> Vec<String> {
    let rows = book.held.iter().chain(&book.by_hand);
    let places: BTreeSet<_> = rows.map(|row| (&row.account, &row.key)).collect();
    let units = places
        .into_iter()
        .map(|(account, key)| (account, key, copied_units(book, account, key)));
    units
        .filter(|(_, _, units)| *units != 0)
        .map(|(account, key, units)| units_at(account, key, units))
        .collect()
}

/// Another try can work, or this loop is to end.
fn is_passing(error: &StoreError, conflicts: &Conflicts) -> bool {
    match error {
        StoreError::Conflict | StoreError::NotFound => conflicts.can_go_on(),
        StoreError::Unavailable | StoreError::LeaseLost => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::samples::held;

    /// Nobody exits any of them once the access is gone.
    #[test]
    fn units_that_go_only_by_hand_are_named_with_the_others() {
        let row = |account, units| held(account, "I1", units);
        let book = Book {
            held: vec![row("F1", 4), row("F2", 0), row("F3", 5)],
            by_hand: vec![row("F1", 6), row("F2", 7)],
            ..Book::begin("S1", &[], &[])
        };
        let units = [("F1", 10), ("F2", 7), ("F3", 5)];
        let named = units.map(|(account, units)| {
            let row = row(account, units);
            units_at(&row.account, &row.key, row.units)
        });
        assert_eq!(open_places(&book), named);
    }
}
