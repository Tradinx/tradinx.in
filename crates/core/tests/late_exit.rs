//! An exit that was settled as never placed, whose order fills after all. By then
//! the next exit for the same units may be lost, failed or on its way, and what
//! that one was for is not due any more.
//!
//! F copies half.

mod common;

use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{
    catch_up, on_copy_ended, on_exit_failed, on_exit_unknown, open_units, plan_exit, units_due,
    units_too_many, Book, CatchUp, Copy, LeadOrder, OpenUnits, Setup, Side,
};
use Side::{Buy, Sell};

const LOT: i64 = 75;

fn half() -> Setup {
    setup(&[follower("F", times(dec!(0.5)))])
}

fn traded(book: &Book, id: &str, side: Side, lots: i64) -> (Book, Vec<Copy>) {
    let order = LeadOrder {
        lot_size: LOT,
        ..ended(order(id, side, lots * LOT))
    };
    let step = step(book, &half(), &order);
    (step.book, step.copies)
}

fn bought(book: &Book, id: &str, lots: i64) -> Book {
    let (book, copies) = traded(book, id, Buy, lots);
    copies.iter().fold(book, |book, copy| settle(&book, copy))
}

fn planned(book: &Book, exit: &Copy) -> (Book, Copy) {
    let (book, units) = plan_exit(book, exit);
    let exit = Copy {
        units,
        ..exit.clone()
    };
    (book, exit)
}

/// The lead sells, and the exit has its units.
fn sold(book: &Book, id: &str, lots: i64) -> (Book, Copy) {
    let (book, copies) = traded(book, id, Sell, lots);
    planned(&book, &copies[0])
}

fn filled(book: &Book, exit: &Copy) -> Book {
    on_copy_ended(&fill(book, exit, exit.units), &exit.id)
}

fn next(book: &Book, id: &str) -> Option<(Book, Copy)> {
    let (f, key) = (account("F"), key("I1"));
    match catch_up(book, &half(), &f, &key, id, now()) {
        CatchUp::Exit(due) => Some(planned(&due.0, &due.1)),
        _ => None,
    }
}

fn open(book: &Book) -> OpenUnits {
    open_units(book, Some(&half()), &account("F"), &key("I1"))
}

/// The lead has bought and sold so many lots. The first exit had no answer and
/// was settled as never placed. Gives it with the next one, which is on its way.
fn next_on_its_way(buys: i64, sells: i64) -> (Book, Copy, Copy) {
    let (book, first) = sold(&bought(&lead_holds(0), "A", buys), "B", sells);
    assert_eq!(first.units, LOT);
    let settled = on_copy_ended(&on_exit_unknown(&book, &first), &first.id);
    let (book, second) = next(&settled, "second").expect("it was never placed");
    assert_eq!(second.units, LOT);
    (book, first, second)
}

/// The next exit has no answer either, and then the order of the first fills.
fn both_lost(buys: i64, sells: i64) -> (Book, Copy) {
    let (book, first, second) = next_on_its_way(buys, sells);
    let book = fill(&on_exit_unknown(&book, &second), &first, LOT);
    (book, second)
}

#[test]
fn units_that_an_old_order_has_closed_are_not_due_a_second_time() {
    let (book, second) = both_lost(4, 3);
    assert_eq!(held_by_f(&book), 75);
    let (book, third) = sold(&bought(&book, "C", 2), "D", 2);
    assert_eq!(third.units, 75);
    assert_eq!(open(&book).exiting, 75);
    let book = filled(&book, &third);
    assert_eq!((held_by_f(&book), open(&book)), (75, OpenUnits::default()));

    let settled = on_copy_ended(&book, &second.id);

    assert_eq!(next(&settled, "last"), None);
    assert_eq!(open(&settled), OpenUnits::default());
    // And when it was placed, it sells what the lead holds.
    assert_eq!(units_too_many(&book, &second, 75), 75);
}

#[test]
fn a_lot_that_only_units_in_doubt_can_give_is_due() {
    let (book, second) = both_lost(2, 1);
    assert_eq!(held_by_f(&book), 0);
    let (book, third) = sold(&bought(&book, "C", 2), "D", 2);
    // All that is held may be sold already.
    assert_eq!((held_by_f(&book), third.units), (75, 0));
    let book = on_copy_ended(&book, &third.id);
    assert_eq!(open(&book).in_doubt, [(second.id.clone(), 75)]);
    assert_eq!(units_too_many(&book, &second, 75), 0);

    let settled = on_copy_ended(&book, &second.id);

    let (book, last) = next(&settled, "last").expect("the lead has sold it");
    assert_eq!(last.units, 75);
    let book = filled(&book, &last);
    assert_eq!((held_by_f(&book), open(&book)), (0, OpenUnits::default()));
}

/// The order fills while the next exit is on its way, and that one is lost, or
/// fails, only then.
#[test]
fn an_exit_that_is_lost_or_fails_after_the_old_order_owes_nothing() {
    let (book, first, second) = next_on_its_way(4, 3);
    let book = fill(&book, &first, LOT);
    assert_eq!((units_due(&book, &second), open(&book).exiting), (0, 0));
    for (book, is_lost) in [
        (on_exit_unknown(&book, &second), true),
        (on_exit_failed(&book, &second), false),
    ] {
        assert_eq!(open(&book), OpenUnits::default());
        let (book, third) = sold(&bought(&book, "C", 2), "D", 2);
        let book = filled(&book, &third);
        let book = on_copy_ended(&book, &second.id);
        assert_eq!((third.units, held_by_f(&book)), (75, 75), "{is_lost}");
        assert_eq!(next(&book, "last"), None, "{is_lost}");
    }
}
