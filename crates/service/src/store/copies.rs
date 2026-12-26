use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, serialize_to_bson, Bson};
use mongodb::ClientSession;
use serde::Serialize;
use tradinx_core::{Book, Copy, CopyState};

use super::rows::{row_id, BookRow};
use super::transaction::{Failure, Work};
use super::{all, limited, Lease, Store, StoreError};

impl Store {
    /// Saves a changed copy, and with it the book, if one is given. The version
    /// of `book` is the one that was read. It is saved one higher.
    pub async fn save_copy(
        &self,
        lease: &Lease,
        user: &str,
        copy: &Copy,
        book: Option<&Book>,
    ) -> Result<(), StoreError> {
        let write = ObjectId::new();
        let work = SaveCopy {
            user,
            copy,
            new_state: to_bson(&copy.state)?,
            new_copy: to_bson(copy)?,
            book: book.map(|book| {
                let version = book.version.saturating_add(1);
                (book.version, BookRow::new(user, book, version, write))
            }),
            write,
        };
        self.transact(Some(lease), &work).await
    }

    /// The copies of a user that are not finished: pending and sent, the oldest
    /// first, and those of one step in their own order.
    pub async fn open_copies(&self, user: &str) -> Result<Vec<Copy>, StoreError> {
        let states = [to_bson(&CopyState::Pending)?, to_bson(&CopyState::Sent)?];
        let filter = doc! { "user": user, "state": { "$in": states.to_vec() } };
        let order = doc! { "created_at": 1, "version": 1, "position": 1 };
        let copies = self.copies();
        let rows = limited(async { all(copies.find(filter).sort(order).await?).await });
        Ok(rows.await?.into_iter().map(|row| row.copy).collect())
    }
}

struct SaveCopy<'a> {
    user: &'a str,
    copy: &'a Copy,
    new_state: Bson,
    new_copy: Bson,
    /// The version that was read, and the new book.
    book: Option<(u64, BookRow)>,
    write: ObjectId,
}

impl Work for SaveCopy<'_> {
    type Done = ();

    async fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Option<()>, Failure> {
        let filter = doc! { "_id": row_id(self.user, &self.copy.id), "user": self.user };
        let copies = store.copies();
        let row = copies.find_one(filter).session(&mut *session);
        let Some(row) = row.await? else {
            return Ok(None);
        };
        if row.write == self.write {
            return Ok(Some(()));
        }
        let is_book_saved = match &self.book {
            Some((_, new)) => {
                let saved = store.book_row(self.user, &new.setup_id, session).await?;
                saved.is_some_and(|saved| saved.book == new.book)
            }
            None => true,
        };
        Ok((is_book_saved && row.copy == *self.copy).then_some(()))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        _now: DateTime<Utc>,
    ) -> Result<(), Failure> {
        // Its date and its place among the others stay as they are.
        let change = doc! { "$set": {
            "state": &self.new_state,
            "copy": &self.new_copy,
            "write": self.write,
        } };
        let filter = doc! { "_id": row_id(self.user, &self.copy.id), "user": self.user };
        let copies = store.copies();
        let update = copies.update_one(filter, change).session(&mut *session);
        if update.await?.matched_count == 0 {
            return Err(StoreError::NotFound.into());
        }
        if let Some((old_version, new)) = &self.book {
            store.replace_book(new, *old_version, session).await?;
        }
        Ok(())
    }
}

fn to_bson(value: &impl Serialize) -> Result<Bson, StoreError> {
    let bson = serialize_to_bson(value);
    bson.map_err(|_| StoreError::Database("a document cannot be written".to_string()))
}
