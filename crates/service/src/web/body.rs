//! The body of a change: one JSON object, or nothing.

use std::convert::Infallible;
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{FromRequest, Request};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use tokio::time::timeout;

use super::errors::ApiError;

/// It is small, so whoever needs longer keeps a connection for nothing.
const LONGEST_TIME: Duration = Duration::from_secs(10);

pub struct Body(Result<Bytes, ApiError>);

impl<S: Send + Sync> FromRequest<S> for Body {
    type Rejection = Infallible;

    async fn from_request(request: Request, state: &S) -> Result<Body, Infallible> {
        Ok(Body(read_within(LONGEST_TIME, request, state).await))
    }
}

async fn read_within<S: Send + Sync>(
    longest: Duration,
    request: Request,
    state: &S,
) -> Result<Bytes, ApiError> {
    let read = timeout(longest, Bytes::from_request(request, state)).await;
    let read = read.ok().and_then(Result::ok);
    let text = "The question is too long or did not arrive whole.";
    read.ok_or_else(|| ApiError::bad_question(text))
}

/// The user knows that copied units are open, and leaves them so.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Leave {
    #[serde(default)]
    pub leave_open: bool,
}

/// Without a body the user has said nothing about open units.
pub fn leave_open(body: Body) -> Result<bool, ApiError> {
    let said: Leave = read(&whole(body)?)?;
    Ok(said.leave_open)
}

pub fn whole(body: Body) -> Result<Bytes, ApiError> {
    body.0
}

/// A body that may also be missing, and then nothing in it is said.
pub fn read<T: DeserializeOwned + Default>(body: &Bytes) -> Result<T, ApiError> {
    if body.is_empty() {
        return Ok(T::default());
    }
    object(body).map_err(|(field, text)| ApiError::bad_question(text).at_maybe(field))
}

/// An error is the field that is wrong and what is wrong with it.
pub fn object<T: DeserializeOwned>(body: &[u8]) -> Result<T, (Option<String>, String)> {
    // A list would be taken for the fields in their order.
    if body.trim_ascii_start().first() != Some(&b'{') {
        return Err((None, "This is not a JSON object.".to_string()));
    }
    let mut json = serde_json::Deserializer::from_slice(body);
    let read = serde_path_to_error::deserialize(&mut json).map_err(|error| {
        let path = Some(error.path().to_string());
        let path = path.filter(|path| path != "." && path != "?");
        (path, format!("{}.", error.inner()))
    })?;
    json.end().map_err(|error| (None, format!("{error}.")))?;
    Ok(read)
}

#[cfg(test)]
mod tests {
    use axum::body::Body as Sent;

    use super::*;

    #[tokio::test]
    async fn a_body_that_never_ends_is_not_waited_for() {
        let body = Sent::from_stream(futures_util::stream::pending::<Result<Bytes, Infallible>>());
        let request = Request::new(body);
        let read = read_within(Duration::from_millis(20), request, &()).await;
        assert_eq!(read.unwrap_err().reason, "badQuestion");
    }
}
