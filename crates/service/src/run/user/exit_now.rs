//! "Exit now": the user wants the units exited that an alert names, because the lead does
//! not hold them any more. Before that the position is read beside the loop. When the
//! account does not have what the setups count, or somebody else has closed units there
//! since, the user is asked again with these numbers.
//!
//! The exit goes through the same line as all others. It also works for a follower that
//! has stopped, and with the setup off.

use std::fmt;

use chrono::{DateTime, Utc};
use tokio::sync::oneshot;
use tradinx_core::{
    exit_by_hand, open_units, plan_exit, put_aside, AccountId, Book, Copy, NotYet, PositionKey,
    Setup, Side, Step, Whose,
};

use super::super::calendar::is_open;
use super::super::hours::Purpose;
use super::super::market::market_now;
use super::begin::NotReady;
use super::conflicts::Conflicts;
use super::done::{filled, position_of, Asked, Position, Reading, Seen, IS_CLOSED, MOST_READS};
use super::numbers::{in_words, list, Unfit};
use super::state::UserLoop;
use crate::alerts::{AlertKind, SavedAlert};
use crate::store::StoreError;

/// The exit is on its way. What becomes of it is told later: it ends the alert, or
/// a new one says why not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExitAsked {
    pub setup_id: String,
    pub copy_id: String,
    pub side: Side,
    /// What is sent, by what the account held a moment ago. For "Exit all" at most so
    /// many: the position is read again first.
    pub units: i64,
    /// Units that the alert names too and that are not sent: an exit without a known
    /// result may have closed them already. An alert goes on naming them.
    pub in_doubt: i64,
}

/// In the ID of an exit that the user has asked for.
pub(super) const NOW: &str = "now";

/// Nothing was changed, and nothing is sent.
#[derive(Clone, Debug, PartialEq)]
pub enum ExitNowError {
    NotReady(NotReady),
    AccessRemoved,
    /// The alert is not open any more.
    NotFound,
    /// It says something else by now. Show it to the user again.
    Changed,
    /// It names nothing that can be exited here.
    NoExit,
    /// No setup knows units of this position that the lead does not hold.
    NothingOpen,
    /// The account holds less than the setups count, or orders that TradinX has not
    /// placed have closed units since these were to be exited. The user can have exited
    /// these already, so ask again with these numbers.
    DoesNotFit(Vec<Unfit>),
    /// Without the position nobody knows what an exit would close.
    PositionUnknown,
    NotYet(NotYet),
    LoginNeeded,
    MarketClosed,
    /// It takes longer than a request may wait. An alert says what became of it.
    GoesOn,
    Store(StoreError),
}

impl fmt::Display for ExitNowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self {
            ExitNowError::NotReady(why) => return why.fmt(f),
            ExitNowError::NotYet(why) => return why.fmt(f),
            ExitNowError::Store(error) => return error.fmt(f),
            ExitNowError::AccessRemoved => "Log in to Cirrus again first.",
            ExitNowError::NotFound => IS_CLOSED,
            ExitNowError::Changed => "This alert has changed. Read it again.",
            ExitNowError::NoExit => "This alert names nothing that can be exited here.",
            ExitNowError::DoesNotFit(places) => {
                let counted = |place: &Unfit| {
                    format!("the setups count {} there", in_words(place.would_count))
                };
                list(f, places, counted)?;
                "If you have exited these units already, choose \"Done\" instead. If you confirm \
                 this, they are exited as far as the account holds them, also units of your own."
            }
            ExitNowError::PositionUnknown => {
                "The position could not be read, so nothing was exited. Try again."
            }
            ExitNowError::NothingOpen => "Nothing of this position is left to be exited here.",
            ExitNowError::LoginNeeded => {
                "The account is not logged in to its broker. Log in there and try again."
            }
            ExitNowError::MarketClosed => "The market is closed. Try again when it is open.",
            ExitNowError::GoesOn => "This takes longer. Look at the alerts in a minute.",
        };
        f.write_str(text)
    }
}

impl std::error::Error for ExitNowError {}

impl From<StoreError> for ExitNowError {
    fn from(error: StoreError) -> ExitNowError {
        match error {
            StoreError::Unavailable | StoreError::Conflict => {
                ExitNowError::NotReady(NotReady::DatabaseAway)
            }
            error => ExitNowError::Store(error),
        }
    }
}

pub struct ExitNow {
    pub seen: Seen,
    /// The user has said yes to these.
    pub numbers_seen: Vec<Unfit>,
    pub asked_at: DateTime<Utc>,
    pub answer: oneshot::Sender<Result<Vec<ExitAsked>, ExitNowError>>,
}

enum Next {
    Answer(Result<Vec<ExitAsked>, ExitNowError>),
    /// This position must be read first.
    Read(AccountId, PositionKey),
}

impl From<ExitNowError> for Next {
    fn from(why: ExitNowError) -> Next {
        Next::Answer(Err(why))
    }
}

/// The exit of one setup.
pub(super) struct Planned {
    setup: Setup,
    before: Book,
    after: Book,
    pub exit: Copy,
    /// What the alert names.
    named: i64,
}

impl Planned {
    /// At most so many.
    pub fn units(&self) -> i64 {
        plan_exit(&self.after, &self.exit).1
    }
}

impl UserLoop {
    pub(super) async fn on_exit_now(&mut self, request: ExitNow) -> Result<(), StoreError> {
        self.go_on_with_exit((request, 0), None).await
    }

    pub(super) async fn go_on_with_exit(
        &mut self,
        (request, count): (ExitNow, u32),
        read: Option<Vec<Position>>,
    ) -> Result<(), StoreError> {
        let mut conflicts = Conflicts::default();
        let next = loop {
            match self.try_to_exit(&request, read.as_deref()).await {
                Err(StoreError::Conflict) if conflicts.can_go_on() => conflicts.wait().await,
                Err(error @ StoreError::LeaseLost) => return Err(error),
                Err(error) => break Next::Answer(Err(error.into())),
                Ok(next) => break next,
            }
        };
        let answer = match next {
            Next::Answer(answer) => answer,
            Next::Read(..) if count >= MOST_READS => Err(ExitNowError::NotYet(NotYet::OnItsWay)),
            Next::Read(account, key) => {
                let (request, count) = (Asked::ExitNow(request), count + 1);
                self.read_positions(Reading { request, count }, vec![(account, key)]);
                return Ok(());
            }
        };
        // Nobody waits for the answer any more when this fails.
        let _ = request.answer.send(answer);
        Ok(())
    }

    async fn try_to_exit(
        &mut self,
        request: &ExitNow,
        read: Option<&[Position]>,
    ) -> Result<Next, StoreError> {
        let seen = &request.seen;
        let place = seen.account.as_ref().zip(seen.key.as_ref());
        let Some(place) = place.filter(|_| offers_exit(seen.kind)) else {
            return Ok(ExitNowError::NoExit.into());
        };
        if let Some(why) = self.why_no_exit(place.0, place.1).await {
            return Ok(why.into());
        }
        let open = self.ctx.store.open_alerts(&self.ctx.user).await?;
        let Some(alert) = seen.find(&open) else {
            return Ok(ExitNowError::NotFound.into());
        };
        if Seen::from(alert) != *seen {
            return Ok(ExitNowError::Changed.into());
        }
        let planned = match self.planned(alert, place).await? {
            Ok(planned) => planned,
            Err(why) => return Ok(why.into()),
        };
        let position = match read.map(|read| position_of(read, place)) {
            None => return Ok(Next::Read(place.0.clone(), place.1.clone())),
            Some(None) => return Ok(ExitNowError::PositionUnknown.into()),
            Some(Some(position)) => position,
        };
        if filled(&self.ctx, place.0, place.1) != position.filled {
            return Ok(Next::Read(place.0.clone(), place.1.clone()));
        }
        let unfit = self.unfit(alert, &planned, position).await?;
        let unfit: Vec<Unfit> = unfit.into_iter().collect();
        if !unfit.is_empty() && unfit != request.numbers_seen {
            return Ok(ExitNowError::DoesNotFit(unfit).into());
        }
        if request.answer.is_closed() {
            // Whoever asked has gone, and would not know that it was sent.
            return Ok(ExitNowError::GoesOn.into());
        }
        let exits = self.send_all(planned, request.asked_at, position);
        Ok(Next::Answer(Ok(exits.await?)))
    }

    /// One exit for each setup that the alert is about. All of them can go, or none.
    async fn planned(
        &self,
        alert: &SavedAlert,
        place: (&AccountId, &PositionKey),
    ) -> Result<Result<Vec<Planned>, ExitNowError>, StoreError> {
        let (store, user) = (&self.ctx.store, &self.ctx.user);
        let mut planned = Vec::new();
        for part in &alert.parts {
            let (Some(id), Some(named)) = (&part.setup_id, part.units) else {
                continue;
            };
            if self.ctx.removed.is_not_off(id) {
                return Ok(Err(ExitNowError::NotReady(NotReady::BeingTurnedOff)));
            }
            let Some(setup) = store.setup(user, id).await? else {
                continue;
            };
            let Some(before) = store.book(user, id).await? else {
                continue;
            };
            match self.exit_of(&setup, &before, place, Whose::AtLeast(named)) {
                Ok((after, exit)) => planned.push(Planned {
                    setup,
                    before,
                    after,
                    exit,
                    named,
                }),
                Err(why) => return Ok(Err(why)),
            }
        }
        Ok(match planned.is_empty() {
            true => Err(ExitNowError::NothingOpen),
            false => Ok(planned),
        })
    }

    /// Those that are on their way. When one cannot be saved after another has gone, the
    /// alert goes on naming its units.
    async fn send_all(
        &mut self,
        planned: Vec<Planned>,
        asked_at: DateTime<Utc>,
        position: &Position,
    ) -> Result<Vec<ExitAsked>, StoreError> {
        let mut sent = Vec::new();
        for one in planned {
            match self.send_asked(one, asked_at, position).await {
                Ok(asked) => sent.push(asked),
                Err(error) if sent.is_empty() || error == StoreError::LeaseLost => {
                    return Err(error);
                }
                Err(error) => {
                    tracing::warn!(%error, "an exit that the user asked for was not saved");
                }
            }
        }
        Ok(sent)
    }

    async fn send_asked(
        &mut self,
        planned: Planned,
        asked_at: DateTime<Utc>,
        position: &Position,
    ) -> Result<ExitAsked, StoreError> {
        let units = planned.units();
        let exit = Copy {
            // It is only sent for a while after this.
            created_at: asked_at,
            ..planned.exit
        };
        let asked = ExitAsked {
            setup_id: planned.setup.id.clone(),
            copy_id: exit.id.clone(),
            side: exit.side,
            units,
            in_doubt: (planned.named - units).max(0),
        };
        let asked = self.sent_of((asked, &exit), position).await?;
        let step = Step {
            book: planned.after,
            fill: None,
            copies: vec![exit],
            late_price: None,
        };
        let version = planned.before.version;
        self.ctx.save_step(&planned.setup, version, &step).await?;
        self.start(&step.copies);
        Ok(asked)
    }

    /// An exit that cannot be sent now would only fail.
    pub(super) async fn why_no_exit(
        &self,
        account: &AccountId,
        key: &PositionKey,
    ) -> Option<ExitNowError> {
        if self.has_no_access().await {
            return Some(ExitNowError::AccessRemoved);
        }
        if self.away.contains_key(account) {
            return Some(ExitNowError::LoginNeeded);
        }
        let market = market_now(&self.ctx, &key.instrument);
        let is_open = is_open(
            &self.ctx,
            account,
            &key.instrument,
            market.as_ref(),
            Purpose::Exit,
        );
        (!is_open).then_some(ExitNowError::MarketClosed)
    }

    /// The book with the exit in it, and the exit.
    fn exit_of(
        &self,
        setup: &Setup,
        book: &Book,
        (account, key): (&AccountId, &PositionKey),
        whose: Whose,
    ) -> Result<(Book, Copy), ExitNowError> {
        let aside = put_aside(book, account, key, whose).map_err(ExitNowError::NotYet)?;
        match self.asked_exit(setup, &aside, (account, key), (self.ctx.clock.now(), NOW)) {
            Some(exit) => Ok(exit),
            None if open_units(book, None, account, key).in_doubt.is_empty() => {
                Err(ExitNowError::NothingOpen)
            }
            None => Err(ExitNowError::NotYet(NotYet::InDoubt)),
        }
    }

    /// The same for all that goes only by hand in this book. `name` says in its ID what it
    /// is, and it is only sent for a while after `asked_at`. None when there is nothing, or
    /// while such an exit is on its way.
    pub(super) fn asked_exit(
        &self,
        setup: &Setup,
        aside: &Book,
        (account, key): (&AccountId, &PositionKey),
        (asked_at, name): (DateTime<Utc>, &str),
    ) -> Option<(Book, Copy)> {
        // Never the same twice: the version changes with every save, and the time when
        // a deleted setup comes back under its old name.
        let id = format!(
            "{}:{}:{}:{:?}:{name}:{}:{}",
            setup.id,
            account.0,
            key.instrument.0,
            key.product,
            aside.version,
            self.ctx.clock.now().timestamp_millis()
        );
        let (after, exit) = exit_by_hand(aside, account, key, &id, asked_at)?;
        let asked_while = Some(setup.halt_of(account));
        let exit = Copy {
            asked_while,
            ..exit
        };
        Some((after, exit))
    }
}

/// The alerts about units that a book has and that nothing closes by itself.
pub(crate) fn offers_exit(kind: AlertKind) -> bool {
    matches!(
        kind,
        AlertKind::ExitNeeded | AlertKind::LateFillNotExited | AlertKind::CoverMissing
    )
}
