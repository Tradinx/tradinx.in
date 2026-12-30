//! What the user must know, and often do something about.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tradinx_core::{AccountId, PositionKey};

pub use crate::open::Cause;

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
    /// There has been no live feed for a while, so nothing new is copied.
    FeedLost,
    /// What the lead does cannot be saved for this setup, so nothing of it is
    /// copied, exits included. The account is the lead.
    CopyingFailed,
    /// The task that copies fails again and again, so nothing is copied in any
    /// setup, exits included.
    CopyingStopped,
    /// An order that was copied cannot be read, so nobody follows it.
    CopyUnreadable,
    DailyLoss,
    /// The position of the lead changed without an order.
    PositionChanged,
    /// A late fill closed units that the follower rightly held.
    HoldsLess,
    /// The account held fewer units than were copied when they were to go. The user has
    /// closed them, or units of their own on the other side hide them, and then they
    /// are still open. The setup does not count them any more.
    HeldFewer,
    /// The same when orders that TradinX has not placed explain all of them. Not urgent.
    ClosedElsewhere,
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
    /// Copied units may still be open from before the setup was turned on again
    /// or deleted. It does not know them any more, so nothing exits them, and
    /// only the user or an account that holds nothing ends this.
    LeftBehind,
    /// An order that showed up late has closed units that `LeftBehind` had named,
    /// or `ExitNeeded` or `LateFillNotExited` since its exit was given. Or an exit
    /// that had left has closed units after its follower was stopped.
    /// Nobody knows whether the user had exited those already. Then the order has
    /// closed units of their own, so only the user ends this.
    LeftBehindClosed,
    /// The follower has sold options and did not get the bought one that the lead has with
    /// them, or too few for its size, so nothing limits their loss. One for each series: its key is one of the
    /// sold contracts. It ends by itself once they are covered or gone.
    CoverMissing,
    /// An entry was left out: it would have closed units that are not copied. Nothing is
    /// open because of it. Not urgent.
    EntryLeftOut,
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
            | AlertKind::LeftBehind
            | AlertKind::HeldFewer
            | AlertKind::ClosedElsewhere
            | AlertKind::LeftBehindClosed => About::Copy,
            AlertKind::LoginNeeded
            | AlertKind::AccessRemoved
            | AlertKind::FeedLost
            | AlertKind::CopyingStopped => About::Account,
            AlertKind::ExitNeeded
            | AlertKind::PositionTurned
            | AlertKind::CopyingFailed
            | AlertKind::CopyUnreadable
            | AlertKind::DailyLoss
            | AlertKind::PositionChanged
            | AlertKind::HoldsLess
            | AlertKind::CoverMissing
            | AlertKind::EntryLeftOut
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
    /// How many copied units are open, or were closed for `LeftBehindClosed`. Such
    /// an alert is worked out with every save, and one about 0 units is over. None
    /// for all others.
    pub units: Option<i64>,
    /// True when these units were sold, so the user has to buy them back.
    #[serde(default)]
    pub is_sold: bool,
    /// What the lead holds at the broker, with its sign, for `PositionChanged`.
    /// Whoever chooses "Done" has seen this number. None for all others.
    #[serde(default)]
    pub lead_holds: Option<i64>,
    /// Units that an order may have closed and that the setup still counts as held,
    /// for `ExitedTooMuch`. They leave the book when the user says so. 0 for all
    /// others.
    #[serde(default)]
    pub uncounted: i64,
    /// Why nothing closes them.
    pub cause: Option<Cause>,
    /// Orders of the lead that could not be saved, by ID, with their filled
    /// units, for `CopyingFailed`. For `CopyUnreadable` the IDs of the copies. It
    /// is open until each of them is saved or read, or the user marks it as done.
    /// For `AccessRemoved` the setups that are not saved as off, by ID.
    /// Empty for all others.
    #[serde(default)]
    pub unsaved: Vec<(String, i64)>,
}

impl Alert {
    /// True for one that every save works out anew. A number can be missing
    /// only when nobody knows what an earlier book still owes.
    pub(crate) fn is_worked_out(&self) -> bool {
        self.units.is_some() || self.kind == AlertKind::LeftBehind
    }

    pub(crate) fn is_over(&self) -> bool {
        self.units == Some(0)
    }

    pub(crate) fn ended(&self) -> Alert {
        Alert {
            text: String::new(),
            units: Some(0),
            cause: None,
            ..self.clone()
        }
    }
}

/// An alert as it is saved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedAlert {
    /// As it was raised last. Its text names all that is still open.
    pub alert: Alert,
    /// Each of its texts as one, the newest last.
    pub parts: Vec<Alert>,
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
    /// None for every account, and for what is about none.
    pub account: Option<AccountId>,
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
