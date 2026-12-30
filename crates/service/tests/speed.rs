//! How long it takes from a fill of the lead until the last of 20 followers has its
//! order. The made-up Cirrus answers at once, so this is the time of TradinX and its
//! database alone. It says something only with a release build:
//! `cargo test --release --package tradinx --test speed -- --ignored --nocapture`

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

use std::fs;
use std::time::{Duration, Instant};

use rust_decimal_macros::dec;
use tradinx_core::{Product, Side};
use tradinx_fake_cirrus::{FakeAccount, FakeInstrument};

use inside::Inside;
use site::{Site, USER};

/// What the shared `mongo` needs from the test program.
mod samples {
    use chrono::{DateTime, Utc};

    pub fn now() -> DateTime<Utc> {
        Utc::now()
    }
}

const FOLLOWERS: usize = 20;
const FILLS: usize = 20;
const GOAL: Duration = Duration::from_secs(1);
/// Long enough for the answers to all orders of the fill before. With half a second the
/// fills wait for one another, and the longest one took 2.7 seconds.
const BETWEEN: Duration = Duration::from_secs(2);

async fn worked(site: &Site, args: &[&str]) {
    let done = site.run(args).await;
    assert_eq!(done.code, Some(0), "{args:?}: {}", done.output);
}

async fn turned_on(site: &Site) {
    let instrument = FakeInstrument::new("I1", 75, dec!(100));
    site.fake.add_instrument(instrument);
    site.fake.add_account(USER, FakeAccount::ready("L1"));
    let ids: Vec<String> = (1..=FOLLOWERS).map(|number| format!("F{number}")).collect();
    for id in &ids {
        site.fake.add_account(USER, FakeAccount::ready(id));
    }
    site.log_in().await;
    let followers = ids
        .iter()
        .map(|id| format!(r#"{{"account":"{id}","multiplier":1}}"#));
    let followers = followers.collect::<Vec<_>>().join(",");
    let path = site.path("setup.json");
    let setup = format!(r#"{{"id":"S1","lead":"L1","followers":[{followers}]}}"#);
    fs::write(&path, setup).unwrap();
    worked(site, &["setup", "apply", &path]).await;
    worked(site, &["setup", "on", "S1"]).await;
}

async fn until_placed(site: &Site, orders: u64, began: Instant) -> Duration {
    while site.fake.placed() < orders {
        assert!(began.elapsed() < 20 * GOAL, "only {}", site.fake.placed());
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    began.elapsed()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement, for a release build"]
async fn twenty_followers_have_their_orders_within_a_second() {
    let site = Site::new("speed").await;
    let service = Inside::started(&site).await;
    turned_on(&site).await;

    let mut times = Vec::new();
    for fill in 0..FILLS {
        let side = if fill % 2 == 0 { Side::Buy } else { Side::Sell };
        let before = site.fake.placed();
        let began = Instant::now();
        let fake = &site.fake;
        fake.lead_fill("L1", "I1", Product::Mis, side, 75, dec!(100));
        let first = until_placed(&site, before + 1, began).await;
        let last = until_placed(&site, before + FOLLOWERS as u64, began).await;
        println!("{side:?}: the first order after {first:?}, the last after {last:?}");
        times.push(last);
        tokio::time::sleep(BETWEEN).await;
    }

    times.sort();
    let (middle, longest) = (times[FILLS / 2], times[FILLS - 1]);
    println!("{FOLLOWERS} followers, {FILLS} fills: {middle:?} in the middle, {longest:?} at most");
    assert!(longest < GOAL);
    service.stop().await;
}
