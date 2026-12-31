use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use serde::Deserialize;
use tradinx_core::{Book, Setup};

use crate::alerts::Alert;
use crate::india;

use super::open::{Units, Writer};
use super::rows::{bson_date, by_id, check_size, BookRow, Piece, RowId};
use super::transaction::{Failure, Work};
use super::{limited, Found, Lease, Store, StoreError};

impl Store {
    /// Saves the first book when a setup is turned on. `setup` is what the
    /// caller read, and `old_version` the version of the book that it replaces,
    /// None when there is none.
    ///
    /// Gives the book as it was saved. Go on with that one: its version follows
    /// the old book's, so a step made from the old book can never be saved.
    ///
    /// The new book does not know what the old one still owes. From then on the
    /// alerts that are given back name it. Tell them to the user.
    pub async fn create_book(
        &self,
        lease: &Lease,
        user: &str,
        setup: &Setup,
        old_version: Option<u64>,
        book: &Book,
    ) -> Result<Begun, StoreError> {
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

    /// The same with where it began.
    pub async fn user_book(
        &self,
        user: &str,
        setup_id: &str,
    ) -> Result<Option<UserBook>, StoreError> {
        let books = self.books();
        let find = books.find_one(by_id(user, setup_id));
        Ok(limited(async { find.await }).await?.map(UserBook::from))
    }

    /// Every book of the user, also of setups that were deleted, except those
    /// that still have the version that is given for their setup. With what is
    /// known of those that cannot be read.
    pub async fn newer_books(
        &self,
        user: &str,
        known: BTreeMap<String, u64>,
    ) -> Result<Found<UserBook>, StoreError> {
        let same = known.into_iter().map(|(setup_id, version)| {
            // MongoDB has no numbers without a sign.
            let version = i64::try_from(version).unwrap_or(i64::MAX);
            doc! { "setup_id": setup_id, "version": version }
        });
        let same: Vec<_> = same.collect();
        let filter = match same.is_empty() {
            true => doc! { "user": user },
            false => doc! { "user": user, "$nor": same },
        };
        let books = self.books();
        let read = async {
            let rows = books.find(filter).await?;
            self.found(("books", &["lead"]), rows).await
        };
        let found = limited(read).await?;
        Ok(Found {
            rows: found.rows.into_iter().map(UserBook::from).collect(),
            unreadable: found.unreadable,
        })
    }

    /// The same as a list with at most one row. One that cannot be read is logged,
    /// but only once.
    pub async fn found_book(&self, user: &str, setup_id: &str) -> Result<Found<Book>, StoreError> {
        let books = self.books();
        let find = books.find(by_id(user, setup_id));
        let found = limited(async { self.found(("books", &["lead"]), find.await?).await }).await?;
        Ok(Found {
            rows: found.rows.into_iter().map(|row| row.book).collect(),
            unreadable: found.unreadable,
        })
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

    /// The book of a setup counts the orders of one lead only.
    pub(super) async fn check_lead(
        &self,
        user: &str,
        setup: &Setup,
        session: &mut ClientSession,
    ) -> Result<(), Failure> {
        let saved = self.book_row(user, &setup.id, session).await?;
        match saved.ok_or(StoreError::NotFound)?.lead == setup.lead {
            true => Ok(()),
            false => Err(StoreError::OtherLead.into()),
        }
    }

    /// Puts `new` in place of the saved book, if that has the version before.
    pub(super) async fn replace_book(
        &self,
        user: &str,
        new: &Book,
        (write, now): (ObjectId, DateTime<Utc>),
        session: &mut ClientSession,
    ) -> Result<(), Failure> {
        let saved = self.book_row(user, &new.setup_id, session).await?;
        let saved = saved.ok_or(StoreError::NotFound)?;
        if next(saved.version) != new.version {
            return Err(StoreError::Conflict.into());
        }
        let row = saved.with(new, write, now);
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
    ///
    /// The order list of a new day does not have the orders of yesterday, so
    /// one that is missing only matters when it is of today.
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
        let today = india::day_prefix(india::day(now));
        let since = doc! { "$gte": bson_date(india::midnight(now)) };
        let filter = doc! { "user": work.user, "lead": &work.setup.lead.0, "created_at": since };
        let fills = self.fills().clone_with_type::<CountedFill>();
        let fields = doc! { "order_id": 1, "filled_units": 1, "pieces": 1 };
        let find = fills.find(filter).projection(fields);
        let mut cursor = find.session(&mut *session).await?;
        while let Some(fill) = cursor.next(session).await {
            let fill = fill?;
            let is_too_old = |order: &Piece| match known.get(order.order_id.as_str()) {
                Some(units) => *units < order.filled_units,
                None => order.order_id.starts_with(&today),
            };
            if fill.orders().iter().any(is_too_old) {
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
    #[serde(default)]
    pieces: Vec<Piece>,
}

impl CountedFill {
    /// As the broker lists them.
    fn orders(self) -> Vec<Piece> {
        if !self.pieces.is_empty() {
            return self.pieces;
        }
        vec![Piece {
            order_id: self.order_id,
            filled_units: self.filled_units,
        }]
    }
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

/// A book, and the version of the first one since its setup was turned on.
#[derive(Clone, Debug, PartialEq)]
pub struct UserBook {
    pub began_at: u64,
    pub book: Book,
}

impl From<BookRow> for UserBook {
    fn from(row: BookRow) -> UserBook {
        UserBook {
            began_at: row.began_at,
            book: row.book,
        }
    }
}

/// The book of a setup that was turned on.
#[derive(Clone, Debug, PartialEq)]
pub struct Begun {
    pub book: Book,
    /// About units that the book before still owed.
    pub raised: Vec<Alert>,
}

struct CreateBook<'a> {
    user: &'a str,
    setup: &'a Setup,
    old_version: Option<u64>,
    book: &'a Book,
    write: ObjectId,
}

impl Work for CreateBook<'_> {
    type Done = Begun;

    async fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Option<Begun>, Failure> {
        let row = store.book_row(self.user, &self.setup.id, session).await?;
        let Some(own) = row.filter(|row| row.write == self.write) else {
            return Ok(None);
        };
        let raised = store.raised_by(self.user, self.write, session).await?;
        Ok(Some(Begun {
            book: own.book,
            raised,
        }))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<Begun, Failure> {
        let (user, setup) = (self.user, self.setup);
        store.hold_setup(user, setup, self.write, session).await?;
        let earlier = store.book_row(user, &setup.id, session).await?;
        if earlier.as_ref().map(|row| row.version) != self.old_version {
            return Err(StoreError::Conflict.into());
        }
        store.check_orders(self, session, now).await?;
        let version = self.old_version.map_or(0, next);
        let row = BookRow {
            id: RowId::new(user, &setup.id),
            user: user.to_string(),
            setup_id: setup.id.clone(),
            lead: setup.lead.clone(),
            version,
            began_at: version,
            write: self.write,
            is_deleted: false,
            ended_at: None,
            book: Book {
                version,
                ..self.book.clone()
            },
        };
        let books = store.books();
        let replace = books.replace_one(by_id(user, &setup.id), &row);
        replace.upsert(true).session(&mut *session).await?;
        let raised = match &earlier {
            Some(earlier) => {
                let write = self.write;
                let by = Writer { user, write, now };
                let units = Units::Before(&earlier.book);
                store.tell_open_units(by, units, session).await?
            }
            None => Vec::new(),
        };
        Ok(Begun {
            book: row.book,
            raised,
        })
    }
}
