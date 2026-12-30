use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use mongodb::bson::{
    deserialize_from_bson, deserialize_from_document, doc, serialize_to_bson, Bson,
    DateTime as BsonDateTime, Document,
};
use mongodb::ClientSession;
use serde::{Deserialize, Serialize};
use tradinx_core::{AccountId, Copy, PositionKey};

use crate::alerts::{Alert, AlertChanges, AlertKind, Cause, SavedAlert, Solved};
use crate::open::{bare, in_all, is_about_the_same, KINDS, SOLD};

use super::error::DUPLICATE_KEY;
use super::open::Writer;
use super::rows::{bson_date, date};
use super::transaction::{Failure, Work};
use super::{all, error, limited, names, Store, StoreError};

/// One of the texts of an alert.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Part {
    copy_id: Option<String>,
    setup_id: Option<String>,
    text: String,
    units: Option<i64>,
    /// Missing in what an older version saved. Then only the text says it.
    is_sold: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lead_holds: Option<i64>,
    #[serde(default)]
    uncounted: i64,
    cause: Option<Cause>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    unsaved: Vec<(String, i64)>,
    /// The call that raised it.
    write: ObjectId,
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

/// An open alert as it is shown.
pub(crate) struct ShownAlert {
    pub id: String,
    pub first_at: Option<DateTime<Utc>>,
    pub at: Option<DateTime<Utc>>,
    /// None when it cannot be read.
    pub saved: Option<SavedAlert>,
}

impl ShownAlert {
    fn new(row: Document) -> ShownAlert {
        let id = row.get_object_id("_id");
        let id = id.map_or_else(|_| "unreadable".to_string(), |id| id.to_hex());
        let time = |name| row.get_datetime(name).ok().map(|at| date(*at));
        let (first_at, at) = (time("first_at"), time("at"));
        let saved = deserialize_from_document::<AlertRow>(row)
            .inspect_err(|_| tracing::error!(id, "an alert cannot be read"));
        ShownAlert {
            id,
            first_at,
            at,
            saved: saved.ok().map(self::saved),
        }
    }
}

impl Store {
    pub async fn raise_alert(&self, user: &str, alert: &Alert) -> Result<(), StoreError> {
        self.raise_alert_since(user, alert, None).await
    }

    /// The same for something that began before it can be saved.
    pub async fn raise_alert_since(
        &self,
        user: &str,
        alert: &Alert,
        since: Option<DateTime<Utc>>,
    ) -> Result<(), StoreError> {
        let changes = AlertChanges {
            raised: vec![alert.clone()],
            solved: Vec::new(),
        };
        let work = SaveAlerts {
            user,
            changes: &changes,
            since,
            write: ObjectId::new(),
        };
        self.transact(None, &work).await
    }

    pub async fn solve_alerts(&self, user: &str, solved: &Solved) -> Result<(), StoreError> {
        let changes = AlertChanges {
            solved: vec![solved.clone()],
            raised: Vec::new(),
        };
        self.change_alerts(user, &changes).await
    }

    /// Closes and raises in one step.
    pub async fn change_alerts(
        &self,
        user: &str,
        changes: &AlertChanges,
    ) -> Result<(), StoreError> {
        let work = SaveAlerts {
            user,
            changes,
            since: None,
            write: ObjectId::new(),
        };
        self.transact(None, &work).await
    }

    pub(super) async fn users_with_alerts(&self) -> Result<Vec<String>, StoreError> {
        let alerts = self.alerts();
        let users = alerts.distinct("user", doc! { "is_open": true });
        names(limited(async { users.await }).await?)
    }

    /// The oldest first, without those that cannot be read.
    pub async fn open_alerts(&self, user: &str) -> Result<Vec<SavedAlert>, StoreError> {
        let alerts = self.alerts();
        let filter = doc! { "user": user, "is_open": true };
        let order = doc! { "first_at": 1, "_id": 1 };
        let found = limited(async {
            let cursor = alerts.find(filter).sort(order).await?;
            self.found(("alerts", &["account"]), cursor).await
        });
        let rows: Vec<SavedAlert> = found.await?.rows.into_iter().map(saved).collect();
        let all: Vec<Alert> = rows.iter().flat_map(|row| row.parts.clone()).collect();
        let rows = rows.into_iter().map(|row| {
            let alert = with_all(row.alert, &row.parts, &all);
            SavedAlert { alert, ..row }
        });
        Ok(rows.collect())
    }

    /// The same with their IDs, and with what is known of those that cannot be read.
    pub(crate) async fn shown_alerts(&self, user: &str) -> Result<Vec<ShownAlert>, StoreError> {
        let alerts = self.alerts().clone_with_type::<Document>();
        let find = alerts.find(doc! { "user": user, "is_open": true });
        let find = find.sort(doc! { "first_at": 1, "_id": 1 });
        let rows = limited(async { all(find.await?).await }).await?;
        Ok(rows.into_iter().map(ShownAlert::new).collect())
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
        self.change_each(user, &changes.raised, write, now, session)
            .await
    }

    /// Raises these, or ends those that are about 0 units.
    pub(super) async fn change_each(
        &self,
        user: &str,
        alerts: &[Alert],
        write: ObjectId,
        now: DateTime<Utc>,
        session: &mut ClientSession,
    ) -> Result<(), Failure> {
        for alert in alerts {
            self.write_alert(user, alert, write, now, session).await?;
        }
        Ok(())
    }

    /// The open alerts about units of a setup, each of its parts as one.
    pub(super) async fn alerts_about_units(
        &self,
        user: &str,
        setup_id: &str,
        session: &mut ClientSession,
    ) -> Result<Vec<Alert>, Failure> {
        let all = self.all_about_units(user, session).await?.into_iter();
        let own = all.filter(|alert| alert.setup_id.as_deref() == Some(setup_id));
        Ok(own.collect())
    }

    /// The same of every setup.
    async fn all_about_units(
        &self,
        user: &str,
        session: &mut ClientSession,
    ) -> Result<Vec<Alert>, Failure> {
        let kinds = KINDS.iter().map(to_bson).collect::<Result<Vec<_>, _>>()?;
        let filter = doc! { "user": user, "is_open": true, "kind": { "$in": kinds } };
        let rows = self.alert_rows(filter, session).await?;
        let parts = rows
            .iter()
            .flat_map(|row| row.parts.iter().map(|part| part.alert(row)));
        // Those about lost entries have the same kind as those about lost exits.
        Ok(parts.filter(Alert::is_worked_out).collect())
    }

    /// Alerts about units that were just saved, as the user is told them.
    pub(super) async fn as_told(
        &self,
        user: &str,
        saved: Vec<Alert>,
        session: &mut ClientSession,
    ) -> Result<Vec<Alert>, Failure> {
        if saved.is_empty() {
            return Ok(saved);
        }
        let all = self.all_about_units(user, session).await?;
        let told = saved.into_iter().map(|alert| {
            let own = [alert.clone()];
            with_all(alert, &own, &all)
        });
        Ok(told.collect())
    }

    /// True when the call with this mark has changed an alert.
    pub(super) async fn is_alert_of(
        &self,
        user: &str,
        write: ObjectId,
        session: &mut ClientSession,
    ) -> Result<bool, Failure> {
        // Whether it can be read makes no difference here.
        let alerts = self.alerts().clone_with_type::<Document>();
        let own = alerts.find_one(doc! { "user": user, "write": write });
        Ok(own.session(session).await?.is_some())
    }

    /// Closes an alert that is still as it was read. Otherwise it is a `Conflict`: the
    /// user has not seen what it says now.
    pub(super) async fn close_as_read(
        &self,
        by: Writer<'_>,
        seen: &SavedAlert,
        session: &mut ClientSession,
    ) -> Result<(), Failure> {
        let same = is_open_about(by.user, &seen.alert)?;
        let rows = self.alert_rows(same, session).await?;
        let is_seen = |row: &&AlertRow| {
            let parts = row.parts.iter().map(|part| part.alert(row));
            date(row.at) == seen.at && parts.eq(seen.parts.iter().cloned())
        };
        let row = rows.iter().find(is_seen).ok_or(StoreError::Conflict)?;
        self.keep(row, &[], by.write, by.now, session).await
    }

    /// The most units of its position that the user was asked to exit since this
    /// exit was given. The alert can be over by now: the user may have read it
    /// before.
    pub(super) async fn asked_to_exit(
        &self,
        user: &str,
        exit: &Copy,
        session: &mut ClientSession,
    ) -> Result<i64, Failure> {
        let kinds = [AlertKind::ExitNeeded, AlertKind::LateFillNotExited];
        let kinds = kinds.iter().map(to_bson).collect::<Result<Vec<_>, _>>()?;
        let filter = doc! {
            "user": user,
            "kind": { "$in": kinds },
            "account": &exit.follower.0,
            "key": to_bson(&exit.key)?,
            "at": { "$gte": bson_date(exit.created_at) },
        };
        let rows = self.alert_rows(filter, session).await?;
        let is_asked = |part: &&Part| {
            let is_own = part.setup_id.as_ref() == Some(&exit.setup_id);
            is_own && part.cause.as_ref().is_some_and(Cause::is_for_the_user)
        };
        let parts = rows.iter().flat_map(|row| &row.parts).filter(is_asked);
        Ok(parts.filter_map(|part| part.units).max().unwrap_or(0))
    }

    /// What the call with this mark has raised and is still open.
    pub(super) async fn raised_by(
        &self,
        user: &str,
        write: ObjectId,
        session: &mut ClientSession,
    ) -> Result<Vec<Alert>, Failure> {
        let filter = doc! { "user": user, "is_open": true };
        let rows = self.alert_rows(filter, session).await?;
        let own = rows.iter().flat_map(|row| {
            let own = row.parts.iter().filter(|part| part.write == write);
            own.map(|part| part.alert(row))
        });
        let own = own.collect();
        self.as_told(user, own, session).await
    }

    async fn alert_rows(
        &self,
        filter: Document,
        session: &mut ClientSession,
    ) -> Result<Vec<AlertRow>, Failure> {
        let alerts = self.alerts();
        let cursor = alerts.find(filter).session(&mut *session).await?;
        Ok(self.readable("alerts", cursor, session).await?)
    }

    async fn solve(
        &self,
        user: &str,
        solved: &Solved,
        write: ObjectId,
        now: DateTime<Utc>,
        session: &mut ClientSession,
    ) -> Result<(), Failure> {
        let filter = solved_filter(user, solved)?;
        for row in self.alert_rows(filter, session).await? {
            let is_open = |part: &&Part| !is_solved(part, solved);
            let left: Vec<Part> = row.parts.iter().filter(is_open).cloned().collect();
            self.keep(&row, &left, write, now, session).await?;
        }
        Ok(())
    }

    /// Ends all other parts of the row.
    async fn keep(
        &self,
        row: &AlertRow,
        left: &[Part],
        write: ObjectId,
        now: DateTime<Utc>,
        session: &mut ClientSession,
    ) -> Result<(), Failure> {
        if left == row.parts {
            return Ok(());
        }
        let change = match left.is_empty() {
            true => doc! { "is_open": false, "closed_at": bson_date(now), "write": write },
            false => doc! { "parts": to_bson(&left)?, "write": write },
        };
        let alerts = self.alerts();
        let update = alerts.update_one(doc! { "_id": row.id }, doc! { "$set": change });
        update.session(session).await?;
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
        let same = is_open_about(user, alert)?;
        let alerts = self.alerts();
        let open = alerts.clone_with_type::<Document>();
        let open = open.find_one(same.clone()).session(&mut *session).await?;
        let open = open.and_then(|row| AlertRow::mended(row, user, alert, now));
        let others = open
            .as_ref()
            .map_or_else(Vec::new, |row| others(row, alert));
        if alert.is_over() {
            return match open {
                Some(row) => self.keep(&row, &others, write, now, session).await,
                None => Ok(()),
            };
        }
        let parts: Vec<Part> = others
            .into_iter()
            .chain([Part::new(alert, write)])
            .collect();
        let (first_at, count) = match &open {
            Some(row) => (row.first_at, row.count.saturating_add(1)),
            None => (bson_date(now), 1),
        };
        let new = doc! {
            "$set": {
                "parts": to_bson(&parts)?,
                "at": bson_date(now),
                "first_at": first_at,
                "count": count,
                "write": write,
            },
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
    /// When that which is raised began, if it was before now.
    since: Option<DateTime<Utc>>,
    write: ObjectId,
}

impl Work for SaveAlerts<'_> {
    type Done = ();

    async fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> Result<Option<()>, Failure> {
        let is_saved = store.is_alert_of(self.user, self.write, session).await?;
        Ok(is_saved.then_some(()))
    }

    async fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> Result<(), Failure> {
        store
            .write_alerts(self.user, self.changes, self.write, now, session)
            .await?;
        if let Some(since) = self.since {
            let own = doc! { "user": self.user, "write": self.write };
            let earlier = doc! { "$min": { "first_at": bson_date(since) } };
            let alerts = store.alerts();
            alerts.update_one(own, earlier).session(session).await?;
        }
        Ok(())
    }
}

impl AlertRow {
    /// The open row that an alert belongs to. Of one that cannot be read it keeps
    /// each part that can be, so that the user can still be told the new one.
    fn mended(row: Document, user: &str, alert: &Alert, now: DateTime<Utc>) -> Option<AlertRow> {
        let id = row.get_object_id("_id").ok()?;
        let parts = row.get_array("parts").cloned().unwrap_or_default();
        let parts = parts
            .into_iter()
            .filter_map(|part| deserialize_from_bson(part).ok());
        let (parts, date) = (parts.collect(), |name| row.get_datetime(name).ok().copied());
        let at = date("at").unwrap_or(bson_date(now));
        Some(AlertRow {
            id,
            user: user.to_string(),
            kind: alert.kind,
            account: alert.account.clone(),
            key: alert.key.clone(),
            parts,
            count: row.get_i64("count").unwrap_or_default(),
            first_at: date("first_at").unwrap_or(at),
            at,
            is_open: true,
            closed_at: None,
            write: row.get_object_id("write").unwrap_or(id),
        })
    }
}

/// The parts that this alert does not take the place of.
fn others(row: &AlertRow, alert: &Alert) -> Vec<Part> {
    let is_other = |part: &&Part| !is_about_the_same(&part.alert(row), alert);
    row.parts.iter().filter(is_other).cloned().collect()
}

impl Part {
    fn new(alert: &Alert, write: ObjectId) -> Part {
        Part {
            copy_id: alert.copy_id.clone(),
            setup_id: alert.setup_id.clone(),
            text: alert.text.clone(),
            units: alert.units,
            is_sold: Some(alert.is_sold),
            lead_holds: alert.lead_holds,
            uncounted: alert.uncounted,
            cause: alert.cause.clone(),
            unsaved: alert.unsaved.clone(),
            write,
        }
    }

    fn is_sold(&self) -> bool {
        self.is_sold.unwrap_or_else(|| self.text.contains(SOLD))
    }

    fn alert(&self, row: &AlertRow) -> Alert {
        Alert {
            kind: row.kind,
            setup_id: self.setup_id.clone(),
            account: row.account.clone(),
            key: row.key.clone(),
            copy_id: self.copy_id.clone(),
            text: bare(&self.text).to_string(),
            units: self.units,
            is_sold: self.is_sold(),
            lead_holds: self.lead_holds,
            uncounted: self.uncounted,
            cause: self.cause.clone(),
            unsaved: self.unsaved.clone(),
        }
    }
}

/// The one open row for all that is told with this kind, account and key.
fn is_open_about(user: &str, alert: &Alert) -> Result<Document, StoreError> {
    Ok(doc! {
        "user": user,
        "is_open": true,
        "kind": to_bson(&alert.kind)?,
        "account": to_bson(&alert.account)?,
        "key": to_bson(&alert.key)?,
    })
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
        "kind": { "$in": kinds },
    };
    if let Some(account) = &solved.account {
        filter.insert("account", &account.0);
    }
    if let Some(key) = &solved.key {
        filter.insert("key", to_bson(key)?);
    }
    Ok(filter)
}

fn saved(row: AlertRow) -> SavedAlert {
    let newest = row.parts.last();
    let texts: Vec<&str> = row.parts.iter().map(|part| bare(&part.text)).collect();
    let copy_ids = row.parts.iter().filter_map(|part| part.copy_id.clone());
    let parts = row.parts.iter().map(|part| part.alert(&row)).collect();
    SavedAlert {
        parts,
        copy_ids: copy_ids.collect(),
        count: row.count,
        first_at: date(row.first_at),
        at: date(row.at),
        alert: Alert {
            kind: row.kind,
            setup_id: newest.and_then(|part| part.setup_id.clone()),
            copy_id: newest.and_then(|part| part.copy_id.clone()),
            text: texts.join("\n"),
            units: units_of(&row.parts),
            is_sold: newest.is_some_and(Part::is_sold),
            lead_holds: newest.and_then(|part| part.lead_holds),
            uncounted: row.parts.iter().map(|part| part.uncounted).sum(),
            cause: newest.and_then(|part| part.cause.clone()),
            unsaved: newest.map_or_else(Vec::new, |part| part.unsaved.clone()),
            account: row.account,
            key: row.key,
        },
    }
}

/// With the sentence about all units of the position. `own` are its texts, and `all`
/// those of every open alert.
fn with_all(alert: Alert, own: &[Alert], all: &[Alert]) -> Alert {
    match in_all(own, all) {
        Some(sentence) => Alert {
            text: format!("{}\n{sentence}", alert.text),
            ..alert
        },
        None => alert,
    }
}

/// None as well when some were bought and others sold: there is no sum of those.
fn units_of(parts: &[Part]) -> Option<i64> {
    let is_one_side = parts
        .windows(2)
        .all(|two| two[0].is_sold() == two[1].is_sold());
    parts
        .iter()
        .map(|part| part.units.filter(|_| is_one_side))
        .sum()
}

fn to_bson(value: &impl Serialize) -> Result<Bson, StoreError> {
    let bson = serialize_to_bson(value);
    bson.map_err(|_| StoreError::Database("an alert cannot be written".to_string()))
}
