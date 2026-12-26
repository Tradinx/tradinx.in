//! The envelope of every answer, and the status of each error code.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::Value;

/// The wait named with `rate_limited` and `slow_down`.
const RETRY_AFTER_MS: u64 = 1000;

#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub body: String,
    /// The wait that a refusal names.
    retry_after_ms: Option<u64>,
}

#[derive(Serialize)]
struct Success<T> {
    status: &'static str,
    data: T,
    error: (),
}

#[derive(Serialize)]
struct Failure<'a> {
    status: &'static str,
    data: (),
    error: ErrorBody<'a>,
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    code: &'a str,
    message: &'a str,
    field: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_after_ms: Option<u64>,
}

fn to_reply(status: u16, body: &impl Serialize) -> Reply {
    let (status, body) = match serde_json::to_string(body) {
        Ok(body) => (status, body),
        Err(error) => (500, error.to_string()),
    };
    Reply {
        status,
        body,
        retry_after_ms: None,
    }
}

/// Taken note of, and done later.
pub fn accepted(data: impl Serialize) -> Reply {
    Reply {
        status: 202,
        ..success(data)
    }
}

pub fn success(data: impl Serialize) -> Reply {
    let envelope = Success {
        status: "success",
        data,
        error: (),
    };
    to_reply(200, &envelope)
}

/// The parts of the public description the client uses, with the status of
/// every error code.
fn contract() -> &'static Value {
    static CONTRACT: OnceLock<Value> = OnceLock::new();
    CONTRACT.get_or_init(|| {
        serde_json::from_str(include_str!("../../../contract/cirrus.json")).expect("contract file")
    })
}

/// Panics for a code the API does not have.
pub fn status_of(code: &str) -> u16 {
    static STATUSES: OnceLock<HashMap<String, u16>> = OnceLock::new();
    let statuses = STATUSES.get_or_init(|| {
        serde_json::from_value(contract()["error_statuses"].clone()).expect("error statuses")
    });
    *statuses
        .get(code)
        .unwrap_or_else(|| panic!("the API has no error code {code}"))
}

/// Panics for a slice reason the API does not have.
pub fn check_slice_reason(reason: &str) {
    let known = contract()["schemas"]["SliceReason"]["enum"]
        .as_array()
        .is_some_and(|all| all.iter().any(|one| one == reason));
    assert!(known, "the API has no slice reason {reason}");
}

pub fn failure(code: &str, message: &str, field: Option<&str>) -> Reply {
    let wait = (code == "rate_limited").then_some(RETRY_AFTER_MS);
    refusal(code, message, field, wait)
}

/// Asks the caller to come back after this long.
pub fn limited(wait: Duration) -> Reply {
    let wait = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
    refusal("rate_limited", "too many requests", None, Some(wait))
}

fn refusal(code: &str, message: &str, field: Option<&str>, wait: Option<u64>) -> Reply {
    let envelope = Failure {
        status: "error",
        data: (),
        error: ErrorBody {
            code,
            message,
            field,
            retry_after_ms: wait,
        },
    };
    Reply {
        retry_after_ms: wait,
        ..to_reply(status_of(code), &envelope)
    }
}

/// An answer of the login part, which has no envelope.
pub fn plain(status: u16, body: &impl Serialize) -> Reply {
    to_reply(status, body)
}

/// Panics for an error the token address does not have.
pub fn oauth_status_of(error: &str) -> u16 {
    let known = contract()["schemas"]["OAuthErrorCode"]["enum"]
        .as_array()
        .is_some_and(|all| all.iter().any(|one| one == error));
    assert!(known, "the token address has no error {error}");
    match error {
        "invalid_client" => 401,
        "slow_down" => 429,
        "temporarily_unavailable" => 503,
        _ => 400,
    }
}

pub fn oauth_failure(error: &str, description: &str) -> Reply {
    let body = serde_json::json!({ "error": error, "error_description": description });
    to_reply(oauth_status_of(error), &body)
}

impl Reply {
    pub fn is_success(&self) -> bool {
        self.status == 200
    }
}

impl IntoResponse for Reply {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let json = (
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        let mut response = (status, [json], self.body).into_response();
        if status == StatusCode::TOO_MANY_REQUESTS {
            let wait = self.retry_after_ms.unwrap_or(RETRY_AFTER_MS);
            let seconds = HeaderValue::from(wait.div_ceil(1000));
            response.headers_mut().insert(header::RETRY_AFTER, seconds);
        }
        response
    }
}
