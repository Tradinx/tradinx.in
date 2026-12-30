//! Deleting a setup. What its followers have lost today still counts for them,
//! and only this task knows the prices for that. So it is worked out here and
//! saved in the same step.

use std::fmt;

use tokio::sync::oneshot;
use tradinx_core::{AccountId, SetupState};

use super::begin::NotReady;
use super::conflicts::Conflicts;
use super::daily::LastDay;
use super::state::UserLoop;
use crate::store::{LastDays, StoreError};
use crate::tokens::TokenError;

/// The setup is gone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deleted {
    /// Followers with open units that nobody knows a price of. What these have
    /// lost today does not count for the daily loss.
    pub without_price: Vec<AccountId>,
    /// The same for followers whose day cannot be read.
    pub day_unreadable: Vec<AccountId>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DeleteError {
    /// It cannot be done now.
    NotReady(NotReady),
    NotOff,
    /// The access was removed, and the setup could not be saved as off yet. The user
    /// has nothing to do for that.
    NotOffYet,
    /// Copied units are still open, and nobody would exit them any more. The user
    /// must know that first.
    HoldsCopied,
    /// It takes longer than a request may wait, and goes on. Asking again gives the
    /// result.
    GoesOn,
    Store(StoreError),
}

impl fmt::Display for DeleteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DeleteError::NotReady(why) => why.fmt(f),
            DeleteError::NotOff => write!(f, "Turn the setup off first."),
            DeleteError::NotOffYet => write!(
                f,
                "This service is still trying to save the setup as turned off, because the \
                 access to Cirrus was removed. It copies and exits nothing meanwhile. Ask again \
                 in a minute."
            ),
            DeleteError::HoldsCopied => write!(
                f,
                "This setup still counts copied units as open. Once it is deleted, nothing knows \
                 them any more, and nothing exits them. If you have exited them or want to keep \
                 them, delete it all the same."
            ),
            DeleteError::GoesOn => {
                write!(
                    f,
                    "The setup is still being deleted. Ask again in a minute."
                )
            }
            DeleteError::Store(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for DeleteError {}

impl From<StoreError> for DeleteError {
    fn from(error: StoreError) -> DeleteError {
        match error {
            StoreError::NotOff => DeleteError::NotOff,
            StoreError::HoldsCopied => DeleteError::HoldsCopied,
            StoreError::Unavailable => DeleteError::NotReady(NotReady::DatabaseAway),
            error => DeleteError::Store(error),
        }
    }
}

pub struct Deletion {
    pub setup_id: String,
    pub user_knows: bool,
    pub answer: oneshot::Sender<Result<Deleted, DeleteError>>,
}

impl UserLoop {
    pub(super) async fn on_deletion(&mut self, request: Deletion) -> Result<(), StoreError> {
        let mut conflicts = Conflicts::default();
        let answer = loop {
            match self.delete(&request).await {
                Err(DeleteError::Store(error @ StoreError::LeaseLost)) => return Err(error),
                // An exit has filled meanwhile, for example.
                Err(DeleteError::Store(StoreError::Conflict)) if conflicts.can_go_on() => {
                    conflicts.wait().await;
                }
                answer => break answer,
            }
        };
        // Nobody waits for the answer any more when this fails.
        let _ = request.answer.send(answer);
        Ok(())
    }

    /// Also when the feed has not said it yet.
    pub(super) async fn has_no_access(&self) -> bool {
        self.is_out || self.ctx.tokens.get(&self.ctx.user).await == Err(TokenError::AccessRemoved)
    }

    async fn delete(&mut self, request: &Deletion) -> Result<Deleted, DeleteError> {
        let (store, user) = (self.ctx.store.clone(), self.ctx.user.clone());
        let Some(setup) = store.setup(&user, &request.setup_id).await? else {
            return Ok(Deleted {
                without_price: Vec::new(),
                day_unreadable: Vec::new(),
            });
        };
        if setup.state != SetupState::Off {
            return Err(match self.ctx.removed.is_not_off(&setup.id) {
                true => DeleteError::NotOffYet,
                false => DeleteError::NotOff,
            });
        }
        let last = self.last_day(&setup).await?;
        // Right after a start the prices are still on their way. Without an
        // access none will come.
        if !last.without_price.is_empty() && !self.is_ready() && !self.has_no_access().await {
            return Err(DeleteError::NotReady(NotReady::NoFeed));
        }
        let LastDay {
            book_version,
            date,
            days,
            changed,
            without_price,
            day_unreadable,
        } = last;
        let last = LastDays {
            book_version,
            date,
            days: &changed,
        };
        if request.answer.is_closed() {
            // Whoever asked has gone, and would not know that it is deleted.
            return Err(DeleteError::NotReady(NotReady::NoFeed));
        }
        // They may be saved, whatever the error says.
        self.daily.days = None;
        let delete = self.ctx.delete_setup(&setup, request.user_knows, &last);
        delete.await?;
        self.daily.days = Some((date, days));
        Ok(Deleted {
            without_price,
            day_unreadable,
        })
    }
}
