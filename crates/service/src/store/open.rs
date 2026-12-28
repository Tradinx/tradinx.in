//! The alerts about open units, saved with what they are worked out from.

use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use tradinx_core::{Book, Copy, Setup};

use crate::alerts::Alert;
use crate::open::{
    is_about_units, of_a_deleted_setup, of_an_earlier_exit, of_the_book, of_the_book_before,
    of_units_beyond, News,
};

use super::transaction::Failure;
use super::Store;

/// What a save changes of what is held or owed.
pub(super) enum Units<'a> {
    /// The book that takes the place of the saved one.
    Book {
        book: &'a Book,
        news: Option<News<'a>>,
    },
    /// The book of a setup that is turned on again, before it is replaced.
    Before(&'a Book),
    /// The book of a setup that is deleted.
    Deleted(&'a Book),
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

impl Store {
    /// Every save that changes a book or an exit calls this in its transaction.
    /// Gives the alerts that are new or have changed.
    pub(super) async fn tell_open_units(
        &self,
        by: Writer<'_>,
        units: Units<'_>,
        session: &mut ClientSession,
    ) -> Result<Vec<Alert>, Failure> {
        let setup_id = match &units {
            Units::Book { book, .. } | Units::Before(book) | Units::Deleted(book) => &book.setup_id,
            Units::Exit { after, .. } => &after.setup_id,
            Units::Beyond { exit, .. } => &exit.setup_id,
        };
        let open = self.alerts_about_units(by.user, setup_id, session).await?;
        let changed = match units {
            Units::Book { book, news } => {
                let setup = self.setup_row(by.user, setup_id, session).await?;
                let setup: Option<Setup> = setup.map(|row| row.setup);
                of_the_book(book, setup.as_ref(), &open, news)
            }
            Units::Before(book) => of_the_book_before(book, &open),
            Units::Deleted(book) => of_a_deleted_setup(book, &open),
            Units::Exit { before, after } => of_an_earlier_exit(before, after, &open),
            Units::Beyond {
                exit,
                units,
                unclear,
            } => of_units_beyond(exit, (units, unclear), &open),
        };
        self.change_each(by.user, &changed, by.write, by.now, session)
            .await?;
        Ok(changed.into_iter().filter(|one| !one.is_over()).collect())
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
