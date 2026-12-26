use tradinx::crypto::{CryptoError, Sealer};

const TOKEN: &str = "token-1234567890";

fn sealer() -> Sealer {
    Sealer::new(&[7; 32])
}

#[test]
fn a_sealed_token_opens_for_its_owner() {
    let sealed = sealer().seal(TOKEN, "user-1");

    assert!(sealed.starts_with("v1."));
    assert!(!sealed.contains(TOKEN));
    assert_eq!(sealer().open(&sealed, "user-1").unwrap().expose(), TOKEN);
}

#[test]
fn sealed_tokens_do_not_open_for_another_user() {
    let sealed = sealer().seal(TOKEN, "user-1");

    let opened = sealer().open(&sealed, "user-2");

    assert_eq!(opened.unwrap_err(), CryptoError);
}

#[test]
fn another_key_does_not_open_a_token() {
    let sealed = sealer().seal(TOKEN, "user-1");

    assert!(Sealer::new(&[8; 32]).open(&sealed, "user-1").is_err());
}

#[test]
fn the_same_token_is_sealed_differently_each_time() {
    assert_ne!(
        sealer().seal(TOKEN, "user-1"),
        sealer().seal(TOKEN, "user-1")
    );
}

#[test]
fn changed_or_foreign_text_does_not_open() {
    let sealed = sealer().seal(TOKEN, "user-1");
    let last = if sealed.ends_with('A') { "Q" } else { "A" };
    let changed = [&sealed[..sealed.len() - 1], last].concat();
    let cases = [
        changed.as_str(),
        &sealed[..sealed.len() - 4],
        &sealed[3..],
        "",
        "v1.",
        "v1.AAAA",
        "v1.not base64!",
    ];

    for text in cases {
        assert!(sealer().open(text, "user-1").is_err(), "{text}");
    }
}

#[test]
fn a_key_is_read_from_64_hex_characters() {
    let sealed = sealer().seal(TOKEN, "user-1");
    let same = Sealer::from_hex(&"07".repeat(32)).unwrap();

    assert_eq!(same.open(&sealed, "user-1").unwrap().expose(), TOKEN);
    for bad in [
        "",
        "07",
        &"07".repeat(33),
        &"0g".repeat(32),
        &"+7".repeat(32),
    ] {
        assert!(Sealer::from_hex(bad).is_err(), "{bad}");
    }
}
