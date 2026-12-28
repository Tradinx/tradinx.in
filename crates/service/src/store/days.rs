use chrono::{DateTime, NaiveDate, Utc};
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;

use crate::days::{Day, Days};

use super::rows::{bson_date, by_id, DayRow, RowId};
use super::transaction::{Failure, Work};
use super::{all, limited, Lease, Store, StoreError};

impl Store {
    /// What was kept for the accounts of the user on this day.
    pub async fn days(&self, user: &str, date: NaiveDate) -> Result<Days, StoreError> {
        let rows = self.days_rows();
        let find = rows.find(doc! { "user": user, "date": date.to_string() });
        let rows = limited(async { all(find.await?).await }).await?;
        Ok(rows.into_iter().map(|row| row.day).collect())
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
            date: date.to_string(),
            days,
            write: ObjectId::new(),
        };
        self.transact(Some(lease), &work).await
    }
}

struct SaveDays<'a> {
    user: &'a str,
    date: String,
    /// Never empty.
    days: &'a [Day],
    write: ObjectId,
}

impl SaveDays<'_> {
    fn id(&self, day: &Day) -> String {
        format!("{}/{}", self.date, day.account.0)
    }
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
        let rows = store.days_rows();
        for day in self.days {
            let id = self.id(day);
            let row = DayRow {
                id: RowId::new(self.user, &id),
                user: self.user.to_string(),
                date: self.date.clone(),
                created_at: bson_date(now),
                write: self.write,
                day: day.clone(),
            };
            let replace = rows.replace_one(by_id(self.user, &id), &row);
            replace.upsert(true).session(&mut *session).await?;
        }
        Ok(())
    }
}
