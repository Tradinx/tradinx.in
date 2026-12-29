//! The three routes: what they read from a request and what they answer.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, RawQuery, Request, State};
use axum::http::{header, HeaderMap, HeaderName, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use tradinx_core::Secret;
use url::{form_urlencoded, Url};

use super::limit::{address_of, WAIT_SECONDS};
use super::next::with_code;
use super::{Answer, Login, LoginError};

type Headers = Vec<(HeaderName, String)>;

pub fn router(login: Login) -> Router {
    Router::new()
        .route("/auth/start", get(start))
        .route("/auth/callback", get(callback))
        .route("/auth/logout", post(log_out))
        .with_state(login)
}

fn answer(status: StatusCode, headers: Headers) -> Response {
    let mut answer = status.into_response();
    let no_store = (header::CACHE_CONTROL, "no-store".to_string());
    for (name, value) in headers.into_iter().chain([no_store]) {
        // All of these are made here from plain ASCII.
        if let Ok(value) = value.parse() {
            answer.headers_mut().append(name, value);
        }
    }
    answer
}

fn go_to(page: &Url, cookies: impl IntoIterator<Item = String>) -> Response {
    let cookies = cookies.into_iter().map(|line| (header::SET_COOKIE, line));
    let to = (header::LOCATION, page.to_string());
    answer(StatusCode::SEE_OTHER, cookies.chain([to]).collect())
}

fn go_back(login: &Login, error: &LoginError) -> Response {
    let (code, why) = match error {
        LoginError::Refused(why) => ("refused", why),
        LoginError::Failed(why) => ("failed", why),
    };
    tracing::info!(code, why, "a login did not work");
    go_to(&with_code(&login.shared.parts.site_url, code), [])
}

/// The first value of a field in the address.
fn field(query: Option<&str>, name: &str) -> Option<String> {
    let mut fields = form_urlencoded::parse(query.unwrap_or_default().as_bytes());
    let found = fields.find(|(key, _)| key == name);
    found.map(|(_, value)| value.into_owned())
}

async fn start(State(login): State<Login>, request: Request) -> Response {
    let peer = request.extensions().get::<ConnectInfo<SocketAddr>>();
    let parts = &login.shared.parts;
    let header = parts.client_ip_header.as_ref();
    let address = address_of(peer.map(|peer| peer.0), request.headers(), header);
    let now = parts.clock.now();
    if !login.shared.starts.allows(address, now) {
        let wait = (header::RETRY_AFTER, WAIT_SECONDS.to_string());
        return answer(StatusCode::TOO_MANY_REQUESTS, vec![wait]);
    }
    let next = field(request.uri().query(), "next");
    match login.start(next.as_deref()).await {
        Ok(started) => {
            let cookie = login.shared.login_cookie.set(&started.browser);
            go_to(&started.page, [cookie])
        }
        Err(error) => go_back(&login, &error),
    }
}

/// What the login page added to the address. None without a state.
fn read_answer(query: Option<&str>) -> Option<Answer> {
    let result = match (field(query, "code"), field(query, "error")) {
        (_, Some(error)) if error == "access_denied" => {
            Err(LoginError::Refused("the user said no"))
        }
        (_, Some(_)) => Err(LoginError::Failed("Cirrus gave an error")),
        (Some(code), None) => Ok(Secret::new(code)),
        (None, None) => Err(LoginError::Failed("no code")),
    };
    Some(Answer {
        state: Secret::new(field(query, "state")?),
        result,
    })
}

async fn callback(
    State(login): State<Login>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Response {
    let browser = login.shared.login_cookie.read(&headers);
    let (Some(answer), Some(browser)) = (read_answer(query.as_deref()), browser) else {
        return go_back(&login, &LoginError::Failed("no state or no cookie"));
    };
    // A task of its own: a browser that goes away must not stop it between the
    // code and the saved tokens.
    let (own, browser) = (login.clone(), browser.to_string());
    let finish = tokio::spawn(async move { own.finish(answer, &browser).await });
    let finished = finish.await;
    match finished.unwrap_or(Err(LoginError::Failed("it was cut off"))) {
        Ok(finished) => {
            let session = login.shared.session_cookie.set(&finished.session);
            let started = login.shared.login_cookie.unset();
            go_to(&finished.page, [session, started])
        }
        Err(error) => go_back(&login, &error),
    }
}

async fn log_out(State(login): State<Login>, headers: HeaderMap) -> Response {
    // Without the headers of the site a browser would not tell the page that it
    // worked. Another website gets none.
    let from_site = |answer| login.shared.site.let_in(&headers, answer);
    // Only the site itself may log a browser out.
    if !login.shared.site.is_origin_of(&headers) {
        return from_site(answer(StatusCode::FORBIDDEN, vec![]));
    }
    if let Err(error) = login.log_out(&headers).await {
        tracing::error!(%error, "a session cannot be ended");
        return from_site(answer(StatusCode::SERVICE_UNAVAILABLE, vec![]));
    }
    let cookie = login.shared.session_cookie.unset();
    let cookie = vec![(header::SET_COOKIE, cookie)];
    from_site(answer(StatusCode::NO_CONTENT, cookie))
}
