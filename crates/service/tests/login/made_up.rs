//! Codes that nobody got from Cirrus. It counts each one that it refuses, and
//! after 30 in a minute it answers nothing from this computer any more.

use axum::http::HeaderValue;
use futures_util::future::join_all;
use url::Url;

use crate::browser::Browser;
use crate::world::{World, MINUTE, SITE, USER};

const LOGIN_FAILED: &str = "https://tradinx.example/?login=failed";
const OF_ONE_ADDRESS: usize = 3;
const OF_ALL: usize = 10;

fn from(world: &World, address: &str) -> Browser {
    let mut browser = world.browser();
    let address = HeaderValue::from_str(address).unwrap();
    browser.headers.insert("x-real-ip", address);
    browser
}

/// A login that was begun here, and comes back with a made-up code.
async fn begun(browser: &mut Browser) -> String {
    let login = browser.open("/auth/start").await.to();
    let state = login.query_pairs().find(|(name, _)| name == "state");
    let mut back = Url::parse("https://api.tradinx.example/auth/callback").unwrap();
    back.query_pairs_mut()
        .append_pair("code", "oc_made-up")
        .append_pair("state", &state.unwrap().1);
    back.into()
}

async fn send_made_up(browser: &mut Browser) {
    let back = begun(browser).await;
    assert_eq!(browser.open(&back).await.to().as_str(), LOGIN_FAILED);
}

async fn is_logged_in(world: &World, browser: &mut Browser) -> bool {
    let login = browser.open("/auth/start").await.to();
    let back = world.fake.approve(USER, &login);
    browser.open(back.as_str()).await.to().as_str() == SITE
}

#[tokio::test]
async fn one_address_gets_few_made_up_codes_to_cirrus() {
    let world = World::behind_a_proxy("made_up_one", "x-real-ip").await;
    let mut browser = from(&world, "192.0.2.1");

    for _ in 0..OF_ONE_ADDRESS + 5 {
        send_made_up(&mut browser).await;
    }

    assert_eq!(world.requests_for_tokens(), OF_ONE_ADDRESS);
    assert!(!is_logged_in(&world, &mut browser).await);
    assert_eq!(world.requests_for_tokens(), OF_ONE_ADDRESS);
    let mut other = from(&world, "192.0.2.2");
    assert!(is_logged_in(&world, &mut other).await);

    world.time.pass(MINUTE);
    assert!(is_logged_in(&world, &mut browser).await);
}

/// They take nothing from the 20 a minute that one address may start.
#[tokio::test]
async fn good_logins_are_not_counted_as_refused() {
    let world = World::behind_a_proxy("made_up_good", "x-real-ip").await;
    let mut browser = from(&world, "192.0.2.1");
    for _ in 0..OF_ONE_ADDRESS + OF_ALL {
        assert!(is_logged_in(&world, &mut browser).await);
        // With its session no new login would begin.
        browser.cookies.clear();
    }
}

/// From many addresses, and all at the same moment.
#[tokio::test]
async fn all_addresses_together_cannot_stop_cirrus_from_answering() {
    let world = World::behind_a_proxy("made_up_all", "x-real-ip").await;
    world.fake.count_refused_calls();
    let mut browsers: Vec<_> = (1..=40)
        .map(|n| from(&world, &format!("192.0.2.{n}")))
        .collect();
    let backs = join_all(browsers.iter_mut().map(begun)).await;

    let both = browsers.iter_mut().zip(&backs);
    let pages = join_all(both.map(|(browser, back)| browser.open(back))).await;

    assert!(pages.iter().all(|page| page.to().as_str() == LOGIN_FAILED));
    assert!(world.fake.refused_calls() <= OF_ALL);
    assert_eq!(world.requests_for_tokens(), world.fake.refused_calls());
}

/// The same browser sends its callbacks at once, each of a login of its own.
#[tokio::test]
async fn one_address_cannot_send_more_at_the_same_moment() {
    let world = World::behind_a_proxy("made_up_at_once", "x-real-ip").await;
    let mut browsers: Vec<_> = (0..10).map(|_| from(&world, "192.0.2.1")).collect();
    let backs = join_all(browsers.iter_mut().map(begun)).await;

    let both = browsers.iter_mut().zip(&backs);
    join_all(both.map(|(browser, back)| browser.open(back))).await;

    assert_eq!(world.requests_for_tokens(), OF_ONE_ADDRESS);
}
