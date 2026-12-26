use chrono::{DateTime, Utc};
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use tradinx_core::Book;

use super::rows::{row_id, BookRow};
use super::transaction::{Failure, Work};
use super::{limited, Lease, Store, StoreError};

impl Store {
    /// Saves the first book when a setup is turned on, in place of an earlier
    /// one. Gives the book with its version. The versions go on from the
    /// earlier book, so a step made from that one can never be saved.
    pub async fn create_book(
        &self,
        lease: &Lease,
        user: &str,
        book: &Book,
    ) -> Result<Book, StoreError> {
        let write = ObjectId::new();
        let work = CreateBook { user, book, write };
        self.transact(Some(lease), &work).await
    }

    pub async fn book(&self, user: &str, setup_id: &str) -> Result<Option<Book>, StoreError> {
        let books = self.books();
        let filter = doc! { "_id": row_id(user, setup_id), "user": user };
        let row = limited(async { books.find_one(filter).await }).await?;
        Ok(row.map(|row| row.book))
    }

    pub(super) async fn book_row(
        &self,
        user: &str,
        setup_id: &str,
        session: &mut ClientSession,
    ) -> Result<Option<BookRow>, Failure> {
        let filter = doc! { "_id": row_id(user, setup_id), "user": user };
        Ok(self.books().find_one(filter).session(session).await?)
    }

    /// Puts `new` in place of the saved book, if that has `old_version`.
    pub(super) async fn replace_book(
        &self,
        new: &BookRow,
        old_version: u64,
        session: &mut ClientSession,
    ) -> Result<(), Failure> {
        let saved = self.book_row(&new.user, &new.setup_id, session).await?;
        let saved = saved.ok_or(StoreError::NotFound)?;
        if saved.version != old_version {
            return Err(StoreError::Conflict.into());
        }
        // A change by someone else since the read fails here, and the whole
        // transaction is tried again.
        let filter = doc! { "_id": &new.id };
        let books = self.books();
        books.replace_one(filter, new).session(session).await?;
        Ok(())
    }
}

struct CreateBook<'a> {
    user: &'a str,
    book: &'a Book,
    write: ObjectId,
}

impl Work for CreateBook<'_> {
    type Done = Book;

    async fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Option<Book>, Failure> {
        let row = store.book_row(self.user, &self.book.setup_id, session);
        let own = row.await?.filter(|row| row.write == self.write);
        Ok(own.map(|row| row.book))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        _now: DateTime<Utc>,
    ) -> Result<Book, Failure> {
        let earlier = store.book_row(self.user, &self.book.setup_id, session);
        let version = earlier.await?.map_or(0, |row| row.version + 1);
        let row = BookRow::new(self.user, self.book, version, self.write);
        let books = store.books();
        books
            .replace_one(doc! { "_id": &row.id }, &row)
            .upsert(true)
            .session(session)
            .await?;
        Ok(row.book)
    }
}
