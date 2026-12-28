use rust_decimal::Decimal;
use tradinx_core::{
    AccountId, Book, Copy, CopyKind, CopyState, Exiting, Follower, Held, InDoubt, InstrumentId,
    PositionKey, Product, SetupState, Share, Side, Size,
};

use super::*;
use crate::alerts::AlertKind::{ExitNeeded, ExitedTooMuch, LateFillNotExited, LeftBehind};

fn account() -> AccountId {
    AccountId("F".into())
}

fn key() -> PositionKey {
    PositionKey {
        instrument: InstrumentId("I1".into()),
        product: Product::Mis,
    }
}

/// F holds these units, and the lead has none.
fn owes(units: i64) -> Book {
    let held = Held {
        account: account(),
        key: key(),
        units,
        lot_size: 75,
        average_price: Decimal::ONE_HUNDRED,
        multiplier: Decimal::ONE,
        day_base_price: Decimal::ZERO,
        realised_today: Decimal::ZERO,
        day: Default::default(),
        carried: None,
        shares: vec![],
        missed: vec![],
        lot_due: 0,
        fills: 1,
    };
    Book {
        held: vec![held],
        ..Book::begin("S1", &[], &[])
    }
}

/// A setup in which F copies.
fn copying() -> Setup {
    let size = Size::Multiplier(Decimal::ONE);
    Setup {
        id: "S1".into(),
        user: "U1".into(),
        lead: AccountId("L".into()),
        state: SetupState::On,
        followers: vec![Follower::with_starting_limits(account(), size)],
    }
}

/// An exit of 150 units that nobody knows the end of.
pub(super) fn exit() -> Copy {
    Copy {
        id: "C1".into(),
        setup_id: "S1".into(),
        fill_id: "f2".into(),
        lead_order_id: "o2".into(),
        follower: account(),
        key: key(),
        kind: CopyKind::Exit {
            share: Share {
                parts: vec![],
                is_flat: true,
            },
        },
        side: Side::Sell,
        units: 150,
        lot_size: 75,
        state: CopyState::Unknown,
        reason: None,
        message: None,
        client_tag: None,
        order_ids: vec![],
        refused: vec![],
        tries: vec![],
        filled_units: 0,
        average_price: None,
        attempt: 0,
        created_at: Default::default(),
        sent_at: None,
        is_written_off: false,
        still_open: Vec::new(),
        found_gone: 0,
        closed_late: 0,
        never_placed: 0,
        closed_too_many: 0,
        maybe_too_many: 0,
        is_left_behind: false,
    }
}

fn summary(alerts: &[Alert]) -> Vec<(AlertKind, Option<&str>, Option<i64>)> {
    let each = alerts.iter();
    each.map(|one| (one.kind, one.copy_id.as_deref(), one.units))
        .collect()
}

/// The open alerts after a change of them.
fn after(open: &[Alert], changed: &[Alert]) -> Vec<Alert> {
    let is_kept = |old: &&Alert| !changed.iter().any(|new| is_about_the_same(new, old));
    let new = changed.iter().filter(|one| !one.is_over());
    open.iter().filter(is_kept).chain(new).cloned().collect()
}

#[test]
fn an_alert_follows_the_book_until_nothing_is_open() {
    let mut open = Vec::new();
    for (units, wanted) in [(75, Some(75)), (150, Some(150)), (150, None), (0, Some(0))] {
        let changed = of_the_book(&owes(units), None, &open, None);
        let units: Vec<_> = changed.iter().map(|one| one.units).collect();
        assert_eq!(units, wanted.map(Some).into_iter().collect::<Vec<_>>());
        open = after(&open, &changed);
    }
    assert_eq!(open, []);
}

/// The two kinds that name what nothing closes take each other's place.
#[test]
fn units_are_named_by_one_alert_only() {
    let first = of_the_book(&owes(75), None, &[], None);
    assert_eq!(summary(&first), [(ExitNeeded, None, Some(75))]);
    let (copy, cause) = (exit(), Cause::Late(75));
    let news = News {
        copy: &copy,
        cause: &cause,
    };
    let open = after(&first, &of_the_book(&owes(150), None, &first, Some(news)));
    assert_eq!(summary(&open), [(LateFillNotExited, Some("C1"), Some(150))]);
    let elsewhere = Copy {
        follower: AccountId("G".into()),
        ..copy.clone()
    };
    let news = News {
        copy: &elsewhere,
        ..news
    };
    let changed = of_the_book(&owes(75), None, &[], Some(news));
    assert_eq!(summary(&changed), [(ExitNeeded, None, Some(75))]);
}

#[test]
fn a_position_that_left_the_book_ends_its_alerts() {
    let open = of_the_book(&owes(75), None, &[], None);
    let empty = Book::begin("S1", &[], &[]);
    let changed = of_the_book(&empty, None, &open, None);
    assert_eq!(after(&open, &changed), []);
}

/// The same with `units` more that go only when the user asks for it.
fn with_aside(book: Book, units: i64) -> Book {
    Book {
        by_hand: owes(units).held,
        ..book
    }
}

#[test]
fn units_that_go_only_by_hand_are_named_and_told_apart() {
    let texts = |book: &Book, setup: Option<&Setup>, news: Option<News<'_>>| {
        let told = of_the_book(book, setup, &[], news);
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(told[0].kind, ExitNeeded);
        (told[0].units.unwrap(), told[0].text.clone())
    };
    let empty = Book::begin("S1", &[], &[]);
    let copying = copying();
    // The lead has nothing to exit any more, so there is nothing to wait for.
    let (units, text) = texts(&with_aside(empty.clone(), 75), Some(&copying), None);
    assert_eq!(units, 75);
    assert!(text.contains("Exit now"), "{text}");
    assert!(!text.contains("wait"), "{text}");

    let (units, text) = texts(&with_aside(owes(75), 150), Some(&copying), None);
    assert_eq!(units, 225);
    assert!(text.contains("wait"), "{text}");
    assert!(
        text.contains("150 of them go only with \"Exit now\""),
        "{text}"
    );

    let (copy, cause) = (exit(), Cause::Failed("Market closed.".into()));
    let news = News {
        copy: &copy,
        cause: &cause,
    };
    let (_, text) = texts(&with_aside(empty.clone(), 75), Some(&copying), Some(news));
    assert!(text.contains("Market closed."), "{text}");
    assert!(
        text.contains("Exit now") && !text.contains("wait"),
        "{text}"
    );

    let (units, _) = texts(&with_aside(empty, 75), None, None);
    assert_eq!(units, 75);
}

/// A late fill can be among them.
#[test]
fn late_units_can_go_only_by_hand_too() {
    let (copy, cause) = (exit(), Cause::Late(75));
    let news = News {
        copy: &copy,
        cause: &cause,
    };
    let book = Book {
        lead_net: vec![(key(), 150)],
        ..with_aside(Book::begin("S1", &[], &[]), 150)
    };
    let told = of_the_book(&book, None, &[], Some(news));
    assert_eq!(summary(&told), [(LateFillNotExited, Some("C1"), Some(150))]);
}

#[test]
fn units_that_go_only_by_hand_are_copied_units() {
    let empty = Book::begin("S1", &[], &[]);
    assert!(!holds_copied(&empty));
    assert!(!holds_copied(&with_aside(empty.clone(), 0)));
    assert!(holds_copied(&with_aside(empty, 75)));
}

#[test]
fn a_new_book_leaves_an_alert_for_those_that_go_only_by_hand() {
    for (book, units) in [(owes(75), 225), (Book::begin("S1", &[], &[]), 150)] {
        let changed = of_the_book_before(&with_aside(book, 150), &[]);
        assert_eq!(summary(&changed), [(LeftBehind, None, Some(units))]);
    }
}

/// 75 of 225 are in doubt and an exit was on its way for 75.
#[test]
fn a_new_book_leaves_one_alert_for_each_unit_that_was_open() {
    let lost = InDoubt {
        copy_id: "C1".into(),
        account: account(),
        key: key(),
        side: Side::Sell,
        units: 75,
        not_due: 0,
        lot: 0,
        is_by_hand: false,
    };
    let running = Exiting {
        copy_id: "C2".into(),
        account: account(),
        key: key(),
        side: Side::Sell,
        is_flat: true,
        to_take: None,
        units: 75,
        lot: 0,
        is_by_hand: false,
    };
    let before = Book {
        in_doubt: vec![lost],
        exiting: vec![running],
        ..owes(225)
    };
    let told = of_the_book(&before, None, &[], None);
    let wanted = [
        (LeftBehind, None, Some(75)),
        (LeftBehind, Some("C1"), Some(75)),
    ];
    // Whether the user knew of them or not.
    for open in [vec![], told] {
        let open = after(&open, &of_the_book_before(&before, &open));
        assert_eq!(summary(&open), wanted);
        // Twice in a row: the second book owes 75 more.
        let open = after(&open, &of_the_book_before(&owes(75), &open));
        let wanted = [
            (LeftBehind, Some("C1"), Some(75)),
            (LeftBehind, None, Some(150)),
        ];
        assert_eq!(summary(&open), wanted);
    }
}

fn settled(before: &Copy, filled_units: i64) -> Copy {
    Copy {
        state: match filled_units {
            0 => CopyState::Rejected,
            150 => CopyState::Copied,
            _ => CopyState::PartlyCopied,
        },
        filled_units,
        is_left_behind: true,
        ..before.clone()
    }
}

#[test]
fn an_exit_of_an_earlier_book_names_its_own_units() {
    let sent = Copy {
        state: CopyState::Sent,
        ..exit()
    };
    let raised = |before: &Copy, after: &Copy| of_an_earlier_exit(before, after, &[]);
    let lost = raised(&sent, &exit());
    assert_eq!(summary(&lost), [(LeftBehind, Some("C1"), Some(150))]);
    let failed = raised(&sent, &settled(&sent, 75));
    assert_eq!(summary(&failed), [(LeftBehind, Some("C1"), Some(75))]);
    assert_eq!(raised(&sent, &settled(&sent, 150)), []);
    let gone = Copy {
        is_written_off: true,
        is_left_behind: false,
        ..settled(&sent, 0)
    };
    assert_eq!(raised(&sent, &gone), []);
    let unplanned = Copy {
        units: 0,
        ..sent.clone()
    };
    let dropped = raised(&unplanned, &settled(&unplanned, 0));
    assert_eq!(summary(&dropped), [(LeftBehind, Some("C1"), None)]);
}

/// Only 75 of the 150 were still open when the setup was turned on again.
#[test]
fn the_alert_of_a_lost_exit_goes_down_with_its_fills() {
    let place = place("S1", &account(), &key()).behind_in_doubt("C1", 75);
    let open = [place];
    let changed = |filled| of_an_earlier_exit(&exit(), &settled(&exit(), filled), &open);
    assert_eq!(summary(&changed(0)), [(LeftBehind, Some("C1"), Some(75))]);
    assert_eq!(summary(&changed(75)), [(LeftBehind, Some("C1"), Some(0))]);
}

/// The user has seen to it, or the account was seen without them.
#[test]
fn a_solved_alert_comes_back_only_for_more_units() {
    assert_eq!(of_an_earlier_exit(&exit(), &settled(&exit(), 0), &[]), []);
}

/// The account was seen without them.
#[test]
fn units_that_are_written_off_are_not_left_behind() {
    let before = Copy {
        state: CopyState::Sent,
        ..exit()
    };
    let told = |is_written_off| {
        let after = Copy {
            is_left_behind: true,
            is_written_off,
            ..settled(&before, 0)
        };
        of_an_earlier_exit(&before, &after, &[])
    };
    assert_eq!(summary(&told(false)), [(LeftBehind, Some("C1"), Some(150))]);
    assert_eq!(told(true), []);
}

/// Exits had ended in the earlier book, which left 75 units open.
#[test]
fn a_late_order_takes_what_the_earlier_book_had_left() {
    let settled = Copy {
        state: CopyState::Rejected,
        never_placed: 150,
        filled_units: 150,
        ..exit()
    };
    let open = of_the_book_before(&owes(75), &[]);
    let of = |units, unclear| {
        let settled = Copy {
            closed_too_many: units,
            maybe_too_many: unclear,
            ..settled.clone()
        };
        of_units_beyond(&settled, (units, unclear), &open)
    };
    let changed = |units| of(units, 0);
    assert_eq!(summary(&changed(50)), [(LeftBehind, None, Some(25))]);
    assert_eq!(summary(&changed(75)), [(LeftBehind, None, Some(0))]);
    let wanted = [
        (LeftBehind, None, Some(0)),
        (ExitedTooMuch, Some("C1"), None),
    ];
    assert_eq!(summary(&changed(150)), wanted);
    // Of 25 more nobody knows whether they were gone before.
    let maybe = " 25 units of I1 in account F may have been sold";
    let text = &of(150, 25)[1].text;
    assert!(text.contains(maybe), "{text}");
}

/// The alert of the earlier book had named 75 of the 150.
#[test]
fn only_units_that_no_alert_had_named_were_closed_too_much() {
    let open = of_the_book_before(&owes(75), &[]);
    let exit = Copy {
        closed_too_many: 150,
        maybe_too_many: 25,
        ..exit()
    };
    let text = &of_units_beyond(&exit, (150, 25), &open)[1].text;
    assert!(
        text.contains(" 75 units of I1 in account F were closed"),
        "{text}"
    );
    assert!(
        text.contains(" 25 units of I1 in account F may have"),
        "{text}"
    );
    assert!(text.contains("The setup does not count them"), "{text}");
}

/// The exit of a short position buys.
#[test]
fn an_exit_that_buys_is_told_as_one() {
    let told = |units, unclear| {
        let exit = Copy {
            side: Side::Buy,
            closed_too_many: units,
            maybe_too_many: unclear,
            ..exit()
        };
        let mut alerts = of_units_beyond(&exit, (units, unclear), &[]);
        alerts.remove(0).text
    };
    let maybe = told(0, 75);
    let bought = " 75 units of I1 in account F may have been bought by it that were sold later";
    assert!(maybe.contains(bought), "{maybe}");
    let beyond = told(75, 0);
    assert!(
        beyond.contains("the next exit can buy as many again"),
        "{beyond}"
    );
    for text in [maybe, beyond] {
        assert!(!text.contains("sell"), "{text}");
    }
}

/// The alert of an exit that left 150 units goes down when an order of another
/// one has closed some of them.
#[test]
fn an_alert_goes_down_with_what_others_have_closed() {
    let left = settled(&exit(), 0);
    let open = [place("S1", &account(), &key()).behind(Some("C1"), Some(150))];
    let closed = |closed_late| Copy {
        closed_late,
        ..left.clone()
    };
    let changed = |units| of_an_earlier_exit(&left, &closed(units), &open);
    assert_eq!(summary(&changed(50)), [(LeftBehind, Some("C1"), Some(100))]);
    assert_eq!(summary(&changed(150)), [(LeftBehind, Some("C1"), Some(0))]);
    // It is still on its way, and has nothing left to close when it ends.
    let sent = Copy {
        state: CopyState::Sent,
        is_left_behind: false,
        ..closed(150)
    };
    assert_eq!(of_an_earlier_exit(&sent, &closed(150), &[]), []);
}

/// Two setups can copy into the same account.
#[test]
fn the_alerts_of_another_position_stay() {
    let open = of_the_book(&owes(75), None, &[], None);
    let other = Alert {
        key: Some(PositionKey {
            instrument: InstrumentId("I2".into()),
            product: Product::Mis,
        }),
        ..open[0].clone()
    };
    assert!(!is_about_the_same(&open[0], &other));
    let theirs = Alert {
        setup_id: Some("S2".into()),
        ..open[0].clone()
    };
    assert!(!is_about_the_same(&open[0], &theirs));
}
