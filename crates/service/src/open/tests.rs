use rust_decimal::Decimal;
use tradinx_core::{
    AccountId, Book, Copy, CopyKind, CopyState, Exiting, Follower, Held, InDoubt, InstrumentId,
    PositionKey, Product, SetupState, Share, Side, Size,
};

use super::*;
use crate::alerts::AlertKind::{
    ExitNeeded, ExitedTooMuch, LateFillNotExited, LeftBehind, LeftBehindClosed,
};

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
        asked_while: None,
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

/// The lead still holds 75 of the 150. An order that shows up can have closed
/// the 75 that were to be exited, and not those.
#[test]
fn units_that_the_lead_still_held_are_named_and_not_taken_by_a_late_order() {
    let with_lead = |units: i64| {
        let book = owes(150);
        let held = Held {
            shares: vec![("o1".into(), Decimal::from(units))],
            ..book.held[0].clone()
        };
        Book {
            held: vec![held],
            lead_net: vec![(key(), units)],
            ..book
        }
    };
    let (half, all_held) = (with_lead(75), with_lead(150));
    let still = |alerts: &[Alert]| -> Vec<_> {
        let rows = alerts.iter().filter(|alert| alert.kind == LeftBehind);
        rows.map(|alert| (alert.units, alert.cause.clone()))
            .collect()
    };
    let held = |units| Some(Cause::StillHeld(units));
    let of_all = of_the_book_before(&all_held, &[]);
    assert_eq!(still(&of_all), [(Some(150), held(150))]);
    let open = of_the_book_before(&half, &[]);
    assert_eq!(still(&open), [(Some(150), held(75))]);
    // Those that go only by hand are named with them.
    let aside = of_the_book_before(&with_aside(half.clone(), 60), &[]);
    assert_eq!(still(&aside), [(Some(210), held(75))]);
    // The next book is replaced too.
    let twice = of_the_book_before(&half, &open);
    assert_eq!(still(&twice), [(Some(300), held(150))]);

    let beyond = |units, open: &[Alert]| {
        let exit = Copy {
            closed_too_many: units,
            ..exit()
        };
        of_units_beyond(&exit, (units, 0), true, open)
    };
    let kinds = |alerts: &[Alert]| alerts.iter().map(|alert| alert.kind).collect::<Vec<_>>();
    let part = beyond(50, &open);
    assert_eq!(
        (kinds(&part), still(&part)),
        (
            vec![LeftBehind, LeftBehindClosed],
            vec![(Some(100), held(75))]
        )
    );
    let more = beyond(100, &open);
    assert_eq!(kinds(&more), [LeftBehind, LeftBehindClosed, ExitedTooMuch]);
    assert_eq!(still(&more), [(Some(75), held(75))]);
    assert!(more[1].text.contains(" 75 units of I1"), "{}", more[1].text);
    assert!(more[2].text.contains(" 25 units of I1"), "{}", more[2].text);
    let text = &more[0].text;
    assert!(text.contains("The lead still held 75 of them"), "{text}");
    assert_eq!(kinds(&beyond(75, &of_all)), [ExitedTooMuch]);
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
    let place = place("S1", &account(), &key(), false).behind_in_doubt("C1", 75);
    let open = [place];
    let changed = |filled| of_an_earlier_exit(&exit(), &settled(&exit(), filled), &open);
    assert_eq!(summary(&changed(0)), [(LeftBehind, Some("C1"), Some(75))]);
    let wanted = [
        (LeftBehind, Some("C1"), Some(0)),
        (LeftBehindClosed, Some("C1"), Some(75)),
    ];
    assert_eq!(summary(&changed(75)), wanted);
}

/// An order of 100 units shows up. The lead held 25 of them, which another alert
/// tells.
#[test]
fn a_late_order_closes_only_what_was_due() {
    let before = Copy {
        never_placed: 150,
        ..settled(&exit(), 0)
    };
    let after = |closed_too_many| Copy {
        closed_too_many,
        ..settled(&before, 100)
    };
    assert_eq!(closed_late(&before, &after(25)), 75);
    assert_eq!(closed_late(&before, &after(0)), 100);
    assert_eq!(closed_late(&exit(), &settled(&exit(), 100)), 0);
}

/// The user may have sold the units themselves as soon as copying was stopped. What
/// was closed too much has an alert of its own.
#[test]
fn an_exit_that_has_left_is_told_when_it_fills_after_a_stop() {
    let after = |closed_too_many| Copy {
        closed_too_many,
        ..settled(&exit(), 100)
    };
    let sold = |setup: Option<&Setup>| closed_after_stop(&exit(), &after(25), setup);
    let off = Setup {
        state: SetupState::Off,
        ..copying()
    };
    assert_eq!(
        [sold(None), sold(Some(&off)), sold(Some(&copying()))],
        [75, 75, 0]
    );
    let elsewhere = [
        Copy {
            never_placed: 150,
            ..exit()
        },
        Copy {
            is_written_off: true,
            ..exit()
        },
    ];
    for before in elsewhere {
        assert_eq!(closed_after_stop(&before, &after(0), None), 0);
    }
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
        of_units_beyond(&settled, (units, unclear), true, &open)
    };
    let changed = |units| of(units, 0);
    let sold = |units| (LeftBehindClosed, Some("C1"), Some(units));
    let part = [(LeftBehind, None, Some(25)), sold(50)];
    assert_eq!(summary(&changed(50)), part);
    let all = [(LeftBehind, None, Some(0)), sold(75)];
    assert_eq!(summary(&changed(75)), all);
    let wanted = [
        (LeftBehind, None, Some(0)),
        sold(75),
        (ExitedTooMuch, Some("C1"), None),
    ];
    assert_eq!(summary(&changed(150)), wanted);
    // Of 25 more nobody knows whether they were gone before.
    let maybe = " 25 units of I1 in account F may have been sold";
    let text = &of(150, 25)[2].text;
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
    let text = &of_units_beyond(&exit, (150, 25), true, &open)[2].text;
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

/// Units were bought later only when the ones of the exit were gone.
#[test]
fn units_that_were_still_held_are_not_said_to_be_bought_later() {
    let text = |exit: Copy| of_units_beyond(&exit, (0, 75), true, &[]).remove(0).text;
    let maybe = |copy| Copy {
        maybe_too_many: 75,
        ..copy
    };
    let gone = maybe(Copy {
        is_written_off: true,
        ..exit()
    });
    let held = maybe(Copy {
        never_placed: 75,
        ..exit()
    });
    assert!(text(gone).contains("bought later"));
    let held = text(held);
    assert!(!held.contains("later"), "{held}");
    assert!(
        held.contains("Those that still count as held would be sold again"),
        "{held}"
    );
}

/// The exit of a short position buys.
#[test]
fn an_exit_that_buys_is_told_as_one() {
    let told = |units, unclear| {
        let exit = Copy {
            side: Side::Buy,
            found_gone: 75,
            closed_too_many: units,
            maybe_too_many: unclear,
            ..exit()
        };
        let mut alerts = of_units_beyond(&exit, (units, unclear), true, &[]);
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
    let open = [place("S1", &account(), &key(), false).behind(Some("C1"), Some(150), 0)];
    let closed = |closed_late| Copy {
        closed_late,
        ..left.clone()
    };
    let changed = |units| of_an_earlier_exit(&left, &closed(units), &open);
    let wanted = |left, sold| {
        [
            (LeftBehind, Some("C1"), Some(left)),
            (LeftBehindClosed, Some("C1"), Some(sold)),
        ]
    };
    assert_eq!(summary(&changed(50)), wanted(100, 50));
    assert_eq!(summary(&changed(150)), wanted(0, 150));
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

/// An alert had named 75 units of a position that the exit buys back.
#[test]
fn what_a_late_order_has_closed_adds_up_and_no_book_ends_it() {
    let exit = Copy {
        side: Side::Buy,
        ..exit()
    };
    let named = of_the_book_before(&owes(-75), &[]);
    let open = after(&named, &of_units_beyond(&exit, (25, 0), true, &named));
    let open = after(&open, &of_units_beyond(&exit, (50, 0), true, &open));

    assert_eq!(summary(&open), [(LeftBehindClosed, Some("C1"), Some(75))]);
    let text = &open[0].text;
    assert!(text.contains("it has bought 75 units of I1 in"), "{text}");
    for book in [owes(0), owes(-75)] {
        let now = after(&open, &of_the_book(&book, None, &open, None));
        let replaced = after(&now, &of_the_book_before(&book, &now));
        for alerts in [now, replaced] {
            assert!(alerts.contains(&open[0]), "{alerts:?}");
        }
    }
}

#[test]
fn no_next_exit_is_named_when_the_setup_is_gone() {
    let exit = Copy {
        closed_too_many: 75,
        maybe_too_many: 25,
        ..exit()
    };
    for (has_setup, times) in [(true, 2), (false, 0)] {
        let told = of_units_beyond(&exit, (75, 25), has_setup, &[]).remove(0);
        let named = told.text.matches("next exit").count();
        assert_eq!(named, times, "{}", told.text);
        assert!(told.text.contains(" 25 units of I1"), "{}", told.text);
    }
}

const ALL: Left = Left {
    units: 75,
    by_hand: 0,
};

/// This service does not see what is exited by hand. Once it exits as many again,
/// units of the user's own are gone.
#[test]
fn whoever_is_told_to_exit_units_is_told_to_turn_the_setup_off_first() {
    let exit = exit();
    let place = Place {
        setup_id: "S1",
        account: &exit.follower,
        key: &exit.key,
        is_sold: false,
        is_copying: true,
    };
    let left = |cause| place.left(cause, ALL, None).text;
    let rule = format!("But {}", off_first("the setup is"));
    for cause in [
        Cause::Failed("Why.".into()),
        Cause::Stopped,
        Cause::NoExit,
        Cause::Late(75),
    ] {
        let text = left(cause);
        assert!(text.contains("in your broker's app"), "{text}");
        assert!(text.ends_with(&rule), "{text}");
    }
    let text = place.in_doubt("C1", 75).text;
    assert!(text.ends_with(&rule), "{text}");
    // Nothing is said to happen by itself once the account gets no exits.
    let stopped = Place {
        is_copying: false,
        ..place
    };
    let failed = stopped.left(Cause::Failed("Why.".into()), ALL, None);
    for told in [failed, stopped.in_doubt("C1", 75)] {
        for part in [EXITED, CANCEL_AND_EXIT, "Mark this as done once"] {
            assert!(told.text.contains(part), "{}", told.text);
        }
        assert!(told.text.ends_with(&rule), "{}", told.text);
        assert!(!told.text.contains("by themselves"), "{}", told.text);
    }
    // These must not be exited by hand at all.
    let text = left(Cause::HeldBack);
    assert!(!text.contains("turned off"), "{text}");
}

/// Each of these can come after another one that has named fewer units.
#[test]
fn whoever_has_exited_some_of_the_units_is_told_to_exit_only_the_others() {
    let (account, key) = (account(), key());
    let place = place("S1", &account, &key, false);
    let all = [
        place.left(Cause::Failed("Why.".into()), ALL, None),
        place.left(Cause::Stopped, ALL, None),
        place.left(Cause::Late(75), ALL, None),
        place.in_doubt("C1", 75),
        place.behind(None, Some(75), 0),
        place.behind(Some("C1"), None, 0),
        place.behind_in_doubt("C1", 75),
    ];
    for told in all {
        let both = format!("{EXITED} {EXITED_SOME}");
        assert!(told.text.contains(&both), "{}", told.text);
    }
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
        assert!(!text.contains("exit them"), "{text}");
    }
}

/// Every way to an alert, from the save of a book to an order that shows up late.
#[test]
fn the_side_of_the_units_is_known_wherever_an_alert_comes_from() {
    let is_told = |alerts: &[Alert], wanted: usize| {
        let named: Vec<_> = alerts.iter().filter(|one| !one.is_over()).collect();
        assert_eq!(named.len(), wanted, "{alerts:?}");
        for alert in named {
            assert!(alert.text.contains(SOLD), "{}", alert.text);
        }
    };
    let short = Book {
        in_doubt: vec![InDoubt {
            copy_id: "C1".into(),
            account: account(),
            key: key(),
            side: Side::Buy,
            units: 75,
            not_due: 0,
            lot: 0,
            is_by_hand: false,
        }],
        ..owes(-150)
    };
    let setup = copying();
    let open = of_the_book(&short, Some(&setup), &[], None);
    is_told(&open, 2);
    let off = Setup {
        state: SetupState::Off,
        ..setup
    };
    is_told(&of_a_stop(&off, &open), 2);
    is_told(&of_the_book_before(&short, &open), 2);

    let buys = Copy {
        side: Side::Buy,
        ..exit()
    };
    let sent = Copy {
        state: CopyState::Sent,
        ..buys.clone()
    };
    is_told(&of_an_earlier_exit(&sent, &buys, &[]), 1);
    let told = of_the_book_before(&owes(-75), &[]);
    let late = of_units_beyond(&buys, (25, 0), true, &told);
    assert!(late[0].text.contains(SOLD), "{}", late[0].text);
    // What was bought back is not to be bought again.
    assert_eq!(late[1].kind, LeftBehindClosed);
    assert!(!late[1].text.contains(SOLD), "{}", late[1].text);
}

/// The first book has left bought units and the next one sold ones.
#[test]
fn bought_and_sold_units_of_earlier_books_never_add_up() {
    let first = of_the_book_before(&owes(75), &[]);
    let open = after(&first, &of_the_book_before(&owes(-50), &first));
    let sides = |open: &[Alert]| -> Vec<_> {
        let named = open.iter().filter(|one| !one.is_over());
        named.map(|one| (one.units, one.is_sold)).collect()
    };
    let both = [(Some(75), false), (Some(50), true)];
    assert_eq!(sides(&open), both);
    // Neither is told to come in addition to the other.
    assert_eq!(told_apart(&first, &open[1..]), (open[1..].to_vec(), vec![]));

    // A late order comes off its own side.
    let buys = Copy {
        side: Side::Buy,
        ..exit()
    };
    let left = after(&open, &of_units_beyond(&buys, (50, 0), true, &open));
    let behind = left.into_iter().filter(|one| one.kind == LeftBehind);
    assert_eq!(sides(&behind.collect::<Vec<_>>()), both[..1]);
    let left = after(&open, &of_units_beyond(&exit(), (25, 0), true, &open));
    let behind = left.into_iter().filter(|one| one.kind == LeftBehind);
    let mut behind = sides(&behind.collect::<Vec<_>>());
    behind.sort();
    assert_eq!(behind, [(Some(50), false), (Some(50), true)]);
}

/// A user who has exited the 75 of one alert must not take those of the next for
/// them.
#[test]
fn units_of_other_alerts_are_told_apart() {
    let (account, key, other) = (account(), key(), AccountId("G".into()));
    let place = place("S1", &account, &key, false);
    let elsewhere = Place {
        account: &other,
        ..place
    };
    let left = place.left(Cause::Stopped, ALL, None);
    let doubt = place.in_doubt("C1", 75);
    let unknown = place.behind(Some("C2"), None, 0);
    let is_not_counted = vec![
        elsewhere.left(Cause::Stopped, ALL, None),
        place.closed_late(&exit(), 75, Sale::Earlier),
        place.in_doubt("C3", 0),
    ];
    let with = |start: &str, alert: &Alert| Alert {
        text: format!("These units come in addition to {start}. {}", alert.text),
        ..alert.clone()
    };
    let one = |alert: &Alert| with("the 75 that another alert names", alert);
    let new = |alert: &Alert| [alert.clone()];
    let same = |alert: &Alert| (vec![alert.clone()], vec![]);
    assert_eq!(told_apart(&is_not_counted, &new(&left)), same(&left));

    // Both say it as soon as there are two, and it is said once.
    let open = after(&is_not_counted, &new(&left));
    let both = (vec![one(&doubt)], vec![one(&left)]);
    assert_eq!(told_apart(&open, &new(&doubt)), both);
    let open = after(&open, &[one(&doubt), one(&left)]);
    assert_eq!(told_apart(&open, &[]), (vec![], vec![]));
    assert_eq!(told_apart(&open, &new(&left)).0, [one(&left)]);
    assert!(bare(&open).contains(&left));
    let more = with("those that other alerts name", &left);
    assert!(told_apart(&open, &new(&unknown)).1.contains(&more));

    // The other one is marked as done, and these are still not the same units.
    let marked = [one(&left)];
    assert_eq!(told_apart(&marked, &[]), (vec![], vec![]));
    let changed = place.left(Cause::Failed("Why.".into()), ALL, None);
    assert_eq!(told_apart(&marked, &new(&changed)).0, [one(&changed)]);
    // They are among these now.
    let all = Left { units: 150, ..ALL };
    let all = place.left(Cause::Stopped, all, None);
    assert_eq!(told_apart(&open, &[all.clone(), doubt.ended()]).0[0], all);
}
