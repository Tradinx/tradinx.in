//! Login with Cirrus, and the sessions of browsers.
//!
//! `/auth/start` sends the browser to Cirrus, `/auth/callback` takes it back
//! with a code, and `/auth/logout` ends its session.

mod cookies;
mod limit;
mod next;
mod routes;

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::http::{HeaderMap, HeaderName};
use axum::Router;
use chrono::TimeDelta;
use mongodb::bson::oid::ObjectId;
use tradinx_cirrus::{Cirrus, CirrusError, LoginRequest, Need, OAuth, OAuthError, TokenPair};
use tradinx_core::Secret;
use url::{Host, Url};

use crate::clock::Clock;
use crate::crypto::{CryptoError, Sealer};
use crate::random::{hash, new_secret};
use crate::site::Site;
use crate::store::{LoginRow, Store, StoreError};
use crate::tokens::Tokens;
use cookies::Cookie;
use limit::{
    Limit, REFUSED_CODES_A_MINUTE, REFUSED_CODES_OF_A_SITE, STARTS_A_MINUTE, STARTS_OF_A_SITE,
};

/// `offline_access` is not needed: every login gets a refresh token.
const SCOPES: &str = "read orders triggers";
/// Without these nothing can be copied. Triggers are only an extra.
const NEEDED_SCOPES: [&str; 2] = ["read", "orders"];
const LOGIN_LASTS: TimeDelta = TimeDelta::minutes(10);
/// They fill the database before anybody is known.
const MOST_OPEN_LOGINS: u64 = 100_000;
const SESSION_LASTS: TimeDelta = TimeDelta::days(30);
/// For each of the two questions to Cirrus at the end of a login.
const ANSWER_LIMIT: Duration = Duration::from_secs(10);
/// Whether an older access still works.
const PROOF_LIMIT: Duration = Duration::from_secs(3);

/// What the login needs.
pub struct LoginParts {
    /// Where browsers reach this service.
    pub public_url: Url,
    /// Where they go after a login, and the only place that may log them out.
    pub site_url: Url,
    pub store: Store,
    pub sealer: Arc<Sealer>,
    pub oauth: Arc<OAuth>,
    pub cirrus: Cirrus,
    pub tokens: Tokens,
    pub clock: Clock,
    /// The header that the proxy in front always sets to the address of the
    /// client. None: the address of the connection counts.
    pub client_ip_header: Option<HeaderName>,
}

struct Shared {
    parts: LoginParts,
    callback: Url,
    login_cookie: Cookie,
    session_cookie: Cookie,
    starts: Limit,
    refused_codes: Limit,
    site: Site,
}

/// All copies share their state.
#[derive(Clone)]
pub struct Login {
    shared: Arc<Shared>,
}

/// Why a login did not work. The text is for the logs: the browser is told only
/// which of the two it is.
enum LoginError {
    /// The user said no, or allowed too little.
    Refused(&'static str),
    Failed(&'static str),
}

/// Where a new login begins: the page to open and the cookie to set.
struct Started {
    page: Url,
    browser: Secret,
}

/// A login that worked.
struct Finished {
    /// Where the browser goes on the site.
    page: Url,
    session: Secret,
}

/// What came back from the login page.
struct Answer {
    state: Secret,
    result: Result<Secret, LoginError>,
}

impl Login {
    pub fn new(parts: LoginParts) -> Self {
        let callback = page_of(&parts.public_url, "callback");
        // A browser does not keep a `Secure` cookie from plain HTTP.
        let is_secure = !is_this_machine(&parts.public_url);
        Login {
            shared: Arc::new(Shared {
                callback,
                login_cookie: Cookie::new("tradinx_login", LOGIN_LASTS, is_secure),
                session_cookie: Cookie::new("tradinx_session", SESSION_LASTS, is_secure),
                starts: Limit::new(STARTS_A_MINUTE, STARTS_OF_A_SITE),
                refused_codes: Limit::new(REFUSED_CODES_A_MINUTE, REFUSED_CODES_OF_A_SITE),
                site: Site::new(&parts.site_url),
                parts,
            }),
        }
    }

    /// To be served with `ConnectInfo`, or all browsers share one limit.
    pub fn routes(&self) -> Router {
        routes::router(self.clone())
    }

    /// The user of the session cookie. None when there is no session.
    pub async fn user(&self, headers: &HeaderMap) -> Result<Option<String>, StoreError> {
        let Shared { parts, .. } = &*self.shared;
        let Some(session) = self.shared.session_cookie.read(headers) else {
            return Ok(None);
        };
        let now = parts.clock.now();
        parts.store.session_user(&hash(session), now).await
    }

    /// Ends the session of this browser. The tokens stay, because copying goes
    /// on without an open browser.
    async fn log_out(&self, headers: &HeaderMap) -> Result<(), StoreError> {
        match self.shared.session_cookie.read(headers) {
            Some(session) => self.shared.parts.store.delete_session(&hash(session)).await,
            None => Ok(()),
        }
    }

    /// Forgets the tokens of this user, and with them all sessions are over. Gives the
    /// line that makes this browser forget its own.
    pub(crate) async fn forget(&self, user: &str) -> Result<String, StoreError> {
        let parts = &self.shared.parts;
        // A login of this user that ends now would save new ones in between.
        let _turn = parts.tokens.login_turn().await;
        parts.store.delete_connection(user).await?;
        Ok(self.shared.session_cookie.unset())
    }

    /// Ends the sessions of a user in all browsers. The tokens stay. Gives the line
    /// that makes this browser forget its own.
    pub async fn log_out_everywhere(&self, user: &str) -> Result<String, StoreError> {
        self.shared.parts.store.end_sessions(user).await?;
        Ok(self.shared.session_cookie.unset())
    }

    /// Where a browser goes that is logged in already. Without this Cirrus would ask
    /// its user to allow the same again. None when there is no session, or when Cirrus
    /// says no to its access: then only a new login helps.
    async fn page_inside(&self, headers: &HeaderMap, next: Option<&str>) -> Option<Url> {
        let parts = &self.shared.parts;
        let user = self.user(headers).await.ok()??;
        let (_, token) = parts.tokens.saved(&user).await.ok()??;
        let read = tokio::time::timeout(PROOF_LIMIT, parts.cirrus.accounts(&token));
        if let Ok(Err(error)) = read.await {
            let is_away = error.is_retryable() || matches!(error, CirrusError::NoAnswer(_));
            if !is_away {
                return None;
            }
        }
        let path = next.and_then(next::safe_path);
        Some(next::on_site(&parts.site_url, path))
    }

    async fn start(&self, next: Option<&str>) -> Result<Started, LoginError> {
        let Shared {
            parts, callback, ..
        } = &*self.shared;
        let (state, browser, verifier) = (new_secret(), new_secret(), new_secret());
        let request = LoginRequest {
            redirect_uri: callback,
            scopes: SCOPES,
            state: &state,
            challenge: &hash(verifier.expose()),
        };
        if parts.store.open_logins().await? >= MOST_OPEN_LOGINS {
            return Err(LoginError::Failed("too many logins are open"));
        }
        // Before the row is saved: without Cirrus there is nothing to save.
        let page = parts.oauth.login_url(&request).await?;
        let state_hash = hash(state.expose());
        let sealed = parts.sealer.seal(verifier.expose(), &state_hash);
        let login = LoginRow::new(
            state_hash,
            hash(browser.expose()),
            sealed,
            next.and_then(next::safe_path).map(String::from),
            parts.clock.now() + LOGIN_LASTS,
        );
        parts.store.save_login(&login).await?;
        Ok(Started { page, browser })
    }

    async fn finish(
        &self,
        answer: Answer,
        browser: &str,
        address: IpAddr,
    ) -> Result<Finished, LoginError> {
        let parts = &self.shared.parts;
        let (state_hash, browser_hash) = (hash(answer.state.expose()), hash(browser));
        let now = parts.clock.now();
        let login = parts.store.take_login(&state_hash, &browser_hash, now);
        let login = login.await?;
        let login = login.ok_or(LoginError::Failed("no such login in this browser"))?;
        let code = answer.result?;
        let verifier = parts.sealer.open(&login.verifier, &state_hash)?;
        let (user, access) = self.connect(&code, &verifier, address).await?;
        let session = new_secret();
        let session_hash = hash(session.expose());
        let until = parts.clock.now() + SESSION_LASTS;
        let saved = parts
            .store
            .save_session(&session_hash, &user, access, until);
        saved.await?;
        Ok(Finished {
            page: next::on_site(&parts.site_url, login.next.as_deref()),
            session,
        })
    }

    /// Turns the code into saved tokens. Says whose they are, and to which access
    /// the session belongs.
    async fn connect(
        &self,
        code: &Secret,
        verifier: &Secret,
        address: IpAddr,
    ) -> Result<(String, ObjectId), LoginError> {
        let parts = &self.shared.parts;
        // Until the tokens are saved nobody may repeat an old refresh token of
        // this user: that would end the new connection too.
        let _turn = parts.tokens.login_turn().await;
        let asked_at = parts.clock.now();
        let pair = self.exchange(code, verifier, address).await?;
        if !has_needed_scopes(&pair) {
            return Err(LoginError::Refused("a needed scope is missing"));
        }
        let profile = parts.cirrus.profile(&pair.access);
        let profile = tokio::time::timeout(ANSWER_LIMIT, profile).await;
        let user = profile
            .map_err(|_| LoginError::Failed("no profile in time"))??
            .username;
        if user.is_empty() {
            return Err(LoginError::Failed("a profile without a user"));
        }
        // A setting for who may log in belongs here, before anything is saved.
        let kept = self.kept_access(&user).await?;
        let access = parts.tokens.save(&user, &pair, asked_at, kept).await?;
        Ok((user, access))
    }

    /// The access that the user has already, when Cirrus still takes it. The user
    /// can have ended it and nobody has noticed. Then the sessions from before must
    /// not open what comes now.
    async fn kept_access(&self, user: &str) -> Result<Option<ObjectId>, LoginError> {
        let parts = &self.shared.parts;
        let Some((access, token)) = parts.tokens.saved(user).await? else {
            return Ok(None);
        };
        let read = tokio::time::timeout(PROOF_LIMIT, parts.cirrus.accounts(&token));
        Ok(matches!(read.await, Ok(Ok(_))).then_some(access))
    }
}

impl Login {
    /// Anybody can come back with a made-up code. Cirrus counts those that it
    /// refuses, and after too many it answers nobody here any more, so only few of
    /// them are sent.
    async fn exchange(
        &self,
        code: &Secret,
        verifier: &Secret,
        address: IpAddr,
    ) -> Result<TokenPair, LoginError> {
        const TOO_MANY: LoginError = LoginError::Failed("too many refused codes");
        let Shared {
            parts,
            callback,
            refused_codes,
            ..
        } = &*self.shared;
        // One under way counts as refused, or many at once would all be sent.
        if !refused_codes.allows(address, parts.clock.now()) {
            return Err(TOO_MANY);
        }
        let pass = parts.oauth.budget().begin(Need::Login, None).await;
        let mut pass = pass.map_err(|_| TOO_MANY)?;
        let pair = parts.oauth.exchange(code, callback, verifier, ANSWER_LIMIT);
        let pair = pair.await;
        match &pair {
            Err(error) if error.is_counted() => pass.refused(),
            _ => refused_codes.take_back(address, parts.clock.now()),
        }
        Ok(pair?)
    }
}

fn has_needed_scopes(pair: &TokenPair) -> bool {
    let is_granted = |needed: &&str| pair.scopes.iter().any(|scope| scope == needed);
    NEEDED_SCOPES.iter().all(is_granted)
}

/// Where a browser begins a login.
pub fn start_of(public_url: &Url) -> Url {
    page_of(public_url, "start")
}

fn page_of(public_url: &Url, name: &str) -> Url {
    let mut page = public_url.clone();
    page.set_query(None);
    page.set_fragment(None);
    if let Ok(mut path) = page.path_segments_mut() {
        path.pop_if_empty().extend(["auth", name]);
    }
    page
}

pub(crate) fn is_this_machine(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

impl From<OAuthError> for LoginError {
    fn from(error: OAuthError) -> Self {
        // These texts hold no code and no token.
        tracing::warn!(%error, "Cirrus gave no tokens for a login");
        LoginError::Failed("Cirrus gave no tokens")
    }
}

impl From<CirrusError> for LoginError {
    fn from(error: CirrusError) -> Self {
        tracing::warn!(%error, "Cirrus did not say whose login it is");
        LoginError::Failed("no profile")
    }
}

impl From<StoreError> for LoginError {
    fn from(error: StoreError) -> Self {
        tracing::error!(%error, "a login cannot be saved or read");
        LoginError::Failed("the database")
    }
}

impl From<CryptoError> for LoginError {
    fn from(_: CryptoError) -> Self {
        LoginError::Failed("the saved login does not open")
    }
}
