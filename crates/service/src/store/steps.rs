use chrono::{DateTime, Utc};
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use tradinx_core::{Copy, Fill, Step};

use super::rows::{bson_date, row_id, BookRow, CopyRow, FillRow};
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
    /// `old_version` is the version of the book that the step was made from.
    pub async fn save_step(
        &self,
        lease: &Lease,
        user: &str,
        old_version: u64,
        step: &Step,
    ) -> Result<Saved, StoreError> {
        let write = ObjectId::new();
        let work = SaveStep {
            user,
            old_version,
            step,
            book: BookRow::new(user, &step.book, old_version.saturating_add(1), write),
            write,
        };
        self.transact(Some(lease), &work).await
    }
}

struct SaveStep<'a> {
    user: &'a str,
    old_version: u64,
    step: &'a Step,
    /// The new book.
    book: BookRow,
    write: ObjectId,
}

impl Work for SaveStep<'_> {
    type Done = Saved;

    async fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Option<Saved>, Failure> {
        if let Some(fill) = &self.step.fill {
            let id = row_id(self.user, &fill.id);
            let filter = doc! { "_id": id, "user": self.user };
            let fills = store.fills();
            let row = fills.find_one(filter).session(&mut *session);
            if let Some(row) = row.await? {
                return Ok(Some(self.saved_by(row.write)));
            }
        }
        let row = store.book_row(self.user, &self.book.setup_id, session);
        let same = row.await?.filter(|row| row.book == self.book.book);
        Ok(same.map(|row| self.saved_by(row.write)))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<Saved, Failure> {
        store
            .replace_book(&self.book, self.old_version, session)
            .await?;
        if let Some(fill) = &self.step.fill {
            let row = self.fill_row(fill, now);
            store.fills().insert_one(row).session(&mut *session).await?;
        }
        let copies = (0..).zip(&self.step.copies);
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

    fn fill_row(&self, fill: &Fill, now: DateTime<Utc>) -> FillRow {
        FillRow {
            id: row_id(self.user, &fill.id),
            user: self.user.to_string(),
            setup_id: self.book.setup_id.clone(),
            created_at: bson_date(now),
            write: self.write,
            fill: fill.clone(),
        }
    }

    fn copy_row(&self, position: u32, copy: &Copy) -> CopyRow {
        CopyRow {
            id: row_id(self.user, &copy.id),
            user: self.user.to_string(),
            setup_id: copy.setup_id.clone(),
            state: copy.state,
            created_at: bson_date(copy.created_at),
            version: self.book.version,
            position,
            write: self.write,
            copy: copy.clone(),
        }
    }
}
