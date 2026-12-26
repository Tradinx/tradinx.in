use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, serialize_to_bson, Bson, DateTime as BsonDateTime, Document};
use mongodb::ClientSession;
use serde::{Deserialize, Serialize};
use tradinx_core::{AccountId, PositionKey};

use crate::alerts::{About, Alert, AlertChanges, AlertKind, SavedAlert, Solved};

use super::error::DUPLICATE_KEY;
use super::rows::{bson_date, date};
use super::transaction::{Failure, Work};
use super::{all, error, limited, Store, StoreError};

/// One of the texts of an alert.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Part {
    copy_id: Option<String>,
    setup_id: Option<String>,
    text: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct AlertRow {
    #[serde(rename = "_id")]
    id: ObjectId,
    user: String,
    kind: AlertKind,
    account: Option<AccountId>,
    key: Option<PositionKey>,
    /// The newest last. Never empty.
    parts: Vec<Part>,
    count: i64,
    first_at: BsonDateTime,
    at: BsonDateTime,
    is_open: bool,
    /// Missing while it is open. The row is deleted some time after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    closed_at: Option<BsonDateTime>,
    write: ObjectId,
}

impl Store {
    pub async fn raise_alert(&self, user: &str, alert: &Alert) -> Result<(), StoreError> {
        let changes = AlertChanges {
            raised: vec![alert.clone()],
            solved: Vec::new(),
        };
        self.change_alerts(user, &changes).await
    }

    pub async fn solve_alerts(&self, user: &str, solved: &Solved) -> Result<(), StoreError> {
        let changes = AlertChanges {
            solved: vec![solved.clone()],
            raised: Vec::new(),
        };
        self.change_alerts(user, &changes).await
    }

    async fn change_alerts(&self, user: &str, changes: &AlertChanges) -> Result<(), StoreError> {
        let work = SaveAlerts {
            user,
            changes,
            write: ObjectId::new(),
        };
        self.transact(None, &work).await
    }

    /// The oldest first.
    pub async fn open_alerts(&self, user: &str) -> Result<Vec<SavedAlert>, StoreError> {
        let alerts = self.alerts();
        let filter = doc! { "user": user, "is_open": true };
        let order = doc! { "first_at": 1, "_id": 1 };
        let rows = limited(async { all(alerts.find(filter).sort(order).await?).await });
        Ok(rows.await?.into_iter().map(saved).collect())
    }

    /// Closes first, so that a problem that is over and one that begins can be
    /// told in one step.
    pub(super) async fn write_alerts(
        &self,
        user: &str,
        changes: &AlertChanges,
        write: ObjectId,
        now: DateTime<Utc>,
        session: &mut ClientSession,
    ) -> Result<(), Failure> {
        for solved in &changes.solved {
            self.solve(user, solved, write, now, session).await?;
        }
        for alert in &changes.raised {
            self.write_alert(user, alert, write, now, session).await?;
        }
        Ok(())
    }

    async fn solve(
        &self,
        user: &str,
        solved: &Solved,
        write: ObjectId,
        now: DateTime<Utc>,
        session: &mut ClientSession,
    ) -> Result<(), Failure> {
        let alerts = self.alerts();
        let find = alerts.find(solved_filter(user, solved)?);
        let mut cursor = find.session(&mut *session).await?;
        let mut rows = Vec::new();
        while let Some(row) = cursor.next(&mut *session).await {
            rows.push(row?);
        }
        for row in rows {
            let is_open = |part: &&Part| !is_solved(part, solved);
            let left: Vec<Part> = row.parts.iter().filter(is_open).cloned().collect();
            if left == row.parts {
                continue;
            }
            let change = match left.is_empty() {
                true => doc! { "is_open": false, "closed_at": bson_date(now), "write": write },
                false => doc! { "parts": to_bson(&left)?, "write": write },
            };
            let update = alerts.update_one(doc! { "_id": row.id }, doc! { "$set": change });
            update.session(&mut *session).await?;
        }
        Ok(())
    }

    async fn write_alert(
        &self,
        user: &str,
        alert: &Alert,
        write: ObjectId,
        now: DateTime<Utc>,
        session: &mut ClientSession,
    ) -> Result<(), Failure> {
        let same = doc! {
            "user": user,
            "is_open": true,
            "kind": to_bson(&alert.kind)?,
            "account": to_bson(&alert.account)?,
            "key": to_bson(&alert.key)?,
        };
        let alerts = self.alerts();
        let open = alerts.find_one(same.clone());
        let open = open.session(&mut *session).await?;
        let parts = with_part(open.map_or_else(Vec::new, |row| row.parts), alert);
        let new = doc! {
            "$set": {
                "parts": to_bson(&parts)?,
                "at": bson_date(now),
                "write": write,
            },
            "$setOnInsert": { "first_at": bson_date(now) },
            "$inc": { "count": 1_i64 },
        };
        let update = alerts.update_one(same, new).upsert(true);
        match update.session(session).await {
            // Somebody else has just raised it, so there is one to add to.
            Err(error) if error::code(&error) == Some(DUPLICATE_KEY) => Err(Failure::Again),
            result => Ok(result.map(|_| ())?),
        }
    }
}

struct SaveAlerts<'a> {
    user: &'a str,
    changes: &'a AlertChanges,
    write: ObjectId,
}

impl Work for SaveAlerts<'_> {
    type Done = ();

    async fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Option<()>, Failure> {
        let alerts = store.alerts();
        let own = alerts.find_one(doc! { "user": self.user, "write": self.write });
        Ok(own.session(session).await?.map(|_| ()))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<(), Failure> {
        store
            .write_alerts(self.user, self.changes, self.write, now, session)
            .await
    }
}

/// The parts with a new one, which takes the place of an older one about the
/// same.
fn with_part(parts: Vec<Part>, alert: &Alert) -> Vec<Part> {
    let is_other = |part: &Part| match alert.kind.about() {
        About::Copy => part.copy_id != alert.copy_id,
        About::Setup => part.setup_id != alert.setup_id,
        About::Account => false,
    };
    let new = Part {
        copy_id: alert.copy_id.clone(),
        setup_id: alert.setup_id.clone(),
        text: alert.text.clone(),
    };
    parts.into_iter().filter(is_other).chain([new]).collect()
}

fn is_solved(part: &Part, solved: &Solved) -> bool {
    let is_meant = |own: &Option<String>, asked: &Option<String>| asked.is_none() || own == asked;
    is_meant(&part.copy_id, &solved.copy_id) && is_meant(&part.setup_id, &solved.setup_id)
}

fn solved_filter(user: &str, solved: &Solved) -> Result<Document, StoreError> {
    let kinds = solved.kinds.iter().map(to_bson);
    let kinds = kinds.collect::<Result<Vec<_>, _>>()?;
    let mut filter = doc! {
        "user": user,
        "is_open": true,
        "account": &solved.account.0,
        "kind": { "$in": kinds },
    };
    if let Some(key) = &solved.key {
        filter.insert("key", to_bson(key)?);
    }
    Ok(filter)
}

fn saved(row: AlertRow) -> SavedAlert {
    let newest = row.parts.last();
    let texts: Vec<&str> = row.parts.iter().map(|part| part.text.as_str()).collect();
    let copy_ids = row.parts.iter().filter_map(|part| part.copy_id.clone());
    SavedAlert {
        copy_ids: copy_ids.collect(),
        count: row.count,
        first_at: date(row.first_at),
        at: date(row.at),
        alert: Alert {
            kind: row.kind,
            setup_id: newest.and_then(|part| part.setup_id.clone()),
            copy_id: newest.and_then(|part| part.copy_id.clone()),
            text: texts.join("\n"),
            account: row.account,
            key: row.key,
        },
    }
}

fn to_bson(value: &impl Serialize) -> Result<Bson, StoreError> {
    let bson = serialize_to_bson(value);
    bson.map_err(|_| StoreError::Database("an alert cannot be written".to_string()))
}
