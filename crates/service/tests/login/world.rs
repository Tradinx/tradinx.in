//! The service, the fake Cirrus and one time for both of them.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use chrono::TimeDelta;
use tradinx::clock::Clock;
use tradinx::crypto::Sealer;
use tradinx::login::{Login, LoginParts};
use tradinx::store::Store;
use tradinx::tokens::Tokens;
use tradinx_cirrus::{http_client, Cirrus, OAuth, Timeouts};
use tradinx_core::Secret;
use tradinx_fake_cirrus::{Behaviour, FakeCirrus, Recorded};
use url::Url;

use crate::browser::Browser;
use crate::mongo::{self, TestDb};

pub const USER: &str = "user-a";
pub const OTHER_USER: &str = "user-b";
pub const PUBLIC: &str = "https://api.tradinx.example/";
pub const SITE: &str = "https://tradinx.example/";
pub const CLIENT_SECRET: &str = "made-up-client-secret";
const CLIENT: &str = "client-1";
const KEY: [u8; 32] = [7; 32];

pub const MINUTE: u64 = 60;
pub const HOUR: u64 = 60 * MINUTE;
pub const DAY: u64 = 24 * HOUR;

/// The time of the service and of the fake Cirrus. It stands still until a
/// test moves it.
#[derive(Clone)]
pub struct Time {
    clock: mongo::Clock,
    fake: Arc<FakeCirrus>,
}

impl Time {
    pub fn pass(&self, seconds: u64) {
        self.pass_by(Duration::from_secs(seconds));
    }

    fn pass_by(&self, time: Duration) {
        self.clock.advance_by(TimeDelta::from_std(time).unwrap());
        self.fake.pass_time(time);
    }

    /// Whoever waits lets the time pass, so nothing takes long.
    pub fn moving(&self) -> Clock {
        let (clock, time) = (self.clock.clone(), self.clone());
        Clock::new(
            move || clock.now(),
            move |pause| {
                time.pass_by(pause);
                tokio::time::sleep(Duration::from_millis(1))
            },
        )
    }

    /// Whoever waits looks again soon, and only the test moves the time.
    pub fn still(&self) -> Clock {
        let clock = self.clock.clone();
        Clock::new(
            move || clock.now(),
            |_| tokio::time::sleep(Duration::from_millis(5)),
        )
    }
}

pub struct World {
    pub db: Arc<TestDb>,
    pub fake: Arc<FakeCirrus>,
    pub time: Time,
    pub tokens: Tokens,
    pub login: Login,
    server: Url,
}

pub fn sealer() -> Arc<Sealer> {
    Arc::new(Sealer::new(&KEY))
}

/// Shorter than the starting values, so a test never waits long.
fn timeouts() -> Timeouts {
    Timeouts {
        connect: Duration::from_secs(2),
        total: Duration::from_secs(5),
    }
}

pub fn oauth(cirrus: Url) -> Arc<OAuth> {
    let secret = Secret::new(CLIENT_SECRET);
    Arc::new(OAuth::new(cirrus, CLIENT.into(), secret, timeouts()).unwrap())
}

pub fn tokens(store: Store, cirrus: Url, clock: Clock) -> Tokens {
    Tokens::new(store, sealer(), oauth(cirrus), clock)
}

impl World {
    /// `name` must be different in each test.
    pub async fn new(name: &str) -> World {
        World::at(name, PUBLIC, Time::moving).await
    }

    pub async fn with_still_time(name: &str) -> World {
        World::at(name, PUBLIC, Time::still).await
    }

    pub async fn at(name: &str, public_url: &str, clock: fn(&Time) -> Clock) -> World {
        let db = Arc::new(TestDb::new(name).await);
        let fake = Arc::new(FakeCirrus::start().await);
        let public_url = Url::parse(public_url).unwrap();
        let callback = public_url.join("auth/callback").unwrap();
        fake.add_app(CLIENT, CLIENT_SECRET, callback.as_str());
        let time = Time {
            clock: db.clock.clone(),
            fake: fake.clone(),
        };
        let clock = clock(&time);
        let tokens = tokens(db.store.clone(), fake.url(), clock.clone());
        let login = Login::new(LoginParts {
            public_url,
            site_url: Url::parse(SITE).unwrap(),
            store: db.store.clone(),
            sealer: sealer(),
            oauth: oauth(fake.url()),
            cirrus: Cirrus::new(fake.url(), http_client(timeouts()).unwrap()),
            tokens: tokens.clone(),
            clock,
        });
        World {
            server: serve(&login).await,
            db,
            fake,
            time,
            tokens,
            login,
        }
    }

    pub fn browser(&self) -> Browser {
        Browser::new(self.server.clone())
    }

    /// A browser in which this user has just logged in.
    pub async fn logged_in(&self, user: &str) -> Browser {
        let mut browser = self.browser();
        let login = browser.open("/auth/start").await.to();
        let back = self.fake.approve(user, &login);
        let done = browser.open(back.as_str()).await;
        assert_eq!(done.to().as_str(), SITE);
        browser
    }

    /// The access token that a login or a refresh gave last.
    pub fn newest_access(&self) -> String {
        let issued = self.fake.issued();
        let newest = issued.iter().rfind(|text| text.starts_with("pa_"));
        newest.expect("an access token").clone()
    }

    /// The refresh tokens that arrived, in order.
    pub fn refreshes(&self) -> Vec<String> {
        let requests = self.fake.requests();
        requests.iter().filter_map(refresh_token).collect()
    }

    pub async fn get(&self, user: &str) -> String {
        self.tokens.get(user).await.unwrap().expose().to_string()
    }

    /// Asks until there is another token than `old`.
    pub async fn get_newer_than(&self, old: &str) -> String {
        for _ in 0..500 {
            let token = self.get(USER).await;
            if token != old {
                return token;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("there is no new token");
    }

    /// Does Cirrus still take this access token?
    pub async fn works(&self, access: &str) -> bool {
        let cirrus = Cirrus::new(self.fake.url(), http_client(timeouts()).unwrap());
        cirrus.profile(&Secret::new(access)).await.is_ok()
    }

    /// Cirrus answers every request for tokens with 503 from now on.
    pub fn no_tokens_today(&self) {
        self.fake.script(Behaviour::RefuseTokens {
            error: "temporarily_unavailable",
            times: u32::MAX,
        });
    }
}

fn refresh_token(request: &Recorded) -> Option<String> {
    let mut fields = url::form_urlencoded::parse(request.body.as_bytes());
    let is_tokens = request.path == "/v1/oauth/token";
    let token = fields.find(|(name, _)| name == "refresh_token");
    token.filter(|_| is_tokens).map(|(_, token)| token.into())
}

async fn serve(login: &Login) -> Url {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let routes = login.routes();
    let service = routes.into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, service).await });
    Url::parse(&url).unwrap()
}
