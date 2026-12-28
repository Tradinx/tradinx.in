//! A close that a feed keeps from an earlier day.

mod common;

use chrono::{Days, NaiveDate};
use common::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{is_new_close, prune, with_close_seen, Book, InstrumentId, Side};

fn i1() -> InstrumentId {
    InstrumentId("I1".into())
}

fn today() -> NaiveDate {
    now().date_naive()
}

/// The closes that came with a price of a day, so many days from today.
fn seen(all: &[(u64, Decimal)]) -> Book {
    all.iter().fold(lead_holds(10), |book, (day, close)| {
        with_close_seen(&book, &i1(), today() + Days::new(*day), *close)
    })
}

fn is_new(book: &Book, day: u64, close: Decimal) -> bool {
    is_new_close(book, &i1(), close, today() + Days::new(day))
}

#[test]
fn a_close_that_an_earlier_day_had_is_not_new() {
    let first = seen(&[(0, dec!(115))]);
    assert!(is_new(&first, 0, dec!(115)));
    let kept = seen(&[(0, dec!(115)), (3, dec!(115))]);
    assert!(!is_new(&kept, 3, dec!(115)));

    let right = seen(&[(0, dec!(115)), (3, dec!(115)), (3, dec!(101))]);
    assert!(is_new(&right, 3, dec!(101)));
    // The old one comes again next to the right one, for example in another account.
    let both = with_close_seen(&right, &i1(), today() + Days::new(3), dec!(115));
    assert_eq!(both, right);
    assert!(!is_new(&both, 3, dec!(115)));
    let next = with_close_seen(&both, &i1(), today() + Days::new(4), dec!(101));
    assert!(!is_new(&next, 4, dec!(101)));
}

/// The first price of a day can bring another wrong one before the right one.
#[test]
fn the_old_one_stays_old_after_two_others() {
    let two = seen(&[(0, dec!(115)), (3, dec!(120)), (3, dec!(101))]);
    let again = with_close_seen(&two, &i1(), today() + Days::new(3), dec!(115));
    assert!(!is_new(&again, 3, dec!(115)));
    assert!(is_new(&again, 3, dec!(101)));
}

/// After the end of a day a broker can list the close of that day.
#[test]
fn the_last_one_of_a_day_is_the_old_one_of_the_next() {
    let friday = seen(&[(0, dec!(115)), (0, dec!(101))]);
    assert!(is_new(&friday, 0, dec!(101)));
    let monday = with_close_seen(&friday, &i1(), today() + Days::new(3), dec!(101));
    assert!(!is_new(&monday, 3, dec!(101)));
}

#[test]
fn a_late_row_of_an_earlier_day_changes_nothing() {
    let known = seen(&[(3, dec!(101))]);
    assert_eq!(with_close_seen(&known, &i1(), today(), dec!(90)), known);
}

#[test]
fn it_is_forgotten_once_nobody_holds_the_contract() {
    let held = seen(&[(0, dec!(115))]);
    assert_eq!(prune(&held, today()).closes, held.closes);
    let bought = ended(order("O", Side::Buy, 4));
    // Units of a follower that go only by hand are open too.
    let by_hand = Book {
        lead_net: Vec::new(),
        by_hand: run(&lead_holds(0), &one_to_one(), &[bought]).held,
        ..held.clone()
    };
    assert_eq!(prune(&by_hand, today()).closes, held.closes);
    let over = Book {
        lead_net: Vec::new(),
        ..held
    };
    assert_eq!(prune(&over, today()).closes, []);
}
