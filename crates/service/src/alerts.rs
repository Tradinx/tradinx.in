//! What the user must know, and often do something about.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tradinx_core::{AccountId, PositionKey};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlertKind {
    /// Copied units are still open, and nothing closes them by itself now.
    ExitNeeded,
    /// Nobody knows whether all of an order was placed. It is still looked for
    /// until the end of the day.
    UnknownResult,
    /// The account holds the other side, which is not from copying.
    PositionTurned,
    /// The user must log in to the broker again.
    LoginNeeded,
    /// The user must log in to Cirrus again.
    AccessRemoved,
    DailyLoss,
    /// The position of the lead changed without an order.
    PositionChanged,
    /// A late fill closed units that the follower rightly held.
    HoldsLess,
    /// Three cancels did not end an entry. It can still fill.
    StillOpen,
    /// An entry filled after it was given up, and no exit follows, because the
    /// follower does not copy any more.
    LateFillNotExited,
    /// Cirrus could not remove a stop or target of a position that was exited.
    /// It can still open a new one.
    ProtectionLeft,
    /// An order of an exit that was lost has shown up, and it closed more than
    /// was copied.
    ExitedTooMuch,
    /// Copied units may still be open from before the setup was turned on again.
    /// It does not know them any more, so nothing exits them, and only the user
    /// or an account that holds nothing ends this.
    LeftBehind,
}

/// What one text of an alert is about. A newer text takes the place of an older
/// one about the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum About {
    /// One entry or exit. The others stay open when it is solved.
    Copy,
    /// All units of a setup.
    Setup,
    /// The whole account.
    Account,
}

impl AlertKind {
    pub fn about(self) -> About {
        match self {
            AlertKind::UnknownResult
            | AlertKind::StillOpen
            | AlertKind::ProtectionLeft
            | AlertKind::ExitedTooMuch
            | AlertKind::LeftBehind => About::Copy,
            AlertKind::LoginNeeded | AlertKind::AccessRemoved => About::Account,
            AlertKind::ExitNeeded
            | AlertKind::PositionTurned
            | AlertKind::DailyLoss
            | AlertKind::PositionChanged
            | AlertKind::HoldsLess
            | AlertKind::LateFillNotExited => About::Setup,
        }
    }
}

/// A problem. Two with the same kind, account and key are the same one, and it
/// is open until everything that it is about is solved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alert {
    pub kind: AlertKind,
    pub setup_id: Option<String>,
    pub account: Option<AccountId>,
    pub key: Option<PositionKey>,
    pub copy_id: Option<String>,
    /// What happened, what is still open and what the user can do. Never holds
    /// a token.
    pub text: String,
}

/// An alert as it is saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedAlert {
    /// As it was raised last. Its text names all that is still open.
    pub alert: Alert,
    /// All copies that it is still about, the newest last.
    pub copy_ids: Vec<String>,
    /// How often it was raised since it is open.
    pub count: i64,
    pub first_at: DateTime<Utc>,
    pub at: DateTime<Utc>,
}

/// What is over. An open alert about it closes when it is about nothing else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Solved {
    pub kinds: Vec<AlertKind>,
    pub account: AccountId,
    /// None for every key of the account.
    pub key: Option<PositionKey>,
    /// None for every setup.
    pub setup_id: Option<String>,
    /// None for every copy.
    pub copy_id: Option<String>,
}

/// Alerts that are saved together with what they are about.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AlertChanges {
    pub solved: Vec<Solved>,
    pub raised: Vec<Alert>,
}
