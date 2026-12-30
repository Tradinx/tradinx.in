//! What the API says when something was not done.

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use super::alerts::AlertView;
use super::look::KnownUnits;
use super::views::OpenUnits;
use crate::control::wire::{Reason, Refusal};
use crate::store::StoreError;

/// What the user must look at before asking again.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum IsNow {
    /// Which numbers do not fit. Sent back, it says that the user has seen these.
    Numbers(String),
    /// The alert as it is now.
    Alert(AlertView),
}

/// Why, for the page in `reason` and for a person in `text`.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ApiError {
    pub reason: &'static str,
    pub text: String,
    /// Which one is wrong, for example `followers[0].maxLots`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// Copied units that nobody would exit any more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub units: Option<Vec<OpenUnits>>,
    #[serde(flatten)]
    pub now: Option<Box<IsNow>>,
    #[serde(skip)]
    pub status: StatusCode,
    /// In seconds.
    #[serde(skip)]
    pub retry_after: Option<i64>,
}

impl ApiError {
    pub fn new(status: StatusCode, reason: &'static str, text: impl Into<String>) -> ApiError {
        ApiError {
            reason,
            text: text.into(),
            field: None,
            units: None,
            now: None,
            status,
            retry_after: None,
        }
    }

    pub const DOES_NOT_FIT: &'static str = "doesNotFit";

    /// The account holds something else than the setups count.
    pub fn does_not_fit(text: String) -> ApiError {
        ApiError::new(StatusCode::CONFLICT, ApiError::DOES_NOT_FIT, text)
    }

    pub fn with(self, now: Option<IsNow>) -> ApiError {
        ApiError {
            now: now.map(Box::new),
            ..self
        }
    }

    pub fn not_logged_in() -> ApiError {
        let text = "You are not logged in.";
        ApiError::new(StatusCode::UNAUTHORIZED, "notLoggedIn", text)
    }

    pub fn wrong_origin() -> ApiError {
        let text = "Only the TradinX site may ask for this.";
        ApiError::new(StatusCode::FORBIDDEN, "wrongOrigin", text)
    }

    pub fn not_found() -> ApiError {
        ApiError::new(StatusCode::NOT_FOUND, "notFound", "This does not exist.")
    }

    pub fn wrong_method() -> ApiError {
        let text = "This cannot be asked like that.";
        ApiError::new(StatusCode::METHOD_NOT_ALLOWED, "badQuestion", text)
    }

    pub fn too_many(retry_after: i64) -> ApiError {
        let text = "Too many changes in one minute. Wait a little and try again.";
        ApiError {
            retry_after: Some(retry_after),
            ..ApiError::new(StatusCode::TOO_MANY_REQUESTS, "tooMany", text)
        }
    }

    pub fn not_ready(text: &str) -> ApiError {
        ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "notReady", text)
    }

    pub fn bad_question(text: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::BAD_REQUEST, "badQuestion", text)
    }

    pub fn bad_setup(field: impl Into<String>, text: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::BAD_REQUEST, "badSetup", text).at(field)
    }

    pub fn of_setup(field: Option<String>, text: impl Into<String>) -> ApiError {
        ApiError::new(StatusCode::BAD_REQUEST, "badSetup", text).at_maybe(field)
    }

    pub fn at(self, field: impl Into<String>) -> ApiError {
        ApiError {
            field: Some(field.into()),
            ..self
        }
    }

    pub fn at_maybe(self, field: Option<String>) -> ApiError {
        ApiError { field, ..self }
    }

    pub fn map_text(self, change: impl FnOnce(String) -> String) -> ApiError {
        ApiError {
            text: change(self.text),
            ..self
        }
    }

    /// The text says when there can be others.
    pub fn with_units(self, known: KnownUnits) -> ApiError {
        let text = match known.are_all {
            true => self.text,
            false => {
                let text =
                    "TradinX cannot read which copied units are still open, so there can be \
                            some that are not named here. After this it does not exit any of them. \
                            Look at the positions and open orders in your broker's app.";
                text.to_string()
            }
        };
        let KnownUnits { units, are_all } = known;
        ApiError {
            text,
            units: Some(units).filter(|units| are_all || !units.is_empty()),
            ..self
        }
    }
}

/// The name on the page, and what kind of refusal it is.
fn of_reason(reason: Reason) -> (&'static str, StatusCode) {
    const REFUSED: StatusCode = StatusCode::CONFLICT;
    const LATER: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
    match reason {
        Reason::BadQuestion => ("badQuestion", StatusCode::BAD_REQUEST),
        Reason::BadSetup => ("badSetup", StatusCode::BAD_REQUEST),
        Reason::NotFound => ("notFound", StatusCode::NOT_FOUND),
        Reason::LoginNeeded => ("loginNeeded", REFUSED),
        Reason::AlreadyOn => ("alreadyOn", REFUSED),
        Reason::NotOff => ("notOff", REFUSED),
        Reason::TurnedOff => ("turnedOff", REFUSED),
        Reason::CannotLead => ("cannotLead", REFUSED),
        Reason::UnknownFollower => ("unknownFollower", REFUSED),
        Reason::OnlyPaper => ("onlyPaper", REFUSED),
        Reason::HoldsCopied => ("holdsCopied", REFUSED),
        Reason::OtherLead => ("otherLead", REFUSED),
        Reason::Changed => ("changed", REFUSED),
        Reason::NotReady => ("notReady", LATER),
        Reason::Busy => ("busy", LATER),
        Reason::NoAnswerInTime => ("noAnswerInTime", LATER),
        // Only a command can say wrongly who asks.
        Reason::Failed | Reason::NoUser | Reason::UnknownUser | Reason::SeveralUsers => {
            ("failed", LATER)
        }
    }
}

impl From<Refusal> for ApiError {
    fn from(refusal: Refusal) -> ApiError {
        let (reason, status) = of_reason(refusal.reason);
        let text = match refusal.reason {
            // Whose it is must not make a difference, not even in the text.
            Reason::NotFound => return ApiError::not_found(),
            Reason::HoldsCopied => {
                let text = "Copied units still count as open. After this TradinX does not exit \
                            them any more, so you have to do it yourself.";
                text.to_string()
            }
            Reason::OtherLead => {
                let text = "The lead of a setup cannot be changed. Make a new setup for another \
                            lead account.";
                text.to_string()
            }
            // What the database says is for the log.
            Reason::Failed => {
                tracing::error!(text = refusal.text, "a question of the site failed");
                // It can also be the answer that failed, after a change was saved.
                let text = "Something went wrong. If you wanted to change something, look whether \
                            it was done before you try again.";
                text.to_string()
            }
            _ => refusal.text,
        };
        ApiError {
            field: refusal.field,
            ..ApiError::new(status, reason, text)
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> ApiError {
        Refusal::from(error).into()
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, retry_after) = (self.status, self.retry_after);
        let answer = json(status, &Body { error: self });
        let Some(seconds) = retry_after else {
            return answer;
        };
        let wait = [(header::RETRY_AFTER, HeaderValue::from(seconds))];
        (wait, answer).into_response()
    }
}

#[derive(Serialize)]
struct Body {
    error: ApiError,
}

pub fn json(status: StatusCode, body: &impl Serialize) -> Response {
    const JSON: HeaderValue = HeaderValue::from_static("application/json");
    match serde_json::to_vec(body) {
        Ok(body) => (status, [(header::CONTENT_TYPE, JSON)], body).into_response(),
        Err(error) => {
            tracing::error!(%error, "an answer cannot be written");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}
