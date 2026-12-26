//! The documents as they are stored: the fields to search by, and the core
//! value under one field. Decimals are stored as text.

use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::bson::DateTime as BsonDateTime;
use serde::{Deserialize, Serialize};
use tradinx_core::{AccountId, Book, Copy, CopyState, Fill, Setup, SetupState};

/// Two users may link the same broker account, so the user is part of every ID.
pub(super) fn row_id(user: &str, id: &str) -> String {
    format!("{user}/{id}")
}

pub(super) fn bson_date(at: DateTime<Utc>) -> BsonDateTime {
    BsonDateTime::from_millis(at.timestamp_millis())
}

// `write` in these rows names the call that wrote them last. After a commit
// without an answer it tells the own work from the same work done before.

#[derive(Serialize, Deserialize)]
pub(super) struct BookRow {
    #[serde(rename = "_id")]
    pub id: String,
    pub user: String,
    pub setup_id: String,
    pub version: u64,
    pub write: ObjectId,
    pub book: Book,
}

impl BookRow {
    pub fn new(user: &str, book: &Book, version: u64, write: ObjectId) -> Self {
        BookRow {
            id: row_id(user, &book.setup_id),
            user: user.to_string(),
            setup_id: book.setup_id.clone(),
            version,
            write,
            book: Book {
                version,
                ..book.clone()
            },
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct FillRow {
    #[serde(rename = "_id")]
    pub id: String,
    pub user: String,
    pub setup_id: String,
    /// When it was saved. The broker's own time can be wrong or missing.
    pub created_at: BsonDateTime,
    pub write: ObjectId,
    pub fill: Fill,
}

#[derive(Serialize, Deserialize)]
pub(super) struct CopyRow {
    #[serde(rename = "_id")]
    pub id: String,
    pub user: String,
    pub setup_id: String,
    pub state: CopyState,
    pub created_at: BsonDateTime,
    /// The book version and the place in the step keep the copies of one
    /// moment in order: exits before entries.
    pub version: u64,
    pub position: u32,
    pub write: ObjectId,
    pub copy: Copy,
}

#[derive(Serialize, Deserialize)]
pub(super) struct SetupRow {
    #[serde(rename = "_id")]
    pub id: String,
    pub user: String,
    pub setup_id: String,
    pub state: SetupState,
    pub write: ObjectId,
    pub setup: Setup,
}

/// One account in use, as a lead or as a follower.
#[derive(Serialize, Deserialize)]
pub(super) struct AccountRow {
    pub user: String,
    pub account: AccountId,
    pub setup_id: String,
}
