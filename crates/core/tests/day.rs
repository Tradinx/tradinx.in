//! From which price a position counts on a new day.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Days, NaiveDate};
use common::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    day_pnl, on_copy_filled, on_expired, on_units_gone, resume, start_day, stop_for_loss,
    with_closes, Book, Copy, CopyKind, Follower, Held, InstrumentId, Side,
};

type Prices = BTreeMap<InstrumentId, Decimal>;

fn at(price: Decimal) -> Prices {
    BTreeMap::from([(key("I1").instrument, price)])
}

fn unknown() -> Prices {
    BTreeMap::new()
}

fn closed_markets() -> BTreeSet<InstrumentId> {
    BTreeSet::new()
}

fn open_market() -> BTreeSet<InstrumentId> {
    BTreeSet::from([key("I1").instrument])
}

fn day(number: u64) -> NaiveDate {
    today() + Days::new(number)
}

fn pnl(held: &[Held], last: Decimal, day: NaiveDate) -> Decimal {
    day_pnl(held, &account("F"), &at(last), day)
}

/// F holds 10 units that were bought at 100 today.
fn bought() -> Book {
    let orders = [ended(order("A", Side::Buy, 10))];
    run(&lead_holds(0), &one_to_one(), &orders)
}

/// The rows of tomorrow, when neither the close nor a price is known.
fn morning(book: &Book) -> Book {
    Book {
        held: start_day(&book.held, &unknown(), &unknown(), day(1)),
        ..book.clone()
    }
}

/// F trades this much tomorrow.
fn traded(book: &Book, side: Side, units: i64, price: Decimal) -> Book {
    let step = step(&lead_holds(0), &one_to_one(), &order("B", side, units));
    let entry = Copy {
        kind: CopyKind::Entry { limit: None },
        ..step.copies[0].clone()
    };
    on_copy_filled(book, &entry, units, price, dec!(1), day(1))
}

fn closes_come(book: &Book, close: Decimal, opened: &BTreeSet<InstrumentId>) -> Vec<Held> {
    with_closes(&book.held, &at(close), opened)
}

/// F lost 110 on the first day. The price has not moved since, and no close
/// ever comes.
#[test]
fn an_old_loss_does_not_stop_a_follower_again() {
    let start = one_to_one();
    let setup = setup(&[Follower {
        daily_loss: dec!(100),
        ..start.followers[0].clone()
    }]);
    let losses = |held: &[Held], day| BTreeMap::from([(account("F"), pnl(held, dec!(89), day))]);
    let book = bought();
    let (mut setup, stopped) = stop_for_loss(&setup, &losses(&book.held, day(0)), day(0));
    assert_eq!(stopped, [account("F")]);

    let mut held = book.held;
    for day in [day(1), day(2), day(3)] {
        held = start_day(&held, &unknown(), &at(dec!(89)), day);
        setup = resume(&setup, day).0;
        let (after, stopped) = stop_for_loss(&setup, &losses(&held, day), day);
        assert_eq!((stopped, pnl(&held, dec!(89), day)), (vec![], dec!(0)));
        setup = after;
    }
}

#[test]
fn the_close_counts_more_than_the_last_price() {
    let held = start_day(&bought().held, &at(dec!(90)), &at(dec!(89)), day(1));

    assert_eq!(pnl(&held, dec!(89), day(1)), dec!(-10));
}

#[test]
fn a_close_that_comes_later_the_same_day_counts() {
    let held = closes_come(&morning(&bought()), dec!(90), &open_market());

    assert_eq!(pnl(&held, dec!(89), day(1)), dec!(-10));
}

/// Units that were bought or sold before the close came. What was carried
/// counts from the close, and what was bought today from its own price.
#[test]
fn a_late_close_moves_only_what_was_carried() {
    let book = morning(&bought());
    let cases = [
        // 10 from 90, and 10 from 95.
        (Side::Buy, 10, dec!(95), dec!(-10) + dec!(-60)),
        // 4 sold at 95, and 6 still open.
        (Side::Sell, 4, dec!(95), dec!(20) + dec!(-6)),
        // All sold at 95.
        (Side::Sell, 10, dec!(95), dec!(50)),
        // Turned: 5 are short from 95.
        (Side::Sell, 15, dec!(95), dec!(50) + dec!(30)),
    ];
    for (side, units, price, expected) in cases {
        let book = traded(&book, side, units, price);

        let held = closes_come(&book, dec!(90), &open_market());

        let result = pnl(&held, dec!(89), day(1));
        assert_eq!(result, expected, "{side:?} {units}");
    }
}

/// The parts that are booked and open are right too, not only their sum.
#[test]
fn a_late_close_books_what_was_sold_again() {
    let book = traded(&morning(&bought()), Side::Sell, 4, dec!(95));
    assert_eq!(book.held[0].realised_today, dec!(-20));

    let held = closes_come(&book, dec!(90), &open_market());

    assert_eq!(held[0].realised_today, dec!(20));
    assert_eq!(held[0].day_base_price, dec!(90));
    assert_eq!(held[0].average_price, dec!(100));
}

/// Around midnight a broker can still list the close of the day before.
#[test]
fn a_close_can_change_until_the_market_opens() {
    let morning = Book {
        held: start_day(&bought().held, &at(dec!(95)), &unknown(), day(1)),
        ..bought()
    };

    let before = closes_come(&morning, dec!(90), &closed_markets());
    let after = closes_come(&morning, dec!(90), &open_market());

    assert_eq!(before[0].day_base_price, dec!(90));
    assert_eq!(after, morning.held);
}

/// The first close that comes in the open market is the last one that counts.
#[test]
fn a_late_close_is_taken_once_when_the_market_is_open() {
    let first = closes_come(&morning(&bought()), dec!(90), &open_market());

    let again = with_closes(&first, &at(dec!(80)), &open_market());

    assert_eq!(again, first);
}

#[test]
fn a_close_says_nothing_about_units_that_were_bought_today() {
    let book = bought();
    assert_eq!(closes_come(&book, dec!(50), &closed_markets()), book.held);
    let none = with_closes(&morning(&book).held, &at(dec!(0)), &closed_markets());
    assert_eq!(none, morning(&book).held);
}

/// Nobody knows at what price they went, so they count nowhere.
#[test]
fn units_that_are_gone_have_no_close() {
    let gone = on_units_gone(&morning(&bought()), &account("F"), &key("I1"), 4);
    let expired = on_expired(&morning(&bought()), &key("I1").instrument);

    let some = closes_come(&gone, dec!(90), &open_market());
    let none = closes_come(&expired, dec!(90), &open_market());

    assert_eq!(pnl(&some, dec!(89), day(1)), dec!(-4));
    assert_eq!(pnl(&none, dec!(89), day(1)), dec!(0));
}

/// A fill can come before anything else of a new day.
#[test]
fn a_fill_starts_the_day_when_nobody_did() {
    let book = traded(&bought(), Side::Sell, 4, dec!(95));

    let held = closes_come(&book, dec!(90), &open_market());

    assert_eq!(pnl(&held, dec!(89), day(1)), dec!(14));
}

/// Nothing of it counts from a price, until F trades again.
#[test]
fn a_row_that_holds_nothing_has_no_new_day() {
    let empty = traded(&bought(), Side::Sell, 10, dec!(95));

    let held = start_day(&empty.held, &at(dec!(90)), &unknown(), day(2));

    assert_eq!(held, empty.held);
    assert_eq!(pnl(&held, dec!(89), day(2)), dec!(0));
    let again = step(&lead_holds(0), &one_to_one(), &order("C", Side::Buy, 5));
    let book = Book { held, ..empty };
    let book = on_copy_filled(&book, &again.copies[0], 5, dec!(90), dec!(1), day(2));
    assert_eq!(pnl(&book.held, dec!(89), day(2)), dec!(-5));
    let row = &book.held[0];
    let start = (row.day, row.realised_today, row.carried.as_ref());
    assert_eq!(start, (day(2), dec!(0), None));
}
