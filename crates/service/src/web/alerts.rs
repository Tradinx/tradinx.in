//! What the user must know.

use std::cmp::Reverse;

use axum::extract::State;
use axum::Extension;
use chrono::{DateTime, Utc};
use serde::Serialize;

use super::guard::User;
use super::look::Look;
use super::views::camel;
use super::{ok, Answer, Shared};
use crate::alerts::{AlertKind, SavedAlert};
use crate::store::ShownAlert;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AlertView {
    id: String,
    /// Which version of it this is.
    seen: String,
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
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
enum Can {
    BrokerLogin,
    CirrusLogin,
}

pub async fn list(State(shared): State<Shared>, Extension(User(user)): Extension<User>) -> Answer {
    let alerts = shared.desk.store.shown_alerts(&user).await?;
    let look = Look::at(&shared, &user).await?;
    let now = shared.desk.clock.now();
    let mut views: Vec<_> = alerts.iter().map(|row| view(row, &look, now)).collect();
    views.sort_by_key(|view| (!view.is_urgent, Reverse(view.at)));
    ok(&views)
}

fn view(row: &ShownAlert, look: &Look, now: DateTime<Utc>) -> AlertView {
    let Some(saved) = &row.saved else {
        return unreadable(row, look, now);
    };
    let alert = &saved.alert;
    let about = about(alert.kind);
    AlertView {
        id: row.id.clone(),
        seen: seen(row, saved, look),
        kind: camel(&alert.kind),
        is_urgent: about.is_urgent,
        title: about.title,
        text: look.text(&alert.text),
        setup: alert.setup_id.clone(),
        account: alert.account.as_ref().map(|id| look.numbers.id(id)),
        since: saved.first_at,
        at: saved.at,
        can: match alert.kind {
            AlertKind::LoginNeeded => vec![Can::BrokerLogin],
            AlertKind::AccessRemoved => vec![Can::CirrusLogin],
            _ => Vec::new(),
        },
    }
}

/// Everything that the user could have read in it.
fn seen(row: &ShownAlert, saved: &SavedAlert, look: &Look) -> String {
    let alert = &saved.alert;
    let (at, count) = (saved.at.timestamp_millis(), saved.count);
    let read = format!("{}/{at}/{count}/{:?}/{}", row.id, alert.units, alert.text);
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
        AlertKind::LeftBehind => ("Units from before may still be open", true),
        AlertKind::LeftBehindClosed => ("Units from before were closed late", true),
    };
    About { title, is_urgent }
}
