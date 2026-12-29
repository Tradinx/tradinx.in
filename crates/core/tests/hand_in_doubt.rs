//! Units that go only by hand while the result of an exit of the rules is not
//! known. That exit may have sold some of them.

mod common;

use common::hand::*;
use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{
    done_by_hand, on_copy_ended, on_exit_unknown, on_late_fill, on_units_closed_unseen,
    on_units_gone, plan_exit, Book, CatchUp, Copy, CopyKind, InDoubt, Setup, Side,
};
use Side::{Buy, Sell};

fn two_to_one() -> Setup {
    setup(&[follower("F", times(dec!(2)))])
}

fn units_gone(book: &Book, left: i64) -> Book {
    on_units_gone(book, &account("F"), &i1(), left)
}

/// The exits for an order of the lead, worked out.
fn exits_for(book: &Book, setup: &Setup, id: &str, side: Side, units: i64) -> (Book, Copy) {
    let step = step(book, setup, &ended(order(id, side, units)));
    let copy = step.copies[0].clone();
    let (book, units) = plan_exit(&step.book, &copy);
    (book, Copy { units, ..copy })
}

/// The result of an exit is not known, and it has really sold everything.
fn found(book: &Book, exit: &Copy) -> Book {
    on_copy_ended(&fill(book, exit, exit.units), &exit.id)
}

/// F had 8, and an exit of 4 was lost. The user has sold 1 of the other 4.
fn more_in_doubt_than_the_rules_hold() -> (Book, Copy) {
    let setup = two_to_one();
    let bought = run(&lead_holds(0), &setup, &[ended(order("A", Buy, 4))]);
    let (book, lost) = exits_for(&bought, &setup, "B", Sell, 2);
    assert_eq!(lost.units, 4);
    let book = units_gone(&on_exit_unknown(&book, &lost), 3);
    assert_eq!(parts(&book), (7, 0));
    let book = taken(&book, 0);
    assert_eq!(parts(&book), (3, 4));
    (book, lost)
}

#[test]
fn an_exit_never_has_less_than_no_units() {
    let (book, lost) = more_in_doubt_than_the_rules_hold();

    let (book, exit) = exits_for(&book, &two_to_one(), "C", Sell, 1);

    assert_eq!(exit.units, 0);
    assert!(book.exiting.iter().all(|exit| exit.units >= 0));
    // The account has 3, and the book must not have less in the end.
    let book = found(&units_gone(&book, 3), &lost);
    assert_eq!(parts(&book), (0, 3));
}

/// 3 of the 4 are held, so only one can have been by hand.
#[test]
fn one_lost_exit_is_told_once() {
    let (book, lost) = more_in_doubt_than_the_rules_hold();
    let open = open(&book, &two_to_one());
    assert_eq!((open.left, open.in_doubt), (3, vec![(lost.id, 4)]));

    let book = done_by_hand(&book, &account("F"), &i1());
    assert_eq!(parts(&book), (3, 1));
}

/// F is short 3, and an exit of 2 was lost. The account is short 1.
fn some_by_hand_may_be_sold() -> (Book, Copy) {
    let setup = one_to_one();
    let bought = run(&lead_holds(0), &setup, &[ended(order("A", Sell, 2))]);
    let (book, lost) = exits_for(&bought, &setup, "B", Buy, 2);
    let short = run(&book, &setup, &[ended(order("C", Sell, 3))]);
    let book = units_gone(&on_exit_unknown(&short, &lost), 1);
    let book = taken(&book, 0);
    assert_eq!((lost.units, parts(&book)), (2, (0, -3)));
    (book, lost)
}

#[test]
fn units_that_may_be_sold_are_not_done_by_hand() {
    let (book, lost) = some_by_hand_may_be_sold();
    let open = open(&book, &one_to_one());
    assert_eq!((open.left, open.exiting), (1, 0));
    assert_eq!(open.in_doubt, [(lost.id.clone(), 2)]);

    let book = done_by_hand(&book, &account("F"), &i1());

    assert_eq!(parts(&book), (0, -2));
    // Those that are copied later stay when it is found.
    let book = run(&book, &one_to_one(), &[ended(order("D", Sell, 1))]);
    assert_eq!(parts(&found(&book, &lost)), (-1, 0));
}

/// Such an exit can only have added units.
#[test]
fn a_lost_exit_of_the_other_side_sells_none_of_them() {
    let lost = InDoubt {
        copy_id: "lost".into(),
        account: account("F"),
        key: i1(),
        side: Buy,
        units: 3,
        not_due: 0,
        lot: 0,
        is_by_hand: false,
    };
    let book = Book {
        in_doubt: vec![lost],
        ..taken(&both_hold(), 0)
    };
    let open = open(&book, &one_to_one());
    assert_eq!((open.left, open.in_doubt), (10, vec![]));
    assert_eq!(pressed(&book, "hand").1.units, 10);
}

/// It has sold nothing, so they are there and can go.
#[test]
fn units_that_were_not_sold_after_all_can_go_by_hand() {
    let (book, lost) = some_by_hand_may_be_sold();
    let book = on_copy_ended(&book, &lost.id);
    let (_, exit) = pressed(&book, "hand");
    assert_eq!((exit.units, exit.side), (3, Buy));
}

/// An exit by hand of 2 was lost, and something else has closed the 2 by hand since. The
/// exit can have sold 2 of the 8 that are left.
fn sells_only_what_is_certainly_there(book: &Book, lost: &Copy) {
    assert_eq!((lost.units, parts(book)), (2, (8, 0)));
    let (book, exit) = exits_for(book, &one_to_one(), "end", Sell, 8);
    assert_eq!(exit.units, 6);
    let in_doubt = vec![(lost.id.clone(), 2)];
    assert_eq!(open(&book, &one_to_one()).in_doubt, in_doubt);

    let book = found(&book, &exit);
    let open = open(&book, &one_to_one());
    assert_eq!((open.left, open.in_doubt), (0, in_doubt));
    assert_eq!(parts(&found(&book, lost)), (0, 0));
    // It has sold nothing, so they are owed.
    let CatchUp::Exit(due) = asked(&on_copy_ended(&book, &lost.id)) else {
        panic!("nothing is asked for");
    };
    assert_eq!(plan_exit(&due.0, &due.1).1, 2);
}

#[test]
fn units_that_a_lost_exit_by_hand_may_have_sold_are_not_sold_again() {
    let (book, lost) = pressed(&taken(&both_hold(), 8), "hand");
    let book = on_exit_unknown(&book, &lost);
    // The user says that an order had closed 2 too many.
    let book = on_units_closed_unseen(&book, &account("F"), &i1(), 2);

    sells_only_what_is_certainly_there(&book, &lost);
}

#[test]
fn nor_when_a_late_entry_has_closed_those_by_hand() {
    let sold = step(&lead_holds(0), &one_to_one(), &ended(order("S", Sell, 2)));
    let late = sold.copies[0].clone();
    let given_up = on_copy_ended(&sold.book, &late.id);
    let bought = step(&given_up, &one_to_one(), &ended(order("A", Buy, 12)));
    let is_entry = |copy: &&Copy| matches!(copy.kind, CopyKind::Entry { .. });
    let entry = bought.copies.iter().find(is_entry).unwrap();
    let both_hold = on_copy_ended(&fill(&bought.book, entry, entry.units), &entry.id);
    let (book, lost) = pressed(&taken(&both_hold, 8), "hand");
    let book = on_exit_unknown(&book, &lost);

    let filled = on_late_fill(&book, &late, 2, dec!(100), dec!(1), today());

    sells_only_what_is_certainly_there(&filled.book, &lost);
}
