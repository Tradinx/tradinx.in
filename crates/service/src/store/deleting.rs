//! Deleting a setup. What it still holds is copied by nobody any more, so an
//! alert has to name it from then on.

use chrono::{DateTime, NaiveDate, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use tradinx_core::{Book, Setup, SetupState};

use crate::alerts::Alert;
use crate::days::Day;
use crate::open::holds_copied;

use super::books::next;
use super::open::{Units, Writer};
use super::rows::{by_id, BookRow};
use super::transaction::{Failure, Work};
use super::{Lease, Store, StoreError};

impl Store {
    /// Deletes a setup that is off and frees its accounts. `setup` is what the
    /// caller read. One that does not exist counts as deleted.
    ///
    /// While copied units are open it is refused, unless `user_knows`. Then the
    /// alerts that are given back name them. Tell them to the user.
    ///
    /// What the followers have made today is saved with it, because nobody can
    /// work it out afterwards.
    pub async fn delete_setup(
        &self,
        lease: &Lease,
        user: &str,
        setup: &Setup,
        user_knows: bool,
        last: &LastDays<'_>,
    ) -> Result<Vec<Alert>, StoreError> {
        let work = DeleteSetup {
            user,
            setup,
            user_knows,
            last,
            write: ObjectId::new(),
        };
        self.transact(Some(lease), &work).await
    }
}

/// What is kept of a book when it ends.
#[derive(Clone, Copy, Debug)]
pub struct LastDays<'a> {
    /// The version of the book that the days were worked out from, None when
    /// there is none. When it has changed since, it is a `Conflict`.
    pub book_version: Option<u64>,
    pub date: NaiveDate,
    /// Saved in place of what was there.
    pub days: &'a [Day],
}

struct DeleteSetup<'a> {
    user: &'a str,
    setup: &'a Setup,
    user_knows: bool,
    last: &'a LastDays<'a>,
    write: ObjectId,
}

impl DeleteSetup<'_> {
    /// Begins an empty book in place of one that holds something, as turning on
    /// again does: whatever is still on its way belongs to an earlier book then.
    async fn end_book(
        &self,
        store: &Store,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<Vec<Alert>, Failure> {
        let (user, id, write) = (self.user, &self.setup.id, self.write);
        let row = store.book_row(user, id, session).await?;
        if row.as_ref().map(|row| row.version) != self.last.book_version {
            return Err(StoreError::Conflict.into());
        }
        let Some(row) = row else {
            return Ok(Vec::new());
        };
        let (before, books) = (row.book.clone(), store.books());
        let deleted = BookRow {
            is_deleted: true,
            ..row
        };
        if !holds_copied(&before) {
            // An entry can still be on its way, so what it knows stays.
            let last_write = deleted.write;
            let ended = deleted.with(&before, last_write, now);
            let replace = books.replace_one(by_id(user, id), &ended);
            replace.session(session).await?;
            return Ok(Vec::new());
        }
        if !self.user_knows {
            return Err(StoreError::HoldsCopied.into());
        }
        let began_at = next(before.version);
        // A setup is only turned on with a book that has just begun. This one is
        // older than whatever the lead does from now on.
        let version = next(began_at);
        let empty = Book {
            version,
            ..Book::begin(id, &[], &[])
        };
        let ended = BookRow {
            began_at,
            ..deleted
        };
        let ended = ended.with(&empty, write, now);
        let replace = books.replace_one(by_id(user, id), &ended);
        replace.session(&mut *session).await?;
        let by = Writer { user, write, now };
        let units = Units::Before(&before);
        store.tell_open_units(by, units, session).await
    }
}

impl Work for DeleteSetup<'_> {
    type Done = Vec<Alert>;

    async fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Option<Vec<Alert>>, Failure> {
        let row = store.setup_row(self.user, &self.setup.id, session).await?;
        if row.is_some() {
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
        let (user, id) = (self.user, &self.setup.id);
        let saved = store.setup_row(user, id, session).await?;
        if saved.is_some_and(|row| row.setup != *self.setup) {
            return Err(StoreError::Conflict.into());
        }
        if self.setup.state != SetupState::Off {
            return Err(StoreError::NotOff.into());
        }
        let told = self.end_book(store, session, now).await?;
        let by = Writer {
            user,
            write: self.write,
            now,
        };
        let days = (self.last.date, self.last.days);
        store.write_days(by, days, session).await?;
        let setups = store.setup_rows();
        let delete = setups.delete_one(by_id(user, id));
        delete.session(&mut *session).await?;
        store.free_accounts(user, id, session).await?;
        Ok(told)
    }
}
