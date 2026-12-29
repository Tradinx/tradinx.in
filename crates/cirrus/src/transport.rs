//! Sends one request once and sorts the answer. Anything that does not prove
//! that nothing was done is `NoAnswer`.

use std::borrow::Cow;
use std::error::Error as _;
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER};
use reqwest::{Method, Response, StatusCode};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use tradinx_core::Secret;
use url::{Host, Url};

use crate::error::CirrusError;
use crate::wire::ErrorBody;

/// Larger answers are not read.
pub(crate) const MAX_ANSWER_BYTES: usize = 4 * 1024 * 1024;

/// The longest wait that is believed. No number of a server can overflow then.
const LONGEST_WAIT_SECONDS: u64 = 24 * 60 * 60;

/// The server errors that say nothing was done. After any other one an order
/// may be at the broker, for example `broker_outcome_unknown`.
pub const NOTHING_DONE: [&str; 6] = [
    "service_unavailable",
    "unavailable",
    "instruments_unavailable",
    "limit_unavailable",
    "trigger_worker_down",
    "broker_refused",
];

#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    pub connect: Duration,
    /// For the whole call, the reading of the answer included.
    pub total: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Timeouts {
            connect: Duration::from_secs(5),
            total: Duration::from_secs(30),
        }
    }
}

/// The HTTP client to give to `Cirrus::new`. It follows no redirect, sends
/// nothing a second time by itself and uses no proxy, so a token never passes
/// through one, not even for this machine.
pub fn http_client(timeouts: Timeouts) -> reqwest::Result<reqwest::Client> {
    client_builder(timeouts).build()
}

pub(crate) fn client_builder(timeouts: Timeouts) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .connect_timeout(timeouts.connect)
        .timeout(timeouts.total)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
}

pub(crate) struct Call<'a> {
    pub method: Method,
    pub url: Url,
    pub token: &'a Secret,
    pub key: Option<&'a str>,
    pub body: Option<String>,
}

#[derive(Deserialize)]
struct Envelope<T> {
    status: String,
    data: Option<T>,
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    status: String,
    error: ErrorBody,
}

/// Plain HTTP would show the token, so it is only for this machine.
pub(crate) fn is_safe(url: &Url) -> bool {
    let local = match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    };
    url.scheme() == "https" || (url.scheme() == "http" && local)
}

fn headers(token: &Secret, key: Option<&str>) -> Result<HeaderMap, CirrusError> {
    let mut authorization = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
        .map_err(|_| CirrusError::Invalid("the token cannot be a header".into()))?;
    authorization.set_sensitive(true);
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, authorization);
    if let Some(key) = key {
        let printable = key.bytes().all(|b| (b' '..=b'~').contains(&b));
        let value = HeaderValue::from_str(key).ok();
        match value {
            Some(value) if printable && (1..=128).contains(&key.len()) => {
                headers.insert("idempotency-key", value);
            }
            _ => {
                return Err(CirrusError::Invalid(
                    "the idempotency key must be 1 to 128 printable characters".into(),
                ))
            }
        }
    }
    Ok(headers)
}

/// The error and its causes, without the address.
fn describe(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(next) = cause {
        text = format!("{text}: {next}");
        cause = next.source();
    }
    text
}

pub(crate) fn transport_error(error: reqwest::Error) -> CirrusError {
    if error.is_connect() {
        CirrusError::NotSent(describe(error))
    } else if error.is_builder() {
        CirrusError::Invalid(describe(error))
    } else {
        CirrusError::NoAnswer(describe(error))
    }
}

pub(crate) async fn read_body(mut response: Response) -> Result<Vec<u8>, CirrusError> {
    let mut body = Vec::new();
    while let Some(part) = response.chunk().await.map_err(|e| no_answer(describe(e)))? {
        if body.len() + part.len() > MAX_ANSWER_BYTES {
            return Err(no_answer("the answer is too large".into()));
        }
        body.extend_from_slice(&part);
    }
    Ok(body)
}

/// Cirrus may repeat the token anywhere in an answer, so it is taken out of
/// every text before anything is read from it. JSON can write one text in many
/// ways, so each is decoded first. All else stays as it was written, because
/// numbers must not pass through a binary float. Empty when it is not JSON.
fn redact(body: &[u8], token: &Secret) -> Vec<u8> {
    let Ok(text) = std::str::from_utf8(body) else {
        return Vec::new();
    };
    let mut clean = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('"') {
        let (before, quoted) = rest.split_at(start);
        let mut texts = serde_json::Deserializer::from_str(quoted).into_iter::<String>();
        let Some(Ok(decoded)) = texts.next() else {
            return Vec::new();
        };
        let (written, after) = quoted.split_at(texts.byte_offset());
        clean.push_str(before);
        clean.push_str(&hide(written, &decoded, token.expose()));
        rest = after;
    }
    (clean + rest).into_bytes()
}

/// The same for a text that may be no JSON. There the token can stand outside of
/// quotes too.
pub(crate) fn without_token(text: &str, token: &Secret) -> String {
    let clean = String::from_utf8(redact(text.as_bytes(), token)).unwrap_or_default();
    let clean = match clean.is_empty() {
        true => text.to_string(),
        false => clean,
    };
    match token.expose() {
        "" => clean,
        secret => clean.replace(secret, "***"),
    }
}

/// The text as it was written, or without the token when that is in it.
fn hide<'a>(written: &'a str, decoded: &str, secret: &str) -> Cow<'a, str> {
    if secret.is_empty() || !decoded.contains(secret) {
        return Cow::Borrowed(written);
    }
    let hidden = decoded.replace(secret, "***");
    Cow::Owned(serde_json::Value::String(hidden).to_string())
}

pub(crate) fn no_answer(why: String) -> CirrusError {
    CirrusError::NoAnswer(why)
}

fn read_success<T: DeserializeOwned>(status: StatusCode, body: &[u8]) -> Result<T, CirrusError> {
    let unreadable =
        |why: String| no_answer(format!("{status} with an answer we cannot read{why}"));
    // Only the place of a mistake is kept, not the text of the answer.
    let envelope: Envelope<T> = serde_json::from_slice(body)
        .map_err(|e| unreadable(format!(" (line {}, column {})", e.line(), e.column())))?;
    match envelope.data {
        Some(data) if envelope.status == "success" => Ok(data),
        _ => Err(unreadable(String::new())),
    }
}

/// A refusal needs the error shape: a proxy's own page proves nothing.
fn read_failure(status: StatusCode, wait_seconds: Option<u64>, body: &[u8]) -> CirrusError {
    let error = match serde_json::from_slice::<ErrorEnvelope>(body) {
        Ok(envelope) if envelope.status == "error" => envelope.error,
        _ => return no_answer(format!("{status} without an error answer")),
    };
    let is_refusal = status.is_client_error()
        || (status.is_server_error() && NOTHING_DONE.contains(&error.code.as_str()));
    if !is_refusal {
        return no_answer(format!("{status} {}: {}", error.code, error.message));
    }
    CirrusError::Refused {
        status: status.as_u16(),
        code: error.code,
        message: error.message,
        reason: error.reason,
        retry_after_ms: error
            .retry_after_ms
            .or_else(|| wait_seconds.map(|s| s * 1000))
            .map(|wait| wait.min(LONGEST_WAIT_SECONDS * 1000)),
    }
}

/// The seconds of `Retry-After`. A number that fits no type is still a long
/// wait, not none.
pub(crate) fn wait_seconds(response: &Response) -> Option<u64> {
    let wait = response.headers().get(RETRY_AFTER)?.to_str().ok()?;
    let is_number = !wait.is_empty() && wait.bytes().all(|b| b.is_ascii_digit());
    let seconds = is_number.then(|| wait.parse().unwrap_or(LONGEST_WAIT_SECONDS));
    seconds.map(|wait| wait.min(LONGEST_WAIT_SECONDS))
}

/// Sends the request once and returns the `data` of a successful answer.
pub(crate) async fn send<T: DeserializeOwned>(
    http: &reqwest::Client,
    call: Call<'_>,
) -> Result<T, CirrusError> {
    if !is_safe(&call.url) {
        return Err(CirrusError::Invalid("the address must use https".into()));
    }
    let mut request = http
        .request(call.method, call.url)
        .headers(headers(call.token, call.key)?);
    if let Some(body) = call.body {
        request = request.header(CONTENT_TYPE, "application/json").body(body);
    }
    let response = request.send().await.map_err(transport_error)?;
    let status = response.status();
    if status == StatusCode::UNAUTHORIZED {
        return Err(CirrusError::Unauthorized);
    }
    let wait_seconds = wait_seconds(&response);
    let body = redact(&read_body(response).await?, call.token);
    if status.is_success() {
        read_success(status, &body)
    } else {
        Err(read_failure(status, wait_seconds, &body))
    }
}
