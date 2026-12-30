//! Turning a setup off, and creating and changing one. The database is enough
//! for both, so neither needs the feed or an access.

use std::fmt;

use tokio::sync::oneshot;
use tradinx_core::{AccountId, Follower, Setup, SetupError, SetupState};

use super::super::{left_open, LeftOpen};
use super::begin::NotReady;
use super::conflicts::Conflicts;
use super::state::UserLoop;
use crate::store::{SavedSetup, StoreError};

/// The setup is off.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnedOff {
    pub was_on: bool,
    /// It was being turned on, and that has ended.
    pub has_ended_a_start: bool,
    /// The copied units that no new exit closes any more.
    pub left_open: LeftOpen,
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
    /// must know that first. With them are those that an open order may still add,
    /// and those that an exit may have closed.
    HoldsCopied(LeftOpen),
    /// Followers come and go only while the setup is off.
    NotOff,
    /// Everything that is saved for a setup is about one lead, which is this.
    OtherLead(AccountId),
    /// It is not what the user has seen any more.
    Changed,
    Invalid(SetupError),
    /// It takes longer than a request may wait. Asking again gives the result.
    GoesOn,
    Store(StoreError),
}

impl fmt::Display for ChangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChangeError::NotReady(why) => why.fmt(f),
            ChangeError::NotFound => write!(f, "The setup does not exist."),
            ChangeError::HoldsCopied(still) => {
                let open = (!still.open.is_empty()).then(|| {
                    format!(
                        "These copied units count as open: {}. Once the setup is off, nobody exits \
                         them any more, and you have to do it yourself.",
                        still.open.join(", ")
                    )
                });
                let texts: Vec<_> = open.into_iter().chain(still.notes(true)).collect();
                f.write_str(&texts.join("\n"))
            }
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
            ChangeError::Changed => write!(
                f,
                "The setup was changed meanwhile. Look at it as it is now before you change it."
            ),
            ChangeError::Invalid(error) => error.fmt(f),
            ChangeError::GoesOn => write!(f, "This takes longer. Ask again in a minute."),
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

/// Whether the setup may be there already.
#[derive(Clone, Debug, PartialEq)]
pub enum How {
    /// It is created, or the one with its ID is changed.
    Either,
    /// It must be a new one.
    Create,
    /// It must be there, as the user has seen it. What is on, paused or stopped can be
    /// different by now.
    Change(Box<SavedSetup>),
}

/// The state of the setup and those of its followers are not looked at.
pub struct Apply {
    pub wanted: Setup,
    /// None keeps the name that it has.
    pub name: Option<String>,
    pub how: How,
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
            left_open: LeftOpen::default(),
        };
        if !done.was_on {
            done.has_ended_a_start = self.end_turning_of(id);
            done.left_open = self.left_open(id).await;
            return Ok(done);
        }
        if !request.user_knows {
            let still = left_open(&store, &user, id).await?;
            if !still.is_empty() {
                return Err(ChangeError::HoldsCopied(still));
            }
        }
        let off = Setup {
            state: SetupState::Off,
            ..setup.clone()
        };
        store.change_setup(&user, &setup, &off).await?;
        // Followers work beside this loop, so only now the book tells all of it.
        done.left_open = self.left_open(id).await;
        Ok(done)
    }

    /// The setup is off whether this can be read or not.
    async fn left_open(&self, setup_id: &str) -> LeftOpen {
        let found = left_open(&self.ctx.store, &self.ctx.user, setup_id).await;
        found.unwrap_or_else(|error| {
            tracing::error!(setup_id, %error, "a book was not read");
            LeftOpen::unknown()
        })
    }

    /// A setup that could not be saved as off when the access was removed counts
    /// as off, and that is tried again all the time. Nothing else changes it
    /// before that.
    fn is_saved_as_it_counts(&self, setup_id: &str) -> Result<(), ChangeError> {
        match self.ctx.removed.is_not_off(setup_id) {
            true => Err(ChangeError::NotReady(NotReady::BeingTurnedOff)),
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
            let answer = self.apply(&request).await;
            if !is_to_repeat(&answer, &mut conflicts).await? {
                break answer;
            }
        };
        // Nobody waits for the answer any more when this fails.
        let _ = request.answer.send(answer);
        Ok(())
    }

    async fn apply(&self, request: &Apply) -> Result<Applied, ChangeError> {
        let (store, user) = (&self.ctx.store, &self.ctx.user);
        let (wanted, name) = (&request.wanted, request.name.as_deref());
        self.is_saved_as_it_counts(&wanted.id)?;
        let saved = match request.how {
            How::Create => None,
            How::Either | How::Change(_) => store.saved_setup(user, &wanted.id).await?,
        };
        let Some(saved) = saved else {
            if matches!(request.how, How::Change(_)) {
                return Err(ChangeError::NotFound);
            }
            let new = like(None, wanted);
            store.save_setup(user, None, &new, name).await?;
            return Ok(Applied::Created);
        };
        if matches!(&request.how, How::Change(seen) if seen.as_written() != saved.as_written()) {
            return Err(ChangeError::Changed);
        }
        let SavedSetup {
            setup: saved,
            name: saved_name,
        } = saved;
        if saved.lead != wanted.lead {
            return Err(ChangeError::OtherLead(saved.lead));
        }
        let after = like(Some(&saved), wanted);
        if after == saved && (name.is_none() || name == saved_name.as_deref()) {
            return Ok(Applied::Same);
        }
        if saved.state != SetupState::Off && accounts(&saved) != accounts(&after) {
            return Err(ChangeError::NotOff);
        }
        store.save_setup(user, Some(&saved), &after, name).await?;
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
