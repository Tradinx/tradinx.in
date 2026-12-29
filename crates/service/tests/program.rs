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

use line::Line;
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
    assert_eq!(service.stop().await, Some(0));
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
