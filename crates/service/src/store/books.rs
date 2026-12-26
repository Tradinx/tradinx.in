use std::collections::BTreeMap;

use chrono::{DateTime, NaiveTime, TimeDelta, Utc};
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use serde::Deserialize;
use tradinx_core::{Book, Setup};

use super::rows::{bson_date, by_id, check_size, BookRow, RowId};
use super::transaction::{Failure, Work};
use super::{limited, Lease, Store, StoreError};

/// India is this far ahead of UTC, all year.
const INDIA_OFFSET: TimeDelta = TimeDelta::minutes(5 * 60 + 30);

impl Store {
    /// Saves the first book when a setup is turned on. `setup` is what the
    /// caller read, and `old_version` the version of the book that it replaces,
    /// None when there is none.
    ///
    /// Gives the book as it was saved. Go on with that one: its version follows
    /// the old book's, so a step made from the old book can never be saved.
    pub async fn create_book(
        &self,
        lease: &Lease,
        user: &str,
        setup: &Setup,
        old_version: Option<u64>,
        book: &Book,
    ) -> Result<Book, StoreError> {
        check_book(setup, book)?;
        let work = CreateBook {
            user,
            setup,
            old_version,
            book,
            write: ObjectId::new(),
        };
        self.transact(Some(lease), &work).await
    }

    pub async fn book(&self, user: &str, setup_id: &str) -> Result<Option<Book>, StoreError> {
        let books = self.books();
        let find = books.find_one(by_id(user, setup_id));
        let row = limited(async { find.await }).await?;
        Ok(row.map(|row| row.book))
    }

    pub(super) async fn book_row(
        &self,
        user: &str,
        setup_id: &str,
        session: &mut ClientSession,
    ) -> Result<Option<BookRow>, Failure> {
        let books = self.books();
        let find = books.find_one(by_id(user, setup_id));
        Ok(find.session(session).await?)
    }

    /// Puts `new` in place of the saved book, if that has the version before.
    pub(super) async fn replace_book(
        &self,
        user: &str,
        new: &Book,
        write: ObjectId,
        session: &mut ClientSession,
    ) -> Result<(), Failure> {
        let saved = self.book_row(user, &new.setup_id, session).await?;
        let saved = saved.ok_or(StoreError::NotFound)?;
        if next(saved.version) != new.version {
            return Err(StoreError::Conflict.into());
        }
        let row = BookRow {
            version: new.version,
            write,
            book: new.clone(),
            ..saved
        };
        // A change by someone else since the read fails here, and the whole
        // transaction is tried again.
        let books = self.books();
        let replace = books.replace_one(by_id(user, &new.setup_id), row);
        replace.session(session).await?;
        Ok(())
    }

    /// Refuses a book that begins before a fill that was saved today. The
    /// units in between would be counted, and copied, a second time. The fills
    /// can be from another setup with the same lead.
    async fn check_orders(
        &self,
        work: &CreateBook<'_>,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<(), Failure> {
        let orders = work.book.lead_orders.iter();
        let known: BTreeMap<&str, i64> = orders
            .map(|(id, progress)| (id.as_str(), progress.filled_units))
            .collect();
        let today = doc! { "$gte": bson_date(india_midnight(now)) };
        let filter = doc! { "user": work.user, "lead": &work.setup.lead.0, "created_at": today };
        let fills = self.fills().clone_with_type::<CountedFill>();
        let fields = doc! { "order_id": 1, "filled_units": 1 };
        let find = fills.find(filter).projection(fields);
        let mut cursor = find.session(&mut *session).await?;
        while let Some(fill) = cursor.next(session).await {
            let fill = fill?;
            let begins_at = known.get(fill.order_id.as_str());
            if begins_at.is_none_or(|units| *units < fill.filled_units) {
                return Err(StoreError::OldOrders.into());
            }
        }
        Ok(())
    }
}

/// The part of a fill row that `check_orders` needs.
#[derive(Deserialize)]
struct CountedFill {
    order_id: String,
    filled_units: i64,
}

/// The start of the India day.
fn india_midnight(now: DateTime<Utc>) -> DateTime<Utc> {
    let day = (now + INDIA_OFFSET).date_naive();
    day.and_time(NaiveTime::MIN).and_utc() - INDIA_OFFSET
}

/// The version after this one.
pub(super) fn next(version: u64) -> u64 {
    version.saturating_add(1)
}

/// A book must belong to the setup and fit in one document.
pub(super) fn check_book(setup: &Setup, book: &Book) -> Result<(), StoreError> {
    if book.setup_id != setup.id {
        return Err(StoreError::Conflict);
    }
    check_size(book)
}

struct CreateBook<'a> {
    user: &'a str,
    setup: &'a Setup,
    old_version: Option<u64>,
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
        let row = store.book_row(self.user, &self.setup.id, session);
        let own = row.await?.filter(|row| row.write == self.write);
        Ok(own.map(|row| row.book))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<Book, Failure> {
        let (user, setup) = (self.user, self.setup);
        store.hold_setup(user, setup, self.write, session).await?;
        let earlier = store.book_row(user, &setup.id, session).await?;
        if earlier.map(|row| row.version) != self.old_version {
            return Err(StoreError::Conflict.into());
        }
        store.check_orders(self, session, now).await?;
        let version = self.old_version.map_or(0, next);
        let row = BookRow {
            id: RowId::new(user, &setup.id),
            user: user.to_string(),
            setup_id: setup.id.clone(),
            version,
            began_at: version,
            write: self.write,
            book: Book {
                version,
                ..self.book.clone()
            },
        };
        let books = store.books();
        let replace = books.replace_one(by_id(user, &setup.id), &row);
        replace.upsert(true).session(session).await?;
        Ok(row.book)
    }
}
