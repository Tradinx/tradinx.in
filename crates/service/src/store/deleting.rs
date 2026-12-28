//! Deleting a setup. What it still holds is copied by nobody any more, so an
//! alert has to name it from then on.

use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use tradinx_core::{Book, Setup, SetupState};

use crate::alerts::Alert;
use crate::open::holds_copied;

use super::books::next;
use super::open::{Units, Writer};
use super::rows::{by_id, BookRow, RowId};
use super::transaction::{Failure, Work};
use super::{Store, StoreError};

impl Store {
    /// Deletes a setup that is off and frees its accounts. `setup` is what the
    /// caller read. One that does not exist counts as deleted.
    ///
    /// While copied units are open it is refused, unless `user_knows`. Then the
    /// alerts that are given back name them. Tell them to the user.
    pub async fn delete_setup(
        &self,
        user: &str,
        setup: &Setup,
        user_knows: bool,
    ) -> Result<Vec<Alert>, StoreError> {
        let work = DeleteSetup {
            user,
            setup,
            user_knows,
            write: ObjectId::new(),
        };
        self.transact(None, &work).await
    }
}

struct DeleteSetup<'a> {
    user: &'a str,
    setup: &'a Setup,
    user_knows: bool,
    write: ObjectId,
}

impl DeleteSetup<'_> {
    /// Begins an empty book in place of one that holds something, as turning on
    /// again does: whatever is still on its way belongs to an earlier book then.
    ///
    /// This is the one change of a book without the lease. The lease keeps out a
    /// service that has read the book long ago, and here it is read in the same
    /// transaction.
    async fn end_book(
        &self,
        store: &Store,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<Vec<Alert>, Failure> {
        let (user, id, write) = (self.user, &self.setup.id, self.write);
        let row = store.book_row(user, id, session).await?;
        let Some(row) = row.filter(|row| holds_copied(&row.book)) else {
            return Ok(Vec::new());
        };
        if !self.user_knows {
            return Err(StoreError::HoldsCopied.into());
        }
        let began_at = next(row.version);
        // A setup is only turned on with a book that has just begun. This one is
        // older than whatever the lead does from now on.
        let version = next(began_at);
        let empty = BookRow {
            version,
            began_at,
            write,
            book: Book {
                version,
                ..Book::begin(id, &[], &[])
            },
            lead: row.lead.clone(),
            id: RowId::new(user, id),
            user: user.to_string(),
            setup_id: id.clone(),
        };
        let books = store.books();
        let replace = books.replace_one(by_id(user, id), &empty);
        replace.session(&mut *session).await?;
        let by = Writer { user, write, now };
        let units = Units::Deleted(&row.book);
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
        let setups = store.setup_rows();
        let delete = setups.delete_one(by_id(user, id));
        delete.session(&mut *session).await?;
        store.free_accounts(user, id, session).await?;
        Ok(told)
    }
}
