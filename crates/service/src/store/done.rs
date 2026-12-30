//! The user says that what an alert names is done.

use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use tradinx_core::{Book, Copy};

use crate::alerts::{Alert, SavedAlert};

use super::books::next;
use super::open::{Units, Writer};
use super::rows::check_size;
use super::transaction::{Failure, Work};
use super::{Lease, Store, StoreError};

/// What changes with it, all or nothing.
#[derive(Clone, Copy)]
pub struct DoneChange<'a> {
    /// The alert as the user was told it.
    pub seen: &'a SavedAlert,
    /// Without the units that are done, each with the version that was read. True
    /// when its setup counts as off, although it is saved in another state.
    pub books: &'a [(Book, bool)],
    /// Exits that change with it, each as it was read and as it is now.
    pub exits: &'a [(Copy, Copy)],
}

impl Store {
    /// Closes the alert and saves the rest with it. When anything of it has changed
    /// since it was read, nothing is saved and it is a `Conflict`.
    ///
    /// Gives the other alerts about open units that began or changed with it.
    pub async fn save_done(
        &self,
        lease: &Lease,
        user: &str,
        change: &DoneChange<'_>,
    ) -> Result<Vec<Alert>, StoreError> {
        change
            .books
            .iter()
            .try_for_each(|(book, _)| check_size(book))?;
        let books = change.books.iter().map(|(book, is_off)| {
            let version = next(book.version);
            let book = Book {
                version,
                ..book.clone()
            };
            (book, *is_off)
        });
        let work = SaveDone {
            user,
            change: *change,
            books: books.collect(),
            write: ObjectId::new(),
        };
        self.transact(Some(lease), &work).await
    }
}

struct SaveDone<'a> {
    user: &'a str,
    change: DoneChange<'a>,
    /// With their new versions.
    books: Vec<(Book, bool)>,
    write: ObjectId,
}

impl Work for SaveDone<'_> {
    type Done = Vec<Alert>;

    async fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Option<Vec<Alert>>, Failure> {
        if !store.is_alert_of(self.user, self.write, session).await? {
            return Ok(None);
        }
        let raised = store.raised_by(self.user, self.write, session).await?;
        Ok(Some(raised))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<Vec<Alert>, Failure> {
        let (user, write) = (self.user, self.write);
        let by = Writer { user, write, now };
        // First, so that the rules do not go on from what it says.
        store.close_as_read(by, self.change.seen, session).await?;
        store
            .replace_copies(user, self.change.exits, (write, now), session)
            .await?;
        let mut told = Vec::new();
        for (book, is_off) in &self.books {
            store
                .replace_book(user, book, (write, now), session)
                .await?;
            let units = Units::Book {
                book,
                news: None,
                is_off: *is_off,
            };
            told.extend(store.tell_open_units(by, units, session).await?);
        }
        Ok(told)
    }
}
