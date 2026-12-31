use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use tradinx_core::{Book, Copy, Fill, Setup, Step};

use crate::alerts::Alert;
use crate::open::{Cause, News};

use super::books::{check_book, next};
use super::open::{Units, Writer};
use super::rows::{bson_date, by_id, check_size, BookRow, CopyRow, FillRow, Piece, RowId};
use super::transaction::{Failure, Work};
use super::{limited, Lease, Store, StoreError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Saved {
    /// With the alerts about open units that began or changed with it. Tell
    /// them to the user.
    New(Vec<Alert>),
    /// The step was saved before, and nothing was written now. Read the book
    /// again, because it can be further than this step. After an `Unavailable`
    /// nobody may have sent the copies yet: `open_copies` has them.
    Repeat,
}

impl Store {
    /// Saves the book, the fill and the copies of a step, all or nothing.
    /// `setup` and `old_version`, the version of the book, are what the step
    /// was made from. When either has changed since, it is a `Conflict`: the
    /// setup may be off by now, or the follower stopped.
    pub async fn save_step(
        &self,
        lease: &Lease,
        user: &str,
        setup: &Setup,
        old_version: u64,
        step: &Step,
    ) -> Result<Saved, StoreError> {
        check_book(setup, &step.book)?;
        let fill = match &step.fill {
            Some(fill) => Some((fill, filled_units(&step.book, fill)?)),
            None => None,
        };
        step.fill.as_ref().map_or(Ok(()), check_size)?;
        step.copies.iter().try_for_each(check_size)?;
        let work = SaveStep {
            user,
            setup,
            book: Book {
                version: next(old_version),
                ..step.book.clone()
            },
            fill,
            copies: &step.copies,
            write: ObjectId::new(),
        };
        self.transact(Some(lease), &work).await
    }

    pub async fn fill(&self, user: &str, id: &str) -> Result<Option<Fill>, StoreError> {
        let fills = self.fills();
        let find = fills.find_one(by_id(user, id));
        let row = limited(async { find.await }).await?;
        Ok(row.map(|row| row.fill))
    }
}

/// All that the order of the fill has filled, as the new book counts it.
fn filled_units(book: &Book, fill: &Fill) -> Result<i64, StoreError> {
    let mut orders = book.lead_orders.iter();
    let order = orders.find(|(id, _)| *id == fill.order_id);
    let order = order.ok_or_else(|| {
        // The rules always count a fill in the book.
        StoreError::Database("the book does not know the order of the fill".to_string())
    })?;
    Ok(order.1.filled_units)
}

fn pieces(book: &Book, order_id: &str) -> Vec<Piece> {
    let pieces = book.pieces_of(order_id).map(|(id, row)| Piece {
        order_id: id.to_string(),
        filled_units: row.filled_units,
    });
    pieces.collect()
}

struct SaveStep<'a> {
    user: &'a str,
    setup: &'a Setup,
    /// The new book, with its new version.
    book: Book,
    /// With all that its order has filled.
    fill: Option<(&'a Fill, i64)>,
    copies: &'a [Copy],
    write: ObjectId,
}

impl Work for SaveStep<'_> {
    type Done = Saved;

    async fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Option<Saved>, Failure> {
        let book = store.book_row(self.user, &self.setup.id, session).await?;
        if let Some((fill, _)) = self.fill {
            let fills = store.fills();
            let find = fills.find_one(by_id(self.user, &fill.id));
            if let Some(row) = find.session(&mut *session).await? {
                self.check_counted(&row, book.as_ref())?;
                return self.saved_by(row.write, store, session).await.map(Some);
            }
        }
        match book.filter(|row| row.book == self.book) {
            Some(row) => self.saved_by(row.write, store, session).await.map(Some),
            None => Ok(None),
        }
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<Saved, Failure> {
        let (user, setup) = (self.user, self.setup);
        store.hold_setup(user, setup, self.write, session).await?;
        store.check_lead(user, setup, session).await?;
        store
            .replace_book(user, &self.book, (self.write, now), session)
            .await?;
        if let Some((fill, filled_units)) = self.fill {
            let row = self.fill_row(fill, filled_units, now);
            store.fills().insert_one(row).session(&mut *session).await?;
        }
        let copies = (0..).zip(self.copies);
        let copies: Vec<CopyRow> = copies.map(|(at, copy)| self.copy_row(at, copy)).collect();
        if !copies.is_empty() {
            let rows = store.copies();
            let insert = rows.insert_many(copies);
            insert.session(&mut *session).await?;
        }
        let by = Writer {
            user,
            write: self.write,
            now,
        };
        let asked = self.copies.iter().find(|copy| copy.asked_while.is_some());
        let units = Units::Book {
            book: &self.book,
            news: asked.map(|copy| News {
                copy,
                cause: &Cause::Asked,
            }),
            is_off: false,
        };
        let raised = store.tell_open_units(by, units, session).await?;
        Ok(Saved::New(raised))
    }
}

impl SaveStep<'_> {
    async fn saved_by(
        &self,
        write: ObjectId,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Saved, Failure> {
        if write != self.write {
            return Ok(Saved::Repeat);
        }
        let raised = store.raised_by(self.user, write, session).await?;
        Ok(Saved::New(raised))
    }

    /// The fill is saved. It is only a repeat when this book has counted it. A
    /// fill from before the book began means that the book began too early.
    fn check_counted(&self, row: &FillRow, book: Option<&BookRow>) -> Result<(), StoreError> {
        let is_counted =
            |book: &BookRow| row.setup_id == book.setup_id && row.version > book.began_at;
        if book.is_some_and(is_counted) {
            Ok(())
        } else {
            Err(StoreError::OldOrders)
        }
    }

    fn fill_row(&self, fill: &Fill, filled_units: i64, now: DateTime<Utc>) -> FillRow {
        FillRow {
            id: RowId::new(self.user, &fill.id),
            user: self.user.to_string(),
            setup_id: self.setup.id.clone(),
            version: self.book.version,
            lead: self.setup.lead.clone(),
            order_id: fill.order_id.clone(),
            filled_units,
            pieces: pieces(&self.book, &fill.order_id),
            created_at: bson_date(now),
            write: self.write,
            fill: fill.clone(),
        }
    }

    fn copy_row(&self, position: u32, copy: &Copy) -> CopyRow {
        CopyRow::new(self.user, copy, (self.book.version, position), self.write)
    }
}
