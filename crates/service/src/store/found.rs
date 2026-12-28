//! Rows that this version cannot read: a newer one has written them, or they are
//! broken. One of them never hides the others.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, PoisonError};

use mongodb::bson::{doc, Document, RawDocument};
use mongodb::{ClientSession, Cursor, SessionCursor};
use serde::de::DeserializeOwned;
use tradinx_core::AccountId;

use super::rows::by_id;
use super::{limited, Store, StoreError};

/// The rows that were asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct Found<T> {
    pub rows: Vec<T>,
    pub unreadable: Vec<Unreadable>,
}

impl<T> Found<T> {
    /// Of setups: true when this one may be there and cannot be read.
    pub fn is_unreadable(&self, setup_id: &str) -> bool {
        let mut rows = self.unreadable.iter();
        rows.any(|row| row.setup_id.as_ref().is_none_or(|id| id == setup_id))
    }
}

/// What is still known of a row that cannot be read.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Unreadable {
    /// Of the setup or the copy.
    pub id: Option<String>,
    pub setup_id: Option<String>,
    /// The lead of a setup, and the follower of a copy.
    pub account: Option<AccountId>,
}

/// Rows that were logged already. They are read every second.
#[derive(Clone, Default)]
pub(super) struct Logged(Arc<Mutex<BTreeSet<String>>>);

impl Logged {
    /// Logs which row it is, and never what is in it.
    pub fn log(&self, collection: &str, row: &RawDocument) {
        let raw = format!("{:?}", row.get("_id").ok().flatten());
        let mut logged = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if logged.insert(format!("{collection}: {raw}")) {
            let id = text(row, &["_id", "id"]).unwrap_or(raw);
            tracing::error!(collection, id, "a row cannot be read, so it is left out");
        }
    }
}

/// A text at this path.
fn text(row: &RawDocument, path: &[&str]) -> Option<String> {
    let (name, outer) = path.split_last()?;
    let within = outer
        .iter()
        .try_fold(row, |row, name| row.get(name).ok().flatten()?.as_document())?;
    Some(within.get(name).ok()??.as_str()?.to_string())
}

impl Store {
    /// `account` is the path of the account in a row.
    pub(super) async fn found<T: DeserializeOwned>(
        &self,
        (collection, account): (&str, &[&str]),
        mut cursor: Cursor<T>,
    ) -> mongodb::error::Result<Found<T>> {
        let (mut rows, mut unreadable) = (Vec::new(), Vec::new());
        while cursor.advance().await? {
            match cursor.deserialize_current() {
                Ok(row) => rows.push(row),
                Err(_) => {
                    let row = cursor.current();
                    self.logged.log(collection, row);
                    unreadable.push(Unreadable {
                        id: text(row, &["_id", "id"]),
                        setup_id: text(row, &["setup_id"]),
                        account: text(row, account).map(AccountId),
                    });
                }
            }
        }
        Ok(Found { rows, unreadable })
    }

    /// The same within a transaction, without those that cannot be read.
    pub(super) async fn readable<T: DeserializeOwned>(
        &self,
        collection: &str,
        mut cursor: SessionCursor<T>,
        session: &mut ClientSession,
    ) -> mongodb::error::Result<Vec<T>> {
        let mut rows = Vec::new();
        while cursor.advance(session).await? {
            match cursor.deserialize_current() {
                Ok(row) => rows.push(row),
                Err(_) => self.logged.log(collection, cursor.current()),
            }
        }
        Ok(rows)
    }

    /// The lead whose orders the book of a setup counts, also when nothing else
    /// of it can be read.
    pub(super) async fn lead_of_book(
        &self,
        user: &str,
        setup_id: &str,
    ) -> Result<Option<AccountId>, StoreError> {
        let books = self.books().clone_with_type::<Document>();
        let find = books.find_one(by_id(user, setup_id));
        let find = find.projection(doc! { "lead": 1 });
        let row = limited(async { find.await }).await?;
        let lead = row.and_then(|row| row.get_str("lead").ok().map(String::from));
        Ok(lead.map(AccountId))
    }
}
