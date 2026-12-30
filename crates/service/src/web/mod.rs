//! The API of the site: JSON under `/v1`, for the user of the session cookie.
//!
//! `guard` stands before every route. A route reads the request, asks the desk of the
//! commands or the task of the user, and turns the result into a view. No rule of
//! copying is here.
//!
//! Account numbers, and IDs that hold one, never leave as they are (`numbers`).

mod accounts;
mod alert_acts;
mod alerts;
mod body;
mod copies;
mod disconnect;
mod errors;
mod guard;
mod labels;
mod logout;
mod look;
mod me;
mod misfit;
mod numbers;
mod refusals;
mod remembered;
mod setup_input;
mod setups;
mod starts;
mod states;
mod views;
mod wording;

use std::future::Future;
use std::sync::Arc;

use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::middleware;
use axum::response::Response;
use axum::routing::{delete, get, post, put, MethodRouter};
use axum::Router;
use chrono::NaiveDate;
use tradinx_core::Secret;
use url::Url;

use crate::control::Desk;
use crate::india;
use crate::login::Login;
use crate::per_minute::PerMinute;
use crate::site::Site;
use errors::ApiError;
use labels::Labels;
use starts::Starts;

/// Under which all routes are.
const BASE: &str = "/v1";
const CHANGES_A_MINUTE: u32 = 60;
/// A setup with all its followers has less than 10 KiB.
const LONGEST_BODY: usize = 64 * 1024;

/// What the API needs.
pub struct ApiParts {
    pub desk: Desk,
    pub login: Login,
    /// The only website that may use it.
    pub site_url: Url,
    /// Where the user adds broker accounts and logs in to them.
    pub brokers_url: Url,
    /// Nobody outside may know it: the IDs of accounts are worked out with it. With
    /// another one all of them change.
    pub key: Secret,
}

pub struct Inner {
    desk: Desk,
    login: Login,
    site: Site,
    brokers_url: Url,
    key: Secret,
    changes: PerMinute<String>,
    starts: Starts,
    labels: Labels,
}

impl Inner {
    /// In India.
    fn today(&self) -> NaiveDate {
        india::day(self.desk.clock.now())
    }
}

type Shared = Arc<Inner>;
type Answer = Result<Response, ApiError>;

/// All copies share their state.
#[derive(Clone)]
pub struct Api {
    shared: Shared,
}

impl Api {
    pub fn new(parts: ApiParts) -> Api {
        let labels = Labels::new(&parts.desk);
        Api {
            shared: Arc::new(Inner {
                desk: parts.desk,
                login: parts.login,
                site: Site::new(&parts.site_url),
                brokers_url: parts.brokers_url,
                key: parts.key,
                changes: PerMinute::new(CHANGES_A_MINUTE),
                starts: Starts::default(),
                labels,
            }),
        }
    }

    pub fn router(&self) -> Router {
        let routes = table().into_iter();
        let routes = routes.fold(Router::new(), |router, (_, path, handler)| {
            router.route(path.trim_start_matches(BASE), handler)
        });
        let shared = &self.shared;
        // The guard is outermost, so it also stands before what does not exist.
        let routes = routes
            .fallback(|| async { ApiError::not_found() })
            .method_not_allowed_fallback(|| async { ApiError::wrong_method() })
            .layer(DefaultBodyLimit::max(LONGEST_BODY))
            .layer(middleware::from_fn_with_state(shared.clone(), guard::guard))
            .with_state(shared.clone());
        Router::new().nest(BASE, routes)
    }
}

/// While there is no database, the site hears that it can try again.
pub fn while_away(site_url: &Url) -> Router {
    let site = Site::new(site_url);
    let away = move |method: axum::http::Method, headers: axum::http::HeaderMap| async move {
        if method == axum::http::Method::OPTIONS {
            return site.preflight(&headers);
        }
        let error = ApiError::not_ready("TradinX is starting. Try again in a moment.");
        site.let_in(&headers, axum::response::IntoResponse::into_response(error))
    };
    Router::new().nest(BASE, Router::new().fallback(away))
}

/// Every route there is, for whoever checks something for all of them.
pub fn routes() -> Vec<(&'static str, &'static str)> {
    let table = table().into_iter();
    table.map(|(method, path, _)| (method, path)).collect()
}

fn table() -> Vec<(&'static str, &'static str, MethodRouter<Shared>)> {
    vec![
        ("GET", "/v1/me", get(me::me)),
        ("GET", "/v1/accounts", get(accounts::list)),
        ("GET", "/v1/setups", get(setups::list)),
        ("POST", "/v1/setups", post(setups::create)),
        ("GET", "/v1/setups/{id}", get(setups::detail)),
        ("PUT", "/v1/setups/{id}", put(setups::change)),
        ("DELETE", "/v1/setups/{id}", delete(setups::remove)),
        ("POST", "/v1/setups/{id}/on", post(starts::on)),
        ("POST", "/v1/setups/{id}/off", post(starts::off)),
        ("POST", "/v1/setups/{id}/pause", post(states::pause)),
        ("POST", "/v1/setups/{id}/resume", post(states::resume)),
        (
            "POST",
            "/v1/setups/{id}/followers/{account}/pause",
            post(states::pause_follower),
        ),
        (
            "POST",
            "/v1/setups/{id}/followers/{account}/resume",
            post(states::resume_follower),
        ),
        (
            "POST",
            "/v1/setups/{id}/followers/{account}/stop",
            post(states::stop_follower),
        ),
        (
            "POST",
            "/v1/setups/{id}/followers/{account}/exit",
            post(states::exit_follower),
        ),
        ("GET", "/v1/copies", get(copies::list)),
        ("GET", "/v1/alerts", get(alerts::list)),
        ("POST", "/v1/alerts/{id}/exit", post(alert_acts::exit)),
        ("POST", "/v1/alerts/{id}/done", post(alert_acts::done)),
        ("POST", "/v1/disconnect", post(disconnect::disconnect)),
        ("POST", "/v1/logout-everywhere", post(logout::everywhere)),
    ]
}

/// A task of its own: a browser that goes away must not stop a change half way.
async fn apart(work: impl Future<Output = Answer> + Send + 'static) -> Answer {
    tokio::spawn(work).await.unwrap_or_else(|_| {
        tracing::error!("the work for a change of the site broke off");
        Err(ApiError::not_ready(
            "Nobody can say whether this was done. Look at the setup before you try again.",
        ))
    })
}

fn ok(body: &impl serde::Serialize) -> Answer {
    Ok(errors::json(StatusCode::OK, body))
}
