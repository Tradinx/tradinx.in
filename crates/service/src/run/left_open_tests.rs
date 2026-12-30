use tradinx_core::{CopyState, ExitTry, InDoubt, Share, Side, Waiting};

use super::*;
use crate::open::tests::exit;
use crate::samples::held;

fn one_try(units: i64, is_answered: bool, placed_units: i64) -> ExitTry {
    ExitTry {
        units,
        is_answered,
        placed_units,
        ..ExitTry::default()
    }
}

fn sent(tries: &[ExitTry]) -> Copy {
    Copy {
        state: CopyState::Sent,
        tries: tries.to_vec(),
        ..exit()
    }
}

/// F holds `units`, and an exit for `exiting` of them is in the book.
fn book(units: i64, exiting: i64) -> Book {
    let exit = exit();
    let side = if units < 0 { Side::Buy } else { Side::Sell };
    let row = Exiting {
        copy_id: exit.id,
        account: exit.follower.clone(),
        key: exit.key,
        side,
        is_flat: false,
        to_take: None,
        units: exiting,
        lot: 0,
        is_by_hand: false,
    };
    Book {
        held: vec![held(&exit.follower.0, "I1", units)],
        exiting: vec![row],
        ..Book::begin("S1", &[], &[])
    }
}

fn named(book: &Book, copies: &[Copy]) -> (Vec<String>, Vec<String>) {
    let found = LeftOpen::from(of(book, copies));
    let short = |texts: Vec<String>| {
        let texts = texts.into_iter();
        let texts = texts.map(|text| text.replace(" of I1 in account F", ""));
        texts.collect()
    };
    (short(found.open), short(found.leaving))
}

fn texts(rows: &[&str]) -> Vec<String> {
    rows.iter().map(ToString::to_string).collect()
}

#[test]
fn only_a_try_that_may_have_an_order_has_left() {
    let book = book(150, 75);
    let waits = (texts(&["150 units"]), texts(&[]));
    let left = (texts(&["75 units"]), texts(&["75 units"]));
    let refused = one_try(75, true, 0);
    let lost_part = ExitTry {
        refusal: Some("part_unknown".into()),
        ..refused.clone()
    };
    for (tries, expected) in [
        (vec![], &waits),
        // Nothing was asked for, because the position was not certain.
        (vec![one_try(0, false, 0)], &waits),
        (vec![refused.clone()], &waits),
        (vec![one_try(75, false, 0)], &left),
        (vec![one_try(75, true, 75)], &left),
        (vec![one_try(75, false, 0), refused], &left),
        // Nobody knows what became of a part, and there is nothing to look for.
        (vec![lost_part], &left),
    ] {
        assert_eq!(named(&book, &[sent(&tries)]), *expected, "{tries:?}");
    }
}

/// It has ended since the book was read, so the book says too much.
#[test]
fn units_of_an_exit_that_is_over_meanwhile_may_be_gone() {
    let gone = (texts(&["75 units"]), texts(&["75 units"]));
    assert_eq!(named(&book(150, 75), &[]), gone);
    // It was not worked out by then.
    let book = book(150, 0);
    let share = Share {
        parts: vec![],
        is_flat: false,
    };
    let not_planned = Exiting {
        to_take: Some(share),
        ..book.exiting[0].clone()
    };
    let not_planned = Book {
        exiting: vec![not_planned],
        ..book.clone()
    };
    let all = (texts(&[]), texts(&["150 units"]));
    assert_eq!(named(&not_planned, &[]), all);
    // All that it was for has filled, and is not held any more.
    let others = (texts(&["150 units"]), texts(&[]));
    assert_eq!(named(&book, &[sent(&[one_try(75, true, 75)])]), others);
}

#[test]
fn units_that_were_sold_keep_their_sign() {
    let sold = "75 units (sold, to be bought back)";
    let both = (texts(&[sold]), texts(&[sold]));
    assert_eq!(named(&book(-150, 75), &[]), both);
}

/// They may be gone just as well.
#[test]
fn units_of_an_exit_without_a_known_end_may_be_gone() {
    let book = book(150, 150);
    let exiting = &book.exiting[0];
    let doubt = InDoubt {
        copy_id: "C0".into(),
        account: exiting.account.clone(),
        key: exiting.key.clone(),
        side: exiting.side,
        units: 50,
        not_due: 0,
        lot: 0,
        is_by_hand: false,
    };
    let book = Book {
        in_doubt: vec![doubt],
        ..book
    };
    let gone = (texts(&[]), texts(&["50 units", "100 units"]));
    assert_eq!(named(&book, &[]), gone);
    let waits = (texts(&["100 units"]), texts(&["50 units"]));
    assert_eq!(named(&book, &[sent(&[])]), waits);
    // Nothing of its kind is there any more, but it still is not known.
    let others = Book {
        held: vec![],
        by_hand: vec![held("F", "I1", 75)],
        exiting: vec![],
        ..book.clone()
    };
    let of_others = (texts(&["25 units"]), texts(&["50 units"]));
    assert_eq!(named(&others, &[]), of_others);
    let empty = Book {
        by_hand: vec![],
        ..others
    };
    let alone = (texts(&[]), texts(&["50 units"]));
    assert_eq!(named(&empty, &[]), alone);
}

/// A part of the entry has filled, and its order is still open.
#[test]
fn units_that_are_not_there_yet_are_named_apart() {
    let open = book(25, 25);
    let row = Waiting {
        copy_id: "C2".into(),
        lead_order_id: "O2".into(),
        account: open.exiting[0].account.clone(),
        key: open.exiting[0].key.clone(),
        side: Side::Buy,
        units: 50,
        lot_size: 25,
        cover_day: None,
    };
    let book = Book {
        exiting: vec![],
        waiting: vec![row],
        ..open
    };
    let found = LeftOpen::from(of(&book, &[]));
    assert!(found.open.len() == 1 && found.open[0].starts_with("25 units"));
    assert!(found.waiting.len() == 1 && found.waiting[0].starts_with("50 units"));
    assert!(found.leaving.is_empty());
}

/// Those that go only by hand have exits of their own.
#[test]
fn an_exit_takes_only_units_of_its_own_kind() {
    let rules = book(75, 75);
    let row = held("F", "I1", 75);
    let by_hand = Book {
        by_hand: vec![row],
        ..rules.clone()
    };
    let one_of_each = (texts(&["75 units"]), texts(&["75 units"]));
    assert_eq!(named(&by_hand, &[]), one_of_each);
    let exiting = Exiting {
        is_by_hand: true,
        ..rules.exiting[0].clone()
    };
    let asked = Book {
        exiting: vec![exiting],
        ..rules
    };
    assert_eq!(named(&asked, &[]), (texts(&["75 units"]), texts(&[])));
}
