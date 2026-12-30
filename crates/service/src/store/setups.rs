use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Document};
use mongodb::ClientSession;
use tradinx_core::{validate, Follower, FollowerState, Setup, SetupState};

use crate::alerts::Alert;
use crate::open::{holds_copied, of_a_start, of_a_stop, started};

use super::error::{code, DUPLICATE_KEY};
use super::rows::{by_id, AccountRow, BookRow, RowId, SetupRow};
use super::transaction::{Failure, Work};
use super::{all, limited, names, Found, Store, StoreError, Unreadable};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SavedSetup {
    pub setup: Setup,
    /// None for a setup from before there were names, and for one of a command.
    pub name: Option<String>,
}

impl SavedSetup {
    /// Only what a user writes: the name, the accounts, the sizes and the limits. Two
    /// that are the same in it differ at most in what is on, paused or stopped.
    pub fn as_written(&self) -> SavedSetup {
        let followers = self.setup.followers.iter().map(|row| Follower {
            state: FollowerState::On,
            ..row.clone()
        });
        SavedSetup {
            setup: Setup {
                state: SetupState::Off,
                followers: followers.collect(),
                ..self.setup.clone()
            },
            name: self.name.clone(),
        }
    }
}

impl Store {
    /// Checks a new setup against the user's other ones and saves it together
    /// with the list of its accounts. It has to be off: only turning on begins the
    /// book that it needs.
    pub async fn create_setup(&self, user: &str, setup: &Setup) -> Result<(), StoreError> {
        self.save_setup(user, None, setup, None).await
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
        self.save_setup(user, Some(before), after, None).await
    }

    /// Creates it when there is no `before`, and otherwise changes it. Without a name
    /// it keeps the one that it has.
    pub(crate) async fn save_setup(
        &self,
        user: &str,
        before: Option<&Setup>,
        after: &Setup,
        name: Option<&str>,
    ) -> Result<(), StoreError> {
        if after.user != user {
            return Err(StoreError::OtherUser);
        }
        let work = SaveSetup {
            user,
            before,
            after,
            name,
            write: ObjectId::new(),
        };
        self.transact(None, &work).await
    }

    /// The setup and its name, read together.
    pub(crate) async fn saved_setup(
        &self,
        user: &str,
        setup_id: &str,
    ) -> Result<Option<SavedSetup>, StoreError> {
        let setups = self.setup_rows();
        let find = setups.find_one(by_id(user, setup_id));
        let row = limited(async { find.await }).await?;
        Ok(row.map(|row| SavedSetup {
            setup: row.setup,
            name: row.name,
        }))
    }

    /// The names that the setups of a user have, by ID, also of those that cannot be
    /// read otherwise.
    pub(crate) async fn setup_names(
        &self,
        user: &str,
    ) -> Result<BTreeMap<String, String>, StoreError> {
        let rows = self.setup_rows().clone_with_type::<Document>();
        let find = rows.find(doc! { "user": user });
        let find = find.projection(doc! { "setup_id": 1, "name": 1 });
        let rows = limited(async { all(find.await?).await }).await?;
        let text = |row: &Document, name: &str| row.get_str(name).ok().map(String::from);
        let names = rows
            .iter()
            .filter_map(|row| text(row, "setup_id").zip(text(row, "name")));
        Ok(names.collect())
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

    /// Those who have open copies or alerts, or an exit with an order that can still
    /// show up, also without a setup. It reads much more than `users`.
    pub async fn users_with_something_open(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Vec<String>, StoreError> {
        let copies = self.users_with_copies(now).await?;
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

    /// The setup and its version, which is another one after every save of it. Whoever
    /// changes it for a caller that has seen a version compares the two first, and gives
    /// this setup to `change_setup` as `before`: then nothing can come in between.
    pub async fn setup_with_version(
        &self,
        user: &str,
        setup_id: &str,
    ) -> Result<Option<(Setup, String)>, StoreError> {
        let setups = self.setup_rows();
        let find = setups.find_one(by_id(user, setup_id));
        let row = limited(async { find.await }).await?;
        Ok(row.map(|row| (row.setup, row.write.to_hex())))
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

    /// False once it is deleted. Also true for one that cannot be read.
    pub async fn is_there(&self, user: &str, setup_id: &str) -> Result<bool, StoreError> {
        let setups = self.setup_rows().clone_with_type::<Document>();
        let find = setups.find_one(by_id(user, setup_id));
        Ok(limited(async { find.await }).await?.is_some())
    }

    /// The same within a transaction.
    pub(super) async fn has_setup(
        &self,
        user: &str,
        setup_id: &str,
        session: &mut ClientSession,
    ) -> Result<bool, Failure> {
        let setups = self.setup_rows().clone_with_type::<Document>();
        let find = setups.find_one(by_id(user, setup_id)).session(session);
        Ok(find.await?.is_some())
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

    pub(super) async fn free_accounts(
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
    /// None keeps the saved one.
    name: Option<&'a str>,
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
        let after = self.after;
        let Some(before) = self.before else {
            if after.state != SetupState::Off {
                return Err(StoreError::NotOff.into());
            }
            // The book of a deleted setup stays, and it is never used for the
            // orders of another lead.
            let book = store.book_row(self.user, &after.id, session).await?;
            return match book.is_some_and(|row| row.lead != after.lead) {
                true => Err(StoreError::OtherLead.into()),
                false => Ok(()),
            };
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

    /// What the open alerts say about those that get exits again. When the book
    /// cannot be read they stay as they are, and the setup is saved all the same.
    async fn of_a_start(
        &self,
        store: &Store,
        open: &[Alert],
        session: &mut ClientSession,
    ) -> Result<Vec<Alert>, Failure> {
        let started = self.before.map(|before| started(before, self.after));
        let Some(started) = started.filter(|names| !names.is_empty()) else {
            return Ok(Vec::new());
        };
        match store.book_row(self.user, &self.after.id, session).await {
            Ok(Some(row)) => Ok(of_a_start(&row.book, self.after, &started, open)),
            Ok(None) => Ok(Vec::new()),
            Err(Failure::Final(StoreError::Database(reason))) => {
                tracing::error!(setup = self.after.id, reason, "its alerts stay as they are");
                Ok(Vec::new())
            }
            Err(failure) => Err(failure),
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

    fn row(&self, saved: Option<SetupRow>) -> SetupRow {
        let name = self.name.map(String::from);
        SetupRow {
            id: RowId::new(self.user, &self.after.id),
            user: self.user.to_string(),
            setup_id: self.after.id.clone(),
            state: self.after.state.clone(),
            write: self.write,
            name: name.or_else(|| saved?.name),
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
        now: DateTime<Utc>,
    ) -> Result<(), Failure> {
        let (user, id) = (self.user, &self.after.id);
        let saved = store.setup_row(user, id, session).await?;
        self.check_saved(saved.as_ref().map(|row| &row.setup))?;
        self.check_book(store, session).await?;
        self.check_accounts(store, session).await?;
        let setups = store.setup_rows();
        let replace = setups.replace_one(by_id(user, id), self.row(saved));
        replace.upsert(true).session(&mut *session).await?;
        let open = store.alerts_about_units(user, id, session).await?;
        let mut changed = of_a_stop(self.after, &open);
        changed.extend(self.of_a_start(store, &open, session).await?);
        let write = self.write;
        store
            .change_each(user, &changed, write, now, session)
            .await?;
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
