//! Turning a setup off, and creating and changing one. The database is enough
//! for both, so neither needs the feed or an access.

use std::fmt;

use tokio::sync::oneshot;
use tradinx_core::{AccountId, Follower, Setup, SetupError, SetupState};

use super::access_back::open_places;
use super::begin::NotReady;
use super::conflicts::Conflicts;
use super::state::UserLoop;
use crate::open::holds_copied;
use crate::store::StoreError;

/// The setup is off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnedOff {
    pub was_on: bool,
    /// It was being turned on, and that has ended.
    pub has_ended_a_start: bool,
    /// Copied units that nobody exits any more, a text for each position.
    pub left_open: Vec<String>,
}

/// What became of a setup that the user gave.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Applied {
    Created,
    Changed,
    /// It was like that already.
    Same,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ChangeError {
    /// It cannot be done now.
    NotReady(NotReady),
    NotFound,
    /// Copied units are still open, and nobody would exit them any more. The user
    /// must know that first. The texts name them. There are none when an order
    /// may still fill.
    HoldsCopied(Vec<String>),
    /// Followers come and go only while the setup is off.
    NotOff,
    /// Everything that is saved for a setup is about one lead, which is this.
    OtherLead(AccountId),
    Invalid(SetupError),
    Store(StoreError),
}

impl fmt::Display for ChangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChangeError::NotReady(why) => why.fmt(f),
            ChangeError::NotFound => write!(f, "The setup does not exist."),
            ChangeError::HoldsCopied(units) if units.is_empty() => write!(
                f,
                "An order of this setup is still open and may fill. Try again in a minute."
            ),
            ChangeError::HoldsCopied(units) => write!(
                f,
                "Copied units are still open: {}. Once the setup is off, nobody exits them any \
                 more, and you have to do it yourself.",
                units.join(", ")
            ),
            ChangeError::NotOff => write!(
                f,
                "Followers can only be added or removed while the setup is off. Turn it off first."
            ),
            ChangeError::OtherLead(lead) => write!(
                f,
                "The lead of this setup is account {} and cannot be changed. Make a setup with \
                 another id.",
                lead.0
            ),
            ChangeError::Invalid(error) => error.fmt(f),
            ChangeError::Store(StoreError::OtherLead) => write!(
                f,
                "A deleted setup with this id had another lead. Choose another id."
            ),
            ChangeError::Store(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for ChangeError {}

impl From<StoreError> for ChangeError {
    fn from(error: StoreError) -> ChangeError {
        match error {
            StoreError::Unavailable => ChangeError::NotReady(NotReady::DatabaseAway),
            StoreError::NotFound => ChangeError::NotFound,
            StoreError::Invalid(error) => ChangeError::Invalid(error),
            error => ChangeError::Store(error),
        }
    }
}

pub struct TurnOff {
    pub setup_id: String,
    pub user_knows: bool,
    pub answer: oneshot::Sender<Result<TurnedOff, ChangeError>>,
}

/// Creates the setup, or changes the one with its ID. Its state and those of its
/// followers are not looked at.
pub struct Apply {
    pub wanted: Setup,
    pub answer: oneshot::Sender<Result<Applied, ChangeError>>,
}

/// Whether the same is to be done again after this. An error ends the loop.
async fn is_to_repeat<T>(
    result: &Result<T, ChangeError>,
    conflicts: &mut Conflicts,
) -> Result<bool, StoreError> {
    match result {
        Err(ChangeError::Store(error @ StoreError::LeaseLost)) => Err(error.clone()),
        // A follower was paused meanwhile, for example.
        Err(ChangeError::Store(StoreError::Conflict | StoreError::Exists))
            if conflicts.can_go_on() =>
        {
            conflicts.wait().await;
            Ok(true)
        }
        _ => Ok(false),
    }
}

impl UserLoop {
    pub(super) async fn on_turn_off(&mut self, request: TurnOff) -> Result<(), StoreError> {
        if request.answer.is_closed() {
            // Whoever asked has gone, and would not know that it is off.
            return Ok(());
        }
        let mut conflicts = Conflicts::default();
        let answer = loop {
            let answer = self.turn_off(&request).await;
            if !is_to_repeat(&answer, &mut conflicts).await? {
                break answer;
            }
        };
        // Nobody waits for the answer any more when this fails.
        let _ = request.answer.send(answer);
        Ok(())
    }

    async fn turn_off(&mut self, request: &TurnOff) -> Result<TurnedOff, ChangeError> {
        let (store, user) = (self.ctx.store.clone(), self.ctx.user.clone());
        let id = &request.setup_id;
        self.is_saved_as_it_counts(id)?;
        let setup = store.setup(&user, id).await?.ok_or(StoreError::NotFound)?;
        let mut done = TurnedOff {
            was_on: setup.state != SetupState::Off,
            has_ended_a_start: false,
            left_open: Vec::new(),
        };
        if !done.was_on {
            done.has_ended_a_start = self.end_turning_of(id);
            return Ok(done);
        }
        if !request.user_knows {
            let book = store.book(&user, id).await?;
            if let Some(book) = book.filter(holds_copied) {
                return Err(ChangeError::HoldsCopied(open_places(&book)));
            }
        }
        let off = Setup {
            state: SetupState::Off,
            ..setup.clone()
        };
        store.change_setup(&user, &setup, &off).await?;
        // Followers work beside this loop, so only now the book tells all of it.
        done.left_open = match store.book(&user, id).await {
            Ok(book) => book.iter().flat_map(open_places).collect(),
            Err(error) => {
                tracing::error!(setup = id, %error, "a book was not read");
                Vec::new()
            }
        };
        Ok(done)
    }

    /// A setup that could not be saved as off when the access was removed counts
    /// as off, and that is tried again all the time. Nothing else changes it
    /// before that.
    fn is_saved_as_it_counts(&self, setup_id: &str) -> Result<(), ChangeError> {
        match self.ctx.removed.is_not_off(setup_id) {
            true => Err(ChangeError::NotReady(NotReady::DatabaseAway)),
            false => Ok(()),
        }
    }

    pub(super) async fn on_apply(&mut self, request: Apply) -> Result<(), StoreError> {
        if request.answer.is_closed() {
            // Whoever asked has gone, and would not know that it is saved.
            return Ok(());
        }
        let mut conflicts = Conflicts::default();
        let answer = loop {
            let answer = self.apply(&request.wanted).await;
            if !is_to_repeat(&answer, &mut conflicts).await? {
                break answer;
            }
        };
        // Nobody waits for the answer any more when this fails.
        let _ = request.answer.send(answer);
        Ok(())
    }

    async fn apply(&self, wanted: &Setup) -> Result<Applied, ChangeError> {
        let (store, user) = (&self.ctx.store, &self.ctx.user);
        self.is_saved_as_it_counts(&wanted.id)?;
        let Some(saved) = store.setup(user, &wanted.id).await? else {
            store.create_setup(user, &like(None, wanted)).await?;
            return Ok(Applied::Created);
        };
        if saved.lead != wanted.lead {
            return Err(ChangeError::OtherLead(saved.lead));
        }
        let after = like(Some(&saved), wanted);
        if after == saved {
            return Ok(Applied::Same);
        }
        if saved.state != SetupState::Off && accounts(&saved) != accounts(&after) {
            return Err(ChangeError::NotOff);
        }
        store.change_setup(user, &saved, &after).await?;
        Ok(Applied::Changed)
    }
}

fn accounts(setup: &Setup) -> Vec<&AccountId> {
    let mut accounts: Vec<_> = setup.followers.iter().map(|row| &row.account).collect();
    accounts.sort();
    accounts
}

/// The wanted setup with the states that are saved. What is new is off, with
/// followers that copy as soon as it is on.
fn like(saved: Option<&Setup>, wanted: &Setup) -> Setup {
    let fresh = |row: &Follower| {
        Follower::with_starting_limits(row.account.clone(), row.size.clone()).state
    };
    let followers = wanted.followers.iter().map(|row| {
        let mut before = saved.iter().flat_map(|setup| &setup.followers);
        let before = before.find(|old| old.account == row.account);
        Follower {
            state: before.map_or_else(|| fresh(row), |old| old.state.clone()),
            ..row.clone()
        }
    });
    Setup {
        followers: followers.collect(),
        state: saved.map_or(SetupState::Off, |setup| setup.state.clone()),
        ..wanted.clone()
    }
}
