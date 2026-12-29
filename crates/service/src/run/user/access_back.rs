//! The user has logged in again after the access was removed. The setups stay
//! off, so whatever they have copied is closed by nobody, and what their leads
//! did meanwhile is in no order book of a later day. The alert stays until the
//! user has looked, or until nothing copied is open any more.

use std::collections::BTreeSet;

use tradinx_core::{AccountId, Book, InDoubt, SetupState};

use super::state::UserLoop;
use super::texts;
use crate::alerts::{Alert, AlertKind};
use crate::open::{copied_units, units_at};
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
        if self.removals.is_empty() || self.ctx.tokens.get(&self.ctx.user).await.is_err() {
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

/// Each position with copied units, also with those that go only by hand. Units in
/// doubt stay in the book. An exit without an answer may have sold them, so whoever
/// sells them once more would sell units of their own.
fn open_places(book: &Book) -> Vec<String> {
    let rows = book.held.iter().chain(&book.by_hand);
    let places: BTreeSet<_> = rows.map(|row| (&row.account, &row.key)).collect();
    let held = places.into_iter().map(|(account, key)| {
        let units = copied_units(book, account, key);
        (account, key, units)
    });
    let held: Vec<_> = held.filter(|(_, _, units)| *units != 0).collect();
    let is_held = |doubt: &&InDoubt| {
        let mut held = held.iter();
        held.any(|(account, key, _)| (*account, *key) == (&doubt.account, &doubt.key))
    };
    let named = held.iter().map(|(account, key, units)| {
        let units = units_at(account, key, *units);
        let doubts = book.in_doubt.iter();
        let of_it = doubts.filter(|doubt| (&doubt.account, &doubt.key) == (*account, *key));
        match of_it.map(|doubt| doubt.units).sum::<i64>() {
            0 => units,
            sold => format!("{units}, of which {sold} {MAY_BE_GONE}"),
        }
    });
    let gone = book.in_doubt.iter().filter(|doubt| !is_held(doubt));
    let gone = gone.map(|row| {
        let units = units_at(&row.account, &row.key, row.units);
        format!("{units} that {MAY_BE_GONE}")
    });
    let waiting = book.waiting.iter().map(|row| {
        let units = units_at(&row.account, &row.key, row.units);
        format!("{units} that an open order may still add")
    });
    named.chain(gone).chain(waiting).collect()
}

const MAY_BE_GONE: &str = "may have been exited already";

#[cfg(test)]
mod tests {
    use tradinx_core::{InstrumentId, PositionKey, Product, Side, Waiting};

    use super::*;
    use crate::samples::held;

    fn key() -> PositionKey {
        PositionKey {
            instrument: InstrumentId("I1".to_string()),
            product: Product::Mis,
        }
    }

    #[test]
    fn units_that_an_open_order_may_still_add_are_named() {
        let waiting = Waiting {
            copy_id: "c1".to_string(),
            lead_order_id: "o1".to_string(),
            account: AccountId("F1".to_string()),
            key: key(),
            side: Side::Buy,
            units: 75,
            lot_size: 75,
        };
        let book = Book {
            waiting: vec![waiting],
            ..Book::begin("S1", &[], &[])
        };

        let named = open_places(&book);

        let expected = "75 units of I1 in account F1 that an open order may still add";
        assert_eq!(named, [expected]);
    }

    fn doubt(units: i64) -> InDoubt {
        InDoubt {
            copy_id: "c1".to_string(),
            account: AccountId("F1".to_string()),
            key: key(),
            side: Side::Sell,
            units,
            not_due: 0,
            lot: 0,
            is_by_hand: false,
        }
    }

    #[test]
    fn units_that_may_have_been_exited_are_not_passed_over() {
        let book = Book {
            in_doubt: vec![doubt(75)],
            ..Book::begin("S1", &[], &[])
        };

        let named = open_places(&book);

        let expected = "75 units of I1 in account F1 that may have been exited already";
        assert_eq!(named, [expected]);
    }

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

    #[test]
    fn a_book_with_nothing_copied_names_nothing() {
        assert!(open_places(&Book::begin("S1", &[], &[(key(), 75)])).is_empty());
    }
}
