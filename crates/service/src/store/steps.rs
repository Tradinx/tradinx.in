use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use tradinx_core::{Book, Copy, Fill, Setup, Step};

use super::books::{check_book, next};
use super::rows::{bson_date, by_id, check_size, BookRow, CopyRow, FillRow, RowId};
use super::transaction::{Failure, Work};
use super::{Lease, Store, StoreError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saved {
    New,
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
                return Ok(Some(self.saved_fill(&row, book.as_ref())?));
            }
        }
        let same = book.filter(|row| row.book == self.book);
        Ok(same.map(|row| self.saved_by(row.write)))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<Saved, Failure> {
        let (user, setup) = (self.user, self.setup);
        store.hold_setup(user, setup, self.write, session).await?;
        store
            .replace_book(user, &self.book, self.write, session)
            .await?;
        if let Some((fill, filled_units)) = self.fill {
            let row = self.fill_row(fill, filled_units, now);
            store.fills().insert_one(row).session(&mut *session).await?;
        }
        let copies = (0..).zip(self.copies);
        let copies: Vec<CopyRow> = copies.map(|(at, copy)| self.copy_row(at, copy)).collect();
        if !copies.is_empty() {
            store.copies().insert_many(copies).session(session).await?;
        }
        Ok(Saved::New)
    }
}

impl SaveStep<'_> {
    fn saved_by(&self, write: ObjectId) -> Saved {
        if write == self.write {
            Saved::New
        } else {
            Saved::Repeat
        }
    }

    /// The fill is saved. It is only a repeat when this book has counted it. A
    /// fill from before the book began means that the book began too early.
    fn saved_fill(&self, row: &FillRow, book: Option<&BookRow>) -> Result<Saved, StoreError> {
        let is_counted =
            |book: &BookRow| row.setup_id == book.setup_id && row.version > book.began_at;
        if book.is_some_and(is_counted) {
            Ok(self.saved_by(row.write))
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
            created_at: bson_date(now),
            write: self.write,
            fill: fill.clone(),
        }
    }

    fn copy_row(&self, position: u32, copy: &Copy) -> CopyRow {
        CopyRow {
            id: RowId::new(self.user, &copy.id),
            user: self.user.to_string(),
            setup_id: self.setup.id.clone(),
            state: copy.state,
            created_at: bson_date(copy.created_at),
            version: self.book.version,
            position,
            write: self.write,
            copy: copy.clone(),
        }
    }
}
