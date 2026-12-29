//! The body of a change: one JSON object, or nothing.

use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use serde::de::DeserializeOwned;
use serde::Deserialize;

use super::errors::ApiError;

pub type Body = Result<Bytes, BytesRejection>;

/// The user knows that copied units are open, and leaves them so.
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Leave {
    #[serde(default)]
    pub leave_open: bool,
}

/// Without a body the user has said nothing about open units.
pub fn leave_open(body: Body) -> Result<bool, ApiError> {
    let body = whole(body)?;
    if body.is_empty() {
        return Ok(false);
    }
    let read: Result<Leave, _> = object(&body);
    let read = read.map_err(|(field, text)| ApiError::bad_question(text).at_maybe(field))?;
    Ok(read.leave_open)
}

pub fn whole(body: Body) -> Result<Bytes, ApiError> {
    body.map_err(|_| ApiError::bad_question("The question is too long or did not arrive whole."))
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
