//! The stop: what has begun ends, and then somebody else can take over at once.

use std::time::{Duration, Instant};

use mongodb::bson::{doc, Document};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::browser::Browser;
use crate::site::{until, Site, USER};

/// Whether somebody holds the lease now.
async fn is_held(site: &Site) -> bool {
    let rows = site.db().raw.collection::<Document>("lease");
    let row = rows.find_one(doc! {}).await.unwrap().unwrap();
    let now = mongodb::bson::DateTime::now();
    row.get_datetime("expires_at").is_ok_and(|end| *end > now)
}

#[tokio::test]
async fn sigterm_finishes_running_requests_then_gives_up_the_lease() {
    let site = Site::new("prog_sigterm").await;
    let mut service = site.started().await;
    let mut browser = Browser::new(site.url());
    let login = browser.open("/auth/start").await.to();
    let back = site.fake.approve(USER, &login);
    let gate = Gate::new();
    site.fake.script(Behaviour::HoldTokens(gate.clone()));
    let running = tokio::spawn(async move { browser.open(back.as_str()).await });
    gate.reached().await;

    service.signal("TERM");
    until("it still takes requests", || async {
        TcpStream::connect(site.listen).await.is_err()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!service.is_over(), "{}", service.log());
    assert!(is_held(&site).await, "the lease is given up last");

    gate.open();
    let page = running.await.unwrap();
    assert_eq!(page.to(), site.url());
    assert_eq!(service.ended().await, Some(0));
    assert!(!is_held(&site).await, "{}", service.log());
    let users = site.db().store.connected_users().await.unwrap();
    assert_eq!(users, [USER]);
}

/// Browsers open connections before they need them.
#[tokio::test]
async fn a_connection_that_asks_nothing_does_not_hold_up_the_stop() {
    let site = Site::new("prog_idle").await;
    let mut service = site.started().await;
    let _silent = TcpStream::connect(site.listen).await.unwrap();
    let mut used = TcpStream::connect(site.listen).await.unwrap();
    let request = b"GET /health HTTP/1.1\r\nHost: localhost\r\n\r\n";
    used.write_all(request).await.unwrap();
    let mut answer = [0; 512];
    assert!(used.read(&mut answer).await.unwrap() > 0);
    let began = Instant::now();
    service.signal("INT");
    assert_eq!(service.ended().await, Some(0));
    assert!(began.elapsed() < Duration::from_secs(5), "{began:?}");
}

#[tokio::test]
async fn it_also_stops_while_it_waits_for_the_database() {
    let site = Site::without_a_database("mongodb://127.0.0.1:1/").await;
    let service = site.start();
    until("it does not wait", || async {
        service.log().contains("waits for the database")
    })
    .await;
    assert_eq!(service.stop().await, Some(0));
}
