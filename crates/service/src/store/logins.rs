//! Logins under way and the sessions of browsers. Both are found by the hash of
//! a secret, and the secret itself is not kept.

use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Bson, DateTime as BsonDateTime};
use mongodb::Collection;
use serde::{Deserialize, Serialize};

use super::rows::bson_date;
use super::{limited, Store, StoreError};

pub(super) const LOGINS: &str = "logins";
pub(super) const SESSIONS: &str = "sessions";

/// A browser that was sent to the login page. No `Debug`, as in `Connection`.
#[derive(Serialize, Deserialize)]
pub(crate) struct LoginRow {
    #[serde(rename = "_id")]
    pub state_hash: String,
    /// The hash of the cookie of the browser that started it.
    pub browser_hash: String,
    /// The PKCE verifier, sealed with the hash of the state.
    pub verifier: String,
    /// A path on the site.
    pub next: Option<String>,
    expires_at: BsonDateTime,
}

impl LoginRow {
    pub fn new(
        state_hash: String,
        browser_hash: String,
        verifier: String,
        next: Option<String>,
        expires_at: DateTime<Utc>,
    ) -> Self {
        LoginRow {
            state_hash,
            browser_hash,
            verifier,
            next,
            expires_at: bson_date(expires_at),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct SessionRow {
    #[serde(rename = "_id")]
    hash: String,
    user: String,
    /// It is over with this access. None: it is from before that was saved.
    #[serde(default)]
    access: Option<ObjectId>,
    expires_at: BsonDateTime,
}

/// MongoDB deletes old rows only once a minute, so the time is checked here.
fn is_over(expires_at: BsonDateTime, now: DateTime<Utc>) -> bool {
    expires_at <= bson_date(now)
}

impl Store {
    pub(crate) async fn save_login(&self, login: &LoginRow) -> Result<(), StoreError> {
        let rows = self.logins();
        limited(async { rows.insert_one(login).await }).await?;
        Ok(())
    }

    /// About how many there are, with some that have just ended.
    pub(crate) async fn open_logins(&self) -> Result<u64, StoreError> {
        let rows = self.logins();
        limited(async { rows.estimated_document_count().await }).await
    }

    /// Finds the login that this browser started and deletes it in the same
    /// step, so it can be finished only once.
    pub(crate) async fn take_login(
        &self,
        state_hash: &str,
        browser_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<LoginRow>, StoreError> {
        let rows = self.logins();
        let own = doc! { "_id": state_hash, "browser_hash": browser_hash };
        let login = limited(async { rows.find_one_and_delete(own).await }).await?;
        Ok(login.filter(|login| !is_over(login.expires_at, now)))
    }

    pub(crate) async fn save_session(
        &self,
        hash: &str,
        user: &str,
        access: ObjectId,
        expires_at: DateTime<Utc>,
    ) -> Result<(), StoreError> {
        let session = SessionRow {
            hash: hash.to_string(),
            user: user.to_string(),
            access: Some(access),
            expires_at: bson_date(expires_at),
        };
        let rows = self.sessions();
        limited(async { rows.insert_one(&session).await }).await?;
        Ok(())
    }

    pub(crate) async fn session_user(
        &self,
        hash: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, StoreError> {
        let rows = self.sessions();
        let session = limited(async { rows.find_one(doc! { "_id": hash }).await }).await?;
        let session = session.filter(|session| !is_over(session.expires_at, now));
        let Some(session) = session.filter(|session| session.access.is_some()) else {
            return Ok(None);
        };
        let connection = self.connection(&session.user).await?;
        let is_open = connection.is_some_and(|now| now.access == session.access);
        Ok(is_open.then_some(session.user))
    }

    /// Those of a user that belong to such an access. It is over already, so they
    /// open nothing any more, also when this fails.
    pub(crate) async fn delete_sessions(
        &self,
        user: &str,
        access: impl Into<Bson>,
    ) -> Result<(), StoreError> {
        let rows = self.sessions();
        let ended = doc! { "user": user, "access": access.into() };
        limited(async { rows.delete_many(ended).await }).await?;
        Ok(())
    }

    /// One that does not exist counts as deleted.
    pub(crate) async fn delete_session(&self, hash: &str) -> Result<(), StoreError> {
        let rows = self.sessions();
        limited(async { rows.delete_one(doc! { "_id": hash }).await }).await?;
        Ok(())
    }

    fn logins(&self) -> Collection<LoginRow> {
        self.db.collection(LOGINS)
    }

    fn sessions(&self) -> Collection<SessionRow> {
        self.db.collection(SESSIONS)
    }
}
