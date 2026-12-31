//! What a setup file may say, and which field is named when it is wrong.

use std::collections::BTreeSet;

use rust_decimal_macros::dec;
use serde_json::{json, Value};
use tradinx::control::setup_file::{read, FileError};
use tradinx_core::{AccountId, Follower, FollowerState, Product, Segment, Setup, SetupState, Size};

fn account(id: &str) -> AccountId {
    AccountId(id.into())
}

fn file() -> Value {
    json!({
        "id": "first",
        "lead": "L1",
        "followers": [
            { "account": "F1", "multiplier": 0.5 },
            {
                "account": "F2",
                "fixed_lots": 2,
                "segments": ["options"],
                "products": ["mis"],
                "max_lots": 4,
                "daily_loss": 2500.5,
                "max_delay_secs": 5,
                "max_gap_pct": 0.1
            }
        ]
    })
}

/// The file with another value at this place. None takes the field away.
fn with(path: &str, value: Option<Value>) -> String {
    let mut file = file();
    let (outer, name) = path.rsplit_once('/').unwrap();
    let outer = file.pointer_mut(outer).unwrap().as_object_mut().unwrap();
    match value {
        Some(value) => outer.insert(name.into(), value),
        None => outer.remove(name),
    };
    file.to_string()
}

fn refusal(text: &str) -> FileError {
    read("user-a", text, &[]).expect_err(text)
}

#[test]
fn null_means_no_limit() {
    let limits = ["max_lots", "daily_loss", "max_delay_secs", "max_gap_pct"];
    let mut file = file();
    let first = file["followers"][0].as_object_mut().unwrap();
    first.extend(limits.map(|name| (name.to_string(), Value::Null)));
    let setup = read("user-a", &file.to_string(), &[]).unwrap();
    let row = &setup.followers[0];
    assert_eq!((row.max_lots, row.max_delay_secs), (None, None));
    assert_eq!((row.daily_loss, row.max_gap_pct), (None, None));
}

#[test]
fn a_file_says_how_long_orders_are_combined() {
    let of = |value| {
        let setup = read("user-a", &with("/combine_ms", value), &[]);
        setup.unwrap().combine_ms
    };
    assert_eq!(of(Some(json!(500))), Some(500));
    assert_eq!(of(Some(Value::Null)), None);
    assert_eq!(of(None), None);
}

#[test]
fn a_file_becomes_a_setup_that_is_off() {
    let setup = read("user-a", &file().to_string(), &[]).unwrap();

    let first = Follower::new(account("F1"), Size::Multiplier(dec!(0.5)));
    let second = Follower {
        account: account("F2"),
        size: Size::FixedLots(2),
        segments: BTreeSet::from([Segment::Options]),
        products: BTreeSet::from([Product::Mis]),
        max_lots: Some(4),
        daily_loss: Some(dec!(2500.5)),
        max_delay_secs: Some(5),
        max_gap_pct: Some(dec!(0.1)),
        state: FollowerState::On,
    };
    let expected = Setup {
        id: "first".into(),
        user: "user-a".into(),
        lead: account("L1"),
        followers: vec![first, second],
        state: SetupState::Off,
        combine_ms: None,
    };
    assert_eq!(setup, expected);
}

#[test]
fn the_wrong_field_is_named() {
    let cases = [
        ("/id", json!(""), "id"),
        ("/id", json!("two words"), "id"),
        ("/id", json!("x".repeat(41)), "id"),
        ("/id", json!(7), "id"),
        ("/lead", json!(" "), "lead"),
        ("/lead", json!(null), "lead"),
        ("/lead", json!("F2"), "followers[1].account"),
        ("/followers", json!([]), "followers"),
        ("/followers", json!({}), "followers"),
        ("/followers/0/account", json!(""), "followers[0].account"),
        ("/followers/1/account", json!("F1"), "followers[1].account"),
        (
            "/followers/0/multiplier",
            json!(0),
            "followers[0].multiplier",
        ),
        (
            "/followers/0/multiplier",
            json!("a lot"),
            "followers[0].multiplier",
        ),
        ("/followers/0/fixed_lots", json!(1), "followers[0]"),
        (
            "/followers/1/fixed_lots",
            json!(0),
            "followers[1].fixed_lots",
        ),
        (
            "/followers/1/fixed_lots",
            json!(1.5),
            "followers[1].fixed_lots",
        ),
        (
            "/followers/1/fixed_lots",
            json!(-1),
            "followers[1].fixed_lots",
        ),
        ("/followers/1/segments", json!([]), "followers[1].segments"),
        (
            "/followers/1/segments",
            json!(["stocks"]),
            "followers[1].segments[0]",
        ),
        ("/followers/1/products", json!([]), "followers[1].products"),
        (
            "/followers/1/products",
            json!(["mtf"]),
            "followers[1].products",
        ),
        ("/followers/1/max_lots", json!(0), "followers[1].max_lots"),
        (
            "/followers/1/daily_loss",
            json!(0),
            "followers[1].daily_loss",
        ),
        (
            "/followers/1/daily_loss",
            json!(-5),
            "followers[1].daily_loss",
        ),
        (
            "/followers/1/max_delay_secs",
            json!(0),
            "followers[1].max_delay_secs",
        ),
        (
            "/followers/1/max_gap_pct",
            json!(0),
            "followers[1].max_gap_pct",
        ),
        (
            "/followers/1/max_gap_pct",
            json!(10.1),
            "followers[1].max_gap_pct",
        ),
        ("/followers/1/max_lot", json!(3), "followers[1].max_lot"),
        ("/state", json!("On"), "state"),
        ("/combine_ms", json!(99), "combine_ms"),
        ("/combine_ms", json!("soon"), "combine_ms"),
    ];
    for (path, value, field) in cases {
        let error = refusal(&with(path, Some(value.clone())));
        assert_eq!(
            error.field.as_deref(),
            Some(field),
            "{path} {value} {error}"
        );
        assert!(error.to_string().starts_with(field), "{error}");
    }
    for (path, field) in [
        ("/id", "id"),
        ("/lead", "lead"),
        ("/followers", "followers"),
        ("/followers/0/account", "account"),
        ("/followers/0/multiplier", "multiplier"),
    ] {
        let error = refusal(&with(path, None));
        assert!(error.to_string().contains(field), "{path} {error}");
    }
}

#[test]
fn too_many_followers_are_refused() {
    let one = |n: usize| json!({ "account": format!("F{n}"), "multiplier": 1 });
    let many: Vec<_> = (0..21).map(one).collect();
    let error = refusal(&with("/followers", Some(json!(many))));
    assert_eq!(error.field.as_deref(), Some("followers"));
}

/// Each account has one place in all setups of a user.
#[test]
fn an_account_of_another_setup_is_named() {
    let other = |lead: &str, follower: &str| Setup {
        id: "other".into(),
        user: "user-a".into(),
        lead: account(lead),
        followers: vec![Follower::new(account(follower), Size::FixedLots(1))],
        state: SetupState::Off,
        combine_ms: None,
    };
    let cases = [
        (other("L1", "F9"), "lead"),
        (other("L9", "L1"), "lead"),
        (other("F2", "F9"), "followers[1].account"),
        (other("L9", "F1"), "followers[0].account"),
    ];
    for (other, field) in cases {
        let error = read("user-a", &file().to_string(), &[other]).unwrap_err();
        assert_eq!(error.field.as_deref(), Some(field), "{error}");
    }
    // Its own saved copy is no other setup.
    let own = read("user-a", &file().to_string(), &[]).unwrap();
    assert!(read("user-a", &file().to_string(), &[own]).is_ok());
}

/// Which of the two is meant is not guessed.
#[test]
fn a_field_that_is_there_twice_is_refused() {
    let twice = r#"{"id": "a", "id": "b", "lead": "L1", "followers": []}"#;
    assert!(refusal(twice).to_string().contains("id"));
}

#[test]
fn a_text_that_is_no_json_says_where() {
    for text in ["", "{", "first", "{\n\"id\": \"a\",\n}", "[]", "{} {}"] {
        let error = refusal(text).to_string();
        assert!(
            error.contains("line") || error.contains("struct"),
            "{text}: {error}"
        );
    }
}
