use chrono::Utc;
use tradinx_core::{units_by_hand, InstrumentId, Product, Side};

use super::super::super::exits::samples::exit;
use super::claims::{Claim, Units};
use super::compare::is_too_much;
use super::*;
use crate::alerts::Alert;
use crate::samples::held;

fn key() -> PositionKey {
    PositionKey {
        instrument: InstrumentId("I1".into()),
        product: Product::Mis,
    }
}

fn part(kind: AlertKind, units: Option<i64>) -> Alert {
    Alert {
        kind,
        setup_id: Some("S1".into()),
        account: Some(AccountId("F".into())),
        key: Some(key()),
        copy_id: Some("C1".into()),
        text: "Text.".into(),
        units,
        is_sold: false,
        lead_holds: None,
        uncounted: 0,
        cause: None,
        unsaved: Vec::new(),
    }
}

fn saved(part: Alert) -> SavedAlert {
    SavedAlert {
        alert: part.clone(),
        parts: vec![part],
        copy_ids: Vec::new(),
        count: 1,
        first_at: Utc::now(),
        at: Utc::now(),
    }
}

fn units_of(asks: Asks) -> Vec<Units> {
    match asks {
        Asks::Units(claims) => claims.into_iter().map(|claim| claim.units).collect(),
        Asks::AllThatIsOff => vec![Units::All],
    }
}

#[test]
fn each_kind_is_done_or_says_why_not() {
    let asked = |part: Alert| asks(&saved(part), &Says::Gone).map(units_of);
    let of = |kind, units| asked(part(kind, units));
    use AlertKind::*;
    for kind in [StillOpen, DailyLoss, LoginNeeded, FeedLost, CoverMissing] {
        assert_eq!(of(kind, None), Err(DoneError::ClosesItself), "{kind:?}");
    }
    assert_eq!(of(PositionChanged, None), Err(DoneError::AsksForTheLead));
    for kind in [ExitNeeded, LateFillNotExited] {
        assert_eq!(of(kind, Some(75)), Ok(vec![Units::Open(75)]));
    }
    let lost = vec![Units::Lost("C1".into())];
    assert_eq!(of(UnknownResult, Some(75)), Ok(lost));
    // One about an entry.
    assert_eq!(of(UnknownResult, None), Ok(Vec::new()));
    // The book has none of these.
    let others = [LeftBehind, LeftBehindClosed];
    for kind in others {
        assert_eq!(of(kind, Some(75)), Ok(Vec::new()), "{kind:?}");
    }
    let without_units = [
        PositionTurned,
        EntryLeftOut,
        HoldsLess,
        ProtectionLeft,
        CopyingFailed,
        CopyUnreadable,
        ExitedTooMuch,
    ];
    for kind in without_units {
        assert_eq!(of(kind, None), Ok(Vec::new()), "{kind:?}");
    }
}

#[test]
fn an_alert_that_still_goes_on_is_not_done() {
    let asked = |kind, text: &str, unsaved: &[&str]| {
        let part = Alert {
            text: text.into(),
            unsaved: unsaved.iter().map(|id| (id.to_string(), 0)).collect(),
            ..part(kind, None)
        };
        asks(&saved(part), &Says::Gone).map(units_of)
    };
    let (removed, stopped) = (AlertKind::AccessRemoved, AlertKind::CopyingStopped);
    let not_yet = Err(DoneError::ClosesItself);
    assert_eq!(asked(removed, "No login.", &[]), not_yet);
    assert_eq!(asked(stopped, "It fails.", &[]), not_yet);
    let back = "Cirrus accepts the login again, but";
    assert_eq!(asked(removed, back, &["S1"]), not_yet);
    assert_eq!(asked(removed, back, &[]), Ok(vec![Units::All]));
    assert_eq!(asked(stopped, "Copying works again.", &[]), Ok(Vec::new()));
}

#[test]
fn only_units_that_were_said_to_be_closed_can_still_be_there() {
    let asked = |part: Alert| asks(&saved(part), &Says::StillThere).map(units_of);
    let too_much = |uncounted| Alert {
        uncounted,
        ..part(AlertKind::ExitedTooMuch, None)
    };
    let there = Units::Unseen {
        copy_id: "C1".into(),
        units: 75,
        are_gone: false,
    };
    assert_eq!(asked(too_much(75)), Ok(vec![there]));
    assert_eq!(asked(too_much(0)), Ok(Vec::new()));
    for kind in [AlertKind::ExitNeeded, AlertKind::UnknownResult] {
        assert_eq!(asked(part(kind, Some(75))), Err(DoneError::StillOpen));
    }
    let back = Alert {
        text: "Cirrus accepts the login again, but".into(),
        ..part(AlertKind::AccessRemoved, None)
    };
    assert_eq!(asked(back), Err(DoneError::StillOpen));
}

/// 150 are counted, and 75 of them are said to be gone.
#[test]
fn an_account_may_hold_fewer_than_are_counted_but_not_more() {
    let is_too_much = |net| (is_too_much(net, 150, 75), is_too_much(-net, -150, -75));
    for net in [-75, 0, 75] {
        assert_eq!(is_too_much(net), (false, false), "{net}");
    }
    for net in [76, 150, 225] {
        assert_eq!(is_too_much(net), (true, true), "{net}");
    }
}

#[test]
fn everything_that_a_setup_counts_leaves_with_it() {
    let doubt = tradinx_core::InDoubt {
        copy_id: "C1".into(),
        account: AccountId("F".into()),
        key: key(),
        side: Side::Sell,
        units: 25,
        not_due: 0,
        lot: 0,
        is_by_hand: false,
    };
    let book = Book {
        held: vec![held("F", "I1", 100), held("G", "I1", 0)],
        by_hand: vec![held("F", "I1", 50)],
        in_doubt: vec![doubt],
        ..Book::begin("S1", &[], &[])
    };
    let claims = all_of(&book);
    let [claim] = claims.as_slice() else {
        panic!("{claims:?}");
    };
    assert_eq!(exits_of(&book, claim), ["C1"]);

    let after = without(&book, claim).unwrap();

    let account = AccountId("F".into());
    let held = after.held_by(&account, &key()).map_or(0, |row| row.units);
    assert_eq!((held, units_by_hand(&after, &account, &key())), (0, 0));
    assert_eq!(after.in_doubt, []);

    let only_lost = Book {
        in_doubt: book.in_doubt.clone(),
        ..Book::begin("S1", &[], &[])
    };
    assert_eq!(all_of(&only_lost), claims);
}

/// Nobody may take the same units off twice.
#[test]
fn units_that_are_answered_for_are_known() {
    let claim = |are_gone| Claim {
        setup_id: "S1".into(),
        account: AccountId("F".into()),
        key: key(),
        units: Units::Unseen {
            copy_id: "C1".into(),
            units: 75,
            are_gone,
        },
    };
    let book = Book {
        held: vec![held("F", "I1", 100)],
        ..Book::begin("S1", &[], &[])
    };
    let left = |are_gone| {
        let after = without(&book, &claim(are_gone)).unwrap();
        after.held[0].units
    };
    assert_eq!((left(true), left(false)), (25, 100));
    // The exit does not name them again, whatever the user has said.
    let known = [true, false].map(|are_gone| after(&exit(), &claim(are_gone)).known_too_many);
    assert_eq!(known, [exit().known_too_many + 75; 2]);
}
