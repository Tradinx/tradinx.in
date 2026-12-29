//! The alerts about open units, saved with what they are worked out from.

use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use tradinx_core::{Book, Copy, Setup, SetupState};

use crate::alerts::Alert;
use crate::open::{
    bare, is_about_units, of_a_stop, of_an_earlier_exit, of_named_units, of_the_book,
    of_the_book_before, of_units_beyond, told_apart, News, Sale,
};

use super::transaction::{Failure, Work};
use super::{Store, StoreError};

/// What the open alerts say about a setup that counts as off and could not be saved
/// as off.
struct StopInAlerts<'a> {
    user: &'a str,
    setup: &'a Setup,
    write: ObjectId,
}

impl Work for StopInAlerts<'_> {
    type Done = ();

    /// Twice changes nothing.
    async fn done(&self, _: &Store, _: &mut ClientSession) -> Result<Option<()>, Failure> {
        Ok(None)
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<(), Failure> {
        let open = store.alerts_about_units(self.user, &self.setup.id, session);
        let open = open.await?;
        let changed = of_a_stop(self.setup, &bare(&open));
        let by = Writer {
            user: self.user,
            write: self.write,
            now,
        };
        let change = store.change_units(by, (&open, &changed), session);
        change.await.map(|_| ())
    }
}

/// What a save changes of what is held or owed.
pub(super) enum Units<'a> {
    /// The book that takes the place of the saved one.
    Book {
        book: &'a Book,
        news: Option<News<'a>>,
        /// See `CopyChange`.
        is_off: bool,
    },
    /// The book of a setup that is turned on again, before it is replaced.
    Before(&'a Book),
    /// An exit that this book does not know.
    Exit { before: &'a Copy, after: &'a Copy },
    /// So many that an exit has closed and that no exit had, and those of which
    /// that is not clear.
    Beyond {
        exit: &'a Copy,
        units: i64,
        unclear: i64,
    },
}

/// An exit that is saved without a book, with the version it was given at.
#[derive(Clone, Copy)]
pub(super) struct Bookless<'a> {
    pub before: &'a Copy,
    pub after: &'a Copy,
    pub version: u64,
}

/// Who saves, and when.
#[derive(Clone, Copy)]
pub(super) struct Writer<'a> {
    pub user: &'a str,
    pub write: ObjectId,
    pub now: DateTime<Utc>,
}

fn as_it_counts(saved: Setup, is_off: bool) -> Setup {
    match is_off {
        true => Setup {
            state: SetupState::Off,
            ..saved
        },
        false => saved,
    }
}

impl Store {
    /// The same change of the alerts as when this setup is saved. Nobody may be told
    /// to wait for an exit that never comes.
    pub async fn stop_in_alerts(&self, user: &str, setup: &Setup) -> Result<(), StoreError> {
        let work = StopInAlerts {
            user,
            setup,
            write: ObjectId::new(),
        };
        self.transact(None, &work).await
    }

    /// Every save that changes a book or an exit calls this in its transaction.
    /// Gives the alerts that are new or have changed.
    pub(super) async fn tell_open_units(
        &self,
        by: Writer<'_>,
        units: Units<'_>,
        session: &mut ClientSession,
    ) -> Result<Vec<Alert>, Failure> {
        let setup_id = match &units {
            Units::Book { book, .. } | Units::Before(book) => &book.setup_id,
            Units::Exit { after, .. } => &after.setup_id,
            Units::Beyond { exit, .. } => &exit.setup_id,
        };
        let saved = self.alerts_about_units(by.user, setup_id, session).await?;
        let open = bare(&saved);
        let changed = match units {
            Units::Book { book, news, is_off } => {
                let setup = self.setup_row(by.user, setup_id, session).await?;
                let setup = setup.map(|row| as_it_counts(row.setup, is_off));
                of_the_book(book, setup.as_ref(), &open, news)
            }
            Units::Before(book) => of_the_book_before(book, &open),
            Units::Exit { before, after } => of_an_earlier_exit(before, after, &open),
            Units::Beyond {
                exit,
                units,
                unclear,
            } => {
                let has_setup = self.has_setup(by.user, setup_id, session).await?;
                of_units_beyond(exit, (units, unclear), has_setup, &open)
            }
        };
        let told = self.change_units(by, (&saved, &changed), session).await?;
        Ok(told.into_iter().filter(|one| !one.is_over()).collect())
    }

    /// Saves what the rules have changed of the `open` alerts of a setup, and gives it
    /// as it is told.
    pub(super) async fn change_units(
        &self,
        by: Writer<'_>,
        (open, changed): (&[Alert], &[Alert]),
        session: &mut ClientSession,
    ) -> Result<Vec<Alert>, Failure> {
        let (told, reworded) = told_apart(open, changed);
        for alerts in [&told, &reworded] {
            self.change_each(by.user, alerts, by.write, by.now, session)
                .await?;
        }
        Ok(told)
    }

    /// So many units that the user was told to exit were closed by an order of this
    /// exit after all.
    pub(super) async fn tell_named_units(
        &self,
        by: Writer<'_>,
        (exit, sold): (&Copy, (i64, Sale)),
        session: &mut ClientSession,
    ) -> Result<Option<Alert>, Failure> {
        let open = self
            .alerts_about_units(by.user, &exit.setup_id, session)
            .await?;
        let told = of_named_units(exit, sold, &open);
        self.change_each(by.user, told.as_slice(), by.write, by.now, session)
            .await?;
        Ok(told)
    }

    /// The same for an exit that was saved without a book, and for the `others`
    /// that its units were taken from. `beyond` are those that none of them had,
    /// and those of which that is not clear.
    pub(super) async fn tell_without_book(
        &self,
        by: Writer<'_>,
        exit: Bookless<'_>,
        (others, beyond): (&[Bookless<'_>], (i64, i64)),
        session: &mut ClientSession,
    ) -> Result<Vec<Alert>, Failure> {
        let mut told = Vec::new();
        for one in [exit].iter().chain(others) {
            told.extend(self.tell_earlier_exit(by, *one, session).await?);
        }
        if beyond != (0, 0) {
            let (exit, (units, unclear)) = (exit.after, beyond);
            let units = Units::Beyond {
                exit,
                units,
                unclear,
            };
            told.extend(self.tell_open_units(by, units, session).await?);
        }
        Ok(told)
    }

    /// One of the book of now changes nothing: its units have left the book
    /// before.
    async fn tell_earlier_exit(
        &self,
        by: Writer<'_>,
        exit: Bookless<'_>,
        session: &mut ClientSession,
    ) -> Result<Vec<Alert>, Failure> {
        let (before, after) = (exit.before, exit.after);
        if !is_about_units(before, after) {
            return Ok(Vec::new());
        }
        let book = self.book_row(by.user, &after.setup_id, session).await?;
        let is_earlier = book.is_none_or(|book| exit.version <= book.began_at);
        if !is_earlier && !after.is_left_behind {
            return Ok(Vec::new());
        }
        let units = Units::Exit { before, after };
        self.tell_open_units(by, units, session).await
    }
}
