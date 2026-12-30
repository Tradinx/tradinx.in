//! What the user must know.

use std::cmp::Reverse;

use axum::extract::State;
use axum::Extension;
use chrono::{DateTime, Utc};
use serde::Serialize;

use super::guard::User;
use super::labels::Known;
use super::look::Look;
use super::views::camel;
use super::wording::labels_in;
use super::{ok, Answer, Shared};
use crate::alerts::{AlertKind, SavedAlert};
use crate::run::{can_be_done, can_be_there, offers_exit};
use crate::store::{ShownAlert, StoreError};

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlertView {
    pub id: String,
    /// Which version of it this is.
    pub seen: String,
    kind: String,
    is_urgent: bool,
    title: &'static str,
    text: String,
    setup: Option<String>,
    account: Option<String>,
    since: DateTime<Utc>,
    at: DateTime<Utc>,
    can: Vec<Can>,
}

/// What the user can do about it here.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Can {
    Exit,
    Done,
    /// The units are not gone after all, so nothing changes.
    StillThere,
    BrokerLogin,
    CirrusLogin,
}

pub async fn list(State(shared): State<Shared>, Extension(User(user)): Extension<User>) -> Answer {
    let alerts = shared.desk.store.shown_alerts(&user).await?;
    let look = Look::at(&shared, &user).await?;
    let mut views = views(&shared, &look, &alerts).await;
    views.sort_by_key(|view| (!view.is_urgent, Reverse(view.at)));
    ok(&views)
}

pub async fn views(shared: &Shared, look: &Look, rows: &[ShownAlert]) -> Vec<AlertView> {
    let saved = rows.iter().filter_map(|row| row.saved.as_ref());
    let labels = labels_in(shared, look, saved).await;
    let now = shared.desk.clock.now();
    let views = rows.iter().map(|row| match &row.saved {
        Some(saved) => view(row, saved, look, &labels),
        None => unreadable(row, look, now),
    });
    views.collect()
}

/// The alert with this ID and how it is shown.
pub async fn one(
    shared: &Shared,
    look: &Look,
    id: &str,
) -> Result<Option<(ShownAlert, AlertView)>, StoreError> {
    let rows = shared.desk.store.shown_alerts(&look.user).await?;
    let Some(row) = rows.into_iter().find(|row| row.id == id) else {
        return Ok(None);
    };
    let view = views(shared, look, std::slice::from_ref(&row)).await.pop();
    Ok(view.map(|view| (row, view)))
}

fn view(row: &ShownAlert, saved: &SavedAlert, look: &Look, labels: &Known) -> AlertView {
    let alert = &saved.alert;
    let about = about(alert.kind);
    AlertView {
        id: row.id.clone(),
        seen: seen(row, saved, look),
        kind: camel(&alert.kind),
        is_urgent: about.is_urgent,
        title: about.title,
        text: labels.named_in(look.text(&alert.text)),
        setup: alert.setup_id.clone(),
        account: alert.account.as_ref().map(|id| look.numbers.id(id)),
        since: saved.first_at,
        at: saved.at,
        can: can(saved),
    }
}

fn can(saved: &SavedAlert) -> Vec<Can> {
    let (kind, is_ended_here) = (saved.alert.kind, can_be_done(saved));
    let all = [
        (offers_exit(kind), Can::Exit),
        (is_ended_here, Can::Done),
        (can_be_there(saved), Can::StillThere),
        (kind == AlertKind::LoginNeeded, Can::BrokerLogin),
        // Once the access is back, there is nothing to log in for.
        (
            kind == AlertKind::AccessRemoved && !is_ended_here,
            Can::CirrusLogin,
        ),
    ];
    let all = all.into_iter().filter(|(is_so, _)| *is_so);
    all.map(|(_, can)| can).collect()
}

/// Everything that the user could have read in it.
fn seen(row: &ShownAlert, saved: &SavedAlert, look: &Look) -> String {
    let alert = &saved.alert;
    let (at, count) = (saved.at.timestamp_millis(), saved.count);
    let numbers = (alert.units, alert.lead_holds, alert.uncounted);
    let read = format!("{}/{at}/{count}/{numbers:?}/{}", row.id, alert.text);
    look.numbers.opaque("alert", &read)
}

/// It may be about open units, so it is not passed over.
fn unreadable(row: &ShownAlert, look: &Look, now: DateTime<Utc>) -> AlertView {
    let at = row.at.or(row.first_at);
    let read = format!("{}/{at:?}", row.id);
    AlertView {
        id: row.id.clone(),
        seen: look.numbers.opaque("alert", &read),
        kind: "unreadable".to_string(),
        is_urgent: true,
        title: "An alert cannot be read",
        text: "TradinX has an alert for you that it cannot read, so nobody can say what it is \
               about. Look at the positions and open orders in your broker's app."
            .to_string(),
        setup: None,
        account: None,
        since: row.first_at.or(at).unwrap_or(now),
        at: at.unwrap_or(now),
        can: Vec::new(),
    }
}

struct About {
    title: &'static str,
    /// Units are open that nobody closes, or copying does not work.
    is_urgent: bool,
}

fn about(kind: AlertKind) -> About {
    let (title, is_urgent) = match kind {
        AlertKind::ExitNeeded => ("Copied units are still open", true),
        AlertKind::UnknownResult => ("Nobody knows what became of an order", true),
        AlertKind::PositionTurned => ("The account holds the other side", true),
        AlertKind::LoginNeeded => ("Log in to your broker again", true),
        AlertKind::AccessRemoved => ("Log in with Cirrus again", true),
        AlertKind::FeedLost => ("The live connection is lost", true),
        AlertKind::CopyingFailed => ("A setup copies nothing now", true),
        AlertKind::CopyingStopped => ("Nothing is copied now", true),
        AlertKind::CopyUnreadable => ("An order that was copied cannot be read", true),
        AlertKind::DailyLoss => ("The daily loss limit is reached", false),
        AlertKind::PositionChanged => ("The lead's position changed without an order", false),
        AlertKind::HoldsLess => ("The account holds less than was copied", false),
        AlertKind::HeldFewer => ("The account held fewer units than were copied", true),
        AlertKind::ClosedElsewhere => ("Copied units were closed by other orders", false),
        AlertKind::StillOpen => ("An order could not be cancelled", true),
        AlertKind::LateFillNotExited => ("An order has filled late", true),
        AlertKind::ProtectionLeft => ("A stop or target may still be there", true),
        AlertKind::ExitedTooMuch => ("More was exited than was copied", true),
        AlertKind::CoverMissing => ("Nothing limits the loss of sold options", true),
        AlertKind::EntryLeftOut => ("An entry was left out", false),
        AlertKind::LeftBehind => ("Units from before may still be open", true),
        AlertKind::LeftBehindClosed => ("Units from before were closed late", true),
    };
    About { title, is_urgent }
}
