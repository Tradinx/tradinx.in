//! The built site against the real service, in a browser. Only Cirrus is made up. The
//! service runs inside of this test, because it needs a clock at which the market is
//! open. `npm run e2e:service` in `site/` builds the site and runs this.

#[allow(dead_code)]
#[path = "login/browser.rs"]
mod browser;
#[allow(dead_code)]
#[path = "program/inside.rs"]
mod inside;
#[allow(dead_code)]
#[path = "store/mongo.rs"]
mod mongo;
#[allow(dead_code)]
#[path = "program/site.rs"]
mod site;

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use axum::extract::{Path as Asked, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;
use rust_decimal_macros::dec;
use tokio::net::TcpListener;
use tokio::task::spawn_blocking;
use tradinx_core::{Product, Side};
use tradinx_fake_cirrus::{Behaviour, FakeAccount, FakeCirrus, FakeInstrument};

use inside::Inside;
use site::{Site, USER};

/// What the shared `mongo` needs from the test program.
mod samples {
    use chrono::{DateTime, Utc};

    pub fn now() -> DateTime<Utc> {
        Utc::now()
    }
}

const LEAD: &str = "LEAD4821";
const FOLLOWER: &str = "COPY1190";
const INSTRUMENT: &str = "TEST:1";
const LOT: i64 = 65;

fn add_accounts(fake: &FakeCirrus) {
    for (id, broker) in [(LEAD, "Zerodha"), (FOLLOWER, "Dhan")] {
        let account = FakeAccount {
            broker: Some(broker.to_lowercase()),
            broker_name: Some(broker.into()),
            ..FakeAccount::ready(id)
        };
        fake.add_account(USER, account);
    }
    fake.add_instrument(FakeInstrument {
        symbol: Some("NIFTY TEST 26200 CE".into()),
        ..FakeInstrument::new(INSTRUMENT, LOT, dec!(100))
    });
    fake.is_visited_by(USER);
}

/// With these the browser test does what a user does in the app of the broker.
async fn broker(fake: Arc<FakeCirrus>) -> String {
    async fn trade(State(fake): State<Arc<FakeCirrus>>, Asked(side): Asked<String>) -> StatusCode {
        let side = match side.as_str() {
            "buy" => Side::Buy,
            "sell" => Side::Sell,
            _ => return StatusCode::NOT_FOUND,
        };
        fake.lead_fill(LEAD, INSTRUMENT, Product::Mis, side, LOT, dec!(100));
        StatusCode::OK
    }
    async fn refuse(State(fake): State<Arc<FakeCirrus>>) {
        fake.script(Behaviour::RefuseTimes {
            code: "invalid_request",
            times: 99,
        });
    }
    async fn accept(State(fake): State<Arc<FakeCirrus>>) {
        fake.clear_script();
    }
    async fn held(State(fake): State<Arc<FakeCirrus>>) -> String {
        let units = fake.position(FOLLOWER, INSTRUMENT, Product::Mis);
        units.to_string()
    }
    let routes = Router::new()
        .route("/trade/{side}", post(trade))
        .route("/refuse", post(refuse))
        .route("/accept", post(accept))
        .route("/held", get(held))
        .with_state(fake);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, routes).await });
    format!("http://{address}")
}

#[tokio::test]
#[ignore = "needs the built site and a browser: npm run e2e:service in site/"]
async fn a_day_on_the_site() {
    a_day("pages_day", 1280).await;
}

#[tokio::test]
#[ignore = "needs the built site and a browser: npm run e2e:service in site/"]
async fn a_day_on_a_phone() {
    a_day("pages_phone", 390).await;
}

/// `width` is that of the window.
async fn a_day(name: &str, width: u32) {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../site");
    let mut site = Site::new(name).await;
    site.set("TRADINX_SITE_DIR", folder.join("dist").to_str().unwrap());
    site.set("TRADINX_PAPER_ONLY", "false");
    add_accounts(&site.fake);
    let service = Inside::started(&site).await;
    let mut playwright = Command::new(folder.join("node_modules/.bin/playwright"));
    playwright
        .args(["test", "--config", "playwright.service.config.ts"])
        .current_dir(&folder)
        .env("WIDTH", width.to_string())
        .env("TRADINX", site.url().as_str())
        .env("BROKER", broker(site.fake.clone()).await);

    let done = spawn_blocking(move || playwright.status().unwrap()).await;

    assert!(done.unwrap().success(), "{}", service.log());
    service.stop().await;
}
