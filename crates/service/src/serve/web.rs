//! The web server: the login, the API of the site, the health check, and a page that
//! says whether this browser is logged in.

use std::io;
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;

use axum::extract::{RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::get;
use axum::Router;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::login::Login;
use crate::run::{Health, Runner};
use crate::web::{self, Api};

/// Until the database is there, everything is answered with 503.
pub async fn while_away(
    listener: TcpListener,
    site_url: Url,
    ready: CancellationToken,
) -> io::Result<()> {
    let away = web::while_away(&site_url).fallback(|| async { StatusCode::SERVICE_UNAVAILABLE });
    let server = axum::serve(tokio::net::TcpListener::from_std(listener)?, away);
    server.with_graceful_shutdown(ready.cancelled_owned()).await
}

/// Until `stop`. Requests that have begun still get their answer.
pub async fn serve(
    listener: TcpListener,
    (login, api): (Login, Api),
    runner: Arc<Runner>,
    stop: CancellationToken,
) -> io::Result<()> {
    let own = Router::new()
        .route("/", get(page).with_state(login.clone()))
        .route("/health", get(health).with_state(runner));
    let router = own.merge(login.routes()).merge(api.router());
    let router = router.into_make_service_with_connect_info::<SocketAddr>();
    let server = axum::serve(tokio::net::TcpListener::from_std(listener)?, router);
    server.with_graceful_shutdown(stop.cancelled_owned()).await
}

/// 200 while this copy of the service copies. It says no more, because anybody
/// can ask.
async fn health(State(runner): State<Arc<Runner>>) -> StatusCode {
    status_of(&runner.health())
}

fn status_of(health: &Health) -> StatusCode {
    match health.is_in_charge && health.database_away_since.is_none() {
        true => StatusCode::OK,
        false => StatusCode::SERVICE_UNAVAILABLE,
    }
}

/// Where a browser comes after a login when there is no other site.
async fn page(
    State(login): State<Login>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> (StatusCode, &'static str) {
    const START: &str = "Open /auth/start to log in with Cirrus.\n";
    const REFUSED: &str = "You did not allow TradinX to use Cirrus, so you are not logged in. \
                           Open /auth/start to try again.\n";
    const FAILED: &str = "The login did not work. Open /auth/start to try again.\n";
    match (query.as_deref(), login.user(&headers).await) {
        (Some("login=refused"), _) => (StatusCode::OK, REFUSED),
        (Some("login=failed"), _) => (StatusCode::OK, FAILED),
        (_, Ok(Some(_))) => (StatusCode::OK, "You are logged in. TradinX is running.\n"),
        (_, Ok(None)) => (StatusCode::OK, START),
        (_, Err(_)) => {
            let text = "The database cannot be reached. Try again.\n";
            (StatusCode::SERVICE_UNAVAILABLE, text)
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::DateTime;

    use super::*;

    #[test]
    fn it_is_healthy_only_in_charge_and_with_a_database() {
        let well = Health {
            is_in_charge: true,
            ..Health::default()
        };
        let away = Health {
            database_away_since: Some(DateTime::UNIX_EPOCH),
            ..well
        };
        assert_eq!(status_of(&well), StatusCode::OK);
        for ill in [Health::default(), away] {
            assert_eq!(status_of(&ill), StatusCode::SERVICE_UNAVAILABLE);
        }
    }
}
