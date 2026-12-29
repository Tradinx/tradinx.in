//! "Exit now": the user wants the units of one position exited that the lead does
//! not hold any more. The exit goes through the same line as all others. It also
//! works for a follower that has stopped, and with the setup off.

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
use super::state::UserLoop;
use crate::alerts::{Alert, AlertKind};
use crate::store::StoreError;

/// The exit is on its way. What becomes of it is told later: it ends the alert, or
/// a new one says why not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExitAsked {
    pub copy_id: String,
    pub side: Side,
    /// At most so many. The position is read first, and what is not there any more
    /// is not exited.
    pub units: i64,
}

/// Nothing was changed, and nothing is sent.
#[derive(Clone, Debug, PartialEq)]
pub enum ExitNowError {
    NotReady(NotReady),
    AccessRemoved,
    /// The setup does not exist.
    NotFound,
    /// The setup knows no units of this position that the lead does not hold.
    NothingOpen,
    NotYet(NotYet),
    LoginNeeded,
    MarketClosed,
    /// It takes longer than a request may wait. An alert says what became of it.
    GoesOn,
    Store(StoreError),
}

impl fmt::Display for ExitNowError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ExitNowError::NotReady(why) => return why.fmt(f),
            ExitNowError::NotYet(why) => return why.fmt(f),
            ExitNowError::Store(error) => return error.fmt(f),
            ExitNowError::AccessRemoved => "Log in to Cirrus again first.",
            ExitNowError::NotFound => "The setup does not exist.",
            ExitNowError::NothingOpen => "Nothing of this position is left to be exited here.",
            ExitNowError::LoginNeeded => {
                "The account is not logged in to its broker. Log in there and try again."
            }
            ExitNowError::MarketClosed => "The market is closed. Try again when it is open.",
            ExitNowError::GoesOn => "This takes longer. Look at the alerts in a minute.",
        })
    }
}

impl std::error::Error for ExitNowError {}

impl From<StoreError> for ExitNowError {
    fn from(error: StoreError) -> ExitNowError {
        match error {
            StoreError::NotFound => ExitNowError::NotFound,
            StoreError::Unavailable | StoreError::Conflict => {
                ExitNowError::NotReady(NotReady::DatabaseAway)
            }
            error => ExitNowError::Store(error),
        }
    }
}

pub struct ExitNow {
    pub setup_id: String,
    pub account: AccountId,
    pub key: PositionKey,
    pub asked_at: DateTime<Utc>,
    pub answer: oneshot::Sender<Result<ExitAsked, ExitNowError>>,
}

impl UserLoop {
    pub(super) async fn on_exit_now(&mut self, request: ExitNow) -> Result<(), StoreError> {
        let mut conflicts = Conflicts::default();
        let answer = loop {
            match self.exit_now(&request).await {
                Err(StoreError::Conflict) if conflicts.can_go_on() => conflicts.wait().await,
                Err(error @ StoreError::LeaseLost) => return Err(error),
                Err(error) => break Err(error.into()),
                Ok(answer) => break answer,
            }
        };
        // Nobody waits for the answer any more when this fails.
        let _ = request.answer.send(answer);
        Ok(())
    }

    async fn exit_now(
        &mut self,
        request: &ExitNow,
    ) -> Result<Result<ExitAsked, ExitNowError>, StoreError> {
        if let Some(why) = self.why_no_exit(&request.account, &request.key).await {
            return Ok(Err(why));
        }
        let (store, user) = (&self.ctx.store, &self.ctx.user);
        let Some(setup) = store.setup(user, &request.setup_id).await? else {
            return Ok(Err(ExitNowError::NotFound));
        };
        if self.ctx.removed.is_not_off(&setup.id) {
            return Ok(Err(ExitNowError::NotReady(NotReady::DatabaseAway)));
        }
        let Some(book) = store.book(user, &setup.id).await? else {
            return Ok(Err(ExitNowError::NothingOpen));
        };
        let place = (&request.account, &request.key);
        let named = self.named_as_open(&setup.id, place).await?;
        let (after, exit) = match self.exit_of(&setup, &book, place, Whose::AtLeast(named)) {
            Ok(exit) => exit,
            Err(why) => return Ok(Err(why)),
        };
        if request.answer.is_closed() {
            // Whoever asked has gone, and would not know that it was sent.
            return Ok(Err(ExitNowError::GoesOn));
        }
        // It is only sent for a while after this.
        let created_at = request.asked_at;
        let exit = Copy { created_at, ..exit };
        let asked = ExitAsked {
            copy_id: exit.id.clone(),
            side: exit.side,
            units: plan_exit(&after, &exit).1,
        };
        let step = Step {
            book: after,
            fill: None,
            copies: vec![exit],
            late_price: None,
        };
        self.ctx.save_step(&setup, book.version, &step).await?;
        self.start(&step.copies);
        Ok(Ok(asked))
    }

    /// The units of the alert that offers this. It changes only with the book.
    async fn named_as_open(
        &self,
        setup_id: &str,
        (account, key): (&AccountId, &PositionKey),
    ) -> Result<i64, StoreError> {
        let open = self.ctx.store.open_alerts(&self.ctx.user).await?;
        let is_meant = |alert: &Alert| {
            matches!(
                alert.kind,
                AlertKind::ExitNeeded | AlertKind::LateFillNotExited
            ) && alert.units.is_some()
                && alert.setup_id.as_deref() == Some(setup_id)
                && alert.account.as_ref() == Some(account)
                && alert.key.as_ref() == Some(key)
        };
        let mut open = open.iter().flat_map(|row| &row.parts);
        let named = open.find(|alert| is_meant(alert));
        Ok(named.and_then(|alert| alert.units).unwrap_or(0))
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
        let is_open = is_open(&self.ctx, &key.instrument, market.as_ref(), Purpose::Exit);
        (!is_open).then_some(ExitNowError::MarketClosed)
    }

    /// The book with the exit in it, and the exit.
    pub(super) fn exit_of(
        &self,
        setup: &Setup,
        book: &Book,
        (account, key): (&AccountId, &PositionKey),
        whose: Whose,
    ) -> Result<(Book, Copy), ExitNowError> {
        let aside = put_aside(book, account, key, whose).map_err(ExitNowError::NotYet)?;
        let now = self.ctx.clock.now();
        // Never the same twice: the version changes with every save, and the time when
        // a deleted setup comes back under its old name.
        let id = format!(
            "{}:{}:{}:{:?}:now:{}:{}",
            setup.id,
            account.0,
            key.instrument.0,
            key.product,
            book.version,
            now.timestamp_millis()
        );
        match exit_by_hand(&aside, account, key, &id, now) {
            Some((after, exit)) => {
                let asked_while = Some(setup.halt_of(account));
                let exit = Copy {
                    asked_while,
                    ..exit
                };
                Ok((after, exit))
            }
            None if open_units(book, None, account, key).in_doubt.is_empty() => {
                Err(ExitNowError::NothingOpen)
            }
            None => Err(ExitNowError::NotYet(NotYet::InDoubt)),
        }
    }
}
