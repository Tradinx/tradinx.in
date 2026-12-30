//! Pausing and resuming a setup or a follower, and stopping a follower. A pause stops
//! only entries: exits go on. A follower that has stopped gets no exits either.

use std::collections::BTreeSet;
use std::fmt;

use chrono::NaiveDate;
use tokio::sync::oneshot;
use tradinx_core::{
    put_aside, AccountId, Book, Follower, FollowerState, NotYet, PositionKey, Setup, SetupState,
    Step, Whose,
};

use super::begin::NotReady;
use super::conflicts::Conflicts;
use super::daily::with_stops;
use super::exit_now::ExitNowError;
use super::numbers::{in_words, list, Unfit};
use super::state::UserLoop;
use crate::store::StoreError;

/// Copying goes on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Resumed {
    /// The follower has lost its limit today. It goes on by itself on this day.
    pub paused_until: Option<NaiveDate>,
}

/// Nothing was changed.
#[derive(Clone, Debug, PartialEq)]
pub enum StateError {
    NotReady(NotReady),
    /// The setup does not exist.
    NotFound,
    /// The account does not follow in this setup.
    NoFollower,
    /// The setup is off.
    IsOff,
    /// Of a pause. After it, exits would go on for units that nobody has looked at.
    HasStopped,
    /// Everything of the follower is being exited, and then it stops.
    IsLeaving,
    /// Of "Exit all": the same as for "Exit now". Ask again with these numbers.
    DoesNotFit(Vec<Unfit>),
    /// Of "Exit all": not one of the positions could be exited now.
    CannotExit(ExitNowError),
    /// Copied units are still open, and no rule would exit them any more. The user must
    /// know that first.
    HoldsCopied,
    NotYet(NotYet),
    /// It takes longer than a request may wait. Asking again gives the result.
    GoesOn,
    Store(StoreError),
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            StateError::NotReady(why) => return why.fmt(f),
            StateError::NotYet(why) => return why.fmt(f),
            StateError::Store(error) => return error.fmt(f),
            StateError::NotFound => "The setup does not exist.",
            StateError::NoFollower => "This account is not a follower of the setup.",
            StateError::IsOff => "The setup is off. Turn it on to copy.",
            StateError::HasStopped => "This follower has stopped, so there is nothing to pause.",
            StateError::IsLeaving => {
                "Everything of this follower is being exited, and then it stops. Wait for that, or \
                 stop it now."
            }
            StateError::CannotExit(why) => return why.fmt(f),
            StateError::DoesNotFit(places) => {
                let counted = |place: &Unfit| {
                    format!("the setups count {} there", in_words(place.would_count))
                };
                list(f, places, counted)?;
                "If you have exited these units already, stop this follower instead. If you \
                 confirm this, all that the setup counts is exited as far as the account holds it, \
                 also units of your own."
            }
            StateError::HoldsCopied => {
                "This follower still has copied units that count as open. They are not exited with \
                 the lead any more after this. Exit them yourself, or with \"Exit now\" once an \
                 alert names them. If you know that, do it all the same."
            }
            StateError::GoesOn => "This takes longer. Ask again in a minute.",
        };
        f.write_str(text)
    }
}

impl std::error::Error for StateError {}

impl From<StoreError> for StateError {
    fn from(error: StoreError) -> StateError {
        match error {
            StoreError::NotFound => StateError::NotFound,
            StoreError::Unavailable | StoreError::Conflict => {
                StateError::NotReady(NotReady::DatabaseAway)
            }
            error => StateError::Store(error),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    PauseSetup,
    ResumeSetup,
    Pause(AccountId),
    Resume {
        account: AccountId,
        user_knows: bool,
    },
    Stop {
        account: AccountId,
        user_knows: bool,
    },
}

pub struct ChangeState {
    pub setup_id: String,
    pub action: Action,
    pub answer: oneshot::Sender<Result<Resumed, StateError>>,
}

impl UserLoop {
    pub(super) async fn on_change_state(&mut self, request: ChangeState) -> Result<(), StoreError> {
        let mut conflicts = Conflicts::default();
        let answer = loop {
            match self.change_state(&request).await {
                Err(StateError::Store(StoreError::Conflict)) if conflicts.can_go_on() => {
                    conflicts.wait().await;
                }
                Err(StateError::Store(error @ StoreError::LeaseLost)) => return Err(error),
                Err(StateError::Store(error)) => break Err(error.into()),
                answer => break answer,
            }
        };
        // Nobody waits for the answer any more when this fails.
        let _ = request.answer.send(answer);
        Ok(())
    }

    async fn change_state(&mut self, request: &ChangeState) -> Result<Resumed, StateError> {
        if self.ctx.removed.is_not_off(&request.setup_id) {
            return Err(StateError::NotReady(NotReady::BeingTurnedOff));
        }
        let (store, user) = (self.ctx.store.clone(), self.ctx.user.clone());
        let setup = store.setup(&user, &request.setup_id).await?;
        let setup = setup.ok_or(StateError::NotFound)?;
        let after = self.after(&setup, &request.action).await?;
        if request.answer.is_closed() {
            // Whoever asked has gone, and would not know that it was done.
            return Err(StateError::GoesOn);
        }
        if after == setup {
            return Ok(done(&request.action, &after));
        }
        self.tell_stops(&setup, &after).await?;
        if let Action::Resume { account, .. } = &request.action {
            self.put_all_aside(&setup, account).await?;
        }
        store.change_setup(&user, &setup, &after).await?;
        Ok(done(&request.action, &after))
    }

    async fn after(&mut self, setup: &Setup, action: &Action) -> Result<Setup, StateError> {
        Ok(match action {
            Action::PauseSetup => with_setup_state(setup, SetupState::Paused)?,
            Action::ResumeSetup => with_setup_state(setup, SetupState::On)?,
            Action::Pause(account) => {
                match state_of(setup, account)? {
                    FollowerState::Stopped => return Err(StateError::HasStopped),
                    FollowerState::Leaving { .. } => return Err(StateError::IsLeaving),
                    FollowerState::On | FollowerState::Paused { .. } => {}
                }
                with_state(setup, account, FollowerState::Paused { until: None })
            }
            Action::Resume {
                account,
                user_knows,
            } => self.resumed(setup, account, *user_knows).await?,
            Action::Stop {
                account,
                user_knows,
            } => {
                let is_new = *state_of(setup, account)? != FollowerState::Stopped;
                if is_new && !user_knows && self.copied_of(setup, account).await?.is_some() {
                    return Err(StateError::HoldsCopied);
                }
                with_state(setup, account, FollowerState::Stopped)
            }
        })
    }

    /// One that has lost its limit today is paused until tomorrow instead.
    async fn resumed(
        &mut self,
        setup: &Setup,
        account: &AccountId,
        user_knows: bool,
    ) -> Result<Setup, StateError> {
        let today = self.today();
        match state_of(setup, account)? {
            FollowerState::Paused { until: Some(day) } if *day > today => return Ok(setup.clone()),
            FollowerState::Leaving { .. } => return Err(StateError::IsLeaving),
            FollowerState::Stopped
                if !user_knows && self.copied_of(setup, account).await?.is_some() =>
            {
                return Err(StateError::HoldsCopied);
            }
            _ => {}
        }
        let on = with_state(setup, account, FollowerState::On);
        Ok(with_stops(&on, &self.days_of(today).await?, today))
    }

    /// The book, when this account has units in it that the rules exit as long as it
    /// copies, or an order that can still add some. Those that go only by hand are the
    /// same before and after a stop.
    async fn copied_of(
        &self,
        setup: &Setup,
        account: &AccountId,
    ) -> Result<Option<Book>, StateError> {
        if setup.state == SetupState::Off {
            // Nothing is exited with the lead before the next book.
            return Ok(None);
        }
        let book = self.ctx.store.book(&self.ctx.user, &setup.id).await?;
        Ok(book.filter(|book| has_copied(book, account)))
    }

    /// The user can have exited what a follower that has stopped still had, and nobody
    /// has compared that. So no rule exits it when copying goes on.
    async fn put_all_aside(&self, setup: &Setup, account: &AccountId) -> Result<(), StateError> {
        if *state_of(setup, account)? != FollowerState::Stopped {
            return Ok(());
        }
        let Some(book) = self.copied_of(setup, account).await? else {
            return Ok(());
        };
        let keys: Vec<PositionKey> = keys_of(&book, account);
        let after = keys.iter().try_fold(book.clone(), |book, key| {
            put_aside(&book, account, key, Whose::All)
        });
        let after = after.map_err(StateError::NotYet)?;
        if after == book {
            return Ok(());
        }
        let step = Step {
            book: after,
            fill: None,
            copies: Vec::new(),
            late_price: None,
        };
        Ok(self.ctx.save_step(setup, book.version, &step).await?)
    }
}

fn done(action: &Action, after: &Setup) -> Resumed {
    let Action::Resume { account, .. } = action else {
        return Resumed::default();
    };
    let paused_until = match state_of(after, account) {
        Ok(FollowerState::Paused { until }) => *until,
        _ => None,
    };
    Resumed { paused_until }
}

fn with_setup_state(setup: &Setup, state: SetupState) -> Result<Setup, StateError> {
    match setup.state {
        SetupState::Off => Err(StateError::IsOff),
        SetupState::On | SetupState::Paused => Ok(Setup {
            state,
            ..setup.clone()
        }),
    }
}

pub(super) fn state_of<'a>(
    setup: &'a Setup,
    account: &AccountId,
) -> Result<&'a FollowerState, StateError> {
    let mut followers = setup.followers.iter();
    let found = followers.find(|row| row.account == *account);
    found.map(|row| &row.state).ok_or(StateError::NoFollower)
}

pub(super) fn with_state(setup: &Setup, account: &AccountId, state: FollowerState) -> Setup {
    let followers = setup.followers.iter().map(|row| Follower {
        state: match row.account == *account {
            true => state.clone(),
            false => row.state.clone(),
        },
        ..row.clone()
    });
    Setup {
        followers: followers.collect(),
        ..setup.clone()
    }
}

fn has_copied(book: &Book, account: &AccountId) -> bool {
    let mut held = book.held.iter();
    let mut exiting = book.exiting.iter();
    let mut waiting = book.waiting.iter();
    let mut in_doubt = book.in_doubt.iter();
    held.any(|row| row.account == *account && row.units != 0)
        || exiting.any(|row| row.account == *account && !row.is_by_hand)
        || waiting.any(|row| row.account == *account)
        || in_doubt.any(|row| row.account == *account && !row.is_by_hand)
}

/// Every position of the account that this book knows something of.
pub(super) fn keys_of(book: &Book, account: &AccountId) -> Vec<PositionKey> {
    let held = book.held.iter().chain(&book.by_hand);
    let held = held.map(|row| (&row.account, &row.key));
    let exiting = book.exiting.iter().map(|row| (&row.account, &row.key));
    let waiting = book.waiting.iter().map(|row| (&row.account, &row.key));
    let in_doubt = book.in_doubt.iter().map(|row| (&row.account, &row.key));
    let all = held.chain(exiting).chain(waiting).chain(in_doubt);
    let keys = all.filter(|(of, _)| *of == account).map(|(_, key)| key);
    keys.cloned().collect::<BTreeSet<_>>().into_iter().collect()
}
