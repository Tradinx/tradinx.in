//! Copied units that left the account by another way, for example because the
//! user closed them.

mod common;

use common::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{on_exit_failed, on_units_gone, plan_exit, Book, Held, Side};
use Side::{Buy, Sell};

/// F holds 60 of order A and 40 of order B, or the same short.
fn holding(side: Side) -> Book {
    run(
        &lead_holds(0),
        &one_to_one(),
        &[order("A", side, 60), order("B", side, 40)],
    )
}

fn gone(book: &Book, left: i64) -> Book {
    on_units_gone(book, &account("F"), &key("I1"), left)
}

fn shares(book: &Book) -> Vec<Decimal> {
    book.held[0].shares.iter().map(|row| row.1).collect()
}

#[test]
fn nothing_is_held_when_the_account_is_flat() {
    for side in [Buy, Sell] {
        let before = holding(side);
        let book = gone(&before, 0);
        assert_eq!((held_by_f(&book), shares(&book)), (0, vec![]));
    }
}

#[test]
fn no_money_is_booked_for_units_that_are_gone() {
    let before = holding(Buy);
    let book = gone(&before, 0);
    let wanted = Held {
        units: 0,
        shares: vec![],
        ..before.held[0].clone()
    };
    assert_eq!(book.held, [wanted]);
}

/// What is left belongs to both orders like before, so a later close of the
/// lead takes the right part of it.
#[test]
fn what_is_left_keeps_its_parts() {
    for (side, closes) in [(Buy, Sell), (Sell, Buy)] {
        let book = gone(&holding(side), 50);
        assert_eq!(held_by_f(&book), side.sign() * 50);
        assert_eq!(shares(&book), [dec!(30), dec!(20)]);
        let half = step(&book, &one_to_one(), &order("C", closes, 50));
        assert_eq!(plan_exit(&half.book, &half.copies[0]).1, 25);
    }
}

/// An exit for 50 was worked out and did not fill. 70 are left, so it is still
/// owed, but only down to what the follower should hold.
#[test]
fn units_that_are_owed_go_first() {
    let closed = step(&holding(Buy), &one_to_one(), &order("C", Sell, 50));
    let (planned, units) = plan_exit(&closed.book, &closed.copies[0]);
    let failed = on_exit_failed(&planned, &closed.copies[0]);
    let before = shares(&failed);
    let book = gone(&failed, 70);
    assert_eq!((units, held_by_f(&book)), (50, 70));
    assert_eq!(shares(&book), before);
}

#[test]
fn it_never_adds_units_and_never_touches_others() {
    let book = holding(Buy);
    assert_eq!(gone(&book, 100), book);
    assert_eq!(gone(&book, 500), book);
    assert_eq!(on_units_gone(&book, &account("G"), &key("I1"), 0), book);
    assert_eq!(on_units_gone(&book, &account("F"), &key("I2"), 0), book);
    // A sign is not expected, and nothing is left then.
    assert_eq!(held_by_f(&gone(&book, -5)), 0);
}
