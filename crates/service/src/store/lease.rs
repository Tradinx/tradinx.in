//! Only one running copy of the service may write. It holds the lease.

use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use mongodb::bson::{doc, DateTime as BsonDateTime};
use mongodb::options::ReturnDocument;
use mongodb::{ClientSession, Collection};
use serde::{Deserialize, Serialize};

use super::error::{code, DUPLICATE_KEY};
use super::rows::bson_date;
use super::transaction::{Failure, WRITE_LIMIT};
use super::{limited, Store, StoreError};

pub(super) const COLLECTION: &str = "lease";
/// There is one lease, so one document.
const ID: &str = "writer";
/// So long does the next start wait after a crash.
const LASTS: TimeDelta = TimeDelta::seconds(15);

/// How often the holder should call `take_lease` again.
pub const LEASE_RENEW_EVERY: Duration = Duration::from_secs(3);

/// No write starts or commits with less time left. A write takes at most
/// `WRITE_LIMIT`, so it has ended before the lease does and before another
/// holder can take over. That is why it is enough to read the lease inside a
/// transaction. Writing it there would make every user wait for every other one.
const LEAST_LEFT: TimeDelta = TimeDelta::seconds(6);
/// After this long without a renewal nothing can be written any more, so the lease
/// counts as lost. Until then a renewal that fails is tried again.
pub const LEASE_LOST_AFTER: Duration =
    Duration::from_secs((LASTS.num_seconds() - LEAST_LEFT.num_seconds()) as u64);
/// How much the clocks of two computers may differ.
const CLOCK_MARGIN: TimeDelta = TimeDelta::seconds(2);
const _: () = assert!(
    WRITE_LIMIT.as_millis() as i64 + CLOCK_MARGIN.num_milliseconds()
        < LEAST_LEFT.num_milliseconds(),
    "a write could end after another holder took over"
);

/// The right to write. A new term starts each time the lease changes hands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lease {
    pub holder: String,
    pub term: u64,
}

#[derive(Serialize, Deserialize)]
struct LeaseRow {
    #[serde(rename = "_id")]
    id: String,
    /// None after a release.
    holder: Option<String>,
    term: u64,
    expires_at: BsonDateTime,
}

impl Store {
    /// Takes or renews the lease for `LASTS` from `now`. None while another
    /// holder has it. Each running copy of the service needs its own `holder`.
    ///
    /// It is a single update of a single document, so MongoDB puts two calls at
    /// the same moment one after the other.
    pub async fn take_lease(
        &self,
        holder: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<Lease>, StoreError> {
        let until = bson_date(now + LASTS);
        let now = bson_date(now);
        // `$literal`, or a name that starts with `$` would be read as a field.
        let name = doc! { "$literal": holder };
        let is_renewed = doc! { "$and": [
            { "$eq": ["$holder", name.clone()] },
            { "$gt": ["$expires_at", now] },
        ] };
        let next_term = doc! { "$add": [{ "$ifNull": ["$term", 0_i64] }, 1_i64] };
        // A late renewal never makes the lease shorter.
        let longest = doc! { "$max": ["$expires_at", until] };
        let change = doc! { "$set": {
            "holder": name,
            "term": { "$cond": [is_renewed.clone(), "$term", next_term] },
            "expires_at": { "$cond": [is_renewed, longest, until] },
        } };
        let is_mine_or_free = doc! {
            "_id": ID,
            "$or": [{ "holder": holder }, { "expires_at": { "$lte": now } }],
        };
        let leases = self.leases();
        let taken = leases
            .find_one_and_update(is_mine_or_free, vec![change])
            .upsert(true)
            .return_document(ReturnDocument::After);
        let taken = limited(async {
            match taken.await {
                // Another holder has it: no match, and it cannot be inserted.
                Err(error) if code(&error) == Some(DUPLICATE_KEY) => Ok(None),
                taken => taken,
            }
        });
        Ok(taken.await?.map(|row| Lease {
            holder: holder.to_string(),
            term: row.term,
        }))
    }

    /// Ends the lease at once. Only call it when no write is under way. Nothing
    /// happens when another holder has it already.
    pub async fn release_lease(&self, lease: &Lease) -> Result<(), StoreError> {
        let mine = doc! { "_id": ID, "holder": &lease.holder, "term": term(lease)? };
        // The document stays, so that no term is ever used twice.
        let ended = doc! { "holder": null, "expires_at": BsonDateTime::from_millis(0) };
        let leases = self.leases();
        let update = leases.update_one(mine, doc! { "$set": ended });
        limited(async { update.await }).await?;
        Ok(())
    }

    /// Fails when another holder has the lease, or when it ends soon. Ask right
    /// before a request that must not leave twice.
    pub async fn check_lease(&self, lease: &Lease) -> Result<(), StoreError> {
        let leases = self.leases();
        let row = limited(async { leases.find_one(doc! { "_id": ID }).await }).await?;
        check_time_left((self.clock)(), end_of(row, lease)?)
    }

    /// When the lease ends, as this transaction sees it.
    pub(super) async fn lease_end(
        &self,
        lease: &Lease,
        session: &mut ClientSession,
    ) -> Result<DateTime<Utc>, Failure> {
        let leases = self.leases();
        let row = leases.find_one(doc! { "_id": ID }).session(session).await?;
        Ok(end_of(row, lease)?)
    }

    fn leases(&self) -> Collection<LeaseRow> {
        self.db.collection(COLLECTION)
    }
}

fn end_of(row: Option<LeaseRow>, lease: &Lease) -> Result<DateTime<Utc>, StoreError> {
    let is_mine =
        |row: &LeaseRow| row.holder.as_ref() == Some(&lease.holder) && row.term == lease.term;
    let row = row.filter(is_mine).ok_or(StoreError::LeaseLost)?;
    Ok(row.expires_at.to_system_time().into())
}

pub(super) fn check_time_left(now: DateTime<Utc>, end: DateTime<Utc>) -> Result<(), StoreError> {
    if end - now < LEAST_LEFT {
        return Err(StoreError::LeaseLost);
    }
    Ok(())
}

fn term(lease: &Lease) -> Result<i64, StoreError> {
    i64::try_from(lease.term).map_err(|_| StoreError::LeaseLost)
}
