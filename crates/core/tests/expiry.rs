//! When a contract ends is saved with the units, because nobody tells it any
//! more once it is over.

mod common;

use chrono::{Days, NaiveDate};
use common::hand::*;
use common::*;
use tradinx_core::{is_over, prune, with_expired, with_expiry, Book, InstrumentId, Side};
use Side::Buy;

fn instrument() -> InstrumentId {
    InstrumentId("I1".into())
}

fn tomorrow() -> NaiveDate {
    today() + Days::new(1)
}

/// F and the lead hold 4, and 6 go only by hand. The contract ends today.
fn on_the_last_day() -> Book {
    with_expiry(&taken(&both_hold(), 4), &instrument(), today())
}

#[test]
fn a_contract_is_held_until_its_last_day_is_over() {
    let book = on_the_last_day();
    assert_eq!(with_expired(&book, today()), book);
    assert!(!is_over(&book, &instrument()));

    let after = with_expired(&book, tomorrow());

    assert_eq!((parts(&after), net(&after, &i1())), ((0, 0), 0));
    assert!(is_over(&after, &instrument()));
    assert_eq!(with_expired(&after, tomorrow()), after);
}

#[test]
fn other_contracts_and_those_without_an_end_stay() {
    let book = with_expiry(&both_hold(), &InstrumentId("I2".into()), today());
    assert_eq!(parts(&with_expired(&book, tomorrow())), (10, 0));
}

#[test]
fn each_contract_ends_on_its_own_day() {
    let other = InstrumentId("I2".into());
    let last = |days| today() + Days::new(days);
    let book = with_expiry(&on_the_last_day(), &other, last(1));
    let ended = |days| {
        let after = (1..=days).fold(book.clone(), |book, day| with_expired(&book, last(day)));
        [is_over(&after, &instrument()), is_over(&after, &other)]
    };
    assert_eq!([ended(1), ended(2)], [[true, false], [true, true]]);
}

/// A broker gives the number of a contract that is over to a new one.
#[test]
fn a_new_contract_with_an_old_number_is_not_taken_away() {
    let over = with_expired(&on_the_last_day(), tomorrow());
    let bought = [ended(order("N", Buy, 5))];

    // Nobody has said yet when the new one ends.
    let new = run(&over, &one_to_one(), &bought);
    assert_eq!(parts(&with_expired(&new, tomorrow())), (5, 0));

    let next = tomorrow() + Days::new(7);
    let new = with_expiry(&new, &instrument(), next);
    assert!(!is_over(&new, &instrument()));
    // An old row can come after the new one.
    let same = with_expiry(&new, &instrument(), today());
    assert_eq!(same, new);
    assert_eq!(parts(&with_expired(&new, next)), (5, 0));
    assert_eq!(parts(&with_expired(&new, next + Days::new(1))), (0, 0));
}

/// A broker can go on listing it for some days.
#[test]
fn a_contract_that_is_over_is_remembered_for_a_week() {
    let over = with_expired(&on_the_last_day(), tomorrow());
    let after = |days| prune(&over, today() + Days::new(days));
    assert!(is_over(&after(7), &instrument()));
    assert_eq!(after(8).expiries, []);
    // One that nobody holds and that is not over yet is no burden.
    assert_eq!(prune(&on_the_last_day(), today()).expiries.len(), 1);
}
