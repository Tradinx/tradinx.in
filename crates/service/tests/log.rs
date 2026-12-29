//! The log of the program, also when a library or a panic says too much.

use std::collections::BTreeMap;
use std::process::Command;

use tradinx::config::Config;

const PASSWORD: &str = "made-up-password";
const SECRET: &str = "made-up-client-secret";

fn config() -> Config {
    let settings = BTreeMap::from([
        (
            "TRADINX_MONGODB_URI",
            format!("mongodb://anna:{PASSWORD}@db/"),
        ),
        ("TRADINX_CIRRUS_CLIENT_ID", "client-1".into()),
        ("TRADINX_CIRRUS_CLIENT_SECRET", SECRET.into()),
        ("TRADINX_PUBLIC_URL", "http://localhost:8080/".into()),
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
