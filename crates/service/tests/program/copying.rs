//! A whole day in the life of a user: log in, make a setup, turn it on, trade.

use std::fs;

use rust_decimal_macros::dec;
use tradinx_core::{Product, Side};
use tradinx_fake_cirrus::{Behaviour, FakeAccount, FakeInstrument};

use crate::inside::Inside;
use crate::site::{until, Done, Site, CLIENT_SECRET, KEY, USER};

/// The lead L1 with this broker, and the follower F1 with that one.
fn add_accounts(site: &Site, follower: Option<&str>) {
    let account = |id: &str, broker: Option<&str>| FakeAccount {
        broker: broker.map(String::from),
        ..FakeAccount::ready(id)
    };
    site.fake.add_account(USER, account("L1", Some("zerodha")));
    site.fake.add_account(USER, account("F1", follower));
    let instrument = FakeInstrument::new("I1", 75, dec!(100));
    site.fake.add_instrument(instrument);
}

fn write_setup(site: &Site) -> String {
    let path = site.path("setup.json");
    let setup = r#"{"id":"S1","lead":"L1","followers":[{"account":"F1","multiplier":1}]}"#;
    fs::write(&path, setup).unwrap();
    path
}

fn lead(site: &Site, side: Side) {
    let fake = &site.fake;
    fake.lead_fill("L1", "I1", Product::Mis, side, 75, dec!(100));
}

fn held(site: &Site) -> i64 {
    site.fake.position("F1", "I1", Product::Mis)
}

async fn worked(site: &Site, args: &[&str]) -> Done {
    let done = site.run(args).await;
    assert_eq!(done.code, Some(0), "{args:?}: {}", done.output);
    done
}

/// Codes, tokens, cookies and settings.
fn secrets(site: &Site, cookies: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut secrets = site.fake.issued();
    secrets.extend(cookies);
    let settings = [CLIENT_SECRET, KEY, site.get("TRADINX_MONGODB_URI")];
    secrets.extend(settings.map(String::from));
    secrets
}

/// What the user has seen, and what a stranger must not.
struct Shown {
    text: String,
    cookies: Vec<String>,
}

async fn turned_on(site: &Site) -> Shown {
    let browser = site.log_in().await;
    let cookies = browser.cookies.values().cloned().collect();
    let mut text = String::new();
    let file = write_setup(site);
    for args in [&["accounts"][..], &["setup", "apply", &file]] {
        text += &worked(site, args).await.output;
    }
    let on = worked(site, &["setup", "on", "S1"]).await.output;
    assert!(on.contains("Turning on S1"), "{on}");
    text += &on;
    Shown { text, cookies }
}

/// A token that ends early is refused once and renewed.
async fn token_renewed(site: &Site) -> String {
    let newest = || {
        let issued = site.fake.issued().into_iter();
        issued.rev().find(|token| token.starts_with("pa_")).unwrap()
    };
    let first = newest();
    site.fake.revoke_token(&first);
    let text = worked(site, &["accounts"]).await.output;
    assert_ne!(newest(), first);
    text
}

/// The next one is refused for good.
async fn access_removed(site: &Site, log: impl Fn() -> String) -> String {
    site.fake.disconnect(USER);
    until("nobody notices the refusal", || async {
        log().contains("AccessRemoved")
    })
    .await;
    let mut text = String::new();
    for args in [&["copies"][..], &["alerts"], &["setups"]] {
        text += &worked(site, args).await.output;
    }
    assert_eq!(site.run(&["accounts"]).await.code, Some(1));
    text
}

/// In the log, in what the commands show, and in what is recorded.
fn assert_nothing_secret(site: &Site, log: &str, shown: Shown) -> String {
    let is_dated = |line: &str| line.starts_with("20") && line.contains("Z ");
    assert!(
        log.contains("in charge") && log.lines().all(is_dated),
        "{log}"
    );
    let mut recorded = String::new();
    for file in fs::read_dir(site.get("TRADINX_RECORD_DIR")).unwrap() {
        recorded += &fs::read_to_string(file.unwrap().path()).unwrap();
    }
    let secrets = secrets(site, shown.cookies);
    assert!(secrets.len() >= 9, "{}", secrets.len());
    for secret in secrets {
        for text in [log, &shown.text, &recorded] {
            assert!(!text.contains(&secret), "{secret} is in {text}");
        }
    }
    for text in ["?code=", "Bearer ", "mongodb://"] {
        assert!(!log.contains(text), "{text} is in {log}");
    }
    recorded
}

async fn recording(name: &str) -> Site {
    let mut site = Site::new(name).await;
    let folder = site.path("feed");
    site.set("TRADINX_RECORD_DIR", &folder);
    add_accounts(&site, Some("paper"));
    site
}

#[tokio::test]
async fn logs_never_contain_tokens() {
    let site = recording("prog_logs").await;
    let service = Inside::started(&site).await;
    let mut shown = turned_on(&site).await;
    lead(&site, Side::Buy);
    until("nothing is copied", || async { held(&site) == 75 }).await;
    shown.text += &token_renewed(&site).await;
    lead(&site, Side::Sell);
    until("nothing is exited", || async { held(&site) == 0 }).await;
    shown.text += &access_removed(&site, || service.log()).await;
    let log = service.log();
    service.stop().await;

    assert!(shown.text.contains("copied 75 at 100"), "{}", shown.text);
    let recorded = assert_nothing_secret(&site, &log, shown);
    assert!(recorded.contains("order_update"));
}

/// As long as those of a broker.
const LONG_LEAD: &str = "AB1234567";
const LONG_FOLLOWER: &str = "CD7654321";

/// Others reach this one, and S1 is on between two accounts with long numbers.
async fn on_for_others(site: &mut Site) -> Inside {
    site.open_to_others();
    for id in [LONG_LEAD, LONG_FOLLOWER] {
        let account = FakeAccount {
            broker: Some("paper".into()),
            ..FakeAccount::ready(id)
        };
        site.fake.add_account(USER, account);
    }
    let service = Inside::started(site).await;
    let setup = write_setup(site);
    let text = fs::read_to_string(&setup).unwrap();
    let text = text.replace("L1", LONG_LEAD).replace("F1", LONG_FOLLOWER);
    fs::write(&setup, text).unwrap();
    site.log_in().await;
    worked(site, &["setup", "apply", &setup]).await;
    worked(site, &["setup", "on", "S1"]).await;
    service
}

fn assert_nobody_is_named(log: &str) {
    for text in [USER, LONG_LEAD, LONG_FOLLOWER, "Log in with"] {
        assert!(!log.contains(text), "{text} is in {log}");
    }
}

/// With many users, whoever reads the log must not see who they are, what their
/// accounts are and what became of them.
#[tokio::test]
async fn a_service_for_others_names_nobody() {
    let mut site = recording("prog_others").await;
    let service = on_for_others(&mut site).await;
    access_removed(&site, || service.log()).await;
    let alerts = worked(&site, &["alerts"]).await.output;
    let log = service.log();
    service.stop().await;

    assert!(alerts.contains("Log in with Cirrus again"), "{alerts}");
    assert!(log.contains("an alert user="), "{log}");
    assert_nobody_is_named(&log);
    let files = fs::read_dir(site.get("TRADINX_RECORD_DIR")).unwrap();
    let files: Vec<_> = files.map(|file| file.unwrap().file_name()).collect();
    assert_eq!(files.len(), 1);
    let name = files[0].to_str().unwrap();
    assert!(!name.contains("user"), "{name}");
}

/// The IDs of copies hold the numbers of both accounts.
#[tokio::test]
async fn a_refused_exit_names_no_account_in_the_log() {
    let mut site = recording("prog_refused").await;
    let service = on_for_others(&mut site).await;
    let trade = |side| {
        let fake = &site.fake;
        fake.lead_fill(LONG_LEAD, "I1", Product::Mis, side, 75, dec!(100));
    };
    trade(Side::Buy);
    let held = || async { site.fake.position(LONG_FOLLOWER, "I1", Product::Mis) == 75 };
    until("nothing is copied", held).await;
    site.fake.script(Behaviour::RefuseTimes {
        code: "invalid_request",
        times: 99,
    });
    trade(Side::Sell);
    let is_told = || async { service.log().contains("an alert was raised") };
    until("the refusal is not told", is_told).await;
    let log = service.log();
    service.stop().await;

    assert!(log.contains("an exit got no yes copy="), "{log}");
    assert_nobody_is_named(&log);
}

/// The same for what the program itself writes, at any hour, so without an order.
#[tokio::test]
async fn the_program_writes_no_tokens() {
    let site = recording("prog_output").await;
    let service = site.started().await;
    let mut shown = turned_on(&site).await;
    shown.text += &token_renewed(&site).await;
    shown.text += &access_removed(&site, || service.log()).await;
    let log = service.log();
    assert_eq!(service.stop().await, Some(0));
    assert!(log.contains("paper only"), "{log}");
    assert_nothing_secret(&site, &log, shown);
}

async fn restarted(site: &mut Site, service: Inside, paper_only: &str) -> Inside {
    service.stop().await;
    site.set("TRADINX_PAPER_ONLY", paper_only);
    Inside::started(site).await
}

/// Missing, unknown or real: only the exact word `paper` counts. And a setting
/// that is changed while a setup is on counts too.
#[tokio::test]
async fn paper_only_refuses_a_real_follower() {
    let mut site = Site::new("prog_paper").await;
    add_accounts(&site, Some("zerodha"));
    let service = Inside::started(&site).await;
    assert!(service.log().contains("paper only"));
    site.log_in().await;
    worked(&site, &["setup", "apply", &write_setup(&site)]).await;
    for broker in [Some("zerodha"), Some("Paper"), Some("some-new-one"), None] {
        add_accounts(&site, broker);
        let done = site.run(&["setup", "on", "S1"]).await;
        assert_eq!(done.code, Some(1), "{broker:?}: {}", done.output);
        assert!(done.output.contains("paper"), "{}", done.output);
    }
    lead(&site, Side::Buy);

    add_accounts(&site, Some("zerodha"));
    let service = restarted(&mut site, service, "false").await;
    assert!(service.log().contains("REAL ACCOUNTS ARE ALLOWED"));
    assert_eq!(site.fake.placed(), 0);
    worked(&site, &["setup", "on", "S1"]).await;
    lead(&site, Side::Buy);
    until("nothing is copied", || async { held(&site) == 75 }).await;

    let service = restarted(&mut site, service, "").await;
    let placed = site.fake.placed();
    lead(&site, Side::Buy);
    let is_skipped = || async {
        let copies = worked(&site, &["copies"]).await.output;
        copies.contains("skipped: it is not known to be a paper account")
    };
    until("the entry is not skipped", is_skipped).await;
    assert_eq!((site.fake.placed(), held(&site)), (placed, 75));
    // Exits always go.
    lead(&site, Side::Sell);
    lead(&site, Side::Sell);
    until("nothing is exited", || async { held(&site) == 0 }).await;
    service.stop().await;
}

/// What is new is shown while it happens.
#[tokio::test]
async fn copies_can_be_followed() {
    let site = Site::new("prog_follow").await;
    add_accounts(&site, Some("paper"));
    let service = Inside::started(&site).await;
    site.log_in().await;
    worked(&site, &["setup", "apply", &write_setup(&site)]).await;
    let mut watching = site.start_with(&["copies", "--follow"]);
    worked(&site, &["setup", "on", "S1"]).await;
    lead(&site, Side::Buy);
    until("the copy is not shown", || async {
        watching.log().contains("copied 75 at 100")
    })
    .await;
    service.stop().await;
    until("nobody says that the service is gone", || async {
        watching.log().contains("Waiting for it")
    })
    .await;
    assert_eq!(watching.log().matches("Waiting for it").count(), 1);
    assert!(!watching.is_over());
    let done = site.run(&["setup", "off", "S1"]).await;
    assert_eq!(done.code, Some(1));
}

/// The service looks for a new login once a second. Whoever is faster must not be
/// told to log in again.
#[tokio::test]
async fn a_setup_can_be_turned_on_right_after_the_next_login() {
    let site = Site::new("prog_again").await;
    add_accounts(&site, Some("paper"));
    let service = site.started().await;
    turned_on(&site).await;
    access_removed(&site, || service.log()).await;
    let refused = site.run(&["setup", "on", "S1"]).await;
    assert!(
        refused.output.contains("Log in with Cirrus again"),
        "{}",
        refused.output
    );

    site.log_in().await;
    worked(&site, &["setup", "on", "S1"]).await;

    let shown = worked(&site, &["setups"]).await.output;
    assert!(shown.contains("Setup S1: on"), "{shown}");
    assert_eq!(service.stop().await, Some(0));
}
