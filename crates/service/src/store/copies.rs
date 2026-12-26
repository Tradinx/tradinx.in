use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, serialize_to_bson, Bson};
use mongodb::ClientSession;
use serde::Serialize;
use tradinx_core::{Book, Copy, CopyState};

use super::books::next;
use super::rows::{by_id, check_size, CopyRow};
use super::transaction::{Failure, Work};
use super::{all, limited, Lease, Store, StoreError};

impl Store {
    /// Puts `after` in place of the copy `before`, which is what the caller
    /// read, and with it saves the book, if one is given. The version of `book`
    /// is the one that was read. It is saved one higher.
    ///
    /// It is also Ok when `after` was saved before. The book can be further by
    /// then, so read it again after an `Unavailable`.
    pub async fn save_copy(
        &self,
        lease: &Lease,
        user: &str,
        before: &Copy,
        after: &Copy,
        book: Option<&Book>,
    ) -> Result<(), StoreError> {
        check_size(after)?;
        book.map_or(Ok(()), check_size)?;
        let work = SaveCopy {
            user,
            before,
            after,
            new_state: to_bson(&after.state)?,
            new_copy: to_bson(after)?,
            book: book.map(|book| Book {
                version: next(book.version),
                ..book.clone()
            }),
            write: ObjectId::new(),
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

    async fn copy_row(
        &self,
        user: &str,
        id: &str,
        session: &mut ClientSession,
    ) -> Result<Option<CopyRow>, Failure> {
        let copies = self.copies();
        let find = copies.find_one(by_id(user, id));
        Ok(find.session(session).await?)
    }
}

struct SaveCopy<'a> {
    user: &'a str,
    before: &'a Copy,
    after: &'a Copy,
    new_state: Bson,
    new_copy: Bson,
    /// The new book, with its new version.
    book: Option<Book>,
    write: ObjectId,
}

impl Work for SaveCopy<'_> {
    type Done = ();

    async fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Option<()>, Failure> {
        let row = store.copy_row(self.user, &self.after.id, session).await?;
        // Without a change in the copy only the own mark tells.
        let is_change = self.before != self.after;
        let is_saved =
            |row: &CopyRow| row.write == self.write || is_change && row.copy == *self.after;
        Ok(row.filter(is_saved).map(|_| ()))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        _now: DateTime<Utc>,
    ) -> Result<(), Failure> {
        let row = store.copy_row(self.user, &self.after.id, session).await?;
        let row = row.ok_or(StoreError::NotFound)?;
        if row.copy != *self.before {
            return Err(StoreError::Conflict.into());
        }
        // Its date and its place among the others stay as they are.
        let change = doc! { "$set": {
            "state": &self.new_state,
            "copy": &self.new_copy,
            "write": self.write,
        } };
        let copies = store.copies();
        let update = copies.update_one(by_id(self.user, &self.after.id), change);
        update.session(&mut *session).await?;
        if let Some(book) = &self.book {
            store
                .replace_book(self.user, book, self.write, session)
                .await?;
        }
        Ok(())
    }
}

fn to_bson(value: &impl Serialize) -> Result<Bson, StoreError> {
    let bson = serialize_to_bson(value);
    bson.map_err(|_| StoreError::Database("a document cannot be written".to_string()))
}
