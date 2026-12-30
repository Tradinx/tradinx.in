//! Everything the service remembers, in MongoDB.
//!
//! MongoDB must run as a replica set, because transactions need one.

mod alerts;
mod books;
mod browse;
mod calendar;
mod connections;
mod copies;
mod days;
mod deleting;
mod done;
mod error;
mod found;
mod lease;
mod logins;
mod open;
mod prices;
mod rows;
mod setups;
mod steps;
mod transaction;
mod watch;

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use mongodb::bson::{doc, Bson, Document};
use mongodb::options::{
    ClientOptions, IndexOptions, ReadConcern, ReadPreference, SelectionCriteria, WriteConcern,
};
use mongodb::{Client, Collection, Cursor, Database, IndexModel};
use serde::de::DeserializeOwned;
use tradinx_core::Secret;

pub(crate) use alerts::ShownAlert;
pub use books::{Begun, UserBook};
pub(crate) use browse::{Asked, OfTheLead, Page, Place};
pub(crate) use connections::{Connection, Marks, SealedTokens};
pub use copies::CopyChange;
pub use deleting::LastDays;
pub use done::DoneChange;
pub use error::StoreError;
pub use found::{Found, Unreadable};
pub use lease::{Lease, LEASE_LOST_AFTER, LEASE_RENEW_EVERY};
pub(crate) use logins::LoginRow;
pub(crate) use setups::SavedSetup;
pub use steps::Saved;

use alerts::AlertRow;
use found::Logged;
use rows::{AccountRow, BookRow, CalendarRow, CopyRow, DayRow, FillRow, PricesRow, SetupRow};

/// How long a single call may take, and how long MongoDB is looked for.
const CALL_LIMIT: Duration = Duration::from_secs(3);
const KEEP_FOR: Duration = Duration::from_secs(2 * 365 * 24 * 60 * 60);
/// For the results of a day, and for the books of deleted setups that they were
/// worked out from. Nobody asks for them after it.
const KEEP_DAYS_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// For alerts, once they are closed.
const KEEP_ALERTS_FOR: Duration = Duration::from_secs(90 * 24 * 60 * 60);

#[derive(Clone)]
pub struct Store {
    client: Client,
    db: Database,
    clock: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    logged: Logged,
}

impl Store {
    /// Connects and makes the collections and indexes that are missing.
    pub async fn connect(uri: &Secret, db: &str) -> Result<Store, StoreError> {
        // The driver's error can hold parts of the address, so it is dropped.
        let options = ClientOptions::parse(uri.expose()).await;
        let mut options = options.map_err(|_| StoreError::BadAddress)?;
        // Whatever the address says: nothing that is saved may be lost again
        // when another MongoDB server takes over.
        options.write_concern = Some(WriteConcern::majority());
        options.read_concern = Some(ReadConcern::majority());
        options.selection_criteria = Some(primary());
        options.server_selection_timeout = Some(CALL_LIMIT);
        let client = Client::with_options(options).map_err(|_| StoreError::BadAddress)?;
        let store = Store {
            db: client.database(db),
            client,
            clock: Arc::new(Utc::now),
            logged: Logged::default(),
        };
        store.make_collections().await?;
        store.make_indexes().await?;
        Ok(store)
    }

    /// The same store with another clock.
    pub fn with_clock(self, clock: impl Fn() -> DateTime<Utc> + Send + Sync + 'static) -> Store {
        Store {
            clock: Arc::new(clock),
            ..self
        }
    }

    /// Made up front, so no transaction has to create one.
    async fn make_collections(&self) -> Result<(), StoreError> {
        for name in [
            lease::COLLECTION,
            "alerts",
            "books",
            "calendar",
            "copies",
            "days",
            "fills",
            "prices",
            "setups",
            "setup_accounts",
            connections::COLLECTION,
            logins::LOGINS,
            logins::SESSIONS,
        ] {
            match self.db.create_collection(name).await {
                Err(error) if error::code(&error) != Some(error::NAMESPACE_EXISTS) => {
                    return Err(error.into())
                }
                _ => {}
            }
        }
        Ok(())
    }

    async fn make_indexes(&self) -> Result<(), StoreError> {
        // This is what stops two requests at the same moment from using one
        // account twice.
        let one_use = IndexOptions::builder().unique(true).build();
        let one_use = index(doc! { "user": 1, "account": 1 }, one_use);
        self.setup_accounts().create_index(one_use).await?;
        let by_user = index(doc! { "user": 1 }, IndexOptions::default());
        self.setup_rows().create_index(by_user).await?;
        let open = doc! { "user": 1, "state": 1, "created_at": 1 };
        let open = index(open, IndexOptions::default());
        self.copies().create_index(open).await?;
        for field in [
            "copy.client_tag",
            "copy.follower",
            "copy.fill_id",
            "copy.tries.order_tags",
            "copy.tries.order_ids",
            "copy.still_open.open_units",
        ] {
            let by_field = index(doc! { "user": 1, field: 1 }, IndexOptions::default());
            self.copies().create_index(by_field).await?;
        }
        let counted = doc! { "user": 1, "lead": 1, "created_at": 1 };
        let counted = index(counted, IndexOptions::default());
        self.fills().create_index(counted).await?;
        let expiring = IndexOptions::builder().expire_after(KEEP_FOR).build();
        let expiring = index(doc! { "created_at": 1 }, expiring);
        self.copies().create_index(expiring.clone()).await?;
        self.fills().create_index(expiring).await?;
        self.make_alert_indexes().await?;
        self.make_watch_index().await?;
        let expiring = IndexOptions::builder().expire_after(KEEP_DAYS_FOR).build();
        let expiring = index(doc! { "created_at": 1 }, expiring);
        self.days_rows().create_index(expiring).await?;
        let expiring = IndexOptions::builder().expire_after(KEEP_DAYS_FOR).build();
        let expiring = index(doc! { "ended_at": 1 }, expiring);
        self.books().create_index(expiring).await?;
        let at_once = IndexOptions::builder().expire_after(Duration::ZERO).build();
        let at_its_time = index(doc! { "expires_at": 1 }, at_once);
        for name in [logins::LOGINS, logins::SESSIONS] {
            let rows = self.db.collection::<Document>(name);
            rows.create_index(at_its_time.clone()).await?;
        }
        let by_user = index(doc! { "user": 1 }, IndexOptions::default());
        let sessions = self.db.collection::<Document>(logins::SESSIONS);
        sessions.create_index(by_user).await?;
        Ok(())
    }

    async fn make_alert_indexes(&self) -> Result<(), StoreError> {
        // One open alert per problem, also when it is raised twice at once.
        let one_open = IndexOptions::builder()
            .unique(true)
            .partial_filter_expression(doc! { "is_open": true })
            .build();
        let same = doc! { "user": 1, "kind": 1, "account": 1, "key": 1 };
        self.alerts().create_index(index(same, one_open)).await?;
        let by_write = index(doc! { "user": 1, "write": 1 }, IndexOptions::default());
        self.alerts().create_index(by_write).await?;
        let expiring = IndexOptions::builder()
            .expire_after(KEEP_ALERTS_FOR)
            .build();
        let expiring = index(doc! { "closed_at": 1 }, expiring);
        self.alerts().create_index(expiring).await?;
        Ok(())
    }

    fn alerts(&self) -> Collection<AlertRow> {
        self.db.collection("alerts")
    }

    fn books(&self) -> Collection<BookRow> {
        self.db.collection("books")
    }

    fn calendar_rows(&self) -> Collection<CalendarRow> {
        self.db.collection("calendar")
    }

    fn copies(&self) -> Collection<CopyRow> {
        self.db.collection("copies")
    }

    fn days_rows(&self) -> Collection<DayRow> {
        self.db.collection("days")
    }

    fn fills(&self) -> Collection<FillRow> {
        self.db.collection("fills")
    }

    fn prices_rows(&self) -> Collection<PricesRow> {
        self.db.collection("prices")
    }

    fn setup_rows(&self) -> Collection<SetupRow> {
        self.db.collection("setups")
    }

    fn setup_accounts(&self) -> Collection<AccountRow> {
        self.db.collection("setup_accounts")
    }
}

fn primary() -> SelectionCriteria {
    SelectionCriteria::ReadPreference(ReadPreference::Primary)
}

fn index(keys: Document, options: IndexOptions) -> IndexModel {
    IndexModel::builder().keys(keys).options(options).build()
}

/// Gives up after `CALL_LIMIT`. Only for calls that may be made again.
async fn limited<T>(
    call: impl Future<Output = mongodb::error::Result<T>>,
) -> Result<T, StoreError> {
    match tokio::time::timeout(CALL_LIMIT, call).await {
        Ok(result) => result.map_err(StoreError::from),
        Err(_) => Err(StoreError::Unavailable),
    }
}

async fn all<T: DeserializeOwned>(mut cursor: Cursor<T>) -> mongodb::error::Result<Vec<T>> {
    let mut rows = Vec::new();
    while cursor.advance().await? {
        rows.push(cursor.deserialize_current()?);
    }
    Ok(rows)
}

/// Different names, sorted.
fn names(values: Vec<Bson>) -> Result<Vec<String>, StoreError> {
    let text = |value: Bson| match value {
        Bson::String(name) => Ok(name),
        _ => Err(StoreError::Database("a name is not a text".to_string())),
    };
    let names: Result<BTreeSet<String>, _> = values.into_iter().map(text).collect();
    Ok(names?.into_iter().collect())
}
