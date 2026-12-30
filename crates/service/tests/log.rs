//! The log of the program, also when a library or a panic says too much.

use std::collections::BTreeMap;
use std::process::Command;

use std::sync::{Arc, Mutex};

use tradinx::config::Config;
use tradinx_cirrus::CirrusError;

const PASSWORD: &str = "made-up-password";
const SECRET: &str = "made-up-client-secret";

fn config() -> Config {
    config_at("http://localhost:8080/")
}

fn config_at(public_url: &str) -> Config {
    let settings = BTreeMap::from([
        (
            "TRADINX_MONGODB_URI",
            format!("mongodb://anna:{PASSWORD}@db/"),
        ),
        ("TRADINX_CIRRUS_CLIENT_ID", "client-1".into()),
        ("TRADINX_CIRRUS_CLIENT_SECRET", SECRET.into()),
        ("TRADINX_PUBLIC_URL", public_url.into()),
        ("TRADINX_CLIENT_IP_HEADER", "x-real-ip".into()),
        ("TRADINX_SITE_URL", "http://localhost:8080/".into()),
        ("TRADINX_TOKEN_KEY", "07".repeat(32)),
    ]);
    Config::from_lookup(|name| settings.get(name).cloned()).unwrap()
}

/// Runs only in the program that the other test starts.
#[test]
#[ignore = "it is the program that the other test looks at"]
fn says_too_much() {
    tradinx::logs::start(&config());
    tracing::info!(target: "tradinx", "the first line");
    let error = format!("no answer from https://anna:{PASSWORD}@x.example/a?code=oc_1\nand more");
    tracing::error!(target: "tradinx", error, "a library said this");
    tracing::warn!(target: "tradinx",
        "password {PASSWORD}, secret {SECRET}, key {}",
        "07".repeat(32)
    );
    tracing::warn!(target: "tradinx", "Authorization: Bearer pa_abc");
    tracing::error!(target: "hyper", "of a library");
    tracing::debug!(target: "tradinx", "a detail");
    let broken = std::thread::spawn(|| panic!("the message with pr_abc"));
    assert!(broken.join().is_err());
    tracing::info!(target: "tradinx", "the last line");
}

#[test]
fn a_library_or_a_panic_does_not_bring_a_secret_into_the_log() {
    let mut own = Command::new(std::env::current_exe().unwrap());
    own.args(["says_too_much", "--exact", "--ignored", "--nocapture"]);
    let done = own.output().unwrap();
    let output = String::from_utf8([done.stdout, done.stderr].concat()).unwrap();
    assert!(done.status.success(), "{output}");
    let lines: Vec<&str> = output.lines().filter(|line| line.contains("Z ")).collect();
    let has = |text: &str| lines.iter().any(|line| line.contains(text));
    assert_eq!(lines.len(), 6, "{output}");
    assert!(has("the first line") && has("the last line"));
    assert!(has("https://***@x.example/a?*** more"), "{output}");
    assert!(has("password ***, secret ***, key ***"), "{output}");
    assert!(has("Bearer ***"));
    let place = "the program broke off here place=\"crates/service/tests/log.rs:";
    assert!(has(place), "{output}");
    for secret in [
        PASSWORD,
        SECRET,
        "pa_abc",
        "pr_abc",
        "oc_1",
        "the message",
        "a detail",
    ] {
        assert!(!output.contains(secret), "{secret} is in {output}");
    }
}

/// What the log of a service at this address says about one user.
fn about_a_user(public_url: &str) -> String {
    let log = Arc::<Mutex<Vec<u8>>>::default();
    let lines = log.clone();
    let written = tradinx::logs::written_by(&config_at(public_url), move |line| {
        lines.lock().unwrap().extend_from_slice(line);
    });
    let message = "AB1234567 is not logged in".to_string();
    let refused = CirrusError::Refused {
        status: 409,
        code: "broker_login_required".into(),
        message: message.clone(),
        reason: None,
        retry_after_ms: None,
    };
    let unknown = "the broker may or may not have cancelled all of it: AB1234567";
    let unknown = CirrusError::NoAnswer(unknown.into());
    tracing::subscriber::with_default(written, || {
        let (user, account) = ("anna@x.example", "AB1234567");
        tracing::warn!(target: "tradinx", user, account, text = message, setup = "S1", "one");
        tracing::warn!(target: "tradinx", %user, account = %account, error = %refused, "two");
        tracing::warn!(target: "tradinx", user, error = %unknown, attempt = 3, "three");
        let (copy, none) = ("AB1234567:20270105-7:75:CD7654321:exit", None::<&str>);
        for _ in 0..2 {
            tracing::warn!(target: "tradinx", copy = Some(copy), "four");
        }
        tracing::warn!(target: "tradinx", copy = none, fill = copy, alert = copy, id = copy, "five");
    });
    let log = log.lock().unwrap().clone();
    String::from_utf8(log).unwrap()
}

/// The guide tells the owner of an own copy to look there.
#[test]
fn an_own_copy_names_users_and_accounts_and_says_everything() {
    let log = about_a_user("http://localhost:8080/");
    for text in [
        "one user=\"anna@x.example\" account=\"AB1234567\" text=\"AB1234567 is not logged in\" \
         setup=\"S1\"\n",
        "error=refused (409 broker_login_required): AB1234567 is not logged in\n",
        "all of it: AB1234567 attempt=3\n",
        "four copy=\"AB1234567:20270105-7:75:CD7654321:exit\"\n",
    ] {
        assert!(log.contains(text), "{text} is not in {log}");
    }
}

#[test]
fn a_service_for_others_names_nobody() {
    let log = about_a_user("https://copies.example/");
    assert!(!log.contains("anna") && !log.contains("AB123"), "{log}");
    assert!(!log.contains("CD765"), "{log}");
    assert!(!log.contains("not logged in"), "{log}");
    for text in [
        " account=..4567 text=*** setup=\"S1\"\n",
        " account=..4567 error=refused (409 broker_login_required)\n",
        "cancelled all of it attempt=3\n",
    ] {
        assert!(log.contains(text), "{text} is not in {log}");
    }
    let names = log
        .split_whitespace()
        .filter(|word| word.starts_with("user="));
    let names: std::collections::BTreeSet<_> = names.collect();
    assert_eq!(names.len(), 1, "one user has one name: {log}");
    let copies: Vec<_> = log
        .lines()
        .filter_map(|line| line.split_once("four "))
        .collect();
    assert_eq!(copies.len(), 2);
    assert_eq!(copies[0].1, copies[1].1, "one copy has one name");
}
