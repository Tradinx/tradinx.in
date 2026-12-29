//! Turning a setup on. What the lead holds by then is not copied, so its orders
//! and its positions must be of the same moment: a fill that is in only one of
//! them would be copied although it is old, or never be copied at all.

use std::fmt;
use std::time::Duration;

use tokio::sync::oneshot;
use tradinx_cirrus::AccountView;
use tradinx_core::{AccountId, Book, Setup, SetupState};

use super::super::paper::is_paper;
use super::super::Ctx;
use super::begin::{has_every_order, read_lead, LeadRead, NotReady, ReadPositions};
use super::state::{Report, UserLoop};
use crate::open::holds_copied;
use crate::store::StoreError;

/// Copying has begun.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnedOn {
    /// Followers that Cirrus cannot trade in now. They get no entries until they
    /// are logged in.
    pub not_ready: Vec<AccountId>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TurnOnError {
    /// What must be known of the lead was not known in time.
    NotReady(NotReady),
    /// The user must log in with Cirrus again.
    AccessRemoved,
    NotFound,
    /// It is on already.
    NotOff,
    /// The user has turned it off before it was on.
    TurnedOff,
    /// Cirrus does not tell the orders of this account at once, or cannot trade
    /// in it.
    CannotLead,
    UnknownFollower(AccountId),
    /// It is not a paper account, and the service copies to no others.
    OnlyPaper(AccountId),
    /// Units of the time before are still open, and they would not be copied any
    /// more. The user must know that first.
    HoldsCopied,
    Store(StoreError),
}

impl fmt::Display for TurnOnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TurnOnError::NotReady(why) => why.fmt(f),
            TurnOnError::AccessRemoved => write!(f, "Log in with Cirrus again."),
            TurnOnError::NotFound => write!(f, "The setup does not exist."),
            TurnOnError::NotOff => write!(f, "The setup is on already."),
            TurnOnError::TurnedOff => {
                write!(f, "The setup was turned off before it was on.")
            }
            TurnOnError::CannotLead => write!(f, "This account cannot be a lead."),
            TurnOnError::UnknownFollower(account) => {
                write!(f, "Account {} is not linked in Cirrus.", account.0)
            }
            TurnOnError::OnlyPaper(account) => write!(
                f,
                "Account {} is not a paper account, and this service copies to paper accounts only.",
                account.0
            ),
            TurnOnError::HoldsCopied => write!(
                f,
                "This setup still counts copied units as open. Once it is on, it does not know them \
                 any more and never exits them. If you have exited them or want to keep them, turn \
                 it on all the same."
            ),
            TurnOnError::Store(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for TurnOnError {}

type Answer = Result<TurnedOn, TurnOnError>;

pub struct TurnOn {
    pub setup_id: String,
    pub user_knows: bool,
    pub answer: oneshot::Sender<Answer>,
}

pub struct Turning {
    request: TurnOn,
    began: Duration,
    is_reading: bool,
    read_at: Option<Duration>,
    /// Why it was not turned on at the last look.
    why: NotReady,
    positions: Option<ReadPositions>,
}

/// Why it is not on yet.
enum Not {
    Yet(NotReady),
    Ever(TurnOnError),
}

impl From<NotReady> for Not {
    fn from(why: NotReady) -> Not {
        Not::Yet(why)
    }
}

impl From<StoreError> for Not {
    fn from(error: StoreError) -> Not {
        match error {
            // Each is over with a newer look.
            StoreError::Conflict | StoreError::OldOrders => Not::Yet(NotReady::LeadIsTrading),
            StoreError::Unavailable => Not::Yet(NotReady::DatabaseAway),
            StoreError::NotFound => Not::Ever(TurnOnError::NotFound),
            error => Not::Ever(TurnOnError::Store(error)),
        }
    }
}

impl UserLoop {
    pub(super) async fn on_turn_on(&mut self, request: TurnOn) {
        // The user may have logged in since the last look.
        self.look_for_a_login().await;
        if self.is_out {
            // Nobody waits for the answer any more when this fails.
            let _ = request.answer.send(Err(TurnOnError::AccessRemoved));
            return;
        }
        self.turning.push(Turning {
            request,
            began: self.ctx.clock.steady(),
            is_reading: false,
            read_at: None,
            why: NotReady::OrdersNotRead,
            positions: None,
        });
        self.read_leads();
    }

    /// Without an access nothing can come any more that they wait for.
    pub(super) fn end_turning(&mut self) {
        for row in std::mem::take(&mut self.turning) {
            // Nobody waits for the answer any more when this fails.
            let _ = row.request.answer.send(Err(TurnOnError::AccessRemoved));
        }
    }

    /// False when this setup is not being turned on.
    pub(super) fn end_turning_of(&mut self, setup_id: &str) -> bool {
        let turning = std::mem::take(&mut self.turning).into_iter();
        let (ended, others): (Vec<_>, Vec<_>) =
            turning.partition(|row| row.request.setup_id == setup_id);
        self.turning = others;
        let is_one = !ended.is_empty();
        for row in ended {
            // Nobody waits for the answer any more when this fails.
            let _ = row.request.answer.send(Err(TurnOnError::TurnedOff));
        }
        is_one
    }

    /// Those that wait are looked at again, until it takes too long or nobody
    /// waits for the answer any more.
    pub(super) async fn go_on_turning(&mut self) -> Result<(), StoreError> {
        let (now, longest) = (self.ctx.clock.steady(), self.ctx.timings.turn_on);
        let is_late = |row: &Turning| now.saturating_sub(row.began) >= longest;
        let turning = std::mem::take(&mut self.turning).into_iter();
        let turning = turning.filter(|row| !row.request.answer.is_closed());
        let (late, others): (Vec<_>, Vec<_>) = turning.partition(is_late);
        self.turning = others;
        for row in late {
            let why = match self.is_ready() {
                true => row.why,
                false => NotReady::NoFeed,
            };
            // Nobody waits for the answer any more when this fails.
            let _ = row.request.answer.send(Err(TurnOnError::NotReady(why)));
        }
        self.read_leads();
        Ok(())
    }

    /// Reads need time, so they run beside the loop.
    fn read_leads(&mut self) {
        if !self.is_ready() {
            return;
        }
        let (now, every) = (self.ctx.clock.steady(), self.ctx.timings.read_every);
        let mut ids = Vec::new();
        for row in &mut self.turning {
            let is_early = |at: Duration| now.saturating_sub(at) < every;
            if !row.is_reading && !row.read_at.is_some_and(is_early) {
                (row.is_reading, row.read_at) = (true, Some(now));
                ids.push(row.request.setup_id.clone());
            }
        }
        for setup_id in ids {
            let ctx = self.ctx.clone();
            let nothing = Report::LeadRead(setup_id.clone(), Box::default());
            self.aside(nothing, async move {
                let read = read_setup(&ctx, &setup_id).await;
                Report::LeadRead(setup_id, Box::new(read))
            });
        }
    }

    pub(super) async fn on_lead_read(
        &mut self,
        setup_id: &str,
        read: LeadRead,
    ) -> Result<(), StoreError> {
        let turning = std::mem::take(&mut self.turning);
        let (now, others): (Vec<_>, Vec<_>) = turning
            .into_iter()
            .partition(|row| row.request.setup_id == setup_id);
        self.turning = others;
        for mut row in now {
            let answer = match self.turn_on(&row.request, &read, &mut row.positions).await {
                Ok(done) => Ok(done),
                Err(Not::Ever(TurnOnError::Store(error @ StoreError::LeaseLost))) => {
                    return Err(error)
                }
                Err(Not::Ever(error)) => Err(error),
                Err(Not::Yet(why)) => {
                    tracing::info!(setup_id, ?why, "a setup is not turned on yet");
                    self.turning.push(Turning {
                        is_reading: false,
                        why,
                        ..row
                    });
                    continue;
                }
            };
            // Nobody waits for the answer any more when this fails.
            let _ = row.request.answer.send(answer);
        }
        Ok(())
    }

    /// Nothing else happens in this loop meanwhile, so no update of the lead is
    /// lost between the book and the setup.
    async fn turn_on(
        &mut self,
        request: &TurnOn,
        read: &LeadRead,
        kept: &mut Option<ReadPositions>,
    ) -> Result<TurnedOn, Not> {
        if !self.is_ready() {
            return Err(Not::Yet(NotReady::NoFeed));
        }
        if self.ctx.removed.is_not_off(&request.setup_id) {
            // It would be turned off once more.
            return Err(Not::Yet(NotReady::BeingTurnedOff));
        }
        let (store, user) = (self.ctx.store.clone(), self.ctx.user.clone());
        let setup = store.setup(&user, &request.setup_id).await?;
        let setup = setup.ok_or(Not::Ever(TurnOnError::NotFound))?;
        if setup.state != SetupState::Off {
            return Err(Not::Ever(TurnOnError::NotOff));
        }
        let accounts = read.accounts.as_deref();
        let accounts = accounts.ok_or(NotReady::OrdersNotRead)?;
        check_accounts(&setup, accounts, self.ctx.paper_only)?;
        let old = store.book(&user, &setup.id).await?;
        if !request.user_knows && old.as_ref().is_some_and(holds_copied) {
            return Err(Not::Ever(TurnOnError::HoldsCopied));
        }
        self.hear_of(&setup.lead)?;
        let orders = self.orders_to_begin(&setup.lead, read)?;
        let positions = self.positions_to_keep(&setup.lead, kept.take(), read)?;
        if !has_every_order(&positions, &setup.lead, read) {
            *kept = Some(positions);
            return Err(Not::Yet(self.why_not_every_order(&setup.lead)));
        }
        if request.answer.is_closed() {
            // Whoever asked has gone, and would not know that it is on.
            return Err(Not::Yet(NotReady::OrdersNotRead));
        }
        let nets: Vec<_> = positions.into_nets().into_iter().collect();
        let book = Book::begin(&setup.id, &orders, &nets);
        let version = old.map(|book| book.version);
        self.end_book(&setup).await?;
        self.ctx.create_book(&setup, version, &book).await?;
        self.has_new_book(&setup.id);
        // Only now, or a fill could be copied that is in no book yet.
        let on = Setup {
            state: SetupState::On,
            ..setup.clone()
        };
        store.change_setup(&user, &setup, &on).await?;
        self.works_again(&setup.id).await;
        self.leads.insert(setup.lead.clone());
        let accounts = on.followers.iter().map(|row| row.account.clone());
        self.follow(accounts.clone().collect());
        let not_ready = accounts.filter(|account| !self.is_logged_in(account));
        Ok(TurnedOn {
            not_ready: not_ready.collect(),
        })
    }
}

fn check_accounts(setup: &Setup, accounts: &[AccountView], paper_only: bool) -> Result<(), Not> {
    let view = |account: &AccountId| accounts.iter().find(|view| view.account == *account);
    if !view(&setup.lead).is_some_and(AccountView::can_lead) {
        return Err(Not::Ever(TurnOnError::CannotLead));
    }
    for follower in setup.followers.iter().map(|row| &row.account) {
        let error = match view(follower) {
            None => TurnOnError::UnknownFollower(follower.clone()),
            Some(_) if paper_only && !is_paper(accounts, follower) => {
                TurnOnError::OnlyPaper(follower.clone())
            }
            Some(_) => continue,
        };
        return Err(Not::Ever(error));
    }
    Ok(())
}

async fn read_setup(ctx: &Ctx, setup_id: &str) -> LeadRead {
    match ctx.store.setup(&ctx.user, setup_id).await {
        Ok(Some(setup)) => read_lead(ctx, &setup.lead).await,
        // Whoever turns it on finds out.
        Ok(None) => LeadRead::of_no_setup(),
        Err(_) => LeadRead::default(),
    }
}
