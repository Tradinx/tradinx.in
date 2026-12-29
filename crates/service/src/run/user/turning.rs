//! Turning a setup on. What the lead holds by then is not copied, so its orders
//! and its positions must be of the same moment: a fill that is in only one of
//! them would be copied although it is old, or never be copied at all.

use std::fmt;

use tokio::sync::oneshot;
use tradinx_cirrus::AccountView;
use tradinx_core::{AccountId, Book, Setup, SetupState};

use super::super::paper::is_paper;
use super::begin::{LeadRead, Meant, NotReady, ReadPositions};
use super::moment::{Not, Reason};
use super::state::UserLoop;
use crate::open::holds_copied;
use crate::store::StoreError;

/// Copying has begun.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnedOn {
    /// Followers that Cirrus cannot trade in now. They get no entries until they
    /// are logged in.
    pub not_ready: Vec<AccountId>,
    /// Followers with units from before of which nobody knows a price, or whose day
    /// cannot be read. What these have lost today before this does not count for the
    /// daily loss.
    pub loss_not_kept: Vec<AccountId>,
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
    /// It takes longer than a request may wait. Asking again gives the result.
    GoesOn,
    Store(StoreError),
}

impl fmt::Display for TurnOnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TurnOnError::NotReady(why) => why.fmt(f),
            TurnOnError::AccessRemoved => write!(f, "Log in with Cirrus again."),
            TurnOnError::NotFound => write!(f, "The setup does not exist."),
            TurnOnError::NotOff => write!(f, "The setup is on already, or paused. Resume it when it is paused."),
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
            TurnOnError::GoesOn => write!(f, "This takes longer. Ask again in a minute."),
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

impl From<NotReady> for TurnOnError {
    fn from(why: NotReady) -> TurnOnError {
        TurnOnError::NotReady(why)
    }
}

impl Reason for TurnOnError {
    fn of_the_store(error: StoreError) -> TurnOnError {
        match error {
            StoreError::NotFound => TurnOnError::NotFound,
            error => TurnOnError::Store(error),
        }
    }
}

impl UserLoop {
    /// Nothing else happens in this loop meanwhile, so no update of the lead is
    /// lost between the book and the setup.
    pub(super) async fn turn_on(
        &mut self,
        request: &TurnOn,
        read: &LeadRead,
        kept: &mut Option<ReadPositions>,
    ) -> Result<TurnedOn, Not<TurnOnError>> {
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
        let (orders, nets) = self.one_moment(&setup.lead, read, kept, &Meant::Everything)?;
        if request.answer.is_closed() {
            // Whoever asked has gone, and would not know that it is on.
            return Err(Not::Yet(NotReady::OrdersNotRead));
        }
        let nets: Vec<_> = nets.into_iter().collect();
        let begun = Book::begin(&setup.id, &orders, &nets);
        let book = match &old {
            Some(old) => begun.after(old),
            None => begun,
        };
        let version = old.map(|book| book.version);
        let loss_not_kept = self.end_book(&setup).await?;
        self.ctx.create_book(&setup, version, &book).await?;
        self.has_new_book(&setup.id);
        self.ctx.unclear.remove_setup(&setup.id);
        // Only now, or a fill could be copied that is in no book yet.
        let on = Setup {
            state: SetupState::On,
            ..setup.clone()
        };
        store.change_setup(&user, &setup, &on).await?;
        Ok(TurnedOn {
            not_ready: self.is_on_now(&on).await,
            loss_not_kept,
        })
    }

    /// Gives the followers that are not logged in.
    async fn is_on_now(&mut self, on: &Setup) -> Vec<AccountId> {
        self.works_again(&on.id).await;
        self.leads.insert(on.lead.clone());
        let accounts = on.followers.iter().map(|row| row.account.clone());
        self.follow(accounts.clone().collect());
        let not_ready = accounts.filter(|account| !self.is_logged_in(account));
        not_ready.collect()
    }
}

fn check_accounts(
    setup: &Setup,
    accounts: &[AccountView],
    paper_only: bool,
) -> Result<(), Not<TurnOnError>> {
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
