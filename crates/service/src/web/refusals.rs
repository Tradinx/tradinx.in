//! What the task of a user says when something was not done, for the page.

use axum::http::StatusCode;

use super::errors::ApiError;
use crate::run::{DoneError, ExitNowError, StateError, TakeLeadError};

const REFUSED: StatusCode = StatusCode::CONFLICT;
const LATER: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
/// The user must log in to Cirrus again.
const LOGIN_NEEDED: &str = "loginNeeded";

impl From<StateError> for ApiError {
    fn from(error: StateError) -> ApiError {
        let (status, reason) = match &error {
            StateError::NotFound | StateError::NoFollower => return ApiError::not_found(),
            StateError::Store(error) => return error.clone().into(),
            StateError::CannotExit(error) => return error.clone().into(),
            StateError::NotReady(_) => (LATER, "notReady"),
            StateError::GoesOn => (LATER, "noAnswerInTime"),
            StateError::IsOff => (REFUSED, "isOff"),
            StateError::HasStopped => (REFUSED, "hasStopped"),
            StateError::IsLeaving => (REFUSED, "isLeaving"),
            StateError::HoldsCopied => (REFUSED, "holdsCopied"),
            StateError::NotYet(_) => (REFUSED, "notYet"),
            StateError::DoesNotFit(_) => (REFUSED, ApiError::DOES_NOT_FIT),
        };
        ApiError::new(status, reason, error.to_string())
    }
}

impl From<ExitNowError> for ApiError {
    fn from(error: ExitNowError) -> ApiError {
        let (status, reason) = match &error {
            ExitNowError::Store(error) => return error.clone().into(),
            // Its text says where the units can be named now.
            ExitNowError::NotFound => (StatusCode::NOT_FOUND, "notFound"),
            ExitNowError::NotReady(_) | ExitNowError::PositionUnknown => (LATER, "notReady"),
            ExitNowError::GoesOn => (LATER, "noAnswerInTime"),
            ExitNowError::AccessRemoved => (REFUSED, LOGIN_NEEDED),
            ExitNowError::LoginNeeded => (REFUSED, "brokerLoginNeeded"),
            ExitNowError::MarketClosed => (REFUSED, "marketClosed"),
            ExitNowError::NoExit | ExitNowError::NothingOpen => (REFUSED, "nothingToExit"),
            ExitNowError::NotYet(_) => (REFUSED, "notYet"),
            ExitNowError::Changed => (REFUSED, "changed"),
            ExitNowError::DoesNotFit(_) => (REFUSED, ApiError::DOES_NOT_FIT),
        };
        ApiError::new(status, reason, error.to_string())
    }
}

impl From<DoneError> for ApiError {
    fn from(error: DoneError) -> ApiError {
        let (status, reason) = match &error {
            DoneError::Store(error) => return error.clone().into(),
            DoneError::NotFound => (StatusCode::NOT_FOUND, "notFound"),
            DoneError::NotReady(_) => (LATER, "notReady"),
            DoneError::GoesOn => (LATER, "noAnswerInTime"),
            DoneError::ClosesItself | DoneError::AsksForTheLead => (REFUSED, "closesItself"),
            DoneError::StillOpen => (REFUSED, "stillOpen"),
            DoneError::NotYet(_) => (REFUSED, "notYet"),
            DoneError::Changed => (REFUSED, "changed"),
            DoneError::DoesNotFit(_) | DoneError::PositionUnknown => {
                (REFUSED, ApiError::DOES_NOT_FIT)
            }
        };
        ApiError::new(status, reason, error.to_string())
    }
}

impl From<TakeLeadError> for ApiError {
    fn from(error: TakeLeadError) -> ApiError {
        let (status, reason) = match &error {
            TakeLeadError::Store(error) => return error.clone().into(),
            TakeLeadError::NotFound => return ApiError::not_found(),
            TakeLeadError::NotReady(_) | TakeLeadError::CopyingFails => (LATER, "notReady"),
            TakeLeadError::GoesOn => (LATER, "noAnswerInTime"),
            TakeLeadError::AccessRemoved => (REFUSED, LOGIN_NEEDED),
            TakeLeadError::NotYet(_) => (REFUSED, "notYet"),
            TakeLeadError::Changed { .. } => (REFUSED, "changed"),
        };
        ApiError::new(status, reason, error.to_string())
    }
}
