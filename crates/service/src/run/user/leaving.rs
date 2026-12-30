//! "Exit all": everything that is copied for a follower is exited, and then it stops.
//! Until then it is `Leaving`, which is saved, so that a restart changes nothing. When an
//! exit fails the follower is paused instead, and an alert names what is left.
//!
//! Before that the positions are read beside the loop, as for "Exit now". A follower that
//! has stopped, or of a setup that is off, gets the exits too and is only stopped.

use chrono::{DateTime, Utc};
use tokio::sync::oneshot;
use tradinx_core::{
    open_units, plan_exit, put_aside, AccountId, Book, Copy, FollowerState, Halt, NotYet,
    PositionKey, Setup, Step, Whose,
};

use super::begin::NotReady;
use super::conflicts::Conflicts;
use super::done::{filled, position_of, Asked, Position, Reading, MOST_READS};
use super::exit_now::{ExitAsked, ExitNowError};
use super::numbers::Unfit;
use super::pausing::{keys_of, state_of, with_state, StateError};
use super::state::UserLoop;
use crate::open::copied_units;
use crate::store::StoreError;

/// What becomes of the exits is told by alerts and by the state of the follower.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AllAsked {
    /// Those that are on their way now.
    pub exits: Vec<(PositionKey, ExitAsked)>,
    /// An order can still fill. The exit of its position follows when that is over.
    pub is_waiting: bool,
}

pub struct ExitAll {
    pub setup_id: String,
    pub account: AccountId,
    /// The user has said yes to these.
    pub numbers_seen: Vec<Unfit>,
    pub asked_at: DateTime<Utc>,
    pub answer: oneshot::Sender<Result<AllAsked, StateError>>,
}

enum Next {
    Answer(AllAsked),
    /// These positions must be read first.
    Read(Vec<PositionKey>),
}

/// What is done in one step.
struct Round {
    book: Book,
    exits: Vec<(Copy, i64)>,
    /// An order can still fill.
    is_waiting: bool,
    /// Units that no exit of this will close any more.
    are_left: bool,
}

impl Round {
    fn is_over(&self) -> bool {
        self.exits.is_empty() && !self.is_waiting
    }
}

impl UserLoop {
    pub(super) async fn on_exit_all(&mut self, request: ExitAll) -> Result<(), StoreError> {
        self.go_on_with_all((request, 0), None).await
    }

    pub(super) async fn go_on_with_all(
        &mut self,
        (request, count): (ExitAll, u32),
        read: Option<Vec<Position>>,
    ) -> Result<(), StoreError> {
        let mut conflicts = Conflicts::default();
        let next = loop {
            match self.try_to_exit_all(&request, read.as_deref()).await {
                Err(StateError::Store(StoreError::Conflict)) if conflicts.can_go_on() => {
                    conflicts.wait().await;
                }
                Err(StateError::Store(error @ StoreError::LeaseLost)) => return Err(error),
                Err(StateError::Store(error)) => break Err(error.into()),
                next => break next,
            }
        };
        let answer = match next {
            Ok(Next::Answer(answer)) => Ok(answer),
            Ok(Next::Read(_)) if count >= MOST_READS => Err(StateError::NotYet(NotYet::OnItsWay)),
            Ok(Next::Read(keys)) => {
                let places = keys.into_iter().map(|key| (request.account.clone(), key));
                let places = places.collect();
                let (request, count) = (Asked::ExitAll(request), count + 1);
                self.read_positions(Reading { request, count }, places);
                return Ok(());
            }
            Err(why) => Err(why),
        };
        // Nobody waits for the answer any more when this fails.
        let _ = request.answer.send(answer);
        Ok(())
    }

    async fn try_to_exit_all(
        &mut self,
        request: &ExitAll,
        read: Option<&[Position]>,
    ) -> Result<Next, StateError> {
        let (store, user) = (self.ctx.store.clone(), self.ctx.user.clone());
        let (id, account) = (&request.setup_id, &request.account);
        if self.ctx.removed.is_not_off(id) {
            return Err(StateError::NotReady(NotReady::BeingTurnedOff));
        }
        let setup = store.setup(&user, id).await?.ok_or(StateError::NotFound)?;
        if matches!(state_of(&setup, account)?, FollowerState::Leaving { .. }) {
            // The first of two clicks does it all.
            let is_waiting = true;
            let exits = Vec::new();
            return Ok(Next::Answer(AllAsked { exits, is_waiting }));
        }
        let book = store.book(&user, id).await?;
        let keys = book.as_ref().map_or(Vec::new(), |book| {
            let mut keys = keys_of(book, account);
            keys.retain(|key| copied_units(book, account, key) != 0);
            keys
        });
        self.why_none_can_go(account, &keys).await?;
        if !keys.is_empty() {
            let Some(read) = read else {
                return Ok(Next::Read(keys));
            };
            if let Some(next) = self.compare_all(request, &keys, read).await? {
                return Ok(next);
            }
        }
        if request.answer.is_closed() {
            // Whoever asked has gone, and would not know that it was sent.
            return Err(StateError::GoesOn);
        }
        let answer = match setup.halt_of(account) {
            Halt::No => self.begin_to_leave(&setup, request).await?,
            _ => self.exit_what_is_left(&setup, request).await?,
        };
        Ok(Next::Answer(answer))
    }

    /// An error when not one of the positions could be exited now.
    async fn why_none_can_go(
        &self,
        account: &AccountId,
        keys: &[PositionKey],
    ) -> Result<(), StateError> {
        let mut first = None;
        for key in keys {
            match self.why_no_exit(account, key).await {
                None => return Ok(()),
                Some(why) => first = first.or(Some(why)),
            }
        }
        first.map_or(Ok(()), |why| Err(StateError::CannotExit(why)))
    }

    /// None when the account has what the setups count, or when the user knows what it
    /// has.
    async fn compare_all(
        &self,
        request: &ExitAll,
        keys: &[PositionKey],
        read: &[Position],
    ) -> Result<Option<Next>, StateError> {
        let account = &request.account;
        let mut unfit = Vec::new();
        for key in keys {
            let Some(position) = position_of(read, (account, key)) else {
                // One that has come since was not read yet.
                let is_new = !read.iter().any(|row| row.key == *key);
                return match is_new {
                    true => Ok(Some(Next::Read(keys.to_vec()))),
                    false => Err(StateError::CannotExit(ExitNowError::PositionUnknown)),
                };
            };
            if filled(&self.ctx, account, key) != position.filled {
                return Ok(Some(Next::Read(keys.to_vec())));
            }
            unfit.extend(self.unfit_of_all(position).await?);
        }
        match unfit.is_empty() || unfit == request.numbers_seen {
            true => Ok(None),
            false => Err(StateError::DoesNotFit(unfit)),
        }
    }

    /// From now on it gets no entries, whatever becomes of this process.
    async fn begin_to_leave(
        &mut self,
        setup: &Setup,
        request: &ExitAll,
    ) -> Result<AllAsked, StateError> {
        let since = request.asked_at;
        let leaving = with_state(setup, &request.account, FollowerState::Leaving { since });
        let (store, user) = (self.ctx.store.clone(), self.ctx.user.clone());
        store.change_setup(&user, setup, &leaving).await?;
        match self.leave_once(&leaving, &request.account, since).await {
            Ok(answer) => Ok(answer),
            Err(error @ StoreError::LeaseLost) => Err(error.into()),
            Err(error) => {
                // It is saved, so the next look goes on with it.
                tracing::warn!(%error, "the exits of a follower that leaves come later");
                let is_waiting = true;
                let exits = Vec::new();
                Ok(AllAsked { exits, is_waiting })
            }
        }
    }

    /// Goes on with all that leave, once a second. What cannot be read now is read by the
    /// next look.
    pub(super) async fn go_on_leaving(&mut self) -> Result<(), StoreError> {
        let found = match self.ctx.store.found_setups(&self.ctx.user).await {
            Err(StoreError::Unavailable) => return Ok(()),
            found => found?,
        };
        for setup in &found.rows {
            for follower in &setup.followers {
                let FollowerState::Leaving { since } = follower.state else {
                    continue;
                };
                match self.leave_once(setup, &follower.account, since).await {
                    Ok(_) | Err(StoreError::Conflict) => {}
                    Err(error @ StoreError::LeaseLost) => return Err(error),
                    Err(error) => {
                        let (setup, account) = (&setup.id, &follower.account.0);
                        tracing::error!(setup, account, %error, "a follower did not go on leaving");
                    }
                }
            }
        }
        Ok(())
    }

    /// Gives the exits that can be given, and ends it when nothing is on its way any more.
    async fn leave_once(
        &mut self,
        setup: &Setup,
        account: &AccountId,
        since: DateTime<Utc>,
    ) -> Result<AllAsked, StoreError> {
        let (store, user) = (self.ctx.store.clone(), self.ctx.user.clone());
        let book = store.book(&user, &setup.id).await?;
        let mut answer = AllAsked::default();
        let mut are_left = false;
        if let Some(book) = book.filter(|_| setup.halt_of(account) == Halt::No) {
            let round = self.round_of(setup, &book, (account, since)).await?;
            let is_over = round.is_over();
            (are_left, answer.is_waiting) = (round.are_left, round.is_waiting);
            answer.exits = self.save_round(setup, &book, round).await?;
            if !is_over {
                return Ok(answer);
            }
        } else if setup.halt_of(account) != Halt::No {
            // The setup was turned off meanwhile, and that ends all exits.
            are_left = true;
        }
        let state = match are_left {
            true => FollowerState::Paused { until: None },
            false => FollowerState::Stopped,
        };
        let after = with_state(setup, account, state);
        store.change_setup(&user, setup, &after).await?;
        Ok(answer)
    }

    async fn round_of(
        &self,
        setup: &Setup,
        book: &Book,
        (account, since): (&AccountId, DateTime<Utc>),
    ) -> Result<Round, StoreError> {
        let mut round = Round {
            book: book.clone(),
            exits: Vec::new(),
            is_waiting: false,
            are_left: false,
        };
        for key in keys_of(book, account) {
            let aside = match put_aside(&round.book, account, &key, Whose::All) {
                Ok(aside) => aside,
                Err(NotYet::InDoubt) => {
                    // Only the user can end that.
                    round.are_left = true;
                    continue;
                }
                Err(_) => {
                    round.is_waiting = true;
                    continue;
                }
            };
            let was_asked = self.was_asked(setup, (account, &key), since).await?;
            let exit = self.asked_exit(setup, &aside, (account, &key), since);
            match exit.filter(|_| !was_asked) {
                Some((after, exit)) => {
                    let units = plan_exit(&after, &exit).1;
                    round.exits.push((exit, units));
                    round.book = after;
                }
                None => {
                    let open = open_units(&aside, None, account, &key);
                    round.is_waiting |= open.exiting > 0;
                    round.are_left |= open.left > 0 || !open.in_doubt.is_empty();
                    round.book = aside;
                }
            }
        }
        Ok(round)
    }

    /// Whether this position had its exit since then, or "Exit now". One that fails is not
    /// tried again but by the user.
    async fn was_asked(
        &self,
        setup: &Setup,
        place: (&AccountId, &PositionKey),
        since: DateTime<Utc>,
    ) -> Result<bool, StoreError> {
        let exits = self.ctx.store.exits_of_today(&self.ctx.user, place, since);
        let is_one = |exit: &Copy| {
            exit.asked_while.is_some() && exit.setup_id == setup.id && exit.created_at >= since
        };
        Ok(exits.await?.iter().any(is_one))
    }

    async fn save_round(
        &mut self,
        setup: &Setup,
        before: &Book,
        round: Round,
    ) -> Result<Vec<(PositionKey, ExitAsked)>, StoreError> {
        if round.book == *before {
            return Ok(Vec::new());
        }
        let asked = round.exits.iter().map(|(exit, units)| {
            let asked = ExitAsked {
                setup_id: setup.id.clone(),
                copy_id: exit.id.clone(),
                side: exit.side,
                units: *units,
                in_doubt: 0,
            };
            (exit.key.clone(), asked)
        });
        let asked = asked.collect();
        let step = Step {
            book: round.book,
            fill: None,
            copies: round.exits.into_iter().map(|(exit, _)| exit).collect(),
            late_price: None,
        };
        self.ctx.save_step(setup, before.version, &step).await?;
        self.start(&step.copies);
        Ok(asked)
    }

    /// Nothing goes on by itself for this follower, so all of it goes in one step or
    /// nothing does.
    async fn exit_what_is_left(
        &mut self,
        setup: &Setup,
        request: &ExitAll,
    ) -> Result<AllAsked, StateError> {
        let (store, user) = (self.ctx.store.clone(), self.ctx.user.clone());
        let account = &request.account;
        let book = store.book(&user, &setup.id).await?;
        let round = match &book {
            None => None,
            Some(book) => Some(
                self.round_of(setup, book, (account, request.asked_at))
                    .await?,
            ),
        };
        match &round {
            Some(round) if round.is_waiting => return Err(StateError::NotYet(NotYet::OnItsWay)),
            Some(round) if round.are_left => return Err(StateError::NotYet(NotYet::InDoubt)),
            _ => {}
        }
        let stopped = with_state(setup, account, FollowerState::Stopped);
        if stopped != *setup {
            store.change_setup(&user, setup, &stopped).await?;
        }
        let exits = match book.zip(round) {
            None => Vec::new(),
            Some((book, round)) => self.save_round(&stopped, &book, round).await?,
        };
        Ok(AllAsked {
            exits,
            is_waiting: false,
        })
    }
}
