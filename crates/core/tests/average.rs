//! Average prices that the broker corrects after the units were counted. The
//! money must end as if the right price had been there from the start.

mod common;

use std::collections::BTreeMap;

use chrono::Days;
use common::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    day_pnl, on_average_changed, on_copy_filled, plan_exit, Book, Copy, InstrumentId, Side,
};
use Side::{Buy, Sell};

const FACTOR: Decimal = dec!(0.1);

fn filled(book: &Book, copy: &Copy, units: i64, price: Decimal) -> Book {
    on_copy_filled(book, copy, units, price, FACTOR, today())
}

/// The copy after it was counted with this price.
fn counted(copy: &Copy, units: i64, price: Decimal) -> Copy {
    Copy {
        filled_units: units,
        average_price: Some(price),
        ..copy.clone()
    }
}

fn entry(book: &Book, id: &str, side: Side, units: i64) -> (Book, Copy) {
    let step = step(book, &one_to_one(), &order(id, side, units));
    let last = step.copies.last().unwrap().clone();
    (step.book, last)
}

fn pnl_at(book: &Book, price: Decimal) -> Decimal {
    let prices = BTreeMap::from([(InstrumentId("I1".into()), price)]);
    day_pnl(&book.held, &account("F"), &prices, today())
}

/// F has 75 for 101, which turn out to have cost 99.
fn bought() -> (Book, Copy) {
    let (book, copy) = entry(&lead_holds(0), "A", Buy, 75);
    let book = filled(&book, &copy, 75, dec!(101));
    (book, counted(&copy, 75, dec!(101)))
}

#[test]
fn an_entry_gets_the_right_average() {
    for side in [Buy, Sell] {
        let (before, copy) = entry(&lead_holds(0), "A", side, 75);
        let wrong = filled(&before, &copy, 75, dec!(101));
        let copy_then = counted(&copy, 75, dec!(101));

        let book = on_average_changed(&wrong, &copy_then, dec!(99), today());

        assert_eq!(book, filled(&before, &copy, 75, dec!(99)));
    }
}

#[test]
fn it_only_moves_its_own_part_of_what_is_held() {
    let (book, copy) = bought();
    let (book, other) = entry(&book, "B", Buy, 25);
    let book = filled(&book, &other, 25, dec!(105));

    let book = on_average_changed(&book, &copy, dec!(99), today());

    assert_eq!(book.held[0].average_price, dec!(100.5));
    assert_eq!(book.held[0].day_base_price, dec!(100.5));
    // 75 from 99 and 25 from 105.
    assert_eq!(pnl_at(&book, dec!(110)), dec!(95));
}

/// 50 of the 75 are sold for 110 before the right price arrives.
#[test]
fn what_was_sold_since_is_booked_again() {
    let (book, copy) = bought();
    let (book, exit) = entry(&book, "B", Sell, 50);
    let (book, units) = plan_exit(&book, &exit);
    let book = filled(&book, &exit, units, dec!(110));

    let book = on_average_changed(&book, &copy, dec!(99), today());

    assert_eq!((units, book.held[0].units), (50, 25));
    assert_eq!(book.held[0].average_price, dec!(99));
    assert_eq!(pnl_at(&book, dec!(110)), dec!(82.5));
}

#[test]
fn an_exit_books_the_right_gain() {
    for (opens, closes, gain) in [(Buy, Sell, dec!(150)), (Sell, Buy, dec!(-150))] {
        let (book, copy) = entry(&lead_holds(0), "A", opens, 75);
        let book = filled(&book, &copy, 75, dec!(100));
        let (book, exit) = entry(&book, "B", closes, 75);
        let (book, _) = plan_exit(&book, &exit);
        let book = filled(&book, &exit, 75, dec!(101));

        let exit = counted(&exit, 75, dec!(101));
        let book = on_average_changed(&book, &exit, dec!(120), today());

        assert_eq!(book.held[0].realised_today, gain);
    }
}

/// The new day counts from the last close, and has booked nothing of the old.
#[test]
fn on_a_later_day_only_the_average_changes() {
    let (book, copy) = bought();
    let yesterday = today() - Days::new(1);

    let book = on_average_changed(&book, &copy, dec!(99), yesterday);

    let row = &book.held[0];
    assert_eq!(
        (row.average_price, row.day_base_price),
        (dec!(99), dec!(101))
    );
    assert_eq!(row.realised_today, dec!(0));
}

#[test]
fn the_same_average_or_nothing_filled_changes_nothing() {
    let (book, copy) = bought();
    assert_eq!(on_average_changed(&book, &copy, dec!(101), today()), book);
    let unfilled = Copy {
        filled_units: 0,
        average_price: None,
        ..copy
    };
    assert_eq!(on_average_changed(&book, &unfilled, dec!(9), today()), book);
}
