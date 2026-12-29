//! Units that go only by hand, for F in I1.

use tradinx_core::{
    catch_up, exit_by_hand, open_units, plan_exit, take_lead_position, units_by_hand, Book,
    CatchUp, Copy, OpenUnits, PositionKey, Setup, Side,
};

use super::*;

pub fn i1() -> PositionKey {
    key("I1")
}

/// F and the lead hold 10 units, bought with one order.
pub fn both_hold() -> Book {
    let bought = [ended(order("A", Side::Buy, 10))];
    run(&lead_holds(0), &one_to_one(), &bought)
}

pub fn taken(book: &Book, net: i64) -> Book {
    take_lead_position(book, &i1(), net, &[], today()).expect("nothing is on its way")
}

/// What F holds that rules may exit, and what goes only by hand.
pub fn parts(book: &Book) -> (i64, i64) {
    let by_hand = units_by_hand(book, &account("F"), &i1());
    (held_by_f(book), by_hand)
}

pub fn open(book: &Book, setup: &Setup) -> OpenUnits {
    open_units(book, Some(setup), &account("F"), &i1())
}

pub fn left(book: &Book) -> i64 {
    open(book, &one_to_one()).left
}

/// A login, `Ready`, a new start and a market that opens all ask this.
pub fn asked(book: &Book) -> CatchUp {
    catch_up(book, &one_to_one(), &account("F"), &i1(), "asked", now())
}

/// The user presses "Exit now". The exit is worked out.
pub fn pressed(book: &Book, id: &str) -> (Book, Copy) {
    let (book, copy) =
        exit_by_hand(book, &account("F"), &i1(), id, now()).expect("there is something to exit");
    let (book, units) = plan_exit(&book, &copy);
    (book, Copy { units, ..copy })
}
