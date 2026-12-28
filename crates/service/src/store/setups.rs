use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use mongodb::bson::doc;
use mongodb::bson::oid::ObjectId;
use mongodb::ClientSession;
use tradinx_core::{validate, Setup, SetupState};

use crate::open::holds_copied;

use super::error::{code, DUPLICATE_KEY};
use super::rows::{by_id, AccountRow, BookRow, RowId, SetupRow};
use super::transaction::{Failure, Work};
use super::{all, limited, names, Found, Store, StoreError, Unreadable};

impl Store {
    /// Checks a new setup against the user's other ones and saves it together
    /// with the list of its accounts.
    pub async fn create_setup(&self, user: &str, setup: &Setup) -> Result<(), StoreError> {
        self.save_setup(user, None, setup).await
    }

    /// The same for a changed setup. `before` is what the caller read. When the
    /// setup is no longer like that, nothing is saved.
    ///
    /// Only a setup that is off and stays off can get another lead, and only
    /// when nothing that it has copied is open. One that is
    /// turned on needs a new book first, see `create_book`: the old one does not
    /// know what the lead has done since.
    pub async fn change_setup(
        &self,
        user: &str,
        before: &Setup,
        after: &Setup,
    ) -> Result<(), StoreError> {
        self.save_setup(user, Some(before), after).await
    }

    async fn save_setup(
        &self,
        user: &str,
        before: Option<&Setup>,
        after: &Setup,
    ) -> Result<(), StoreError> {
        if after.user != user {
            return Err(StoreError::OtherUser);
        }
        let work = SaveSetup {
            user,
            before,
            after,
            write: ObjectId::new(),
        };
        self.transact(None, &work).await
    }

    pub async fn setups(&self, user: &str) -> Result<Vec<Setup>, StoreError> {
        let setups = self.setup_rows();
        let find = setups.find(doc! { "user": user }).sort(doc! { "_id": 1 });
        let rows = limited(async { all(find.await?).await }).await?;
        Ok(rows.into_iter().map(|row| row.setup).collect())
    }

    /// The same with what is known of those that cannot be read.
    pub async fn found_setups(&self, user: &str) -> Result<Found<Setup>, StoreError> {
        let setups = self.setup_rows();
        let find = setups.find(doc! { "user": user }).sort(doc! { "_id": 1 });
        let what = ("setups", ["setup", "lead"]);
        let found = limited(async { self.found((what.0, &what.1), find.await?).await }).await?;
        let mut unreadable = Vec::new();
        for row in found.unreadable {
            let account = match (&row.account, &row.setup_id) {
                (None, Some(id)) => self.lead_of_book(user, id).await?,
                _ => row.account,
            };
            unreadable.push(Unreadable { account, ..row });
        }
        Ok(Found {
            rows: found.rows.into_iter().map(|row| row.setup).collect(),
            unreadable,
        })
    }

    /// Those who have a setup.
    pub async fn users(&self) -> Result<Vec<String>, StoreError> {
        let setups = self.setup_rows();
        names(limited(async { setups.distinct("user", doc! {}).await }).await?)
    }

    /// Those who have open copies or alerts, also without a setup. It reads much
    /// more than `users`.
    pub async fn users_with_something_open(&self) -> Result<Vec<String>, StoreError> {
        let copies = self.users_with_copies().await?;
        let alerts = self.users_with_alerts().await?;
        let users: BTreeSet<String> = copies.into_iter().chain(alerts).collect();
        Ok(users.into_iter().collect())
    }

    pub async fn setup(&self, user: &str, setup_id: &str) -> Result<Option<Setup>, StoreError> {
        let setups = self.setup_rows();
        let find = setups.find_one(by_id(user, setup_id));
        let row = limited(async { find.await }).await?;
        Ok(row.map(|row| row.setup))
    }

    /// Deletes a setup that is off and frees its accounts. `setup` is what the
    /// caller read. One that does not exist counts as deleted. The book stays,
    /// because books are only changed under the lease.
    pub async fn delete_setup(&self, user: &str, setup: &Setup) -> Result<(), StoreError> {
        self.transact(None, &DeleteSetup { user, setup }).await
    }

    /// Makes sure that the setup is still what the caller read, until this
    /// transaction ends. The mark on the row of the lead account does that:
    /// every change of a setup writes this row too, and MongoDB lets only one
    /// of two such transactions through.
    pub(super) async fn hold_setup(
        &self,
        user: &str,
        setup: &Setup,
        write: ObjectId,
        session: &mut ClientSession,
    ) -> Result<(), Failure> {
        let saved = self.setup_row(user, &setup.id, session).await?;
        if saved.ok_or(StoreError::NotFound)?.setup != *setup {
            return Err(StoreError::Conflict.into());
        }
        let lead = doc! { "user": user, "account": &setup.lead.0, "setup_id": &setup.id };
        let accounts = self.setup_accounts();
        let mark = accounts.update_one(lead, doc! { "$set": { "write": write } });
        if mark.session(session).await?.matched_count == 0 {
            return Err(StoreError::Conflict.into());
        }
        Ok(())
    }

    pub(super) async fn setup_row(
        &self,
        user: &str,
        setup_id: &str,
        session: &mut ClientSession,
    ) -> Result<Option<SetupRow>, Failure> {
        let setups = self.setup_rows();
        let find = setups.find_one(by_id(user, setup_id));
        Ok(find.session(session).await?)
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
    /// None for a new setup.
    before: Option<&'a Setup>,
    after: &'a Setup,
    write: ObjectId,
}

impl SaveSetup<'_> {
    fn check_saved(&self, saved: Option<&Setup>) -> Result<(), StoreError> {
        match (self.before, saved) {
            (None, None) => Ok(()),
            (None, Some(_)) => Err(StoreError::Exists),
            (Some(_), None) => Err(StoreError::NotFound),
            (Some(before), Some(saved)) if before == saved => Ok(()),
            (Some(_), Some(_)) => Err(StoreError::Conflict),
        }
    }

    async fn check_book(&self, store: &Store, session: &mut ClientSession) -> Result<(), Failure> {
        let (Some(before), after) = (self.before, self.after) else {
            return Ok(());
        };
        let was_off = before.state == SetupState::Off;
        let is_off = after.state == SetupState::Off;
        if before.lead != after.lead {
            if !(was_off && is_off) {
                return Err(StoreError::NotOff.into());
            }
            let book = store.book_row(self.user, &after.id, session).await?;
            if book.is_some_and(|row| holds_copied(&row.book)) {
                return Err(StoreError::HoldsCopied.into());
            }
        }
        if !was_off || is_off {
            return Ok(());
        }
        let book = store.book_row(self.user, &after.id, session).await?;
        let is_new = |book: BookRow| book.lead == after.lead && book.version == book.began_at;
        match book.is_some_and(is_new) {
            true => Ok(()),
            false => Err(StoreError::NotBegun.into()),
        }
    }

    async fn check_accounts(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<(), Failure> {
        let setups = store.setup_rows();
        let find = setups.find(doc! { "user": self.user });
        let cursor = find.session(&mut *session).await?;
        // The accounts of one that cannot be read stay taken: each has a row of
        // its own.
        let others = store.readable("setups", cursor, session).await?;
        let others: Vec<Setup> = others.into_iter().map(|row| row.setup).collect();
        Ok(validate(self.after, &others).map_err(StoreError::Invalid)?)
    }

    fn row(&self) -> SetupRow {
        SetupRow {
            id: RowId::new(self.user, &self.after.id),
            user: self.user.to_string(),
            setup_id: self.after.id.clone(),
            state: self.after.state.clone(),
            write: self.write,
            setup: self.after.clone(),
        }
    }

    fn account_rows(&self) -> Vec<AccountRow> {
        let followers = self
            .after
            .followers
            .iter()
            .map(|follower| &follower.account);
        let accounts = [&self.after.lead].into_iter().chain(followers);
        accounts
            .map(|account| AccountRow {
                user: self.user.to_string(),
                account: account.clone(),
                setup_id: self.after.id.clone(),
                write: self.write,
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
        let row = store.setup_row(self.user, &self.after.id, session).await?;
        Ok(row.filter(|row| row.write == self.write).map(|_| ()))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        _now: DateTime<Utc>,
    ) -> Result<(), Failure> {
        let (user, id) = (self.user, &self.after.id);
        let saved = store.setup_row(user, id, session).await?;
        self.check_saved(saved.as_ref().map(|row| &row.setup))?;
        self.check_book(store, session).await?;
        self.check_accounts(store, session).await?;
        let setups = store.setup_rows();
        let replace = setups.replace_one(by_id(user, id), self.row());
        replace.upsert(true).session(&mut *session).await?;
        store.free_accounts(user, id, session).await?;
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
    setup: &'a Setup,
}

impl Work for DeleteSetup<'_> {
    type Done = ();

    async fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Option<()>, Failure> {
        let row = store.setup_row(self.user, &self.setup.id, session).await?;
        Ok(row.is_none().then_some(()))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        _now: DateTime<Utc>,
    ) -> Result<(), Failure> {
        let (user, id) = (self.user, &self.setup.id);
        let saved = store.setup_row(user, id, session).await?;
        if saved.is_some_and(|row| row.setup != *self.setup) {
            return Err(StoreError::Conflict.into());
        }
        if self.setup.state != SetupState::Off {
            return Err(StoreError::NotOff.into());
        }
        let setups = store.setup_rows();
        let delete = setups.delete_one(by_id(user, id));
        delete.session(&mut *session).await?;
        store.free_accounts(user, id, session).await
    }
}
