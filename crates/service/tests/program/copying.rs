//! A whole day in the life of a user: log in, make a setup, turn it on, trade.

use std::fs;

use rust_decimal_macros::dec;
use tradinx_core::{Product, Side};
use tradinx_fake_cirrus::{FakeAccount, FakeInstrument};

use crate::site::{until, Done, Running, Site, CLIENT_SECRET, KEY, USER};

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

#[tokio::test]
async fn logs_never_contain_tokens() {
    let mut site = Site::new("prog_logs").await;
    let folder = site.path("feed");
    site.set("TRADINX_RECORD_DIR", &folder);
    add_accounts(&site, Some("paper"));
    let service = site.started().await;
    let browser = site.log_in().await;
    let cookies: Vec<_> = browser.cookies.values().cloned().collect();
    let mut shown = String::new();
    let file = write_setup(&site);
    for args in [&["accounts"][..], &["setup", "apply", &file]] {
        shown += &worked(&site, args).await.output;
    }
    let on = worked(&site, &["setup", "on", "S1"]).await.output;
    assert!(on.contains("Turning on S1"), "{on}");
    lead(&site, Side::Buy);
    until("nothing is copied", || async { held(&site) == 75 }).await;

    // A token that ends early is refused once and renewed, and the next one is
    // refused for good.
    let newest = || {
        site.fake
            .issued()
            .into_iter()
            .rfind(|t| t.starts_with("pa_"))
    };
    let first = newest().unwrap();
    site.fake.revoke_token(&first);
    shown += &worked(&site, &["accounts"]).await.output;
    assert_ne!(newest().unwrap(), first);
    lead(&site, Side::Sell);
    until("nothing is exited", || async { held(&site) == 0 }).await;
    site.fake.disconnect(USER);
    until("nobody notices the refusal", || async {
        service.log().contains("AccessRemoved")
    })
    .await;
    for args in [&["copies"][..], &["alerts"], &["setups"]] {
        shown += &worked(&site, args).await.output;
    }
    assert_eq!(site.run(&["accounts"]).await.code, Some(1));
    let log = service.log();
    assert_eq!(service.stop().await, Some(0));

    assert!(log.contains("in charge") && shown.contains("copied 75 at 101"));
    let is_dated = |line: &str| line.starts_with("20") && line.contains("Z ");
    assert!(log.lines().all(is_dated), "{log}");
    let mut recorded = String::new();
    for file in fs::read_dir(&folder).unwrap() {
        recorded += &fs::read_to_string(file.unwrap().path()).unwrap();
    }
    assert!(recorded.contains("order_update"));
    let secrets = secrets(&site, cookies);
    assert!(secrets.len() >= 9, "{}", secrets.len());
    for secret in secrets {
        for text in [&log, &shown, &on, &recorded] {
            assert!(!text.contains(&secret), "{secret} is in {text}");
        }
    }
    for text in ["?code=", "Bearer ", "mongodb://"] {
        assert!(!log.contains(text), "{text} is in {log}");
    }
}

async fn restarted(site: &mut Site, service: Running, paper_only: &str) -> Running {
    assert_eq!(service.stop().await, Some(0));
    site.set("TRADINX_PAPER_ONLY", paper_only);
    site.started().await
}

/// Missing, unknown or real: only the exact word `paper` counts. And a setting
/// that is changed while a setup is on counts too.
#[tokio::test]
async fn paper_only_refuses_a_real_follower() {
    let mut site = Site::new("prog_paper").await;
    add_accounts(&site, Some("zerodha"));
    let service = site.started().await;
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
        copies.contains("skipped: it is not a paper account")
    };
    until("the entry is not skipped", is_skipped).await;
    assert_eq!((site.fake.placed(), held(&site)), (placed, 75));
    // Exits always go.
    lead(&site, Side::Sell);
    lead(&site, Side::Sell);
    until("nothing is exited", || async { held(&site) == 0 }).await;
    assert_eq!(service.stop().await, Some(0));
}

/// What is new is shown while it happens.
#[tokio::test]
async fn copies_can_be_followed() {
    let site = Site::new("prog_follow").await;
    add_accounts(&site, Some("paper"));
    let service = site.started().await;
    site.log_in().await;
    worked(&site, &["setup", "apply", &write_setup(&site)]).await;
    let mut watching = site.start_with(&["copies", "--follow"]);
    worked(&site, &["setup", "on", "S1"]).await;
    lead(&site, Side::Buy);
    until("the copy is not shown", || async {
        watching.log().contains("copied 75 at 101")
    })
    .await;
    assert_eq!(service.stop().await, Some(0));
    until("nobody says that the service is gone", || async {
        watching.log().contains("Waiting for it")
    })
    .await;
    assert_eq!(watching.log().matches("Waiting for it").count(), 1);
    assert!(!watching.is_over());
    let done = site.run(&["setup", "off", "S1"]).await;
    assert_eq!(done.code, Some(1));
}
