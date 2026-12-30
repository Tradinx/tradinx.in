//! The `tradinx` program itself: its settings, signals, log and commands. The
//! time is real here, so no test of it waits for a copied entry. Those run the
//! service inside of the test, see `inside`. They need Docker.

#[allow(dead_code)]
#[path = "login/browser.rs"]
mod browser;
#[path = "program/copying.rs"]
mod copying;
#[path = "program/inside.rs"]
mod inside;
#[path = "program/line.rs"]
mod line;
#[allow(dead_code)]
#[path = "store/mongo.rs"]
mod mongo;
#[path = "program/refused.rs"]
mod refused;
#[path = "program/site.rs"]
mod site;
#[path = "program/stopping.rs"]
mod stopping;

use std::time::Duration;

use axum::http::HeaderMap;
use line::Line;
use serde_json::Value;
use site::{health, run, until, Site};

/// What the shared `mongo` needs from the test program.
mod samples {
    use chrono::{DateTime, Utc};

    pub fn now() -> DateTime<Utc> {
        Utc::now()
    }
}

#[tokio::test]
async fn missing_settings_stop_the_start_with_a_clear_message() {
    let done = run(&["serve"], &[]).await;
    assert_eq!(done.code, Some(1));
    assert_eq!(done.output.lines().count(), 1, "{}", done.output);
    assert!(done.output.contains("TRADINX_MONGODB_URI"));

    let mut settings = Site::without_a_database("mongodb://127.0.0.1:1/").await;
    settings.set("TRADINX_PAPER_ONLY", "no-real-ones");
    let done = settings.run(&["serve"]).await;
    assert_eq!(done.code, Some(1));
    assert!(done.output.contains("TRADINX_PAPER_ONLY"));
    assert!(done.output.contains("true or false"));
    assert!(!done.output.contains("no-real-ones"), "it shows no value");
}

#[tokio::test]
async fn a_folder_without_the_site_stops_the_start() {
    let mut site = Site::without_a_database("mongodb://127.0.0.1:1/").await;
    site.set("TRADINX_SITE_DIR", "/nowhere/at/all");
    let done = site.run(&["serve"]).await;
    assert_eq!(done.code, Some(1));
    assert!(done.output.contains("TRADINX_SITE_DIR"), "{}", done.output);
}

/// The pages stand beside the API and the login, and never in their place.
#[tokio::test]
async fn the_service_has_its_own_pages() {
    let mut site = Site::new("program_pages").await;
    let folder = site.path("pages");
    std::fs::create_dir_all(&folder).unwrap();
    for (name, text) in [("index.html", "the page"), ("_headers", "/*\n  X-A: b\n")] {
        std::fs::write(format!("{folder}/{name}"), text).unwrap();
    }
    site.set("TRADINX_SITE_DIR", &folder);
    let service = site.started().await;
    let policy = reqwest::redirect::Policy::none();
    let http = reqwest::Client::builder().no_proxy().redirect(policy);
    let http = http.build().unwrap();
    let ask = |path: &str| {
        let asked = http.get(site.url().join(path).unwrap()).send();
        async move {
            let answer = asked.await.unwrap();
            let status = answer.status().as_u16();
            (status, answer.text().await.unwrap())
        }
    };
    for path in ["", "overview", "setups/x"] {
        assert_eq!(ask(path).await, (200, "the page".to_string()), "{path}");
    }
    for (path, status) in [
        ("health", 200),
        ("auth/start", 303),
        ("auth/other", 404),
        ("v1", 401),
        ("v1/", 404),
        ("v1/me", 401),
        ("v1/other", 401),
    ] {
        let (is, text) = ask(path).await;
        assert_eq!(is, status, "{path}");
        assert!(!text.contains("the page"), "{path}: {text}");
    }
    let change = http.post(site.url().join("overview").unwrap()).send();
    assert_eq!(change.await.unwrap().status().as_u16(), 405);
    assert_eq!(service.stop().await, Some(0));
}

#[tokio::test]
async fn an_address_that_somebody_uses_stops_the_start() {
    let site = Site::without_a_database("mongodb://127.0.0.1:1/").await;
    let _other = std::net::TcpListener::bind(site.listen).unwrap();
    let done = site.run(&["serve"]).await;
    assert_eq!(done.code, Some(1));
    assert!(done.output.contains("TRADINX_LISTEN"), "{}", done.output);
}

#[tokio::test]
async fn health_fails_without_the_database() {
    let mut site = Site::new("prog_health").await;
    let line = Line::to(site.db().uri()).await;
    line.cut();
    site.set("TRADINX_MONGODB_URI", &line.uri);
    let service = site.start();
    until("it does not listen", || async {
        health(site.listen).await.is_some()
    })
    .await;
    assert_eq!(health(site.listen).await, Some(503));
    let away = asked(&site, HeaderMap::new()).await;
    assert_eq!(
        (away.status, away.reason.as_deref()),
        (503, Some("notReady"))
    );
    assert!(away.is_allowed, "the site can read it");
    assert_eq!(site.run(&["health"]).await.code, Some(1));
    let done = site.run(&["accounts"]).await;
    assert_eq!(done.code, Some(1));
    assert!(done.output.contains("still starting"), "{}", done.output);

    // It comes, goes and comes back.
    line.mend();
    let is = |wanted| {
        let listen = site.listen;
        move || async move { health(listen).await == Some(wanted) }
    };
    until("it is not healthy with a database", is(200)).await;
    assert_eq!(site.run(&["health"]).await.code, Some(0));
    line.cut();
    until("it is healthy without a database", is(503)).await;
    line.mend();
    until("it does not recover", is(200)).await;
    let there = asked(&site, HeaderMap::new()).await;
    assert_eq!(
        (there.status, there.reason.as_deref()),
        (401, Some("notLoggedIn"))
    );
    let browser = site.log_in().await;
    let own = asked(&site, browser.cookie()).await;
    assert_eq!((own.status, own.is_allowed), (200, true));
    assert_eq!(service.stop().await, Some(0));
}

struct Asked {
    status: u16,
    reason: Option<String>,
    is_allowed: bool,
}

/// What the site hears when it asks who is logged in.
async fn asked(site: &Site, cookie: HeaderMap) -> Asked {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let origin = site.url().origin().ascii_serialization();
    let request = http.get(format!("http://{}/v1/me", site.listen));
    let request = request.headers(cookie).header("origin", &origin);
    let answer = request.send().await.unwrap();
    let allowed = answer.headers().get("access-control-allow-origin");
    let is_allowed = allowed.is_some_and(|allowed| *allowed == *origin);
    let status = answer.status().as_u16();
    let body: Value = serde_json::from_str(&answer.text().await.unwrap()).unwrap();
    let reason = body["error"]["reason"].as_str().map(String::from);
    Asked {
        status,
        reason,
        is_allowed,
    }
}

#[tokio::test]
async fn a_second_service_waits_and_says_so_once() {
    let site = Site::new("prog_second").await;
    let first = site.start();
    until("it is not in charge", || async {
        health(site.listen).await == Some(200)
    })
    .await;
    let second = site.beside().await;
    let waiting = second.start();
    until("it does not listen", || async {
        waiting.log().contains("this one waits")
    })
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(health(second.listen).await, Some(503));
    let said = waiting.log().matches("this one waits").count();
    assert_eq!(said, 1);

    assert_eq!(first.stop().await, Some(0));
    until("nobody takes over", || async {
        health(second.listen).await == Some(200)
    })
    .await;
    assert_eq!(waiting.stop().await, Some(0));
}

/// Two on one computer would fight for the commands.
#[tokio::test]
async fn a_second_service_with_the_same_socket_does_not_start() {
    let site = Site::new("prog_socket").await;
    let first = site.start();
    until("it is not in charge", || async {
        health(site.listen).await == Some(200)
    })
    .await;
    let mut second = site.beside().await;
    second.set("TRADINX_CONTROL_SOCKET", site.get("TRADINX_CONTROL_SOCKET"));
    let done = second.run(&["serve"]).await;
    assert_eq!(done.code, Some(1));
    assert!(done.output.contains("TRADINX_CONTROL_SOCKET"));
    assert_eq!(site.run(&["accounts"]).await.code, Some(1));
    // A killed one leaves its socket, and the next start replaces it.
    first.kill().await;
    let again = site.start();
    until("it does not start again", || async {
        site.run(&["accounts"])
            .await
            .output
            .contains("logged in yet")
    })
    .await;
    assert_eq!(again.stop().await, Some(0));
}

#[tokio::test]
async fn a_command_without_a_service_says_so() {
    let site = Site::without_a_database("mongodb://127.0.0.1:1/").await;
    for args in [
        &["accounts"][..],
        &["setup", "on", "S1"],
        &["copies", "--follow"],
    ] {
        let done = site.run(args).await;
        assert_eq!(done.code, Some(1), "{args:?}");
        assert!(done.output.contains("not running"), "{}", done.output);
        assert_eq!(done.output.lines().count(), 1);
    }
    let done = site.run(&["setup", "pause", "S1"]).await;
    assert_eq!(done.code, Some(2));
    assert_eq!(site.run(&["help"]).await.code, Some(0));
}
