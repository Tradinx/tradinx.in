//! Orders of the lead that are heard only after the user has pressed "Done".
//! Their units are in the position that was taken over, so they must not count a
//! second time.

mod common;

use common::hand::*;
use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{on_copy_ended, take_lead_position, Book, CopyKind, LeadOrder, NotYet, Side};
use Side::{Buy, Sell};

fn first() -> LeadOrder {
    ended(order("A", Buy, 10))
}

fn done(book: &Book, net: i64, orders: &[LeadOrder]) -> Book {
    take_lead_position(book, &i1(), net, orders, today()).expect("nothing is on its way")
}

/// The user presses "Exit now", and it fills.
fn exited(book: &Book) -> Book {
    let (book, exit) = pressed(book, "hand");
    on_copy_ended(&fill(&book, &exit, exit.units), &exit.id)
}

/// The lead's order is heard, and all copies fill. Gives how many there were.
fn heard(book: &Book, order: &LeadOrder) -> (Book, usize) {
    let step = step(book, &one_to_one(), order);
    let settled = step
        .copies
        .iter()
        .fold(step.book, |book, copy| settle(&book, copy));
    (settled, step.copies.len())
}

/// The lead and what F holds, by both ways.
fn all(book: &Book) -> (i64, (i64, i64)) {
    (net(book, &i1()), parts(book))
}

#[test]
fn a_sale_that_is_heard_after_done_opens_no_short_position() {
    let sold = ended(order("C", Sell, 10));
    let book = done(&both_hold(), 0, &[first(), sold.clone()]);
    assert_eq!(all(&book), (0, (0, 10)));

    assert_eq!(heard(&book, &sold), (book.clone(), 0));
    let flat = exited(&book);
    let (after, copies) = heard(&flat, &sold);

    assert_eq!((all(&after), copies), ((0, (0, 0)), 0));
}

#[test]
fn a_purchase_that_is_heard_after_done_is_not_copied() {
    let bought = ended(order("D", Buy, 5));
    let book = done(&both_hold(), 15, &[first(), bought.clone()]);

    let (book, copies) = heard(&book, &bought);
    assert_eq!((all(&book), copies), ((15, (10, 0)), 0));

    let (book, _) = heard(&book, &ended(order("E", Sell, 5)));
    let (book, _) = heard(&book, &ended(order("G", Sell, 10)));
    assert_eq!(all(&book), (0, (0, 0)));
}

/// It could not be told from a new one when it gets its ID.
#[test]
fn done_waits_for_the_id_of_a_filled_order() {
    let bought = ended(order("D", Buy, 5));
    for id in [None, Some(String::new())] {
        let nameless = LeadOrder {
            order_id: id,
            ..bought.clone()
        };
        let orders = [first(), nameless.clone()];
        let taken = take_lead_position(&both_hold(), &i1(), 15, &orders, today());
        assert_eq!(taken, Err(NotYet::UnknownOrder));

        // One that has not filled, or is for something else, is no reason.
        let open = LeadOrder {
            filled_units: 0,
            ..nameless.clone()
        };
        let other = LeadOrder {
            key: key("I2"),
            ..nameless
        };
        assert!(take_lead_position(&both_hold(), &i1(), 15, &[open, other], today()).is_ok());
    }
}

/// 4 of the sale were counted before, 6 came later, and it goes on after "Done".
#[test]
fn only_what_an_order_fills_after_done_is_copied() {
    let (book, _) = heard(&both_hold(), &order("C", Sell, 4));
    assert_eq!(all(&book), (6, (6, 0)));
    let book = exited(&done(&book, 0, &[order("C", Sell, 10)]));
    assert_eq!(all(&book), (0, (0, 0)));

    let (book, _) = heard(&book, &order("C", Sell, 10));
    assert_eq!(all(&book), (0, (0, 0)));
    let (book, _) = heard(&book, &ended(order("C", Sell, 13)));
    assert_eq!(all(&book), (-3, (-3, 0)));
    let (book, _) = heard(&book, &ended(order("E", Buy, 3)));
    assert_eq!(all(&book), (0, (0, 0)));
}

/// The same for one that adds: what it opened before counts as copied already.
#[test]
fn an_order_that_adds_goes_on_after_done() {
    let (book, _) = heard(&lead_holds(0), &order("A", Buy, 5));
    let book = done(&book, 8, &[order("A", Buy, 8)]);
    assert_eq!(all(&book), (8, (5, 0)));

    let (book, _) = heard(&book, &ended(order("A", Buy, 10)));
    assert_eq!(all(&book), (10, (7, 0)));
    let (book, _) = heard(&book, &ended(order("E", Sell, 10)));
    assert_eq!(all(&book), (0, (0, 0)));
}

/// Nobody has pressed "Done" for that position.
#[test]
fn an_order_of_another_position_is_still_copied() {
    let other = LeadOrder {
        key: key("I2"),
        ..ended(order("X", Buy, 5))
    };
    let book = done(&both_hold(), 0, &[first(), other.clone()]);

    let step = step(&book, &one_to_one(), &other);

    let entries: Vec<_> = step
        .copies
        .iter()
        .map(|copy| (&copy.kind, copy.units))
        .collect();
    assert!(
        matches!(entries[..], [(CopyKind::Entry { .. }, 5)]),
        "{entries:?}"
    );
}

/// Nothing new has filled, so what is due when it ends is still to come.
#[test]
fn an_order_that_was_counted_stays_as_it_was() {
    let (book, _) = heard(&both_hold(), &order("C", Sell, 4));
    let before = book.lead_orders.clone();

    let book = done(&book, 6, &[first(), ended(order("C", Sell, 4))]);

    assert_eq!(book.lead_orders, before);
}

/// F copies a third, so the first lot of the sale is less than one lot for it.
/// That goes when the order ends, also when "Done" came between.
#[test]
fn what_is_due_at_the_end_of_an_order_is_still_due() {
    let lots = |id: &str, side: Side, lots: i64| LeadOrder {
        lot_size: 75,
        ..order(id, side, lots * 75)
    };
    let setup = setup(&[follower("F", times(dec!(0.34)))]);
    let bought = [ended(lots("A", Buy, 6)), lots("C", Sell, 1)];
    let before = run(&lead_holds(0), &setup, &bought);
    assert_eq!(all(&before), (5 * 75, (2 * 75, 0)));
    let sold = lots("C", Sell, 2);

    let book = done(&before, 4 * 75, std::slice::from_ref(&sold));
    let after = run(&book, &setup, &[ended(sold)]);

    assert_eq!(all(&after), (4 * 75, (75, 0)));
}
