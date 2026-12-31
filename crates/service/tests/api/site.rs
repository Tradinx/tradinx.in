//! The site in the browser of one user, as far as the API sees it.

use std::sync::Mutex;
use std::time::Duration;

use axum::http::{header, HeaderMap};
use mongodb::bson::{doc, Bson, Document};
use reqwest::Method;
use serde_json::{json, Value};
use tradinx::control::Desk;
use tradinx::web::{Api, ApiParts};
use tradinx_cirrus::{http_client, Cirrus, Timeouts};
use tradinx_core::Secret;
use url::Url;

use crate::house::{in_charge, House, Service};
use crate::world::{SITE, USER};

pub const BROKERS: &str = "https://cirrus.example/accounts";
/// As a browser writes it.
pub const ORIGIN: &str = "https://tradinx.example";

/// A little less than the house waits, so that the last answer is shown.
const LONGEST_WAIT: Duration = Duration::from_secs(15);

/// The session of one user. Without a cookie nobody is logged in.
#[derive(Clone)]
pub struct Site {
    http: reqwest::Client,
    server: Url,
    pub cookie: HeaderMap,
    pub origin: Option<String>,
}

#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub headers: HeaderMap,
    pub text: String,
}

impl Answer {
    pub fn body(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or_else(|_| panic!("no JSON: {self:?}"))
    }

    /// The reason of an error.
    pub fn reason(&self) -> String {
        let reason = self.body()["error"]["reason"].clone();
        reason.as_str().unwrap_or_default().to_string()
    }

    /// The body of an answer that had to work.
    pub fn done(self) -> Value {
        assert!((200..300).contains(&self.status), "{self:?}");
        self.body()
    }
}

impl Site {
    pub async fn get(&self, path: &str) -> Answer {
        self.ask("GET", path, None).await
    }

    pub async fn ask(&self, method: &str, path: &str, body: Option<Value>) -> Answer {
        let method = Method::from_bytes(method.as_bytes()).unwrap();
        let request = self.http.request(method, self.server.join(path).unwrap());
        // Without it a test would hang when nothing answers.
        let request = request.headers(self.cookie.clone()).timeout(LONGEST_WAIT);
        let request = match &self.origin {
            Some(origin) => request.header(header::ORIGIN, origin),
            None => request,
        };
        let request = match body {
            Some(body) => request
                .header(header::CONTENT_TYPE, "application/json")
                .body(body.to_string()),
            None => request,
        };
        let answer = request.send().await.unwrap();
        Answer {
            status: answer.status().as_u16(),
            headers: answer.headers().clone(),
            text: answer.text().await.unwrap(),
        }
    }

    /// Changes a setup as the page does that has just shown it.
    pub async fn change(&self, id: &str, wanted: &Value) -> Answer {
        let version = self.setup(id).await["version"].clone();
        self.change_on(id, wanted, version).await
    }

    /// The same for a page that has shown this version.
    pub async fn change_on(&self, id: &str, wanted: &Value, version: Value) -> Answer {
        let mut wanted = wanted.clone();
        wanted["version"] = version;
        let path = format!("/v1/setups/{id}");
        self.ask("PUT", &path, Some(wanted)).await
    }

    pub async fn setup(&self, id: &str) -> Value {
        self.get(&format!("/v1/setups/{id}")).await.done()
    }

    /// The ID that the API gives an account of the fake.
    pub async fn account(&self, name: &str) -> String {
        let accounts = self.get("/v1/accounts").await.done();
        let tail = &name[name.len().saturating_sub(4)..];
        let mut rows = accounts.as_array().unwrap().iter();
        let row = rows.find(|row| row["tail"] == tail);
        let row = row.unwrap_or_else(|| panic!("no {name} in {accounts}"));
        row["id"].as_str().unwrap().to_string()
    }

    pub fn as_nobody(&self) -> Site {
        Site {
            cookie: HeaderMap::new(),
            ..self.clone()
        }
    }

    pub fn from(&self, origin: Option<&str>) -> Site {
        Site {
            origin: origin.map(String::from),
            ..self.clone()
        }
    }

    /// The same service in the browser of another user, who logs in there.
    pub async fn of(&self, house: &House, user: &str) -> Site {
        Site {
            cookie: house.world.logged_in(user).await.cookie(),
            ..self.clone()
        }
    }
}

/// The API of a service that runs, and a user who has just logged in.
pub async fn open(house: &House, service: &Service) -> Site {
    let world = &house.world;
    let cirrus = Cirrus::new(world.fake.url(), http_client(Timeouts::default()).unwrap());
    let api = Api::new(ApiParts {
        desk: Desk {
            runner: service.runner.clone(),
            store: house.store().clone(),
            cirrus,
            tokens: world.tokens.clone(),
            clock: world.time.still(),
            paper_only: house.paper_only,
            login_page: Url::parse("http://localhost:8080/auth/start").unwrap(),
        },
        login: world.login.clone(),
        site_url: Url::parse(SITE).unwrap(),
        brokers_url: Url::parse(BROKERS).unwrap(),
        key: Secret::new("made-up-key"),
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = format!("http://{}/", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, api.router()).await });
    Site {
        http: reqwest::Client::builder().no_proxy().build().unwrap(),
        server: Url::parse(&server).unwrap(),
        cookie: world.logged_in(USER).await.cookie(),
        origin: Some(ORIGIN.to_string()),
    }
}

/// The service is in charge, S1 is off, and the user is on the site.
pub async fn off(name: &str, followers: &[&str]) -> (House, Service, Site) {
    let house = House::new(name, followers).await;
    let (service, site) = started(&house).await;
    (house, service, site)
}

pub async fn started(house: &House) -> (Service, Site) {
    let service = house.start().await;
    in_charge(&service).await;
    let site = open(house, &service).await;
    (service, site)
}

/// The same with S1 on, and every follower has copied so many units.
pub async fn holding(name: &str, followers: &[&str], units: i64) -> (House, Service, Site) {
    let (house, service) = House::holding(name, followers, units).await;
    let site = open(&house, &service).await;
    (house, service, site)
}

/// Time passes until an answer to this path is like that, and it is given back.
pub async fn until(
    house: &House,
    site: &Site,
    path: &str,
    is_so: impl Fn(&Value) -> bool,
) -> Value {
    let last = Mutex::new(Value::Null);
    let is_there = || async {
        let answer = site.get(path).await.done();
        let is_so = is_so(&answer);
        *last.lock().unwrap() = answer;
        is_so
    };
    let seen = tokio::time::timeout(LONGEST_WAIT, house.pass_until(path, is_there)).await;
    let last = last.into_inner().unwrap();
    assert!(seen.is_ok(), "{path} never says that: {last}");
    last
}

/// A setup as the page sends it.
pub fn input(name: &str, lead: &str, followers: &[&str]) -> Value {
    let followers = followers.iter().map(|account| {
        json!({
            "account": account,
            "size": { "multiplier": "1" },
            "maxLots": 20, "dailyLoss": "10000", "maxDelaySecs": 60, "maxGapPct": "1",
            "segments": ["options", "futures", "stocks"],
            "products": ["intraday", "carryForward"],
        })
    });
    json!({ "name": name, "lead": lead, "combineMs": null, "followers": followers.collect::<Vec<_>>() })
}

/// Puts this value into the row of a setup, past the service.
pub async fn put(house: &House, rows: &str, setup: &str, field: &str, value: impl Into<Bson>) {
    let rows = house.world.db.raw.collection::<Document>(rows);
    let change = doc! { "$set": { field: value.into() } };
    let done = rows.update_many(doc! { "setup_id": setup }, change).await;
    assert!(done.unwrap().matched_count > 0);
}
