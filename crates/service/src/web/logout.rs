//! The user leaves this site in all browsers. The copying goes on.

use axum::extract::State;
use axum::http::header;
use axum::response::IntoResponse;
use axum::Extension;
use serde::Serialize;

use super::guard::User;
use super::{ok, Answer, Shared};

#[derive(Serialize)]
struct Done {}

pub async fn everywhere(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
) -> Answer {
    let cookie = shared.login.log_out_everywhere(&user).await?;
    Ok(([(header::SET_COOKIE, cookie)], ok(&Done {})?).into_response())
}
