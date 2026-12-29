//! The service, the fake Cirrus and one time for both of them.

use std::backtrace::Backtrace;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::http::HeaderName;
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

const A_MOMENT: Duration = Duration::from_millis(5);
pub const MINUTE: u64 = 60;
pub const HOUR: u64 = 60 * MINUTE;
pub const DAY: u64 = 24 * HOUR;

/// The time of the service and of the fake Cirrus. It stands still until a
/// test moves it.
#[derive(Clone)]
pub struct Time {
    clock: mongo::Clock,
    steady: Arc<Mutex<Duration>>,
    fake: Arc<FakeCirrus>,
    /// Names of functions that break off when they ask for the time next, and
    /// whether they do so each time.
    traps: Arc<Mutex<Vec<(&'static str, bool)>>>,
    /// How often a function began to wait, once a test counts that.
    waits: Arc<Mutex<Option<(&'static str, u64)>>>,
    held_wait: Arc<Mutex<Option<Duration>>>,
}

impl Time {
    /// How often a function whose path has this in it has begun to wait since the
    /// first call. Only for a clock that stands still, and for one function.
    #[allow(dead_code)]
    pub fn waits_of(&self, function: &'static str) -> u64 {
        self.waits.lock().unwrap().get_or_insert((function, 0)).1
    }

    fn count_wait(waits: &Mutex<Option<(&'static str, u64)>>) {
        let Some((function, _)) = *waits.lock().unwrap() else {
            return;
        };
        let stack = Backtrace::force_capture().to_string();
        if stack.contains(function) {
            let mut waits = waits.lock().unwrap();
            *waits = waits.map(|(name, count)| (name, count + 1));
        }
    }

    /// The next time that a function whose path has this in it, or one that it
    /// has called, asks for the time, it panics. Only for a clock that stands
    /// still.
    #[allow(dead_code)]
    pub fn break_off(&self, function: &'static str) {
        self.traps.lock().unwrap().push((function, false));
    }

    /// The same each time.
    #[allow(dead_code)]
    pub fn break_off_always(&self, function: &'static str) {
        self.traps.lock().unwrap().push((function, true));
    }

    #[allow(dead_code)]
    pub fn break_nothing_off(&self) {
        self.traps.lock().unwrap().clear();
    }

    /// True when it has not panicked yet.
    #[allow(dead_code)]
    pub fn is_to_break(&self, function: &str) -> bool {
        let traps = self.traps.lock().unwrap();
        traps.iter().any(|(name, _)| *name == function)
    }

    fn look_at_traps(traps: &Mutex<Vec<(&'static str, bool)>>) {
        if traps.lock().unwrap().is_empty() {
            return;
        }
        let stack = Backtrace::force_capture().to_string();
        let mut traps = traps.lock().unwrap();
        let Some(at) = traps.iter().position(|(name, _)| stack.contains(name)) else {
            return;
        };
        let (name, is_always) = traps[at];
        if !is_always {
            traps.remove(at);
        }
        drop(traps);
        panic!("a test breaks off {name}");
    }

    /// Whoever waits for exactly this long goes on waiting until this is taken back.
    /// Only for a clock that stands still, where such a wait is over at once.
    #[allow(dead_code)]
    pub fn hold_wait(&self, wait: Option<Duration>) {
        *self.held_wait.lock().unwrap() = wait;
    }

    /// Somebody sets the clock of this computer back. No time passes.
    pub fn set_back(&self, seconds: i64) {
        self.clock.advance(-seconds);
    }

    pub fn pass(&self, seconds: u64) {
        self.pass_by(Duration::from_secs(seconds));
    }

    pub fn pass_by(&self, time: Duration) {
        self.clock.advance_by(TimeDelta::from_std(time).unwrap());
        *self.steady.lock().unwrap() += time;
        self.fake.pass_time(time);
    }

    fn steady(&self) -> impl Fn() -> Duration + Send + Sync + 'static {
        let steady = self.steady.clone();
        move || *steady.lock().unwrap()
    }

    /// Whoever waits lets the time pass, so nothing takes long.
    pub fn moving(&self) -> Clock {
        let (clock, time) = (self.clock.clone(), self.clone());
        Clock::new(
            move || clock.now(),
            self.steady(),
            move |pause| {
                time.pass_by(pause);
                tokio::time::sleep(Duration::from_millis(1))
            },
        )
    }

    /// Whoever waits looks again soon, and only the test moves the time.
    pub fn still(&self) -> Clock {
        self.still_and_behind(0)
    }

    /// The same on a computer whose clock is this many seconds behind.
    pub fn still_and_behind(&self, seconds: i64) -> Clock {
        let (clock, steady) = (self.clock.clone(), self.steady());
        let (of_now, of_steady) = (self.traps.clone(), self.traps.clone());
        let waits = self.waits.clone();
        let held_wait = self.held_wait.clone();
        Clock::new(
            move || {
                Time::look_at_traps(&of_now);
                clock.now() - TimeDelta::seconds(seconds)
            },
            move || {
                Time::look_at_traps(&of_steady);
                steady()
            },
            move |wait| {
                Time::count_wait(&waits);
                let held = held_wait.clone();
                async move {
                    tokio::time::sleep(A_MOMENT).await;
                    while *held.lock().unwrap() == Some(wait) {
                        tokio::time::sleep(A_MOMENT).await;
                    }
                }
            },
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
        World::build(name, public_url, clock, None).await
    }

    /// Behind a proxy that names the address of the client in this header.
    pub async fn behind_a_proxy(name: &str, header: &'static str) -> World {
        let header = HeaderName::from_static(header);
        World::build(name, PUBLIC, Time::still, Some(header)).await
    }

    async fn build(
        name: &str,
        public_url: &str,
        clock: fn(&Time) -> Clock,
        client_ip_header: Option<HeaderName>,
    ) -> World {
        let db = Arc::new(TestDb::new(name).await);
        let fake = Arc::new(FakeCirrus::start().await);
        let public_url = Url::parse(public_url).unwrap();
        let callback = public_url.join("auth/callback").unwrap();
        fake.add_app(CLIENT, CLIENT_SECRET, callback.as_str());
        let time = Time {
            clock: db.clock.clone(),
            steady: Arc::default(),
            fake: fake.clone(),
            traps: Arc::default(),
            waits: Arc::default(),
            held_wait: Arc::default(),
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
            client_ip_header,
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

    /// How often a code or a refresh token arrived.
    pub fn requests_for_tokens(&self) -> usize {
        let requests = self.fake.requests();
        let is_tokens = |request: &&Recorded| request.path == "/v1/oauth/token";
        requests.iter().filter(is_tokens).count()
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
