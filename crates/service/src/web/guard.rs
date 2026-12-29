//! Stands before every route: who asks, from where, and how often.

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::errors::ApiError;
use super::Shared;
use crate::per_minute::seconds_left;

/// Whose session it is. Only the guard makes one, so a route that takes it is never
/// reached without a session.
#[derive(Clone)]
pub struct User(pub String);

pub async fn guard(State(shared): State<Shared>, request: Request, next: Next) -> Response {
    let headers = request.headers().clone();
    if request.method() == Method::OPTIONS {
        return shared.site.preflight(&headers);
    }
    let answer = match admitted(&shared, request.method(), &headers).await {
        Ok(user) => {
            let mut request = request;
            request.extensions_mut().insert(user);
            next.run(request).await
        }
        Err(error) => error.into_response(),
    };
    shared.site.let_in(&headers, answer)
}

/// The website first: nothing is read for another one.
async fn admitted(shared: &Shared, method: &Method, headers: &HeaderMap) -> Result<User, ApiError> {
    let is_change = !matches!(*method, Method::GET | Method::HEAD);
    if is_change && !shared.site.is_origin_of(headers) {
        return Err(ApiError::wrong_origin());
    }
    let user = shared.login.user(headers).await?;
    let user = user.ok_or_else(ApiError::not_logged_in)?;
    let now = shared.desk.clock.now();
    if is_change && !shared.changes.allows(user.clone(), now) {
        return Err(ApiError::too_many(seconds_left(now)));
    }
    Ok(User(user))
}
