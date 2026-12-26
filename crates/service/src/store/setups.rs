use chrono::{DateTime, Utc};
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use tradinx_core::{validate, Setup, SetupState};

use super::error::{code, DUPLICATE_KEY};
use super::rows::{row_id, AccountRow, SetupRow};
use super::transaction::{Failure, Work};
use super::{all, limited, Store, StoreError};

impl Store {
    /// Checks a setup against the user's other ones and saves it, new or
    /// changed, together with the list of its accounts.
    pub async fn save_setup(&self, user: &str, setup: &Setup) -> Result<(), StoreError> {
        if setup.user != user {
            return Err(StoreError::OtherUser);
        }
        let write = ObjectId::new();
        self.transact(None, &SaveSetup { user, setup, write }).await
    }

    pub async fn setups(&self, user: &str) -> Result<Vec<Setup>, StoreError> {
        let setups = self.setup_rows();
        let find = setups.find(doc! { "user": user }).sort(doc! { "_id": 1 });
        let rows = limited(async { all(find.await?).await }).await?;
        Ok(rows.into_iter().map(|row| row.setup).collect())
    }

    /// Deletes a setup that is off and frees its accounts. One that does not
    /// exist counts as deleted. The book stays until the setup's ID is used
    /// again, because books are only changed under the lease.
    pub async fn delete_setup(&self, user: &str, setup_id: &str) -> Result<(), StoreError> {
        self.transact(None, &DeleteSetup { user, setup_id }).await
    }

    async fn setup_row(
        &self,
        user: &str,
        setup_id: &str,
        session: &mut ClientSession,
    ) -> Result<Option<SetupRow>, Failure> {
        let filter = doc! { "_id": row_id(user, setup_id), "user": user };
        Ok(self.setup_rows().find_one(filter).session(session).await?)
    }

    async fn free_accounts(
        &self,
        user: &str,
        setup_id: &str,
        session: &mut ClientSession,
    ) -> Result<(), Failure> {
        let filter = doc! { "user": user, "setup_id": setup_id };
        let accounts = self.setup_accounts();
        accounts.delete_many(filter).session(session).await?;
        Ok(())
    }
}

struct SaveSetup<'a> {
    user: &'a str,
    setup: &'a Setup,
    write: ObjectId,
}

impl SaveSetup<'_> {
    async fn check(&self, store: &Store, session: &mut ClientSession) -> Result<(), Failure> {
        let filter = doc! { "user": self.user };
        let mut cursor = store
            .setup_rows()
            .find(filter)
            .session(&mut *session)
            .await?;
        let mut others = Vec::new();
        while let Some(row) = cursor.next(session).await {
            others.push(row?.setup);
        }
        Ok(validate(self.setup, &others).map_err(StoreError::Invalid)?)
    }

    fn row(&self) -> SetupRow {
        SetupRow {
            id: row_id(self.user, &self.setup.id),
            user: self.user.to_string(),
            setup_id: self.setup.id.clone(),
            state: self.setup.state.clone(),
            write: self.write,
            setup: self.setup.clone(),
        }
    }

    fn account_rows(&self) -> Vec<AccountRow> {
        let followers = self
            .setup
            .followers
            .iter()
            .map(|follower| &follower.account);
        let accounts = [&self.setup.lead].into_iter().chain(followers);
        accounts
            .map(|account| AccountRow {
                user: self.user.to_string(),
                account: account.clone(),
                setup_id: self.setup.id.clone(),
            })
            .collect()
    }
}

impl Work for SaveSetup<'_> {
    type Done = ();

    async fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Option<()>, Failure> {
        let row = store.setup_row(self.user, &self.setup.id, session).await?;
        Ok(row.filter(|row| row.write == self.write).map(|_| ()))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        _now: DateTime<Utc>,
    ) -> Result<(), Failure> {
        self.check(store, session).await?;
        let row = self.row();
        let setups = store.setup_rows();
        setups
            .replace_one(doc! { "_id": &row.id }, &row)
            .upsert(true)
            .session(&mut *session)
            .await?;
        store
            .free_accounts(self.user, &self.setup.id, session)
            .await?;
        let accounts = store.setup_accounts();
        let insert = accounts.insert_many(self.account_rows()).session(session);
        match insert.await {
            Err(error) if code(&error) == Some(DUPLICATE_KEY) => {
                Err(StoreError::AccountInUse.into())
            }
            Err(error) => Err(error.into()),
            Ok(_) => Ok(()),
        }
    }
}

struct DeleteSetup<'a> {
    user: &'a str,
    setup_id: &'a str,
}

impl Work for DeleteSetup<'_> {
    type Done = ();

    async fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Option<()>, Failure> {
        let row = store.setup_row(self.user, self.setup_id, session).await?;
        Ok(row.is_none().then_some(()))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        _now: DateTime<Utc>,
    ) -> Result<(), Failure> {
        let row = store.setup_row(self.user, self.setup_id, session).await?;
        if row.is_some_and(|row| row.state != SetupState::Off) {
            return Err(StoreError::NotOff.into());
        }
        let filter = doc! { "_id": row_id(self.user, self.setup_id) };
        let setups = store.setup_rows();
        setups.delete_one(filter).session(&mut *session).await?;
        store.free_accounts(self.user, self.setup_id, session).await
    }
}
