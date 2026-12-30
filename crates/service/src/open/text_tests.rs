use tradinx_core::{AccountId, InstrumentId};

use super::tests::{account, exit, key, ALL};
use super::words::NOT_AMONG;
use super::*;

/// This service does not see what is exited by hand. Once it exits as many again,
/// units of the user's own are gone. So the user says it here, and first.
#[test]
fn whoever_may_exit_units_is_told_what_to_choose_here() {
    let exit = exit();
    let copying = Place {
        setup_id: "S1",
        account: &exit.follower,
        key: &exit.key,
        is_sold: false,
        is_copying: true,
        is_leaving: false,
    };
    let stopped = Place {
        is_copying: false,
        ..copying
    };
    let by_hand = Left { by_hand: 75, ..ALL };
    let failed = || Cause::Failed("Why.".into());
    let done_first = "then choose \"Done\" instead: nothing here exits them any more after that";
    let rejected = || Cause::Rejected("Why.".into());
    for told in [
        copying.left(failed(), ALL, None),
        copying.left(rejected(), ALL, None),
        copying.left(rejected(), by_hand, None),
        stopped.left(rejected(), ALL, None),
        copying.left(Cause::NoExit, ALL, None),
        copying.left(failed(), by_hand, None),
        copying.left(Cause::NoExit, by_hand, None),
        stopped.left(failed(), ALL, None),
        stopped.left(Cause::Stopped, ALL, None),
        stopped.left(Cause::Late(75), ALL, None),
    ] {
        let text = told.text;
        assert!(text.contains("hoose \"Exit now\" to exit them."), "{text}");
        assert!(text.contains(done_first), "{text}");
        assert!(text.contains(NOT_AMONG), "{text}");
    }
    // It may have sold them already, so another exit cannot be sent.
    for place in [copying, stopped] {
        let text = place.in_doubt("C1", 75).text;
        assert!(text.contains("hoose \"Done\""), "{text}");
        assert!(text.contains("cancel every open order for them"), "{text}");
        assert!(!text.contains("\"Exit now\" to exit them"), "{text}");
        assert!(text.contains(NOT_AMONG), "{text}");
    }
    // Neither button knows these.
    let behind = [
        stopped.behind(None, Some(75), 0),
        stopped.behind(Some("C1"), None, 0),
        stopped.behind_in_doubt("C1", 75),
    ];
    for told in behind {
        let text = told.text;
        assert!(
            text.contains("yourself already, only choose \"Done\""),
            "{text}"
        );
        assert!(text.contains("exit only the others"), "{text}");
        assert!(!text.contains("Exit now"), "{text}");
    }
}

/// "By itself" is only true for what the rules exit while the follower copies.
#[test]
fn nothing_is_said_to_happen_by_itself_that_does_not() {
    let (account, key) = (account(), key());
    let stopped = place("S1", &account, &key, false);
    let copying = Place {
        is_copying: true,
        ..stopped
    };
    let by_hand = |by_hand| Left { by_hand, ..ALL };
    let failed = || Cause::Failed("Why.".into());
    let does = |alert: Alert| {
        let text = alert.text.replace("nothing exits them by itself", "");
        let text = text.replace("not tried again by itself", "");
        assert!(!text.contains("by themselves"), "{text}");
        text.contains("by itself")
    };
    assert!(does(copying.left(failed(), ALL, None)));
    let rejected = || Cause::Rejected("Why.".into());
    let text = copying.left(rejected(), ALL, None).text;
    assert!(text.contains("One more try follows by itself within seconds. Do nothing by hand before it has ended."), "{text}");
    assert!(!does(copying.left(rejected(), by_hand(75), None)));
    // Only "Exit all" tries one again that the user has asked for.
    let leaving = Place {
        is_leaving: true,
        ..copying
    };
    assert!(does(leaving.left(rejected(), by_hand(75), None)));
    assert!(!does(leaving.left(failed(), by_hand(75), None)));
    assert!(!does(stopped.left(rejected(), ALL, None)));
    assert!(does(copying.left(Cause::HeldBack, ALL, None)));
    assert!(does(copying.in_doubt("C1", 75)));
    assert!(!does(copying.left(failed(), by_hand(75), None)));
    assert!(!does(copying.left(Cause::NoExit, by_hand(75), None)));
    assert!(!does(copying.left(Cause::HeldBack, by_hand(75), None)));
    for alert in [
        stopped.left(failed(), ALL, None),
        stopped.left(Cause::Stopped, ALL, None),
        stopped.in_doubt("C1", 75),
    ] {
        assert!(!does(alert));
    }
    let some = copying.left(Cause::HeldBack, by_hand(25), None).text;
    assert!(some.contains("do not exit them as well"), "{some}");
    assert!(
        some.ends_with("25 of them go only with \"Exit now\"."),
        "{some}"
    );
}

/// The user may hold units of their own, and then the app shows a long position.
#[test]
fn whoever_is_told_of_sold_units_is_told_to_buy_them_back() {
    let (account, key) = (account(), key());
    let sold = place("S1", &account, &key, true);
    let copying = Place {
        is_copying: true,
        ..sold
    };
    let failed = || Cause::Failed("Why.".into());
    let all = [
        sold.left(failed(), ALL, None),
        sold.left(Cause::Stopped, ALL, None),
        sold.left(Cause::Late(75), ALL, None),
        sold.in_doubt("C1", 75),
        copying.in_doubt("C1", 75),
        sold.behind(None, Some(75), 0),
        sold.behind_in_doubt("C1", 75),
        copying.left(failed(), ALL, None),
        copying.left(Cause::NoExit, ALL, None),
        copying.left(Cause::HeldBack, ALL, None),
    ];
    for told in all {
        let text = told.text;
        let named = format!("75 units of I1 in account F{SOLD}");
        assert!(text.contains(&named), "{text}");
        assert!(text.contains("buy them back"), "{text}");
        for word in ["exit them", "exits them", "exited them", "are exited"] {
            assert!(!text.contains(word), "{text}");
        }
    }
}

/// A user who has exited the 75 of one alert must not take those of the next for
/// them. So each says how many they are together.
#[test]
fn units_of_a_position_are_counted_over_all_alerts() {
    let (account, key, other) = (account(), key(), AccountId("G".into()));
    let other_key = PositionKey {
        instrument: InstrumentId("I2".into()),
        ..key.clone()
    };
    let place = place("S1", &account, &key, false);
    let of = |place: Place<'_>| place.left(Cause::Stopped, ALL, None);
    let left = of(place);
    let not_among_them = [
        of(Place {
            account: &other,
            ..place
        }),
        of(Place {
            key: &other_key,
            ..place
        }),
        of(Place {
            is_sold: true,
            ..place
        }),
        place.closed_late(&exit(), 75, Sale::Earlier),
        place.in_doubt("C3", 0),
        place.left(Cause::HeldBack, ALL, None),
    ];
    let one = |alert: &Alert| [alert.clone()];
    let with = |more: &[Alert]| [&not_among_them[..], &one(&left), more].concat();
    assert_eq!(in_all(&one(&left), &with(&[])), None);
    for alert in &not_among_them[3..] {
        let two = with(&one(&place.in_doubt("C1", 75)));
        assert_eq!(in_all(&one(alert), &two), None, "{}", alert.text);
    }

    // Another setup copies to the same account.
    let elsewhere = of(Place {
        setup_id: "S2",
        ..place
    });
    let lost = place.in_doubt("C1", 75);
    let open = with(&[lost.clone(), elsewhere.clone()]);
    let expected = "This alert and the others that are open for this position name 225 units in \
                    all. Count what you have exited already against all of them, and exit only the \
                    rest, for each alert as it says.";
    for own in [&one(&left)[..], &one(&lost), &[left.clone(), elsewhere]] {
        assert_eq!(in_all(own, &open).as_deref(), Some(expected));
    }
    let behind = place.behind(Some("C2"), None, 0);
    let unknown = in_all(&one(&left), &with(&one(&behind))).unwrap();
    assert!(unknown.contains("name different units."), "{unknown}");
    // Two texts of one alert never call each other another one.
    let both = [
        place.behind(None, Some(75), 0),
        place.behind_in_doubt("C1", 75),
    ];
    let told = in_all(&both, &both).unwrap();
    assert!(
        told.starts_with("This alert names 150 units in all."),
        "{told}"
    );
}

#[test]
fn sold_units_are_counted_on_their_own() {
    let (account, key) = (account(), key());
    let sold = place("S1", &account, &key, true);
    let both = [
        sold.left(Cause::Stopped, ALL, None),
        sold.in_doubt("C1", 75),
    ];
    let told = in_all(&both[..1], &both).unwrap();
    assert!(told.contains("name 150 sold units in all."), "{told}");
    assert!(told.contains("buy back only the rest"), "{told}");
}

/// Rows of the version before still have its sentence.
#[test]
fn an_old_sentence_about_other_alerts_is_left_out() {
    let old = "These units come in addition to the 75 that another alert names. 75 units.";
    assert_eq!([bare(old), bare("75 units.")], ["75 units."; 2]);
}
