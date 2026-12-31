use std::collections::BTreeSet;
use std::fmt;

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::types::{AccountId, Product, Segment};

const MAX_FOLLOWERS: usize = 20;
const HIGHEST_GAP_PCT: i64 = 10;
/// `Setup::combine_ms`, in milliseconds.
const SHORTEST_COMBINE: u32 = 100;
const LONGEST_COMBINE: u32 = 5_000;

/// How a follower's order size is worked out from the lead's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Size {
    Multiplier(Decimal),
    FixedLots(u32),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum FollowerState {
    On,
    Paused {
        until: Option<NaiveDate>,
    },
    Stopped,
    /// The user has asked at this time to exit everything. It gets no entries any more,
    /// and stops when the exits have ended.
    Leaving {
        since: DateTime<Utc>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SetupState {
    Off,
    On,
    Paused,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Follower {
    pub account: AccountId,
    pub size: Size,
    pub segments: BTreeSet<Segment>,
    pub products: BTreeSet<Product>,
    /// None: no limit. The same for the next three. A saved follower in which one is
    /// missing cannot be read: that is not the same as no limit.
    #[serde(deserialize_with = "Option::deserialize")]
    pub max_lots: Option<u32>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub daily_loss: Option<Decimal>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub max_delay_secs: Option<u32>,
    /// Percent of the price that the lead got. It is never less than one tick. Without
    /// it, entries go out at the market price.
    #[serde(deserialize_with = "Option::deserialize")]
    pub max_gap_pct: Option<Decimal>,
    pub state: FollowerState,
}

/// How far copying is stopped for an account. Each stops more than the one before
/// it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Halt {
    /// It gets exits. It may be paused.
    No,
    Stopped,
    /// It is not a follower of the setup any more.
    Removed,
    Off,
}

impl Setup {
    pub fn halt_of(&self, account: &AccountId) -> Halt {
        if self.state == SetupState::Off {
            return Halt::Off;
        }
        let mut followers = self.followers.iter();
        match followers.find(|row| row.account == *account) {
            None => Halt::Removed,
            Some(row) if row.state == FollowerState::Stopped => Halt::Stopped,
            Some(_) => Halt::No,
        }
    }

    /// How long fills of the lead are held back to be copied together.
    pub fn combine_time(&self) -> Option<TimeDelta> {
        let time = self.combine_ms.map(i64::from);
        time.map(TimeDelta::milliseconds)
    }

    /// True when this account still gets exits. A pause only stops entries.
    pub fn is_copying(&self, account: &AccountId) -> bool {
        self.halt_of(account) == Halt::No
    }
}

impl Follower {
    /// It copies everything, without any limit.
    pub fn new(account: AccountId, size: Size) -> Self {
        Follower {
            account,
            size,
            segments: BTreeSet::from([Segment::IntradayStocks, Segment::Futures, Segment::Options]),
            products: BTreeSet::from([Product::Mis, Product::Carryforward]),
            max_lots: None,
            daily_loss: None,
            max_delay_secs: None,
            max_gap_pct: None,
            state: FollowerState::On,
        }
    }
}

/// One lead account and the accounts that copy it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Setup {
    pub id: String,
    pub user: String,
    pub lead: AccountId,
    pub followers: Vec<Follower>,
    pub state: SetupState,
    /// So long after a fill of the lead its other fills are waited for, and the orders for
    /// the same position and side that fill in this time are copied as one. None: each
    /// order is copied on its own, at once.
    #[serde(default)]
    pub combine_ms: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SetupError {
    NoFollowers,
    TooManyFollowers,
    LeadIsFollower(AccountId),
    AlreadyFollows(AccountId),
    LeadInUse(AccountId),
    BadSize,
    BadLimit,
    BadCombineTime,
    ProductNotSupported(Product),
}

impl fmt::Display for SetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SetupError::NoFollowers => write!(f, "Add at least one follower."),
            SetupError::TooManyFollowers => {
                write!(f, "A setup can have at most {MAX_FOLLOWERS} followers.")
            }
            SetupError::LeadIsFollower(account) => {
                write!(
                    f,
                    "Account {} cannot be both a lead and a follower.",
                    account.0
                )
            }
            SetupError::AlreadyFollows(account) => {
                write!(f, "Account {} already follows a lead.", account.0)
            }
            SetupError::LeadInUse(account) => {
                write!(f, "Account {} already leads another setup.", account.0)
            }
            SetupError::BadSize => write!(f, "The size must be above 0."),
            SetupError::BadLimit => write!(
                f,
                "Limits must be above 0, and the price gap at most {HIGHEST_GAP_PCT} percent."
            ),
            SetupError::BadCombineTime => write!(
                f,
                "The time to combine orders must be {SHORTEST_COMBINE} to {LONGEST_COMBINE} \
                 milliseconds."
            ),
            SetupError::ProductNotSupported(product) => {
                write!(f, "The {product:?} product is not supported.")
            }
        }
    }
}

impl std::error::Error for SetupError {}

/// Checks a setup against the rules. `others` is the same user's other setups.
/// An entry with the same id is the saved copy of this one and is skipped.
pub fn validate(setup: &Setup, others: &[Setup]) -> Result<(), SetupError> {
    if setup.followers.is_empty() {
        return Err(SetupError::NoFollowers);
    }
    if setup.followers.len() > MAX_FOLLOWERS {
        return Err(SetupError::TooManyFollowers);
    }
    let others: Vec<&Setup> = others.iter().filter(|other| other.id != setup.id).collect();
    check_lead(&setup.lead, &others)?;
    check_follower_accounts(setup, &others)?;
    let is_time = |time: u32| (SHORTEST_COMBINE..=LONGEST_COMBINE).contains(&time);
    if !setup.combine_ms.is_none_or(is_time) {
        return Err(SetupError::BadCombineTime);
    }
    setup.followers.iter().try_for_each(check_follower)
}

fn check_lead(lead: &AccountId, others: &[&Setup]) -> Result<(), SetupError> {
    if others.iter().any(|other| other.lead == *lead) {
        return Err(SetupError::LeadInUse(lead.clone()));
    }
    if others.iter().any(|other| has_follower(other, lead)) {
        return Err(SetupError::LeadIsFollower(lead.clone()));
    }
    Ok(())
}

fn check_follower_accounts(setup: &Setup, others: &[&Setup]) -> Result<(), SetupError> {
    let mut listed = BTreeSet::new();
    for account in setup.followers.iter().map(|follower| &follower.account) {
        if *account == setup.lead || others.iter().any(|other| other.lead == *account) {
            return Err(SetupError::LeadIsFollower(account.clone()));
        }
        if !listed.insert(account) || others.iter().any(|other| has_follower(other, account)) {
            return Err(SetupError::AlreadyFollows(account.clone()));
        }
    }
    Ok(())
}

fn has_follower(setup: &Setup, account: &AccountId) -> bool {
    setup.followers.iter().any(|f| f.account == *account)
}

fn check_follower(follower: &Follower) -> Result<(), SetupError> {
    let is_size_valid = match &follower.size {
        Size::Multiplier(multiplier) => *multiplier > Decimal::ZERO,
        Size::FixedLots(lots) => *lots > 0,
    };
    if !is_size_valid {
        return Err(SetupError::BadSize);
    }
    let highest = Decimal::from(HIGHEST_GAP_PCT);
    let is_gap_valid = follower
        .max_gap_pct
        .is_none_or(|gap| gap > Decimal::ZERO && gap <= highest);
    if !is_gap_valid
        || follower.max_lots == Some(0)
        || follower
            .daily_loss
            .is_some_and(|loss| loss <= Decimal::ZERO)
        || follower.max_delay_secs == Some(0)
    {
        return Err(SetupError::BadLimit);
    }
    let unsupported = follower
        .products
        .iter()
        .find(|product| !product.is_supported() || product.choice() != **product);
    match unsupported {
        Some(product) => Err(SetupError::ProductNotSupported(*product)),
        None => Ok(()),
    }
}
