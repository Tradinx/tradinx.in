//! The user has logged in again after the access was removed. The setups stay
//! off, so whatever they have copied is closed by nobody, and what their leads
//! did meanwhile is in no order book of a later day. The alert stays until the
//! user has looked, or until nothing copied is open any more.

use std::collections::{BTreeMap, BTreeSet};

use tradinx_core::{AccountId, Book, InDoubt, PositionKey, Setup, SetupState};

use super::super::unclear;
use super::lead::Waits;
use super::state::UserLoop;
use super::texts;
use crate::alerts::{Alert, AlertKind, Solved};
use crate::open::{copied_units, units_at};
use crate::store::StoreError;

/// An open alert that the access was removed.
#[derive(Clone)]
pub(super) struct Removal {
    /// None for the one about all setups.
    account: Option<AccountId>,
    text: String,
    /// The setups that it says are not saved as off, by ID.
    not_off: BTreeSet<String>,
}

pub(super) fn removals(open: &[&Alert]) -> Vec<Removal> {
    let own = open
        .iter()
        .filter(|alert| alert.kind == AlertKind::AccessRemoved);
    let own = own.map(|alert| Removal {
        account: alert.account.clone(),
        text: alert.text.clone(),
        not_off: alert.unsaved.iter().map(|(id, _)| id.clone()).collect(),
    });
    own.collect()
}

/// What nobody copies or exits any more.
pub(super) struct LeftOver {
    /// The copied units that are open.
    pub open: Vec<String>,
    /// How to name each setup that is not saved as off, by its ID.
    pub not_off: BTreeMap<String, String>,
}

impl LeftOver {
    pub fn ids(&self) -> BTreeSet<String> {
        self.not_off.keys().cloned().collect()
    }
}

impl UserLoop {
    /// What the service before this one could not turn off. Nothing may be copied
    /// or exited until that is known.
    pub(super) async fn read_not_off(&mut self) -> Result<(), StoreError> {
        let mut waits = Waits::default();
        let open = loop {
            match self.ctx.store.open_alerts(&self.ctx.user).await {
                Err(StoreError::Unavailable) => self.wait(&mut waits).await?,
                result => break result?,
            }
        };
        let told: Vec<_> = open.iter().map(|row| &row.alert).collect();
        let named = removals(&told).into_iter().flat_map(|row| row.not_off);
        self.ctx.removed.add(named);
        self.ctx.unclear.set(unclear::told(told));
        Ok(())
    }

    /// Also after a restart, which knows nothing of the time without a login.
    pub(super) async fn look_at_the_next_login(&mut self) {
        // While the loop counts as logged out it refuses to turn a setup on, so nobody
        // is told before that.
        let is_in = !self.is_out && self.ctx.tokens.get(&self.ctx.user).await.is_ok();
        let (of_all, of_one): (Vec<_>, Vec<_>) = self
            .removals
            .clone()
            .into_iter()
            .partition(|row| row.account.is_none());
        for row in of_one.iter().filter(|_| is_in) {
            self.solve(AlertKind::AccessRemoved, row.account.as_ref())
                .await;
        }
        let (told, removed) = (of_all.first(), &self.ctx.removed);
        let is_over = told.is_none() && !removed.is_untold() && removed.not_off().is_empty();
        // Without a login the loop hears of it first.
        if is_over || !(is_in || self.is_out) {
            return;
        }
        if let Err(error) = self.tell_what_is_left(told, is_in).await {
            tracing::error!(%error, "nobody was told what is open since the access was removed");
        }
    }

    /// Saves what has changed since the user was told. A setup that is on again has a
    /// new book, and an alert names what the old one had.
    async fn tell_what_is_left(
        &self,
        told: Option<&Removal>,
        is_in: bool,
    ) -> Result<(), StoreError> {
        let (removed, left) = (&self.ctx.removed, self.left_over().await?);
        if is_in && left.open.is_empty() && left.not_off.is_empty() {
            // The next service turns off what an open alert names. So nothing can be
            // turned on before it is closed.
            let solved = Solved {
                kinds: vec![AlertKind::AccessRemoved],
                account: None,
                key: None,
                setup_id: None,
                copy_id: None,
            };
            let solve = self.ctx.store.solve_alerts(&self.ctx.user, &solved);
            solve.await?;
            removed.is_saved_with(BTreeSet::new());
            return Ok(());
        }
        let alert = match is_in {
            true => texts::access_is_back(&left),
            false => texts::access_removed(&left),
        };
        let is_told = match told {
            // Units that change before the next login are told with that.
            Some(told) => told.not_off == left.ids() && (!is_in || told.text == alert.text),
            // The user has looked, but it still is not off.
            None => left.not_off.is_empty(),
        };
        if removed.is_untold() || !is_told {
            self.ctx.store.raise_alert(&self.ctx.user, &alert).await?;
        }
        removed.is_saved_with(left.ids());
        Ok(())
    }

    pub(super) async fn left_over(&self) -> Result<LeftOver, StoreError> {
        let setups = self.ctx.store.found_setups(&self.ctx.user).await?;
        let not_off = self.ctx.removed.not_off();
        let is_off = |setup: &Setup| setup.state == SetupState::Off;
        let on = setups.rows.iter().filter(|setup| !is_off(setup));
        let on = on.map(|setup| (setup.id.clone(), name_of(&setup.id, Some(&setup.lead))));
        let unreadable = setups.unreadable.iter();
        let unreadable = unreadable.filter_map(|row| {
            let id = row.setup_id.as_ref()?;
            Some((id.clone(), name_of(id, row.account.as_ref())))
        });
        let unreadable: Vec<_> = unreadable.collect();
        let still = on.chain(unreadable.iter().cloned());
        let still = still.filter(|(id, _)| not_off.contains(id));
        let off = setups.rows.iter();
        let off = off.filter(|setup| is_off(setup) || not_off.contains(&setup.id));
        let off = off.map(|setup| &setup.id);
        let open = self.open_in(off.chain(unreadable.iter().map(|(id, _)| id)));
        Ok(LeftOver {
            open: open.await?,
            not_off: still.collect(),
        })
    }

    /// The copied units in the books of these setups. A book that cannot be read
    /// may have some.
    async fn open_in(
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

/// `lead` is None when that cannot be read either.
fn name_of(setup_id: &str, lead: Option<&AccountId>) -> String {
    match lead {
        Some(lead) => format!("the one of lead account {}", lead.0),
        None => format!("the setup {setup_id}"),
    }
}

/// Each position with copied units, also with those that go only by hand. Units in
/// doubt stay in the book. An exit without an answer may have sold them, so whoever
/// sells them once more would sell units of their own.
fn open_places(book: &Book) -> Vec<String> {
    let waiting = waiting_places(book).into_iter().map(|place| place.text());
    let waiting = waiting.map(|units| format!("{units} that an open order may still add"));
    held_and_doubted(book).into_iter().chain(waiting).collect()
}

/// Copied units of one position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub account: AccountId,
    pub key: PositionKey,
    /// With their sign.
    pub units: i64,
    /// None when the book does not know it any more.
    pub lot_size: Option<i64>,
}

impl Place {
    pub fn text(&self) -> String {
        units_at(&self.account, &self.key, self.units)
    }
}

/// Units that an open order of an entry may still add.
pub(in crate::run) fn waiting_places(book: &Book) -> Vec<Place> {
    let rows = book.waiting.iter().map(|row| Place {
        account: row.account.clone(),
        key: row.key.clone(),
        units: row.units * row.side.sign(),
        lot_size: Some(row.lot_size),
    });
    rows.collect()
}

/// What the book counts as held, also what goes only by hand.
pub(in crate::run) fn held_places(book: &Book) -> Vec<Place> {
    let rows = book.held.iter().chain(&book.by_hand);
    let places: BTreeSet<_> = rows.map(|row| (&row.account, &row.key)).collect();
    let held = places.into_iter().map(|(account, key)| Place {
        account: account.clone(),
        key: key.clone(),
        units: copied_units(book, account, key),
        lot_size: lot_size(book, account, key),
    });
    held.filter(|place| place.units != 0).collect()
}

pub(in crate::run) fn lot_size(book: &Book, account: &AccountId, key: &PositionKey) -> Option<i64> {
    let mut rows = book.held.iter().chain(&book.by_hand);
    let row = rows.find(|row| (&row.account, &row.key) == (account, key));
    row.map(|row| row.lot_size)
}

/// The same as `open_places` without those.
fn held_and_doubted(book: &Book) -> Vec<String> {
    let held = held_places(book);
    let is_of = |place: &Place, doubt: &InDoubt| {
        (&place.account, &place.key) == (&doubt.account, &doubt.key)
    };
    let is_held = |doubt: &&InDoubt| held.iter().any(|place| is_of(place, doubt));
    let named = held.iter().map(|place| {
        let units = place.text();
        let doubts = book.in_doubt.iter();
        let of_it = doubts.filter(|doubt| is_of(place, doubt));
        match of_it.map(|doubt| doubt.units).sum::<i64>() {
            0 => units,
            sold => format!("{units}, of which {sold} {MAY_BE_GONE}"),
        }
    });
    let gone = book.in_doubt.iter().filter(|doubt| !is_held(doubt));
    let gone = gone.map(|row| {
        // An exit is on the other side of what it closes.
        let units = units_at(&row.account, &row.key, -row.units * row.side.sign());
        format!("{units} that {MAY_BE_GONE}")
    });
    named.chain(gone).collect()
}

const MAY_BE_GONE: &str = "may have been exited already";

#[cfg(test)]
mod tests {
    use tradinx_core::{InstrumentId, Product, Side, Waiting};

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
            cover_day: None,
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

    /// To exit them is to buy them back.
    #[test]
    fn units_that_were_sold_are_named_without_a_sign() {
        let sell = |doubt: InDoubt| InDoubt {
            side: Side::Buy,
            ..doubt
        };
        let of = "of I1 in account F1 (sold, to be bought back)";
        let begun = Book::begin("S1", &[], &[]);
        let short = Book {
            held: vec![held("F1", "I1", -75)],
            in_doubt: vec![sell(doubt(1))],
            ..begun.clone()
        };
        let lost = Book {
            in_doubt: vec![sell(doubt(1))],
            ..begun
        };

        let named = [short, lost].map(|book| open_places(&book));

        let expected = [
            format!("75 units {of}, of which 1 may have been exited already"),
            format!("1 unit {of} that may have been exited already"),
        ];
        assert_eq!(named, expected.map(|text| vec![text]));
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
