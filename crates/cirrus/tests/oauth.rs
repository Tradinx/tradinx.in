//! Login, tokens and their rotation, and what the errors say about them.

mod common;
#[path = "common/server.rs"]
mod server;

use std::time::Duration;

use common::*;
use server::{answer, Server, Then};
use tradinx_cirrus::{CirrusError, LoginRequest, OAuth, OAuthError, Timeouts, TokenPair};
use tradinx_core::Secret;
use tradinx_fake_cirrus::{Behaviour, FakeCirrus};
use url::Url;

const CLIENT: &str = "client-1";
const CLIENT_SECRET: &str = "made-up-client-secret";
const CALLBACK: &str = "https://api.tradinx.example/auth/callback";
/// A pair from RFC 7636, appendix B.
const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
const LIMIT: Duration = Duration::from_secs(5);

fn app(issuer: Url) -> OAuth {
    let secret = Secret::new(CLIENT_SECRET);
    OAuth::new(issuer, CLIENT.into(), secret, Timeouts::default()).unwrap()
}

async fn start() -> (FakeCirrus, OAuth) {
    let fake = FakeCirrus::start().await;
    fake.add_app(CLIENT, CLIENT_SECRET, CALLBACK);
    let app = app(fake.url());
    (fake, app)
}

fn callback() -> Url {
    Url::parse(CALLBACK).unwrap()
}

async fn login_url(app: &OAuth) -> Result<Url, OAuthError> {
    let login = LoginRequest {
        redirect_uri: &callback(),
        scopes: "read orders",
        state: &Secret::new("made-up-state"),
        challenge: CHALLENGE,
    };
    app.login_url(&login).await
}

async fn approved(fake: &FakeCirrus, app: &OAuth) -> Secret {
    let back = fake.approve(USER, &login_url(app).await.unwrap());
    let code = back.query_pairs().find(|(name, _)| name == "code");
    Secret::new(code.unwrap().1)
}

async fn exchange(app: &OAuth, code: &Secret, verifier: &str) -> Result<TokenPair, OAuthError> {
    let verifier = Secret::new(verifier);
    app.exchange(code, &callback(), &verifier, LIMIT).await
}

async fn logged_in() -> (FakeCirrus, OAuth, TokenPair) {
    let (fake, app) = start().await;
    let code = approved(&fake, &app).await;
    let pair = exchange(&app, &code, VERIFIER).await.unwrap();
    (fake, app, pair)
}

/// The answer to a refresh from a server that says anything the test wants.
async fn refresh_answered(then: Then) -> OAuthError {
    let token = Server::start(then).await;
    let app = app_with_token_address(&token.url).await;
    let refresh = Secret::new("made-up-refresh");
    app.refresh(&refresh, Duration::from_millis(300))
        .await
        .unwrap_err()
}

async fn app_with_token_address(address: &Url) -> OAuth {
    let login = "https://login.example/";
    let document = metadata("ISSUER", login, address.as_str());
    app(Server::start(answer("200 OK", &document)).await.url)
}

/// The server replaces `ISSUER` with its own address.
fn metadata(issuer: &str, login: &str, token: &str) -> String {
    format!(
        r#"{{"issuer":"{issuer}","authorization_endpoint":"{login}","token_endpoint":"{token}"}}"#
    )
}

#[tokio::test]
async fn a_login_gives_tokens_that_name_the_user() {
    let (fake, _, pair) = logged_in().await;

    let profile = client(fake.url()).profile(&pair.access).await.unwrap();

    assert_eq!(profile.username, USER);
    assert_eq!(pair.lasts, Some(Duration::from_secs(86_400)));
    assert_eq!(pair.scopes, ["read", "orders"]);
}

#[tokio::test]
async fn a_code_works_once_and_for_60_seconds() {
    let (fake, app) = start().await;
    let used = approved(&fake, &app).await;
    exchange(&app, &used, VERIFIER).await.unwrap();
    let other = approved(&fake, &app).await;
    let late = approved(&fake, &app).await;

    assert_eq!(
        exchange(&app, &used, VERIFIER).await,
        Err(OAuthError::Ended)
    );
    let wrong = "a".repeat(43);
    assert_eq!(exchange(&app, &other, &wrong).await, Err(OAuthError::Ended));
    fake.pass_time(Duration::from_secs(60));
    assert_eq!(
        exchange(&app, &late, VERIFIER).await,
        Err(OAuthError::Ended)
    );
}

#[tokio::test]
async fn a_used_refresh_token_gives_the_same_pair_for_30_seconds() {
    let (fake, app, pair) = logged_in().await;

    let first = app.refresh(&pair.refresh, LIMIT).await.unwrap();
    fake.pass_time(Duration::from_secs(29));
    let second = app.refresh(&pair.refresh, LIMIT).await.unwrap();

    assert_ne!(first.refresh, pair.refresh);
    assert_eq!(first, second);
}

#[tokio::test]
async fn a_used_refresh_token_later_ends_the_whole_connection() {
    let (fake, app, pair) = logged_in().await;
    let newer = app.refresh(&pair.refresh, LIMIT).await.unwrap();
    fake.pass_time(Duration::from_secs(30));

    let replayed = app.refresh(&pair.refresh, LIMIT).await;

    assert_eq!(replayed, Err(OAuthError::Ended));
    let after = app.refresh(&newer.refresh, LIMIT).await;
    assert_eq!(after, Err(OAuthError::Ended));
    let read = client(fake.url()).profile(&newer.access).await;
    assert!(matches!(read, Err(CirrusError::Unauthorized)), "{read:?}");
}

#[tokio::test]
async fn an_access_token_lasts_a_day() {
    let (fake, _, pair) = logged_in().await;
    let cirrus = client(fake.url());

    fake.pass_time(Duration::from_secs(86_399));
    cirrus.profile(&pair.access).await.unwrap();
    fake.pass_time(Duration::from_secs(1));

    let read = cirrus.profile(&pair.access).await;
    assert!(matches!(read, Err(CirrusError::Unauthorized)), "{read:?}");
}

#[tokio::test]
async fn a_lost_answer_is_not_taken_for_a_request_that_was_not_sent() {
    let (fake, app, pair) = logged_in().await;
    fake.script(Behaviour::LoseTokens);
    let lost = app.refresh(&pair.refresh, LIMIT).await.unwrap_err();
    assert!(matches!(lost, OAuthError::NoAnswer(_)), "{lost:?}");

    fake.close().await;
    let closed = app.refresh(&pair.refresh, LIMIT).await.unwrap_err();
    assert!(matches!(closed, OAuthError::NotSent(_)), "{closed:?}");

    fake.open_again().await;
    let first = fake.issued()[3].clone();
    let pair = app.refresh(&pair.refresh, LIMIT).await.unwrap();
    assert_eq!(pair.access.expose(), first);
}

#[tokio::test]
async fn refusals_say_whose_fault_it_is() {
    let wait = Some(Duration::from_secs(1));
    let cases = [
        ("invalid_client", OAuthError::OurFault("invalid_client")),
        ("invalid_request", OAuthError::OurFault("invalid_request")),
        ("invalid_grant", OAuthError::Ended),
        ("slow_down", OAuthError::SlowDown { wait }),
        (
            "temporarily_unavailable",
            OAuthError::NoAnswer("503 Service Unavailable".into()),
        ),
    ];
    let (fake, app, pair) = logged_in().await;
    for (error, expected) in cases {
        fake.script(Behaviour::RefuseTokens { error, times: 1 });
        let refused = app.refresh(&pair.refresh, LIMIT).await;
        assert_eq!(refused, Err(expected));
    }
    app.refresh(&pair.refresh, LIMIT).await.unwrap();
}

/// Taking one of these for `Ended` would throw good tokens away.
#[tokio::test]
async fn only_a_real_refusal_ends_a_connection() {
    let grant = r#"{"error":"invalid_grant","error_description":"made-up-refresh"}"#;
    let cases = [
        answer("500 Internal Server Error", grant),
        answer("302 Found", grant),
        answer("400 Bad Request", "<html>a proxy</html>"),
        answer(
            "400 Bad Request",
            r#"{"error":"brand made-up-refresh new"}"#,
        ),
        answer("200 OK", grant),
        answer(
            "200 OK",
            r#"{"access_token":"made-up-refresh","expires_in":1}"#,
        ),
        answer(
            "200 OK",
            r#"{"access_token":"a","refresh_token":"","expires_in":1}"#,
        ),
        Then::Silence,
    ];
    for then in cases {
        let error = refresh_answered(then).await;
        assert!(matches!(error, OAuthError::NoAnswer(_)), "{error:?}");
        assert!(!format!("{error:?} {error}").contains("made-up"));
    }
}

#[tokio::test]
async fn a_pair_is_taken_without_the_fields_nobody_needs() {
    let body = r#"{"access_token":"a","refresh_token":"b","expires_in":60}"#;
    let token = Server::start(answer("200 OK", body)).await;
    let app = app_with_token_address(&token.url).await;

    let pair = app.refresh(&Secret::new("c"), LIMIT).await.unwrap();

    assert_eq!(pair.refresh.expose(), "b");
    assert_eq!(format!("{pair:?}").matches("***").count(), 2);
}

/// A pair works only once, so an odd field is no reason to throw it away.
#[tokio::test]
async fn an_odd_life_or_scope_does_not_cost_the_pair() {
    let cases = [
        ("", None),
        (r#","expires_in":null,"scope":null"#, None),
        (r#","expires_in":"soon","scope":["read"]"#, None),
        (r#","expires_in":"60""#, None),
        (r#","expires_in":0"#, None),
        (r#","expires_in":0.5"#, None),
        (r#","expires_in":-60"#, None),
        (r#","expires_in":1e300"#, None),
        (r#","expires_in":60.5"#, Some(60)),
        (r#","expires_in":60"#, Some(60)),
    ];
    for (fields, lasts) in cases {
        let body = format!(r#"{{"access_token":"a","refresh_token":"b"{fields}}}"#);
        let token = Server::start(answer("200 OK", &body)).await;
        let app = app_with_token_address(&token.url).await;

        let pair = app.refresh(&Secret::new("c"), LIMIT).await.unwrap();

        assert_eq!(pair.lasts, lasts.map(Duration::from_secs), "{fields}");
        assert!(pair.scopes.is_empty());
    }
}

#[tokio::test]
async fn login_addresses_of_somebody_else_are_refused() {
    let safe = "https://login.example/";
    let cases = [
        ("https://other.example/", safe, safe),
        ("not an address", safe, safe),
        ("ISSUER", "http://login.example/", safe),
        ("ISSUER", safe, "http://token.example/"),
        ("ISSUER", safe, "ftp://token.example/"),
    ];
    for (issuer, login, token) in cases {
        let document = metadata(issuer, login, token);
        let server = Server::start(answer("200 OK", &document)).await;

        let error = login_url(&app(server.url.clone())).await.unwrap_err();

        assert!(matches!(error, OAuthError::NotSent(_)), "{error:?}");
    }
}

#[tokio::test]
async fn login_addresses_are_asked_for_again_after_an_outage() {
    let (fake, app) = start().await;
    fake.close().await;
    let error = login_url(&app).await.unwrap_err();
    assert!(matches!(error, OAuthError::NotSent(_)), "{error:?}");

    fake.open_again().await;
    login_url(&app).await.unwrap();
    login_url(&app).await.unwrap();

    assert_eq!(fake.requests().len(), 1);
}

#[tokio::test]
async fn without_login_addresses_nothing_was_sent() {
    let safe = "https://login.example/";
    for (status, body) in [
        ("404 Not Found", String::new()),
        ("503 Service Unavailable", metadata("ISSUER", safe, safe)),
        ("200 OK", "<html>".to_string()),
    ] {
        let server = Server::start(answer(status, &body)).await;
        let app = app(server.url.clone());

        let error = app.refresh(&Secret::new("made-up"), LIMIT).await;

        assert!(matches!(error, Err(OAuthError::NotSent(_))), "{error:?}");
    }
}
