//! Who is logged in, and whether copying goes on.

use axum::extract::State;
use axum::Extension;
use serde::Serialize;

use super::guard::User;
use super::{ok, Answer, Shared};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Me {
    /// None when Cirrus does not say it now.
    email: Option<String>,
    paper_only: bool,
    is_copying: bool,
    /// Where broker accounts are added and logged in.
    brokers_url: String,
}

pub async fn me(State(shared): State<Shared>, Extension(User(user)): Extension<User>) -> Answer {
    let health = shared.desk.runner.health();
    ok(&Me {
        email: shared.labels.email(&user).await,
        paper_only: shared.desk.paper_only,
        is_copying: health.is_in_charge && health.database_away_since.is_none(),
        brokers_url: shared.brokers_url.to_string(),
    })
}
