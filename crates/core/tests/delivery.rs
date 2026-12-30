//! Shares that are held overnight. Nobody is short in them.

mod common;

use common::*;
use tradinx_core::{Book, CopyKind, LeadOrder, PositionKey, Product, Segment, Side};
use Side::{Buy, Sell};

fn shares() -> PositionKey {
    PositionKey {
        product: Product::Delivery,
        ..key("I1")
    }
}

fn of_shares(id: &str, side: Side, filled: i64) -> LeadOrder {
    LeadOrder {
        key: shares(),
        segment: Some(Segment::IntradayStocks),
        ..order(id, side, filled)
    }
}

fn started(position: i64) -> Book {
    Book::begin("S1", &[], &[(shares(), position)])
}

/// What the lead has bought and what F holds.
fn units(book: &Book) -> (i64, i64) {
    (net(book, &shares()), held(book, "F", &shares()))
}

#[test]
fn a_buy_and_its_sale_are_copied() {
    let bought = run(&started(0), &one_to_one(), &[of_shares("A", Buy, 10)]);
    assert_eq!(units(&bought), (10, 10));
    let half = run(&bought, &one_to_one(), &[of_shares("B", Sell, 5)]);
    assert_eq!(units(&half), (5, 5));
    let sold = run(&half, &one_to_one(), &[of_shares("C", Sell, 5)]);
    assert_eq!(units(&sold), (0, 0));
}

/// The lead has them from before the start.
#[test]
fn a_sale_of_other_shares_copies_nothing() {
    let sale = step(&started(0), &one_to_one(), &of_shares("A", Sell, 50));

    assert_eq!((sale.copies.len(), units(&sale.book)), (0, (0, 0)));
    let fill = sale.fill.unwrap();
    assert_eq!((fill.units, fill.opens, fill.closes), (50, 0, 0));
    // It does not stand in the way of what comes after it.
    let bought = run(&sale.book, &one_to_one(), &[of_shares("B", Buy, 10)]);
    assert_eq!(units(&bought), (10, 10));
}

#[test]
fn a_sale_of_more_than_was_bought_sells_all_that_is_copied() {
    let bought = run(&started(0), &one_to_one(), &[of_shares("A", Buy, 10)]);
    let sale = step(&bought, &one_to_one(), &of_shares("B", Sell, 50));

    let [exit] = &sale.copies[..] else {
        panic!("{:?}", sale.copies);
    };
    assert!(matches!(exit.kind, CopyKind::Exit { .. }));
    assert_eq!(units(&settle_all(&sale)), (0, 0));
}

/// The last ones that were bought are the first that go.
#[test]
fn shares_that_the_lead_bought_today_before_the_start_are_sold_last() {
    let bought = run(&started(10), &one_to_one(), &[of_shares("A", Buy, 10)]);
    assert_eq!(units(&bought), (20, 10));
    let half = run(&bought, &one_to_one(), &[of_shares("B", Sell, 10)]);
    assert_eq!(units(&half), (10, 0));
    let rest = step(&half, &one_to_one(), &of_shares("C", Sell, 10));
    assert_eq!((rest.copies.len(), units(&rest.book)), (0, (0, 0)));
}

/// It had sold shares from before that day, and an older version saved that too.
#[test]
fn a_position_below_0_counts_as_none() {
    let old = Book {
        lead_net: vec![(shares(), -10)],
        ..started(0)
    };
    for book in [started(-10), old] {
        let bought = run(&book, &one_to_one(), &[of_shares("A", Buy, 10)]);
        assert_eq!(units(&bought), (10, 10));
    }
}
