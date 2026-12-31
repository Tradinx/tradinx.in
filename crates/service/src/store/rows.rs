//! The documents as they are stored: the fields to search by, and the core
//! value under one field. Decimals are stored as text.

use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, serialize_to_vec, DateTime as BsonDateTime, Document};
use serde::{Deserialize, Serialize};
use tradinx_core::{AccountId, Book, Copy, CopyState, Fill, Setup, SetupState};

use super::StoreError;
use crate::days::Day;
use crate::open::holds_copied;
use crate::prices::KeptPrice;
use crate::run::MarketCalendar;

/// MongoDB takes 16 MiB per document. The rest is room for the other fields.
const MOST_BYTES: usize = 15 * 1024 * 1024;

/// Two users may link the same broker account, so the user is part of every ID.
/// It is a field of its own, so two different pairs can never look the same.
#[derive(Serialize, Deserialize)]
pub(super) struct RowId {
    pub user: String,
    pub id: String,
}

impl RowId {
    pub fn new(user: &str, id: &str) -> Self {
        RowId {
            user: user.to_string(),
            id: id.to_string(),
        }
    }
}

/// Finds one row. The fields of `_id` must be in the order of `RowId`.
pub(super) fn by_id(user: &str, id: &str) -> Document {
    doc! { "_id": { "user": user, "id": id }, "user": user }
}

/// Asked before a transaction starts.
pub(super) fn check_size(value: &impl Serialize) -> Result<(), StoreError> {
    let bytes = serialize_to_vec(value);
    let bytes = bytes.map_err(|_| StoreError::Database("a document cannot be written".into()))?;
    if bytes.len() > MOST_BYTES {
        return Err(StoreError::TooLarge);
    }
    Ok(())
}

pub(super) fn bson_date(at: DateTime<Utc>) -> BsonDateTime {
    BsonDateTime::from_millis(at.timestamp_millis())
}

/// The other way round.
pub(super) fn date(at: BsonDateTime) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(at.timestamp_millis()).unwrap_or_default()
}

// `write` in these rows names the call that wrote them last. After a commit
// without an answer it tells the own work from the same work done before.

#[derive(Serialize, Deserialize)]
pub(super) struct BookRow {
    #[serde(rename = "_id")]
    pub id: RowId,
    pub user: String,
    pub setup_id: String,
    /// Whose orders it counts.
    pub lead: AccountId,
    pub version: u64,
    /// The version of the first book since the setup was turned on.
    pub began_at: u64,
    pub write: ObjectId,
    /// Its setup was deleted.
    #[serde(default)]
    pub is_deleted: bool,
    /// Since when nobody needs it. MongoDB removes it with the results of that
    /// day.
    #[serde(default)]
    pub ended_at: Option<BsonDateTime>,
    pub book: Book,
}

impl BookRow {
    /// The same row with this book. A late order can still leave units in the
    /// book of a deleted setup, and then it must stay.
    pub fn with(self, book: &Book, write: ObjectId, now: DateTime<Utc>) -> BookRow {
        let is_over = self.is_deleted && !holds_copied(book);
        BookRow {
            version: book.version,
            write,
            ended_at: is_over.then(|| bson_date(now)),
            book: book.clone(),
            ..self
        }
    }
}

/// An order of the broker that counts as one with others.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Piece {
    pub order_id: String,
    pub filled_units: i64,
}

#[derive(Serialize, Deserialize)]
pub(super) struct FillRow {
    #[serde(rename = "_id")]
    pub id: RowId,
    pub user: String,
    pub setup_id: String,
    /// The version of the book it was saved with.
    pub version: u64,
    pub lead: AccountId,
    pub order_id: String,
    /// All that the order had filled after this fill.
    pub filled_units: i64,
    /// The same for each order of the broker, when several of them count as one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pieces: Vec<Piece>,
    /// When it was saved. The broker's own time can be wrong or missing.
    pub created_at: BsonDateTime,
    pub write: ObjectId,
    pub fill: Fill,
}

#[derive(Serialize, Deserialize)]
pub(super) struct CopyRow {
    #[serde(rename = "_id")]
    pub id: RowId,
    pub user: String,
    pub setup_id: String,
    pub state: CopyState,
    pub created_at: BsonDateTime,
    /// The book version and the place in the step keep the copies of one
    /// moment in order: exits before entries.
    pub version: u64,
    pub position: u32,
    pub write: ObjectId,
    /// When a fill of it was counted last, by our clock. None before the first one.
    #[serde(default)]
    pub filled_at: Option<BsonDateTime>,
    pub copy: Copy,
}

impl CopyRow {
    /// `place` is the version of the book it is saved with, and its position
    /// among the copies saved then.
    pub fn new(user: &str, copy: &Copy, place: (u64, u32), write: ObjectId) -> Self {
        CopyRow {
            id: RowId::new(user, &copy.id),
            user: user.to_string(),
            setup_id: copy.setup_id.clone(),
            state: copy.state,
            created_at: bson_date(copy.created_at),
            version: place.0,
            position: place.1,
            write,
            filled_at: None,
            copy: copy.clone(),
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct SetupRow {
    #[serde(rename = "_id")]
    pub id: RowId,
    pub user: String,
    pub setup_id: String,
    pub state: SetupState,
    pub write: ObjectId,
    /// What the user calls it. Missing in a row from before there were names, and in
    /// one that a command made. Nothing is copied by it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub setup: Setup,
}

/// One account in use, as a lead or as a follower.
#[derive(Serialize, Deserialize)]
pub(super) struct AccountRow {
    pub user: String,
    pub account: AccountId,
    pub setup_id: String,
    pub write: ObjectId,
}

/// One day of an account.
#[derive(Serialize, Deserialize)]
pub(super) struct DayRow {
    #[serde(rename = "_id")]
    pub id: RowId,
    pub user: String,
    /// In India, as "2027-01-15".
    pub date: String,
    pub created_at: BsonDateTime,
    pub write: ObjectId,
    pub day: Day,
}

/// The last prices of what the setups of one user hold.
#[derive(Serialize, Deserialize)]
pub(super) struct PricesRow {
    #[serde(rename = "_id")]
    pub id: RowId,
    pub user: String,
    pub prices: Vec<KeptPrice>,
}

/// The last calendar of the markets that a user has got.
#[derive(Serialize, Deserialize)]
pub(super) struct CalendarRow {
    #[serde(rename = "_id")]
    pub id: RowId,
    pub user: String,
    pub calendar: MarketCalendar,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::samples::held;

    #[test]
    fn only_the_book_of_a_deleted_setup_ends_and_only_when_it_holds_nothing() {
        let empty = Book::begin("S1", &[], &[]);
        let holding = Book {
            held: vec![held("F1", "I1", 75)],
            ..empty.clone()
        };
        let (write, now) = (ObjectId::new(), DateTime::UNIX_EPOCH);
        let row = |is_deleted| BookRow {
            id: RowId::new("U1", "S1"),
            user: "U1".into(),
            setup_id: "S1".into(),
            lead: AccountId("L1".into()),
            version: 0,
            began_at: 0,
            write,
            is_deleted,
            ended_at: None,
            book: empty.clone(),
        };
        let ended = row(true).with(&empty, write, now);
        assert_eq!(ended.ended_at, Some(bson_date(now)));
        // An order that was still open has filled.
        assert_eq!(ended.with(&holding, write, now).ended_at, None);
        assert_eq!(row(false).with(&empty, write, now).ended_at, None);
    }
}
