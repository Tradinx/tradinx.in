//! Login and tokens: OAuth 2.0 with a code and PKCE.
//!
//! A refresh token works once. Sent again more than 30 seconds later it ends
//! the user's connection, so nothing here is ever sent twice, and the errors
//! say what is known about a request that did not succeed.

use std::time::Duration;

use reqwest::header::{HeaderValue, CONTENT_TYPE};
use reqwest::{Response, StatusCode};
use serde_json::Value;
use tokio::sync::OnceCell;
use tradinx_core::Secret;
use url::{form_urlencoded, Url};

use crate::budget::Budget;
use crate::error::CirrusError;
use crate::transport::{
    client_builder, is_safe, read_body, transport_error, wait_seconds, Timeouts,
};
use crate::wire::{
    app_fields, code_grant, refresh_grant, ServerMetadata, TokenAnswer, TokenRefusal,
};

const METADATA_PATH: [&str; 2] = [".well-known", "oauth-authorization-server"];

/// The refusals of the token address that are about us and not about the user.
pub const OUR_FAULT: [&str; 7] = [
    "invalid_client",
    "invalid_request",
    "unsupported_grant_type",
    "unauthorized_client",
    "access_denied",
    "invalid_scope",
    "invalid_target",
];

/// Why there are no tokens. No variant holds a token, a code or a secret.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OAuthError {
    /// The code is no longer good, or the user's connection is over.
    #[error("the login or the connection is over")]
    Ended,
    /// Refused because of our own keys or our own request. Nothing was done.
    #[error("Cirrus refused this app: {0}")]
    OurFault(&'static str),
    /// Too many tries. Nothing was done.
    #[error("too many tries")]
    SlowDown { wait: Option<Duration> },
    /// Nothing was sent.
    #[error("not sent: {0}")]
    NotSent(String),
    /// No usable answer: the code or the refresh token may be used up.
    #[error("no answer: {0}")]
    NoAnswer(String),
}

impl OAuthError {
    /// Cirrus counts this as a refused call, see `Budget`.
    pub fn is_counted(&self) -> bool {
        matches!(
            self,
            OAuthError::Ended | OAuthError::OurFault("invalid_client")
        )
    }
}

impl From<CirrusError> for OAuthError {
    fn from(error: CirrusError) -> Self {
        match error {
            CirrusError::NotSent(why) | CirrusError::Invalid(why) => OAuthError::NotSent(why),
            other => OAuthError::NoAnswer(other.to_string()),
        }
    }
}

/// What Cirrus gives out for a code or for a refresh token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenPair {
    pub access: Secret,
    pub refresh: Secret,
    /// How long the access token works. None when Cirrus did not say it in a
    /// way that can be used.
    pub lasts: Option<Duration>,
    pub scopes: Vec<String>,
}

/// What the browser takes along to the login page.
pub struct LoginRequest<'a> {
    pub redirect_uri: &'a Url,
    /// Separated by spaces.
    pub scopes: &'a str,
    pub state: &'a Secret,
    /// The base64url of the SHA-256 of the verifier.
    pub challenge: &'a str,
}

struct Addresses {
    login: Url,
    token: Url,
}

/// This app at one Cirrus address.
pub struct OAuth {
    issuer: Url,
    client_id: String,
    client_secret: Secret,
    http: reqwest::Client,
    addresses: OnceCell<Addresses>,
    budget: Budget,
}

impl OAuth {
    pub fn new(
        issuer: Url,
        client_id: String,
        client_secret: Secret,
        timeouts: Timeouts,
    ) -> reqwest::Result<Self> {
        // Each request has a connection of its own. An old one can be closed
        // in the moment it is used again, and then nobody knows whether the
        // refresh token arrived.
        let http = client_builder(timeouts).pool_max_idle_per_host(0).build()?;
        Ok(OAuth {
            issuer,
            client_id,
            client_secret,
            http,
            addresses: OnceCell::new(),
            budget: Budget::default(),
        })
    }

    pub fn with_budget(self, budget: Budget) -> Self {
        OAuth { budget, ..self }
    }

    /// To be asked before `exchange` and `refresh`. They do not ask themselves:
    /// the second try of a refresh must always go, or the access is lost.
    pub fn budget(&self) -> &Budget {
        &self.budget
    }

    /// Asks for the login and token addresses, once. Every error is `NotSent`,
    /// because no code or token was sent.
    pub async fn prepare(&self) -> Result<(), OAuthError> {
        self.addresses().await.map(|_| ())
    }

    async fn addresses(&self) -> Result<&Addresses, OAuthError> {
        let read = || async { self.read_addresses().await.map_err(not_sent) };
        self.addresses.get_or_try_init(read).await
    }

    async fn read_addresses(&self) -> Result<Addresses, OAuthError> {
        let mut url = self.issuer.clone();
        url.path_segments_mut()
            .map_err(|()| not_usable("the API address"))?
            .pop_if_empty()
            .extend(METADATA_PATH);
        if !is_safe(&url) {
            return Err(not_usable("the API address"));
        }
        let response = self.http.get(url).send().await.map_err(transport_error)?;
        if response.status() != StatusCode::OK {
            return Err(OAuthError::NoAnswer(response.status().to_string()));
        }
        let body = read_body(response).await?;
        let read: Result<ServerMetadata, _> = serde_json::from_slice(&body);
        check_metadata(&self.issuer, read.map_err(|_| not_usable("the answer"))?)
    }

    /// The page on which the user approves this app.
    pub async fn login_url(&self, login: &LoginRequest<'_>) -> Result<Url, OAuthError> {
        let mut url = self.addresses().await?.login.clone();
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.client_id)
            .append_pair("redirect_uri", login.redirect_uri.as_str())
            .append_pair("scope", login.scopes)
            .append_pair("state", login.state.expose())
            .append_pair("code_challenge", login.challenge)
            .append_pair("code_challenge_method", "S256");
        Ok(url)
    }

    /// Turns the code of a login into tokens. A code works once.
    pub async fn exchange(
        &self,
        code: &Secret,
        redirect_uri: &Url,
        verifier: &Secret,
        limit: Duration,
    ) -> Result<TokenPair, OAuthError> {
        let grant = code_grant(code.expose(), redirect_uri.as_str(), verifier.expose());
        self.ask(&grant, limit).await
    }

    /// Turns a refresh token into a new pair. After `limit` nothing more of
    /// this request leaves this computer.
    pub async fn refresh(
        &self,
        refresh: &Secret,
        limit: Duration,
    ) -> Result<TokenPair, OAuthError> {
        self.ask(&refresh_grant(refresh.expose()), limit).await
    }

    async fn ask(&self, grant: &[(&str, &str)], limit: Duration) -> Result<TokenPair, OAuthError> {
        let url = self.addresses().await?.token.clone();
        let app = app_fields(&self.client_id, self.client_secret.expose());
        let body = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(grant)
            .extend_pairs(app)
            .finish();
        let request = self
            .http
            .post(url)
            .timeout(limit)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body);
        read_answer(request.send().await.map_err(transport_error)?).await
    }
}

fn not_sent(error: OAuthError) -> OAuthError {
    match error {
        OAuthError::NoAnswer(why) => OAuthError::NotSent(why),
        other => other,
    }
}

fn not_usable(what: &str) -> OAuthError {
    OAuthError::NotSent(format!("{what} cannot be used for a login"))
}

/// The document decides where the client secret goes, so it must be the one of
/// the address in the settings.
fn check_metadata(issuer: &Url, found: ServerMetadata) -> Result<Addresses, OAuthError> {
    let named = Url::parse(&found.issuer).map_err(|_| not_usable("the issuer"))?;
    let plain = |url: &Url| url.as_str().trim_end_matches('/').to_string();
    if plain(&named) != plain(issuer) {
        return Err(not_usable("the issuer"));
    }
    let safe = |text: &str, what| {
        let url = Url::parse(text).ok().filter(is_safe);
        url.ok_or_else(|| not_usable(what))
    };
    Ok(Addresses {
        login: safe(&found.authorization_endpoint, "the login address")?,
        token: safe(&found.token_endpoint, "the token address")?,
    })
}

async fn read_answer(response: Response) -> Result<TokenPair, OAuthError> {
    let status = response.status();
    let wait = wait_seconds(&response).map(Duration::from_secs);
    let body = read_body(response).await?;
    if status.is_success() {
        return read_pair(&body);
    }
    let refusal: Option<TokenRefusal> = serde_json::from_slice(&body).ok();
    let refusal = refusal.filter(|_| status.is_client_error());
    // A server error proves nothing, whatever it says, and neither does a
    // proxy's own page.
    let Some(TokenRefusal { error }) = refusal else {
        return Err(OAuthError::NoAnswer(status.to_string()));
    };
    let our_fault = OUR_FAULT.into_iter().find(|code| *code == error);
    Err(match (error.as_str(), our_fault) {
        ("invalid_grant", _) => OAuthError::Ended,
        ("slow_down", _) => OAuthError::SlowDown { wait },
        (_, Some(code)) => OAuthError::OurFault(code),
        // The text is not kept: it could be anything.
        _ => OAuthError::NoAnswer(format!("{status} with an unknown error")),
    })
}

fn read_pair(body: &[u8]) -> Result<TokenPair, OAuthError> {
    let unreadable = || OAuthError::NoAnswer("tokens that cannot be read".into());
    let answer: TokenAnswer = serde_json::from_slice(body).map_err(|_| unreadable())?;
    let is_token = |text: &str| !text.is_empty() && HeaderValue::from_str(text).is_ok();
    if !is_token(&answer.access_token) || !is_token(&answer.refresh_token) {
        return Err(unreadable());
    }
    let scopes = answer.scope.as_str().unwrap_or_default();
    Ok(TokenPair {
        access: Secret::new(answer.access_token),
        refresh: Secret::new(answer.refresh_token),
        lasts: read_life(&answer.expires_in),
        scopes: scopes.split_whitespace().map(String::from).collect(),
    })
}

fn read_life(expires_in: &Value) -> Option<Duration> {
    let seconds = expires_in.as_f64().filter(|seconds| *seconds >= 1.0)?;
    // What is too large for a `Duration` is not a life either.
    Duration::try_from_secs_f64(seconds.floor()).ok()
}
