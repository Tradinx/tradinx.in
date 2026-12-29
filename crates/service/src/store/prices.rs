use super::rows::{by_id, PricesRow, RowId};
use super::{limited, Store, StoreError};
use crate::prices::KeptPrice;

/// A user has one row with all of them.
const ID: &str = "last";

impl Store {
    /// The last prices that were saved for this user. None that can be read is
    /// like none that were saved.
    pub async fn prices(&self, user: &str) -> Result<Vec<KeptPrice>, StoreError> {
        let rows = self.prices_rows();
        let find = rows.find(by_id(user, ID));
        let found = limited(async { self.found(("prices", &[]), find.await?).await }).await?;
        let prices = found.rows.into_iter().flat_map(|row| row.prices);
        Ok(prices.collect())
    }

    /// Saves these in place of what was there. Nothing else is decided by them, so
    /// it needs neither a lease nor a transaction.
    pub async fn save_prices(&self, user: &str, prices: &[KeptPrice]) -> Result<(), StoreError> {
        let row = PricesRow {
            id: RowId::new(user, ID),
            user: user.to_string(),
            prices: prices.to_vec(),
        };
        let rows = self.prices_rows();
        let replace = rows.replace_one(by_id(user, ID), &row).upsert(true);
        limited(async { replace.await }).await?;
        Ok(())
    }
}
