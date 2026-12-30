use super::rows::{by_id, CalendarRow, RowId};
use super::{limited, Store, StoreError};
use crate::run::MarketCalendar;

/// A user has one row with all days.
const ID: &str = "last";

impl Store {
    /// The calendar that was saved last. None when there is none that can be
    /// read.
    pub async fn calendar(&self, user: &str) -> Result<Option<MarketCalendar>, StoreError> {
        let rows = self.calendar_rows();
        let find = rows.find(by_id(user, ID));
        let found = limited(async { self.found(("calendar", &[]), find.await?).await }).await?;
        Ok(found.rows.into_iter().next().map(|row| row.calendar))
    }

    /// Saves it in place of the last one. It decides only when something is sent,
    /// so it needs neither a lease nor a transaction.
    pub async fn save_calendar(
        &self,
        user: &str,
        calendar: &MarketCalendar,
    ) -> Result<(), StoreError> {
        let row = CalendarRow {
            id: RowId::new(user, ID),
            user: user.to_string(),
            calendar: calendar.clone(),
        };
        let rows = self.calendar_rows();
        let replace = rows.replace_one(by_id(user, ID), &row).upsert(true);
        limited(async { replace.await }).await?;
        Ok(())
    }
}
