//! What the service says when something was not done, as a typed reason.

use super::setup_file::FileError;
use super::wire::{Reason, Refusal};
use crate::run::{ChangeError, DeleteError, NotReady, TurnOnError};
use crate::store::StoreError;

impl From<StoreError> for Refusal {
    fn from(error: StoreError) -> Refusal {
        match error {
            StoreError::Unavailable => NotReady::DatabaseAway.into(),
            error => Refusal::new(Reason::Failed, error),
        }
    }
}

impl From<NotReady> for Refusal {
    fn from(why: NotReady) -> Refusal {
        Refusal::new(Reason::NotReady, why)
    }
}

impl From<FileError> for Refusal {
    fn from(error: FileError) -> Refusal {
        Refusal {
            field: error.field,
            ..Refusal::new(Reason::BadSetup, error.text)
        }
    }
}

impl From<TurnOnError> for Refusal {
    fn from(error: TurnOnError) -> Refusal {
        let reason = match &error {
            TurnOnError::NotReady(_) | TurnOnError::GoesOn => Reason::NotReady,
            TurnOnError::AccessRemoved => Reason::LoginNeeded,
            TurnOnError::NotFound => Reason::NotFound,
            TurnOnError::NotOff => Reason::AlreadyOn,
            TurnOnError::TurnedOff => Reason::TurnedOff,
            TurnOnError::CannotLead => Reason::CannotLead,
            TurnOnError::UnknownFollower(_) => Reason::UnknownFollower,
            TurnOnError::OnlyPaper(_) => Reason::OnlyPaper,
            TurnOnError::HoldsCopied => Reason::HoldsCopied,
            TurnOnError::Store(error) => return error.clone().into(),
        };
        Refusal::new(reason, error)
    }
}

impl From<DeleteError> for Refusal {
    fn from(error: DeleteError) -> Refusal {
        let reason = match &error {
            // Asking again gives the result of one that goes on.
            DeleteError::NotReady(_) | DeleteError::NotOffYet | DeleteError::GoesOn => {
                Reason::NotReady
            }
            DeleteError::NotOff => Reason::NotOff,
            DeleteError::HoldsCopied => Reason::HoldsCopied,
            DeleteError::Store(error) => return error.clone().into(),
        };
        Refusal::new(reason, error)
    }
}

impl From<ChangeError> for Refusal {
    fn from(error: ChangeError) -> Refusal {
        let reason = match &error {
            ChangeError::NotReady(_) | ChangeError::GoesOn => Reason::NotReady,
            ChangeError::NotFound => Reason::NotFound,
            ChangeError::HoldsCopied(_) => Reason::HoldsCopied,
            ChangeError::NotOff => Reason::NotOff,
            ChangeError::Changed => Reason::Changed,
            ChangeError::OtherLead(_) | ChangeError::Store(StoreError::OtherLead) => {
                Reason::OtherLead
            }
            ChangeError::Invalid(_) | ChangeError::Store(StoreError::AccountInUse) => {
                Reason::BadSetup
            }
            ChangeError::Store(error) => return error.clone().into(),
        };
        Refusal::new(reason, error)
    }
}
