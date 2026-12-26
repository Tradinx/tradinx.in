//! Exits that ended without a known result. Their units may be sold already.

mod common;

use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{
    catch_up, closable, is_in_doubt, on_copy_ended, on_exit_dropped, on_exit_unknown, on_late_fill,
    on_units_gone, owed_units, plan_exit, units_over, Book, CatchUp, Copy, LateFill, Side,
};
use Side::{Buy, Sell};

/// The exit of one lead order, as it is once its units are worked out.
fn planned(book: &Book, copy: &Copy) -> (Book, Copy) {
    let (book, units) = plan_exit(book, copy);
    let copy = Copy {
        units,
        ..copy.clone()
    };
    (book, copy)
}

fn sells(book: &Book, id: &str, units: i64) -> (Book, Copy) {
    let step = step(book, &one_to_one(), &order(id, Sell, units));
    planned(&step.book, &step.copies[0])
}

/// F and the lead hold 150, the lead sells 75, and nobody knows what became of
/// the exit for it.
fn in_doubt() -> (Book, Copy) {
    let book = run(&lead_holds(0), &one_to_one(), &[order("A", Buy, 150)]);
    let (book, exit) = sells(&book, "B", 75);
    assert_eq!(exit.units, 75);
    (on_exit_unknown(&book, &exit), exit)
}

fn due(book: &Book) -> CatchUp {
    let (f, key) = (account("F"), key("I1"));
    catch_up(book, &one_to_one(), &f, &key, "next", now())
}

fn owed(book: &Book) -> i64 {
    owed_units(book, &account("F"), &key("I1"))
}

fn free(book: &Book) -> i64 {
    closable(book, &account("F"), &key("I1"), Sell)
}

#[test]
fn units_in_doubt_stay_held_and_owed_but_no_exit_takes_them() {
    let (book, exit) = in_doubt();
    assert!(is_in_doubt(&book, &exit.id));
    assert_eq!((held_by_f(&book), owed(&book), free(&book)), (150, 75, 75));
    assert_eq!(due(&book), CatchUp::Nothing);
}

/// The lead sells the rest. The full exit is only for what is not in doubt.
#[test]
fn a_later_full_exit_leaves_them_out() {
    let (book, _) = in_doubt();
    let (book, last) = sells(&book, "C", 75);
    assert_eq!(last.units, 75);
    let book = on_copy_ended(&fill(&book, &last, 75), &last.id);
    assert_eq!((held_by_f(&book), owed(&book), free(&book)), (75, 75, 0));
    assert_eq!(due(&book), CatchUp::Nothing);
}

#[test]
fn an_exit_that_was_never_placed_is_owed_again() {
    let (book, exit) = in_doubt();
    let book = on_copy_ended(&book, &exit.id);
    assert!(!is_in_doubt(&book, &exit.id));
    let CatchUp::Exit(next) = due(&book) else {
        panic!("nothing is due");
    };
    assert_eq!(planned(&next.0, &next.1).1.units, 75);
}

/// It is found, and a part of it had filled.
#[test]
fn what_is_found_is_not_in_doubt_any_more() {
    let (book, exit) = in_doubt();
    let part = fill(&book, &exit, 25);
    assert_eq!((held_by_f(&part), free(&part)), (125, 75));
    let over = on_copy_ended(&part, &exit.id);
    assert_eq!((owed(&over), free(&over)), (50, 125));
}

/// Units that came late are not in doubt, but the lead does not hold them
/// either.
#[test]
fn late_units_beside_them_are_owed_too() {
    let (first, second) = (order("A", Buy, 75), order("B", Buy, 75));
    let setup = one_to_one();
    let given = step(&lead_holds(0), &setup, &first);
    let entry = given.copies[0].clone();
    let book = on_copy_ended(&given.book, &entry.id);
    let book = run(&book, &setup, &[second]);
    let (book, exit) = sells(&book, "C", 150);
    assert_eq!(exit.units, 75);
    let LateFill { book, .. } = on_late_fill(&book, &entry, 75, dec!(100), dec!(1), today());
    assert_eq!(due(&book), CatchUp::Later);
    let book = on_exit_unknown(&book, &exit);
    assert_eq!((owed(&book), free(&book)), (150, 75));
}

#[test]
fn a_flat_account_settles_them() {
    let (book, exit) = in_doubt();
    let gone = |left| on_units_gone(&book, &account("F"), &key("I1"), left);
    assert!(!is_in_doubt(&gone(0), &exit.id));
    assert!(is_in_doubt(&gone(150), &exit.id));
    assert!(is_in_doubt(&gone(100), &exit.id));
    let other = on_units_gone(&book, &account("G"), &key("I1"), 0);
    assert!(is_in_doubt(&other, &exit.id));
}

#[test]
fn an_exit_that_filled_completely_leaves_nothing_in_doubt() {
    let book = run(&lead_holds(0), &one_to_one(), &[order("A", Buy, 75)]);
    let (book, exit) = sells(&book, "B", 75);
    let filled = Copy {
        filled_units: 75,
        ..exit.clone()
    };
    let book = on_exit_unknown(&fill(&book, &exit, 75), &filled);
    assert_eq!((book.in_doubt, book.exiting), (vec![], vec![]));
}

#[test]
fn units_beyond_the_held_ones_are_told() {
    let (book, exit) = in_doubt();
    assert_eq!(units_over(&book, &exit, 75), 0);
    let less = on_units_gone(&book, &account("F"), &key("I1"), 50);
    assert_eq!(units_over(&less, &exit, 75), 25);
    let none = on_units_gone(&book, &account("F"), &key("I1"), 0);
    assert_eq!(units_over(&none, &exit, 75), 75);
}

/// At 3x F holds 3 lots. The lead closes its last one, and before that exit is
/// worked out, a late sell closes them. They were due to go anyway.
#[test]
fn closes_that_an_exit_will_take_are_not_missed() {
    let setup = setup(&[follower("F", times(dec!(3)))]);
    let first = step(&lead_holds(0), &setup, &order("A", Sell, 2));
    let late = first.copies[0].clone();
    let book = on_copy_ended(&first.book, &late.id);
    let book = run(&book, &setup, &[order("B", Buy, 3)]);
    assert_eq!((net(&book, &key("I1")), held_by_f(&book)), (1, 3));
    let closed = step(&book, &setup, &order("C", Sell, 1));
    let fill = on_late_fill(&closed.book, &late, 6, dec!(100), dec!(1), today());
    assert_eq!(fill.holds_less, None);
    // Without that exit they are missed.
    let fill = on_late_fill(&book, &late, 6, dec!(100), dec!(1), today());
    assert!(fill.holds_less.is_some());
}

/// Once the exit is worked out, its close is in the shares already.
#[test]
fn closes_that_an_exit_has_taken_count_once() {
    let setup = setup(&[follower("F", times(dec!(3)))]);
    let first = step(&lead_holds(0), &setup, &order("A", Sell, 2));
    let late = first.copies[0].clone();
    let book = on_copy_ended(&first.book, &late.id);
    let book = run(&book, &setup, &[order("B", Buy, 4)]);
    let closed = step(&book, &setup, &order("C", Sell, 1));
    let (book, exit) = planned(&closed.book, &closed.copies[0]);
    assert_eq!((held_by_f(&book), exit.units), (6, 3));
    let fill = on_late_fill(&book, &late, 6, dec!(100), dec!(1), today());
    let less = fill.holds_less.expect("units are missed");
    assert_eq!((less.units, less.share), (0, dec!(3)));
}

#[test]
fn every_counted_fill_is_told_apart() {
    let fills = |book: &Book| book.held[0].fills;
    let book = run(&lead_holds(0), &one_to_one(), &[order("A", Buy, 150)]);
    assert_eq!(fills(&book), 1);
    let (book, exit) = sells(&book, "B", 75);
    assert_eq!(fills(&book), 1);
    let half = Copy {
        filled_units: 25,
        ..exit.clone()
    };
    let book = fill(&fill(&book, &exit, 25), &half, 75);
    assert_eq!(fills(&book), 3);
    assert_eq!(fills(&fill(&book, &exit, 0)), 3);
}

/// F and the lead hold 150, the lead sells 75, and the exit for it is not even
/// worked out.
#[test]
fn a_dropped_exit_leaves_what_the_lead_closed_owed() {
    let book = run(&lead_holds(0), &one_to_one(), &[order("A", Buy, 150)]);
    let step = step(&book, &one_to_one(), &order("B", Sell, 75));
    let book = on_exit_dropped(&step.book, &step.copies[0]);
    assert_eq!((held_by_f(&book), owed(&book), free(&book)), (150, 75, 150));
    assert_eq!(book.exiting, []);
}

/// Its close has left the shares with the plan already.
#[test]
fn an_exit_that_is_dropped_after_its_plan_counts_once() {
    let book = run(&lead_holds(0), &one_to_one(), &[order("A", Buy, 225)]);
    let (book, exit) = sells(&book, "B", 75);
    let book = on_exit_dropped(&book, &exit);
    assert_eq!((held_by_f(&book), owed(&book)), (225, 75));
}
