//! The user has logged in again after the access was removed. The setups stay
//! off, so whatever they have copied is closed by nobody, and what their leads
//! did meanwhile is in no order book of a later day. The alert stays until the
//! user has looked, or until nothing copied is open any more.

use tradinx_core::{AccountId, Book, SetupState};

use super::state::UserLoop;
use super::texts;
use crate::alerts::{Alert, AlertKind};
use crate::open::{holds_copied, units_at};
use crate::store::StoreError;

/// An open alert that the access was removed: its account, and what it says. The
/// one about all setups has no account.
pub(super) type Removal = (Option<AccountId>, String);

pub(super) fn removals(open: &[&Alert]) -> Vec<Removal> {
    let own = open
        .iter()
        .filter(|alert| alert.kind == AlertKind::AccessRemoved);
    own.map(|alert| (alert.account.clone(), alert.text.clone()))
        .collect()
}

impl UserLoop {
    /// Also after a restart, which knows nothing of the time without a login.
    pub(super) async fn look_at_the_next_login(&mut self) {
        if self.is_out || self.removals.is_empty() {
            return;
        }
        if self.ctx.tokens.get(&self.ctx.user).await.is_err() {
            return;
        }
        for (account, told) in self.removals.clone() {
            let result = match account {
                Some(_) => {
                    self.solve(AlertKind::AccessRemoved, account.as_ref()).await;
                    Ok(())
                }
                None => self.tell_what_is_left(&told).await,
            };
            if let Err(error) = result {
                tracing::error!(%error, "nobody was told what is open after the login");
            }
        }
    }

    /// A setup that is on again has a new book, and an alert names what the old one
    /// had.
    async fn tell_what_is_left(&self, told: &str) -> Result<(), StoreError> {
        let (store, user) = (&self.ctx.store, &self.ctx.user);
        let setups = store.found_setups(user).await?;
        let is_off = |id: &String, state: &SetupState| {
            *state == SetupState::Off || self.not_off.contains(id)
        };
        let off = setups.rows.iter().filter(|row| is_off(&row.id, &row.state));
        let unreadable = setups.unreadable.iter();
        let unreadable = unreadable.filter_map(|row| row.setup_id.as_ref());
        let open = self
            .open_in(off.map(|row| &row.id).chain(unreadable))
            .await?;
        if open.is_empty() {
            self.solve(AlertKind::AccessRemoved, None).await;
            return Ok(());
        }
        let alert = texts::access_is_back(&open);
        if alert.text != told {
            store.raise_alert(user, &alert).await?;
        }
        Ok(())
    }

    /// The copied units in the books of these setups. A book that cannot be read
    /// may have some.
    pub(super) async fn open_in(
        &self,
        setup_ids: impl Iterator<Item = &String>,
    ) -> Result<Vec<String>, StoreError> {
        let mut open = Vec::new();
        for id in setup_ids {
            match self.ctx.store.found_book(&self.ctx.user, id).await {
                Ok(found) if found.unreadable.is_empty() => {
                    open.extend(found.rows.iter().flat_map(open_places));
                    continue;
                }
                // That one is in the log already.
                Ok(_) => {}
                Err(error @ (StoreError::Unavailable | StoreError::LeaseLost)) => {
                    return Err(error)
                }
                Err(error) => tracing::error!(setup_id = id, %error, "a book was not read"),
            }
            open.push(format!("units of the setup {id}, which cannot be read"));
        }
        Ok(open)
    }
}

fn open_places(book: &Book) -> Vec<String> {
    let held = book.held.iter().filter(|row| row.units != 0);
    let held = held.map(|row| units_at(&row.account, &row.key, row.units));
    let waiting = book.waiting.iter().map(|row| {
        let units = units_at(&row.account, &row.key, row.units);
        format!("{units} that an open order may still add")
    });
    let places: Vec<String> = held.chain(waiting).collect();
    if places.is_empty() && holds_copied(book) {
        return vec![format!(
            "units of the setup {} of which nobody knows whether they were exited",
            book.setup_id
        )];
    }
    places
}
