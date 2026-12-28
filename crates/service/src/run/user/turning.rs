//! Turning a setup on. What the lead holds by then is not copied, so its orders
//! and its positions must be of the same moment: a fill that is in only one of
//! them would be copied although it is old, or never be copied at all.

use std::fmt;
use std::time::Duration;

use chrono::TimeDelta;
use tokio::sync::oneshot;
use tradinx_cirrus::{AccountPositions, AccountView};
use tradinx_core::{AccountId, Book, LeadOrder, Setup, SetupState};

use super::super::known::{nets_of, Nets};
use super::super::login::with_login;
use super::super::orders::lead_order;
use super::state::{Report, UserLoop};
use crate::store::StoreError;

/// A fill can be missing in positions that Cirrus read this soon after it: the
/// broker needs some time, and so does the read.
const POSITIONS_LAG: TimeDelta = TimeDelta::seconds(7);

/// Copying has begun.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnedOn {
    /// Followers that Cirrus cannot trade in now. They get no entries until they
    /// are logged in.
    pub not_ready: Vec<AccountId>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TurnOnError {
    /// There is no live feed, or no copy of the service is in charge.
    NotReady,
    /// The user must log in with Cirrus again.
    AccessRemoved,
    NotFound,
    /// It is on already.
    NotOff,
    /// Cirrus does not tell the orders of this account at once, or cannot trade
    /// in it.
    CannotLead,
    UnknownFollower(AccountId),
    /// Units of the time before are still open, and they would not be copied any
    /// more. The user must know that first.
    HoldsCopied,
    /// The lead's orders and positions did not fit together in time.
    Unsettled,
    Store(StoreError),
}

impl fmt::Display for TurnOnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TurnOnError::NotReady => write!(f, "There is no live connection to Cirrus."),
            TurnOnError::AccessRemoved => write!(f, "Log in with Cirrus again."),
            TurnOnError::NotFound => write!(f, "The setup does not exist."),
            TurnOnError::NotOff => write!(f, "The setup is on already."),
            TurnOnError::CannotLead => write!(f, "This account cannot be a lead."),
            TurnOnError::UnknownFollower(account) => {
                write!(f, "Account {} is not linked in Cirrus.", account.0)
            }
            TurnOnError::HoldsCopied => write!(f, "Copied units of this setup are still open."),
            TurnOnError::Unsettled => write!(f, "The lead is trading now. Try again."),
            TurnOnError::Store(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for TurnOnError {}

type Answer = Result<TurnedOn, TurnOnError>;

/// Goes to the task of the user, which is the only one that turns on.
pub struct Request {
    pub setup_id: String,
    pub user_knows: bool,
    pub answer: oneshot::Sender<Answer>,
}

pub struct Turning {
    request: Request,
    began: Duration,
    is_reading: bool,
    read_at: Option<Duration>,
}

/// What Cirrus says about the lead now. None where it did not answer.
pub struct LeadRead {
    accounts: Option<Vec<AccountView>>,
    positions: Option<AccountPositions>,
}

/// Why it is not on yet.
enum Not {
    Yet,
    Ever(TurnOnError),
}

impl From<StoreError> for Not {
    fn from(error: StoreError) -> Not {
        match error {
            // Each is over with a newer look.
            StoreError::Conflict | StoreError::OldOrders | StoreError::Unavailable => Not::Yet,
            StoreError::NotFound => Not::Ever(TurnOnError::NotFound),
            error => Not::Ever(TurnOnError::Store(error)),
        }
    }
}

impl UserLoop {
    pub(super) fn on_request(&mut self, request: Request) {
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
        });
        self.read_leads();
    }

    /// Those that wait are looked at again, until it takes too long.
    pub(super) async fn go_on_turning(&mut self) -> Result<(), StoreError> {
        let (now, longest) = (self.ctx.clock.steady(), self.ctx.timings.turn_on);
        let is_late = |row: &Turning| now.saturating_sub(row.began) >= longest;
        let turning = std::mem::take(&mut self.turning);
        let (late, others): (Vec<_>, Vec<_>) = turning.into_iter().partition(is_late);
        self.turning = others;
        let error = match (self.is_out, self.is_ready()) {
            (true, _) => TurnOnError::AccessRemoved,
            (false, true) => TurnOnError::Unsettled,
            (false, false) => TurnOnError::NotReady,
        };
        for row in late {
            // Nobody waits for the answer any more when this fails.
            let _ = row.request.answer.send(Err(error.clone()));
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
            self.aside(async move {
                let read = read_lead(&ctx, &setup_id).await;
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
        for row in now {
            let answer = match self.turn_on(&row.request, &read).await {
                Ok(done) => Ok(done),
                Err(Not::Ever(TurnOnError::Store(error @ StoreError::LeaseLost))) => {
                    return Err(error)
                }
                Err(Not::Ever(error)) => Err(error),
                Err(Not::Yet) => {
                    self.turning.push(Turning {
                        is_reading: false,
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
    async fn turn_on(&mut self, request: &Request, read: &LeadRead) -> Result<TurnedOn, Not> {
        if !self.is_ready() {
            return Err(Not::Yet);
        }
        let (store, user) = (self.ctx.store.clone(), self.ctx.user.clone());
        let setup = store.setup(&user, &request.setup_id).await?;
        let setup = setup.ok_or(Not::Ever(TurnOnError::NotFound))?;
        if setup.state != SetupState::Off {
            return Err(Not::Ever(TurnOnError::NotOff));
        }
        check_accounts(&setup, read.accounts.as_deref().ok_or(Not::Yet)?)?;
        let old = store.book(&user, &setup.id).await?;
        if !request.user_knows && old.as_ref().is_some_and(holds_copied) {
            return Err(Not::Ever(TurnOnError::HoldsCopied));
        }
        let orders = self.orders_to_begin(&setup.lead)?;
        let nets = self.positions_to_begin(&setup.lead, read)?;
        let nets: Vec<_> = nets.into_iter().collect();
        let book = Book::begin(&setup.id, &orders, &nets);
        let version = old.map(|book| book.version);
        self.ctx.create_book(&setup, version, &book).await?;
        // Only now, or a fill could be copied that is in no book yet.
        let on = Setup {
            state: SetupState::On,
            ..setup.clone()
        };
        store.change_setup(&user, &setup, &on).await?;
        self.leads.insert(setup.lead.clone());
        let accounts = on.followers.iter().map(|row| row.account.clone());
        self.follow(accounts.clone().collect());
        let not_ready = accounts.filter(|account| !self.is_logged_in(account));
        Ok(TurnedOn {
            not_ready: not_ready.collect(),
        })
    }

    /// An order that has filled and has no ID yet would look like a new one as
    /// soon as it gets it.
    fn orders_to_begin(&self, lead: &AccountId) -> Result<Vec<LeadOrder>, Not> {
        let mut orders = Vec::new();
        for row in self.rows.of(lead) {
            if row.filled_qty > 0 && row.order_id.as_deref().is_none_or(str::is_empty) {
                return Err(Not::Yet);
            }
            match lead_order(row) {
                Ok(order) => orders.push(order),
                Err(error) => {
                    tracing::warn!(tag = row.order_tag, %error, "an order of a lead is left out");
                }
            }
        }
        Ok(orders)
    }

    /// The positions as Cirrus has read them after the last fill that is known,
    /// and as the feed has them.
    fn positions_to_begin(&self, lead: &AccountId, read: &LeadRead) -> Result<Nets, Not> {
        let read = read.positions.as_ref().ok_or(Not::Yet)?;
        let read_at = read.updated_at.ok_or(Not::Yet)?;
        let last = self.rows.last_fill(lead);
        if last.is_some_and(|last| read_at < last + POSITIONS_LAG) {
            return Err(Not::Yet);
        }
        let nets = open_nets(nets_of(&read.data));
        let told = self.ctx.known.nets(lead).map(open_nets);
        match told.is_none_or(|told| told == nets) {
            true => Ok(nets),
            false => Err(Not::Yet),
        }
    }
}

fn open_nets(nets: Nets) -> Nets {
    nets.into_iter().filter(|(_, net)| *net != 0).collect()
}

fn check_accounts(setup: &Setup, accounts: &[AccountView]) -> Result<(), Not> {
    let view = |account: &AccountId| accounts.iter().find(|view| view.account == *account);
    if !view(&setup.lead).is_some_and(AccountView::can_lead) {
        return Err(Not::Ever(TurnOnError::CannotLead));
    }
    let mut followers = setup.followers.iter().map(|row| &row.account);
    match followers.find(|account| view(account).is_none()) {
        Some(unknown) => Err(Not::Ever(TurnOnError::UnknownFollower(unknown.clone()))),
        None => Ok(()),
    }
}

/// Also an entry that may still fill, and units of which nobody knows whether
/// they are sold.
pub(super) fn holds_copied(book: &Book) -> bool {
    book.held.iter().any(|row| row.units != 0)
        || !book.waiting.is_empty()
        || !book.in_doubt.is_empty()
}

/// Asks Cirrus to read the lead again too, so the next look is a newer one.
async fn read_lead(ctx: &super::super::Ctx, setup_id: &str) -> LeadRead {
    let cirrus = &ctx.cirrus;
    let nothing = LeadRead {
        accounts: None,
        positions: None,
    };
    let setup = match ctx.store.setup(&ctx.user, setup_id).await {
        Ok(Some(setup)) => setup,
        // Whoever turns it on finds out.
        Ok(None) => {
            return LeadRead {
                accounts: Some(Vec::new()),
                ..nothing
            }
        }
        Err(_) => return nothing,
    };
    let lead = &setup.lead;
    let accounts = with_login(ctx, |token| async move { cirrus.accounts(&token).await }).await;
    let positions = with_login(
        ctx,
        |token| async move { cirrus.positions(&token, lead).await },
    )
    .await;
    let refresh = with_login(
        ctx,
        |token| async move { cirrus.refresh(&token, lead).await },
    );
    if let Err(error) = refresh.await {
        tracing::warn!(account = lead.0, %error, "a lead was not read again");
    }
    LeadRead {
        accounts: accounts.ok(),
        positions: positions.ok().flatten(),
    }
}
