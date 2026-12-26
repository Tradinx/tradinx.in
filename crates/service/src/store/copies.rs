use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, serialize_to_bson, Bson, Document};
use mongodb::ClientSession;
use serde::Serialize;
use tradinx_core::{AccountId, Book, Copy, CopyKind, CopyState, Setup};

use crate::india;

use super::books::next;
use super::rows::{bson_date, by_id, check_size, CopyRow};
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
        let work = SaveCopy::new(user, before, after, book)?;
        self.transact(Some(lease), &work).await
    }

    /// The same for an entry that filled after it had ended, together with the
    /// exit that is due for it, if there is one. `setup` is what the exit was
    /// worked out from. When it has changed since, it is a `Conflict`: the
    /// follower may be stopped by now.
    pub async fn save_late_fill(
        &self,
        lease: &Lease,
        user: &str,
        setup: &Setup,
        (before, after): (&Copy, &Copy),
        book: &Book,
        exit: Option<&Copy>,
    ) -> Result<(), StoreError> {
        exit.map_or(Ok(()), check_size)?;
        let work = SaveCopy {
            setup: Some(setup),
            exit,
            ..SaveCopy::new(user, before, after, Some(book))?
        };
        self.transact(Some(lease), &work).await
    }

    pub async fn copy(&self, user: &str, id: &str) -> Result<Option<Copy>, StoreError> {
        self.one_copy(by_id(user, id)).await
    }

    /// True when the copy was given by the book that the setup has now, and not
    /// before the setup was last turned on. Ask after the book was read.
    pub async fn is_of_current_book(&self, user: &str, copy: &Copy) -> Result<bool, StoreError> {
        let (copies, books) = (self.copies(), self.books());
        let rows = limited(async {
            let row = copies.find_one(by_id(user, &copy.id)).await?;
            let book = books.find_one(by_id(user, &copy.setup_id)).await?;
            Ok(row.zip(book))
        });
        let (row, book) = rows.await?.ok_or(StoreError::NotFound)?;
        Ok(row.version > book.began_at)
    }

    /// The copy whose orders carry this tag, in whatever state it is.
    pub async fn copy_by_tag(&self, user: &str, tag: &str) -> Result<Option<Copy>, StoreError> {
        self.one_copy(doc! { "user": user, "copy.client_tag": tag })
            .await
    }

    async fn one_copy(&self, filter: Document) -> Result<Option<Copy>, StoreError> {
        let copies = self.copies();
        let row = limited(async { copies.find_one(filter).await }).await?;
        Ok(row.map(|row| row.copy))
    }

    /// The copies of a user that are not finished: pending and sent, the oldest
    /// first, and those of one step in their own order.
    pub async fn open_copies(&self, user: &str) -> Result<Vec<Copy>, StoreError> {
        self.sorted_copies(doc! { "user": user, "state": is_open()? })
            .await
    }

    /// The open copies of one follower, and with them those of today that are
    /// `Unknown`: their orders can still show up.
    pub async fn watched_copies(
        &self,
        user: &str,
        follower: &AccountId,
        now: DateTime<Utc>,
    ) -> Result<Vec<Copy>, StoreError> {
        let today = doc! { "$gte": bson_date(india::midnight(now)) };
        let unknown = doc! { "state": to_bson(&CopyState::Unknown)?, "created_at": today };
        let any = [doc! { "state": is_open()? }, unknown];
        let filter = doc! { "user": user, "copy.follower": &follower.0, "$or": any.to_vec() };
        self.sorted_copies(filter).await
    }

    /// The entries that were given for a fill of the lead, in a fixed order: a
    /// later one never comes before those that were there.
    pub async fn entries_of(&self, user: &str, fill_id: &str) -> Result<Vec<Copy>, StoreError> {
        let filter = doc! { "user": user, "copy.fill_id": fill_id };
        let copies = self.sorted_copies(filter).await?;
        let is_entry = |copy: &Copy| matches!(copy.kind, CopyKind::Entry { .. });
        Ok(copies.into_iter().filter(is_entry).collect())
    }

    async fn sorted_copies(&self, filter: Document) -> Result<Vec<Copy>, StoreError> {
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
    /// What `exit` was worked out from. None when nothing depends on it.
    setup: Option<&'a Setup>,
    /// A new copy to save with this one.
    exit: Option<&'a Copy>,
    write: ObjectId,
}

impl<'a> SaveCopy<'a> {
    fn new(
        user: &'a str,
        before: &'a Copy,
        after: &'a Copy,
        book: Option<&Book>,
    ) -> Result<Self, StoreError> {
        check_size(after)?;
        book.map_or(Ok(()), check_size)?;
        Ok(SaveCopy {
            user,
            before,
            after,
            new_state: to_bson(&after.state)?,
            new_copy: to_bson(after)?,
            book: book.map(|book| Book {
                version: next(book.version),
                ..book.clone()
            }),
            setup: None,
            exit: None,
            write: ObjectId::new(),
        })
    }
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
        if let Some(setup) = self.setup {
            let hold = store.hold_setup(self.user, setup, self.write, session);
            hold.await?;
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
                .replace_book(self.user, book, self.write, &mut *session)
                .await?;
        }
        if let Some(exit) = self.exit {
            let version = self.book.as_ref().map_or(0, |book| book.version);
            let row = CopyRow::new(self.user, exit, (version, 0), self.write);
            copies.insert_one(row).session(session).await?;
        }
        Ok(())
    }
}

fn is_open() -> Result<Document, StoreError> {
    let states = [to_bson(&CopyState::Pending)?, to_bson(&CopyState::Sent)?];
    Ok(doc! { "$in": states.to_vec() })
}

fn to_bson(value: &impl Serialize) -> Result<Bson, StoreError> {
    let bson = serialize_to_bson(value);
    bson.map_err(|_| StoreError::Database("a document cannot be written".to_string()))
}
