use chrono::{DateTime, NaiveDate, Utc};
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use tradinx_core::AccountId;

use crate::days::{Day, Days};

use super::open::Writer;
use super::rows::{bson_date, by_id, DayRow, RowId};
use super::transaction::{Failure, Work};
use super::{limited, Lease, Store, StoreError, Unreadable};

impl Store {
    /// What was kept for the accounts of the user on this day, and of which that
    /// cannot be read.
    pub async fn days(&self, user: &str, date: NaiveDate) -> Result<Days, StoreError> {
        let rows = self.days_rows();
        let find = rows.find(doc! { "user": user, "date": date.to_string() });
        let what = ("days", ["day", "account"]);
        let found = limited(async { self.found((what.0, &what.1), find.await?).await }).await?;
        // The ID of a row ends with its account.
        let name = |row: Unreadable| {
            let id = row.id?;
            let (_, account) = id.split_once('/')?;
            Some(AccountId(account.to_string()))
        };
        let unreadable = found.unreadable.into_iter().map(name);
        let days: Days = found.rows.into_iter().map(|row| row.day).collect();
        Ok(days.with_unreadable(unreadable))
    }

    /// Saves these days of accounts in place of what was there.
    pub async fn save_days(
        &self,
        lease: &Lease,
        user: &str,
        date: NaiveDate,
        days: &[Day],
    ) -> Result<(), StoreError> {
        if days.is_empty() {
            return Ok(());
        }
        let work = SaveDays {
            user,
            date,
            days,
            write: ObjectId::new(),
        };
        self.transact(Some(lease), &work).await
    }

    /// The same within a transaction.
    pub(super) async fn write_days(
        &self,
        by: Writer<'_>,
        (date, days): (NaiveDate, &[Day]),
        session: &mut ClientSession,
    ) -> Result<(), Failure> {
        let rows = self.days_rows();
        for day in days {
            let id = format!("{date}/{}", day.account.0);
            let row = DayRow {
                id: RowId::new(by.user, &id),
                user: by.user.to_string(),
                date: date.to_string(),
                created_at: bson_date(by.now),
                write: by.write,
                day: day.clone(),
            };
            let replace = rows.replace_one(by_id(by.user, &id), &row);
            replace.upsert(true).session(&mut *session).await?;
        }
        Ok(())
    }
}

struct SaveDays<'a> {
    user: &'a str,
    date: NaiveDate,
    /// Never empty.
    days: &'a [Day],
    write: ObjectId,
}

impl Work for SaveDays<'_> {
    type Done = ();

    async fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Option<()>, Failure> {
        let rows = store.days_rows();
        let own = rows.find_one(doc! { "user": self.user, "write": self.write });
        Ok(own.session(session).await?.map(|_| ()))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<(), Failure> {
        let by = Writer {
            user: self.user,
            write: self.write,
            now,
        };
        store.write_days(by, (self.date, self.days), session).await
    }
}
