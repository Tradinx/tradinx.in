//! The tokens of each user, sealed, and the marks of a refresh under way.

use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, Bson, DateTime as BsonDateTime};
use mongodb::options::ReturnDocument;
use mongodb::Collection;
use serde::{Deserialize, Serialize};

use super::rows::bson_date;
use super::{limited, Store, StoreError};

pub(super) const COLLECTION: &str = "connections";

/// One user's connection to Cirrus. No `Debug`, because nobody needs to see it.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Connection {
    #[serde(rename = "_id")]
    pub user: String,
    /// New with every pair and when the tokens are removed, so a write can say
    /// which ones it is about.
    pub pair: ObjectId,
    /// The access that the sessions of this user belong to. It lasts longer than a
    /// pair, and ends when the tokens are removed.
    #[serde(default)]
    pub access: Option<ObjectId>,
    /// None once Cirrus has said that the access was removed.
    pub tokens: Option<SealedTokens>,
    pub marks: Marks,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct SealedTokens {
    pub access: String,
    pub refresh: String,
    expires_at: BsonDateTime,
    refresh_at: BsonDateTime,
}

/// What is known about the tries to refresh this pair.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Marks {
    /// When the refresh token was perhaps sent for the first time. None: it was
    /// certainly never sent.
    first_try_at: Option<BsonDateTime>,
    /// Nobody may send it before this time.
    next_try_at: Option<BsonDateTime>,
    /// When a token that looked good was last replaced, because Cirrus did not
    /// take it. This one is kept when the pair changes.
    forced_at: Option<BsonDateTime>,
}

fn time(at: BsonDateTime) -> DateTime<Utc> {
    at.to_system_time().into()
}

impl Marks {
    pub fn new(
        first_try_at: Option<DateTime<Utc>>,
        next_try_at: DateTime<Utc>,
        forced_at: Option<DateTime<Utc>>,
    ) -> Self {
        Marks {
            first_try_at: first_try_at.map(bson_date),
            next_try_at: Some(bson_date(next_try_at)),
            forced_at: forced_at.map(bson_date),
        }
    }

    /// For the pair that comes after this one.
    pub fn of_next_pair(&self) -> Self {
        Marks {
            forced_at: self.forced_at,
            ..Marks::default()
        }
    }

    pub fn first_try_at(&self) -> Option<DateTime<Utc>> {
        self.first_try_at.map(time)
    }

    pub fn next_try_at(&self) -> Option<DateTime<Utc>> {
        self.next_try_at.map(time)
    }

    pub fn forced_at(&self) -> Option<DateTime<Utc>> {
        self.forced_at.map(time)
    }
}

impl From<Marks> for Bson {
    fn from(marks: Marks) -> Self {
        // In the order of the fields, because MongoDB compares them so.
        Bson::Document(doc! {
            "first_try_at": marks.first_try_at,
            "next_try_at": marks.next_try_at,
            "forced_at": marks.forced_at,
        })
    }
}

impl From<SealedTokens> for Bson {
    fn from(tokens: SealedTokens) -> Self {
        Bson::Document(doc! {
            "access": tokens.access,
            "refresh": tokens.refresh,
            "expires_at": tokens.expires_at,
            "refresh_at": tokens.refresh_at,
        })
    }
}

impl SealedTokens {
    pub fn new(
        access: String,
        refresh: String,
        expires_at: DateTime<Utc>,
        refresh_at: DateTime<Utc>,
    ) -> Self {
        SealedTokens {
            access,
            refresh,
            expires_at: bson_date(expires_at),
            refresh_at: bson_date(refresh_at),
        }
    }

    pub fn expires_at(&self) -> DateTime<Utc> {
        time(self.expires_at)
    }

    pub fn refresh_at(&self) -> DateTime<Utc> {
        time(self.refresh_at)
    }
}

impl Connection {
    pub fn new(user: &str, tokens: SealedTokens, marks: Marks) -> Self {
        Connection {
            user: user.to_string(),
            pair: ObjectId::new(),
            access: None,
            tokens: Some(tokens),
            marks,
        }
    }
}

impl Store {
    pub(crate) async fn connection(&self, user: &str) -> Result<Option<Connection>, StoreError> {
        let rows = self.connections();
        limited(async { rows.find_one(doc! { "_id": user }).await }).await
    }

    /// After a login: replaces whatever was there. When `kept` is still the access
    /// of the user, it stays that. Otherwise there is a new one, and all older
    /// sessions are over. Returns which it is.
    pub(crate) async fn save_connection(
        &self,
        new: &Connection,
        kept: Option<ObjectId>,
    ) -> Result<ObjectId, StoreError> {
        let another = ObjectId::new();
        // Without a `kept` one nothing is equal to it.
        let is_kept = doc! { "$eq": ["$access", kept.unwrap_or(another)] };
        let set = doc! { "$set": {
            "pair": new.pair,
            "access": { "$cond": [is_kept, "$access", another] },
            "tokens": { "$literal": new.tokens.clone() },
            "marks": { "$literal": new.marks },
        } };
        let rows = self.connections();
        let update = rows.find_one_and_update(doc! { "_id": &new.user }, vec![set]);
        let update = update.upsert(true).return_document(ReturnDocument::After);
        let saved = limited(async { update.await }).await?;
        // An upsert always gives the row.
        saved
            .and_then(|saved| saved.access)
            .ok_or(StoreError::Unavailable)
    }

    /// After a refresh: false when the user no longer has the pair `old`, so
    /// also when it was removed. The access stays the same one.
    pub(crate) async fn replace_connection(
        &self,
        old: ObjectId,
        new: &Connection,
    ) -> Result<bool, StoreError> {
        let rows = self.connections();
        let set = doc! { "$set": {
            "pair": new.pair,
            "tokens": new.tokens.clone(),
            "marks": new.marks,
        } };
        let replace = rows.update_one(doc! { "_id": &new.user, "pair": old }, set);
        let done = limited(async { replace.await }).await?;
        Ok(done.matched_count == 1)
    }

    /// Changes the marks if they are still those of `seen`. Only one of several
    /// callers who saw the same ones gets true, whichever process they are in.
    pub(crate) async fn change_marks(
        &self,
        seen: &Connection,
        marks: Marks,
    ) -> Result<bool, StoreError> {
        let as_seen = doc! { "_id": &seen.user, "pair": seen.pair, "marks": seen.marks };
        let rows = self.connections();
        let update = rows.update_one(as_seen, doc! { "$set": { "marks": marks } });
        let done = limited(async { update.await }).await?;
        Ok(done.matched_count == 1)
    }

    /// Deletes the tokens and remembers that the access was removed, which ends the
    /// sessions too. False when the user no longer has this pair.
    pub(crate) async fn remove_tokens(&self, seen: &Connection) -> Result<bool, StoreError> {
        let same_pair = doc! { "_id": &seen.user, "pair": seen.pair };
        // A new `pair`, or a refresh that ends late could write over this.
        let removed = doc! {
            "pair": ObjectId::new(),
            "access": null,
            "tokens": null,
            "marks": Marks::default(),
        };
        let rows = self.connections();
        let update = rows.update_one(same_pair, doc! { "$set": removed });
        let done = limited(async { update.await }).await?;
        Ok(done.matched_count == 1)
    }

    /// The user has taken the login back. Whoever asks for a token then hears that
    /// the access was removed. Without the row no session opens anything any more.
    pub(crate) async fn delete_connection(&self, user: &str) -> Result<(), StoreError> {
        let rows = self.connections();
        limited(async { rows.delete_one(doc! { "_id": user }).await }).await?;
        self.delete_sessions(user, doc! { "$exists": true }).await
    }

    /// Ends all sessions of a user. The tokens stay.
    pub(crate) async fn end_sessions(&self, user: &str) -> Result<(), StoreError> {
        let another = ObjectId::new();
        let rows = self.connections();
        let set = doc! { "$set": { "access": another } };
        limited(async { rows.update_one(doc! { "_id": user }, set).await }).await?;
        self.delete_sessions(user, doc! { "$ne": another }).await
    }

    fn connections(&self) -> Collection<Connection> {
        self.db.collection(COLLECTION)
    }
}
