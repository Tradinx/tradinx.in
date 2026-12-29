//! What the site reads: the copies of a day, page by page, and the accounts that a
//! user has or had.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use futures_util::future::try_join3;
use mongodb::bson::{deserialize_from_document, doc, Bson, Document};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use tradinx_core::{AccountId, Copy, CopyState};

use super::rows::{bson_date, date, CopyRow, FillRow};
use super::{all, limited, names, Store, StoreError};

/// Which copies.
pub(crate) struct Asked {
    /// From this time until before that one.
    pub from: DateTime<Utc>,
    pub until: DateTime<Utc>,
    pub setup_id: Option<String>,
    pub follower: Option<AccountId>,
    /// Empty for all.
    pub states: Vec<CopyState>,
    /// Only older ones than this.
    pub before: Option<Place>,
    pub most: usize,
}

/// The place of a copy among all of a user. No two have the same.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Place {
    millis: i64,
    version: i64,
    position: i64,
    setup_id: String,
}

/// The newest first.
pub(crate) struct Page {
    pub copies: Vec<Copy>,
    /// Where the next page begins. None when there is no other.
    pub next: Option<Place>,
}

/// What is known of the fill that was copied.
pub(crate) struct OfTheLead {
    pub setup_id: String,
    pub order_id: String,
    pub units: i64,
    /// None when it was not known yet as the fill was saved.
    pub price: Option<Decimal>,
    pub at: Option<DateTime<Utc>>,
}

impl Place {
    fn of(row: &Document) -> Option<Place> {
        let number = |name| match row.get(name)? {
            Bson::Int32(number) => Some(i64::from(*number)),
            Bson::Int64(number) => Some(*number),
            _ => None,
        };
        Some(Place {
            millis: row.get_datetime("created_at").ok()?.timestamp_millis(),
            version: number("version")?,
            position: number("position")?,
            setup_id: row.get_str("setup_id").ok()?.to_string(),
        })
    }

    /// Those that come after it in the order of a page.
    fn older(&self) -> Vec<Document> {
        let at = mongodb::bson::DateTime::from_millis(self.millis);
        let (version, position) = (self.version, self.position);
        vec![
            doc! { "created_at": { "$lt": at } },
            doc! { "created_at": at, "version": { "$lt": version } },
            doc! { "created_at": at, "version": version, "position": { "$lt": position } },
            doc! {
                "created_at": at, "version": version, "position": position,
                "setup_id": { "$lt": &self.setup_id },
            },
        ]
    }
}

impl Asked {
    fn filter(&self, user: &str) -> Document {
        let time = doc! { "$gte": bson_date(self.from), "$lt": bson_date(self.until) };
        let mut filter = doc! { "user": user, "created_at": time };
        if let Some(setup_id) = &self.setup_id {
            filter.insert("setup_id", setup_id);
        }
        if let Some(follower) = &self.follower {
            filter.insert("copy.follower", &follower.0);
        }
        if !self.states.is_empty() {
            let states = self.states.iter().map(|state| format!("{state:?}"));
            filter.insert("state", doc! { "$in": states.collect::<Vec<_>>() });
        }
        if let Some(place) = &self.before {
            filter.insert("$or", place.older());
        }
        filter
    }
}

impl Store {
    /// A copy that cannot be read is left out and logged. It ends no page early.
    pub(crate) async fn page_of_copies(
        &self,
        user: &str,
        asked: &Asked,
    ) -> Result<Page, StoreError> {
        let copies = self.copies().clone_with_type::<Document>();
        let order = doc! { "created_at": -1, "version": -1, "position": -1, "setup_id": -1 };
        let one_more = i64::try_from(asked.most + 1).unwrap_or(i64::MAX);
        let find = copies.find(asked.filter(user)).sort(order).limit(one_more);
        let rows = limited(async { all(find.await?).await }).await?;
        let has_more = rows.len() > asked.most;
        let rows = &rows[..rows.len().min(asked.most)];
        let last = rows.iter().rev().find_map(Place::of);
        Ok(Page {
            copies: rows.iter().filter_map(readable).collect(),
            next: last.filter(|_| has_more),
        })
    }

    /// The fills of the lead with these IDs. One that is not there or cannot be read
    /// is left out: only a price is not known then.
    pub(crate) async fn of_the_lead(
        &self,
        user: &str,
        fill_ids: &BTreeSet<&str>,
    ) -> Result<BTreeMap<String, OfTheLead>, StoreError> {
        let ids = fill_ids.iter().map(|id| doc! { "user": user, "id": *id });
        let filter = doc! { "_id": { "$in": ids.collect::<Vec<_>>() }, "user": user };
        let fills = self.fills().clone_with_type::<Document>();
        let rows = limited(async { all(fills.find(filter).await?).await }).await?;
        let rows = rows.into_iter().filter_map(|row| {
            let row = deserialize_from_document::<FillRow>(row).ok()?;
            let known = OfTheLead {
                setup_id: row.setup_id,
                order_id: row.order_id,
                units: row.fill.units,
                price: row.fill.price,
                at: row.fill.at,
            };
            Some((row.fill.id, known))
        });
        Ok(rows.collect())
    }

    /// The setup of each account that is in one, also when the setup itself cannot be
    /// read.
    pub(crate) async fn accounts_in_setups(
        &self,
        user: &str,
    ) -> Result<BTreeMap<AccountId, String>, StoreError> {
        let rows = self.setup_accounts();
        let find = rows.find(doc! { "user": user });
        let rows = limited(async { all(find.await?).await }).await?;
        Ok(rows
            .into_iter()
            .map(|row| (row.account, row.setup_id))
            .collect())
    }

    /// Every account that something was ever copied from or to, or that an open alert
    /// is about. It may be in no setup any more, and unlinked too.
    pub(crate) async fn accounts_of_before(
        &self,
        user: &str,
    ) -> Result<BTreeSet<AccountId>, StoreError> {
        let (fills, copies, alerts) = (self.fills(), self.copies(), self.alerts());
        let of_user = doc! { "user": user };
        let open = doc! { "user": user, "is_open": true, "account": { "$type": "string" } };
        let found = limited(try_join3(
            async { fills.distinct("lead", of_user.clone()).await },
            async { copies.distinct("copy.follower", of_user.clone()).await },
            async { alerts.distinct("account", open).await },
        ));
        let (leads, followers, told) = found.await?;
        let all = [leads, followers, told].into_iter().flatten();
        Ok(names(all.collect())?.into_iter().map(AccountId).collect())
    }
}

fn readable(row: &Document) -> Option<Copy> {
    let read = deserialize_from_document::<CopyRow>(row.clone());
    let read = read.inspect_err(|_| {
        let id = row.get_document("_id").ok();
        let id = id.and_then(|id| id.get_str("id").ok());
        tracing::error!(id, "a copy cannot be read, so it is not shown");
    });
    // By our clock at the time it was saved, which is also what a day is asked by.
    read.ok().map(|row| Copy {
        created_at: date(row.created_at),
        ..row.copy
    })
}
