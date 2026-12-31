//! What a command and the running service say to each other: one JSON object in
//! a line each way. A question gets one answer. Only turning on, which takes
//! long, gets `Began` before it.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use tradinx_core::{CopyState, FollowerState, Side, SkipReason};

use crate::alerts::AlertKind;
use crate::run::LeftOpen;

/// A longer question is refused.
pub const LONGEST_QUESTION: usize = 64 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    /// None for the only user that there is.
    #[serde(default)]
    pub user: Option<String>,
    pub ask: Ask,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Ask {
    Accounts,
    Setups,
    Copies,
    Alerts,
    TurnOn {
        setup_id: String,
        /// The user knows that copied units are open, and leaves them so.
        leave_open: bool,
    },
    TurnOff {
        setup_id: String,
        leave_open: bool,
    },
    Apply {
        /// The setup file as it is, so that it is read in one place only.
        file: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// It is under way, and goes on when the command ends.
    Began,
    Accounts(Vec<AccountRow>),
    Setups(Vec<SetupRow>),
    /// The newest last.
    Copies(Vec<CopyRow>),
    Alerts(Vec<AlertRow>),
    TurnedOn {
        /// Followers that get no entries until they are logged in.
        not_logged_in: Vec<String>,
        /// Followers whose loss of today from before this does not count.
        #[serde(default)]
        loss_not_kept: Vec<String>,
    },
    TurnedOff {
        was_on: bool,
        has_ended_a_start: bool,
        /// The copied units that no new exit closes any more.
        left_open: LeftOpen,
    },
    Applied {
        setup_id: String,
        how: Applied,
    },
    Refused(Refusal),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Applied {
    Created,
    Changed,
    Same,
}

/// Why it was not done, for a program in `reason` and for a person in `text`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Refusal {
    pub reason: Reason,
    pub text: String,
    /// Of a setup file, for example `followers[0].max_lots`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// To choose from, when it was not said who asks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub users: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// The question cannot be read, is too long or came too slowly.
    BadQuestion,
    /// Too many questions at the same time.
    Busy,
    /// Nobody has logged in yet.
    NoUser,
    UnknownUser,
    SeveralUsers,
    /// It may work a little later.
    NotReady,
    /// The user must log in with Cirrus again.
    LoginNeeded,
    NotFound,
    AlreadyOn,
    NotOff,
    TurnedOff,
    CannotLead,
    UnknownFollower,
    /// A follower is not a paper account, and the service copies to no others.
    OnlyPaper,
    HoldsCopied,
    BadSetup,
    OtherLead,
    /// Somebody else has changed it since it was read.
    Changed,
    /// Nobody can say whether it was done.
    NoAnswerInTime,
    Failed,
}

impl Refusal {
    pub fn new(reason: Reason, text: impl ToString) -> Refusal {
        Refusal {
            reason,
            text: text.to_string(),
            field: None,
            users: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccountRow {
    pub id: String,
    /// None when Cirrus does not say it.
    pub broker: Option<String>,
    pub name: Option<String>,
    pub is_logged_in: bool,
    pub can_lead: bool,
    /// Why it could not be a follower of a new setup now. Empty when it could.
    pub not_a_follower: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SetupRow {
    /// None when not even that can be read.
    pub id: Option<String>,
    pub state: ShownState,
    /// None when it cannot be read.
    pub lead: Option<String>,
    pub followers: Vec<FollowerRow>,
    /// None when each order of the lead is copied on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub combine_ms: Option<u32>,
    pub left_open: LeftOpen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShownState {
    Off,
    On,
    Paused,
    /// It copies and exits nothing any more, and is not saved as off yet.
    BeingTurnedOff,
    /// Nobody knows it, because the setup cannot be read.
    Unreadable,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FollowerRow {
    pub account: String,
    pub state: FollowerState,
    pub multiplier: Option<Decimal>,
    pub fixed_lots: Option<u32>,
    /// None: no limit. The same for the next three.
    pub max_lots: Option<u32>,
    pub daily_loss: Option<Decimal>,
    pub max_delay_secs: Option<u32>,
    pub max_gap_pct: Option<Decimal>,
    /// Why it gets no entries whatever its state is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_out: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CopyRow {
    pub id: String,
    pub at: DateTime<Utc>,
    pub setup_id: String,
    pub follower: String,
    pub is_entry: bool,
    pub side: Side,
    pub instrument: String,
    pub units: i64,
    pub filled_units: i64,
    pub average_price: Option<Decimal>,
    pub state: CopyState,
    pub reason: Option<SkipReason>,
    /// The broker's own text.
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AlertRow {
    pub kind: AlertKind,
    pub setup_id: Option<String>,
    pub account: Option<String>,
    pub text: String,
    pub first_at: DateTime<Utc>,
    pub at: DateTime<Utc>,
}
