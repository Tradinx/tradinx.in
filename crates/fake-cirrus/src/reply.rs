//! The envelope of every answer, and the status of each error code.

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

/// The wait named with `rate_limited`.
const RETRY_AFTER_MS: u64 = 1000;

#[derive(Clone, Debug)]
pub struct Reply {
    pub status: u16,
    pub body: String,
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
    match serde_json::to_string(body) {
        Ok(body) => Reply { status, body },
        Err(error) => Reply {
            status: 500,
            body: error.to_string(),
        },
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

fn status_of(code: &str) -> u16 {
    match code {
        "malformed_json" | "invalid_query" | "idempotency_key_required" => 400,
        "invalid_idempotency_key" => 400,
        "unauthorized" => 401,
        "forbidden" => 403,
        "account_not_found" | "instrument_not_found" | "order_not_found" => 404,
        "rate_limited" => 429,
        "broker_refused" => 502,
        "service_unavailable" | "unavailable" | "instruments_unavailable" => 503,
        "broker_outcome_unknown" => 504,
        "invalid_request" | "idempotency_key_reused" | "stale_quote" => 422,
        "partial_lot_position" | "exit_already_working" => 422,
        _ => 409,
    }
}

pub fn failure(code: &str, message: &str, field: Option<&str>) -> Reply {
    let envelope = Failure {
        status: "error",
        data: (),
        error: ErrorBody {
            code,
            message,
            field,
            retry_after_ms: (code == "rate_limited").then_some(RETRY_AFTER_MS),
        },
    };
    to_reply(status_of(code), &envelope)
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
            let seconds = HeaderValue::from(RETRY_AFTER_MS / 1000);
            response.headers_mut().insert(header::RETRY_AFTER, seconds);
        }
        response
    }
}
