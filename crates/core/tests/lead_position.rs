//! The lead's position next to what its orders have added up to.

mod common;

use common::*;
use tradinx_core::{lead_differs, Book, LeadDiffers, PositionKey, Product};

fn differs(instrument: &str, expected: i64, held: i64) -> LeadDiffers {
    LeadDiffers {
        key: key(instrument),
        expected,
        held,
    }
}

fn book(nets: &[(&str, i64)]) -> Book {
    let nets: Vec<_> = nets.iter().map(|(id, net)| (key(id), *net)).collect();
    Book::begin("S1", &[], &nets)
}

#[test]
fn the_same_position_differs_in_nothing() {
    let book = book(&[("I1", 75), ("I2", -150), ("I3", 0)]);
    let positions = [(key("I2"), -150), (key("I1"), 75), (key("I4"), 0)];

    assert_eq!(lead_differs(&book, &positions), []);
}

#[test]
fn units_the_book_does_not_know_and_units_that_are_gone() {
    let book = book(&[("I1", 75), ("I2", 75), ("I3", 75)]);
    let positions = [(key("I1"), 150), (key("I2"), 0), (key("I4"), -75)];

    let expected = [
        differs("I1", 75, 150),
        differs("I2", 75, 0),
        differs("I3", 75, 0),
        differs("I4", 0, -75),
    ];
    assert_eq!(lead_differs(&book, &positions), expected);
}

/// A broker may list one position in two rows.
#[test]
fn rows_of_one_position_are_added_up() {
    let positions = [(key("I1"), 50), (key("I1"), 25)];

    assert_eq!(lead_differs(&book(&[("I1", 75)]), &positions), []);
}

/// A delivery position becomes a holding overnight. It is never copied.
#[test]
fn products_that_are_not_copied_do_not_count() {
    let of = |product| PositionKey {
        product,
        ..key("I1")
    };
    let nets = [(of(Product::Delivery), 10), (of(Product::Mtf), 10)];
    let bought = Book::begin("S1", &[], &nets);

    assert_eq!(lead_differs(&bought, &[]), []);
    assert_eq!(lead_differs(&book(&[]), &nets), []);
}
