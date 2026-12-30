//! Login and tokens: codes, pairs, their rotation and the end of a connection.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use base64::prelude::{Engine, BASE64_URL_SAFE_NO_PAD};
use serde::Serialize;
use sha2::{Digest, Sha256};
use url::Url;

use crate::reply::{oauth_failure, plain, success, Reply};
use crate::script::Behaviour;
use crate::world::World;

const CODE_LASTS: Duration = Duration::from_secs(60);
const ACCESS_LASTS: Duration = Duration::from_secs(24 * 60 * 60);
const REFRESH_LASTS: Duration = Duration::from_secs(90 * 24 * 60 * 60);
/// How long a used refresh token still gives the pair it gave first.
const SAME_ANSWER_FOR: Duration = Duration::from_secs(30);

struct App {
    client_id: String,
    client_secret: String,
    redirect_uri: String,
}

/// What a user approved.
struct Grant {
    user: String,
    scope: String,
    challenge: String,
    issued_at: Duration,
}

#[derive(Clone, Serialize)]
struct Pair {
    access_token: String,
    token_type: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_in: Option<serde_json::Value>,
    refresh_token: String,
    scope: String,
}

struct Refresh {
    user: String,
    scope: String,
    issued_at: Duration,
    /// When it was used, and what it gave.
    used: Option<(Duration, Pair)>,
}

#[derive(Default)]
pub struct OAuth {
    app: Option<App>,
    /// Who sits in front of the page on which an app is allowed.
    pub visitor: Option<String>,
    codes: HashMap<String, Grant>,
    refreshes: HashMap<String, Refresh>,
    /// Every code and token ever given out.
    pub issued: Vec<String>,
}

type Form = HashMap<String, String>;

fn refused(error: &str, why: &str) -> Reply {
    oauth_failure(error, why)
}

fn field<'a>(form: &'a Form, name: &str) -> Result<&'a str, Reply> {
    let found = form.get(name).map(String::as_str);
    found.ok_or_else(|| refused("invalid_request", &format!("{name} is missing")))
}

pub fn metadata(base: &Url) -> Reply {
    let at = |path| base.join(path).expect("a path").to_string();
    plain(
        200,
        &serde_json::json!({
            "issuer": base.as_str().trim_end_matches('/'),
            "authorization_endpoint": at("oauth/authorize"),
            "token_endpoint": at("v1/oauth/token"),
            "registration_endpoint": at("v1/oauth/register"),
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported": ["client_secret_post"],
            "scopes_supported": ["read", "orders", "triggers", "offline_access"],
        }),
    )
}

pub fn profile(user: &str) -> Reply {
    success(serde_json::json!({
        "username": user,
        "email": format!("{user}@mail.example"),
        "auth": {
            "kind": "partner", "client_id": "x", "name": "x", "scopes": [],
            "nimbus": false, "first_party": false,
        },
    }))
}

impl World {
    pub fn add_app(&mut self, client_id: &str, client_secret: &str, redirect_uri: &str) {
        self.oauth.app = Some(App {
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            redirect_uri: redirect_uri.into(),
        });
    }

    /// The ID of the app, as orders name it.
    pub fn app_id(&self) -> Option<String> {
        self.oauth.app.as_ref().map(|app| app.client_id.clone())
    }

    /// What the login page does when the user approves. Panics where the page
    /// would show an error instead.
    pub fn approve(&mut self, user: &str, login: &Url, scope: Option<&str>) -> Url {
        let asked: Form = login.query_pairs().into_owned().collect();
        let app = self.oauth.app.as_ref().expect("add_app was called");
        assert_eq!(asked["response_type"], "code");
        assert_eq!(asked["client_id"], app.client_id);
        assert_eq!(asked["redirect_uri"], app.redirect_uri);
        assert_eq!(asked["code_challenge_method"], "S256");
        assert_eq!(asked["code_challenge"].len(), 43);
        let mut back = Url::parse(&app.redirect_uri).expect("a redirect address");
        let code = self.next_secret("oc");
        back.query_pairs_mut()
            .append_pair("code", &code)
            .append_pair("state", &asked["state"]);
        let grant = Grant {
            user: user.into(),
            scope: scope.unwrap_or(&asked["scope"]).into(),
            challenge: asked["code_challenge"].clone(),
            issued_at: self.now,
        };
        self.oauth.codes.insert(code, grant);
        back
    }

    /// The page on which this user can allow the app. None: nobody looks at it.
    pub fn approval_page(&mut self, login: &Url) -> Option<String> {
        let user = self.oauth.visitor.clone()?;
        let back = self.approve(&user, login, None);
        let back = back.as_str().replace('&', "&amp;");
        Some(format!(
            "<!doctype html><html lang=\"en\"><title>Made-up Cirrus</title>\
             <h1>Allow TradinX to use your account?</h1><a href=\"{back}\">Allow</a></html>"
        ))
    }

    /// Ends everything the user gave this app.
    pub fn disconnect(&mut self, user: &str) {
        self.oauth.refreshes.retain(|_, known| known.user != user);
        self.oauth.codes.retain(|_, grant| grant.user != user);
        self.drop_issued_tokens(user);
    }

    pub fn disconnect_all(&mut self) {
        self.oauth.refreshes.clear();
        self.oauth.codes.clear();
    }

    fn next_secret(&mut self, kind: &str) -> String {
        let secret = format!("{kind}_made-up-{:06}", self.oauth.issued.len());
        self.oauth.issued.push(secret.clone());
        secret
    }

    fn new_pair(&mut self, user: &str, scope: &str) -> Pair {
        let pair = Pair {
            access_token: self.next_secret("pa"),
            token_type: "Bearer",
            expires_in: Some(ACCESS_LASTS.as_secs().into()),
            refresh_token: self.next_secret("pr"),
            scope: scope.into(),
        };
        self.add_issued_token(user, &pair.access_token, self.now + ACCESS_LASTS);
        let refresh = Refresh {
            user: user.into(),
            scope: scope.into(),
            issued_at: self.now,
            used: None,
        };
        let token = pair.refresh_token.clone();
        self.oauth.refreshes.insert(token, refresh);
        pair
    }

    fn check_app(&self, form: &Form) -> Result<&App, Reply> {
        let wrong = || refused("invalid_client", "client authentication failed");
        let app = self.oauth.app.as_ref().ok_or_else(wrong)?;
        let is_app = form.get("client_id") == Some(&app.client_id)
            && form.get("client_secret") == Some(&app.client_secret);
        is_app.then_some(app).ok_or_else(wrong)
    }

    fn exchange(&mut self, form: &Form) -> Result<Pair, Reply> {
        let over = || refused("invalid_grant", "code is invalid, expired or already used");
        let redirect_uri = field(form, "redirect_uri")?;
        let verifier = field(form, "code_verifier")?;
        let is_known_address = self.check_app(form)?.redirect_uri == redirect_uri;
        let grant = self.oauth.codes.remove(field(form, "code")?);
        let grant = grant.ok_or_else(over)?;
        let challenge = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier));
        let is_young = self.now - grant.issued_at < CODE_LASTS;
        if !is_known_address || !is_young || challenge != grant.challenge {
            return Err(over());
        }
        Ok(self.new_pair(&grant.user, &grant.scope))
    }

    fn rotate(&mut self, form: &Form) -> Result<Pair, Reply> {
        let over = || refused("invalid_grant", "refresh token is invalid or already used");
        let token = field(form, "refresh_token")?;
        let now = self.now;
        let known = self.oauth.refreshes.get(token).ok_or_else(over)?;
        let (user, scope) = (known.user.clone(), known.scope.clone());
        match &known.used {
            Some((at, pair)) if now - *at < SAME_ANSWER_FOR => return Ok(pair.clone()),
            Some(_) => {
                self.disconnect(&user);
                return Err(over());
            }
            None if now - known.issued_at >= REFRESH_LASTS => return Err(over()),
            None => {}
        }
        let pair = self.new_pair(&user, &scope);
        if let Some(known) = self.oauth.refreshes.get_mut(token) {
            known.used = Some((now, pair.clone()));
        }
        Ok(pair)
    }
}

/// `POST /v1/oauth/token`, form-encoded.
pub fn token(
    world: &mut World,
    body: &[u8],
    behaviour: Option<&Behaviour>,
) -> Result<Reply, Reply> {
    let answer = pair(world, body, behaviour);
    let is_ended = |refusal: &Reply| refusal.body.contains("invalid_grant");
    world.refused_calls += usize::from(answer.as_ref().is_err_and(is_ended));
    answer
}

fn pair(world: &mut World, body: &[u8], behaviour: Option<&Behaviour>) -> Result<Reply, Reply> {
    if let Some(Behaviour::RefuseTokens { error, .. }) = behaviour {
        return Err(refused(error, "refused by the script"));
    }
    let form: Form = url::form_urlencoded::parse(body).into_owned().collect();
    world.check_app(&form)?;
    let mut pair = match form.get("grant_type").map(String::as_str) {
        Some("authorization_code") => world.exchange(&form)?,
        Some("refresh_token") => world.rotate(&form)?,
        _ => return Err(refused("unsupported_grant_type", "not a grant type here")),
    };
    if let Some(Behaviour::OddLife(life)) = behaviour {
        pair.expires_in = life.clone();
    }
    Ok(plain(200, &pair))
}

/// Access token to its user, and when it ends. None never ends.
#[derive(Default)]
pub struct Tokens(BTreeMap<String, (String, Option<Duration>)>);

impl Tokens {
    pub fn add(&mut self, user: &str, token: &str, ends_at: Option<Duration>) {
        self.0.insert(token.into(), (user.into(), ends_at));
    }

    pub fn remove(&mut self, token: &str) {
        self.0.remove(token);
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    /// Drops those that a login gave this user.
    pub fn drop_issued(&mut self, user: &str) {
        let is_issued =
            |(owner, ends_at): &(String, Option<Duration>)| owner == user && ends_at.is_some();
        self.0.retain(|_, known| !is_issued(known));
    }

    pub fn user_of(&self, token: &str, now: Duration) -> Option<&String> {
        let (user, ends_at) = self.0.get(token)?;
        ends_at.is_none_or(|end| now < end).then_some(user)
    }
}
