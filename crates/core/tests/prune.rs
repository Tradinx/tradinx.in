//! What leaves a book at the start of a day.

mod common;

use chrono::{Days, NaiveDate};
use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{
    catch_up, on_copy_ended, on_copy_filled, on_exit_unknown, on_late_fill, plan_exit, prune,
    start_day, Book, CatchUp, Copy, Follower, FollowerState, Held, LeadOrder, Setup, Side,
};
use Side::{Buy, Sell};

const LONG_AGO: &str = "20270104";
const YESTERDAY: &str = "20270114";

fn dated(day: &str, order: LeadOrder) -> LeadOrder {
    let id = order.order_id.as_deref().unwrap();
    LeadOrder {
        order_id: Some(format!("{day}-{id}")),
        ..order
    }
}

/// The lead buys and sells 10 units on this day, and so does F.
fn round_trip(book: &Book, day: &str) -> Book {
    let orders = [
        dated(day, ended(order("A", Buy, 10))),
        dated(day, ended(order("B", Sell, 10))),
    ];
    run(book, &one_to_one(), &orders)
}

fn morning(book: &Book, day: NaiveDate) -> Book {
    Book {
        held: start_day(&book.held, &Default::default(), &Default::default(), day),
        ..book.clone()
    }
}

fn ids(book: &Book) -> Vec<&str> {
    let orders = book.lead_orders.iter();
    orders.map(|(id, _)| id.as_str()).collect()
}

#[test]
fn a_finished_round_trip_leaves_nothing() {
    let book = round_trip(&lead_holds(0), LONG_AGO);
    assert_eq!((book.lead_orders.len(), book.planned.len()), (2, 2));
    let tomorrow = today() + Days::new(1);

    let after = prune(&morning(&book, tomorrow), tomorrow);

    assert_eq!(after, Book::begin("S1", &[], &[]));
}

/// A broker can go on showing the orders of its last day until it opens again.
/// One that the book has forgotten would count as a new fill.
#[test]
fn the_orders_of_the_last_week_stay_with_their_plans() {
    let book = round_trip(&lead_holds(0), YESTERDAY);

    let after = prune(&book, today());

    assert_eq!(after.lead_orders, book.lead_orders);
    assert_eq!(after.planned, book.planned);
    for id in ["A", "B"] {
        let side = if id == "A" { Buy } else { Sell };
        let again = dated(YESTERDAY, ended(order(id, side, 10)));
        assert_eq!(step(&after, &one_to_one(), &again).copies, vec![]);
    }
}

#[test]
fn orders_of_today_and_without_a_day_stay() {
    let book = round_trip(&lead_holds(0), "20270115");
    let book = run(&book, &one_to_one(), &[ended(order("X", Buy, 5))]);

    let after = prune(&book, today());

    assert_eq!(after.lead_orders, book.lead_orders);
    assert_eq!(after.planned, book.planned);
}

#[test]
fn an_order_whose_units_are_held_stays() {
    let setup = one_to_one();
    let bought = dated(LONG_AGO, ended(order("A", Buy, 10)));
    let book = run(&lead_holds(0), &setup, &[bought]);

    let after = prune(&book, today());

    assert_eq!(after, book);
}

/// F is behind the lead: it holds units for an order that has no layer.
#[test]
fn an_order_with_only_a_share_stays() {
    let setup = one_to_one();
    let bought = dated(LONG_AGO, ended(order("A", Buy, 10)));
    let book = run(&lead_holds(0), &setup, &[bought]);
    let stopped = Setup {
        followers: vec![Follower {
            state: FollowerState::Stopped,
            ..setup.followers[0].clone()
        }],
        ..setup
    };
    let sold = dated(LONG_AGO, ended(order("B", Sell, 10)));
    let book = run(&book, &stopped, &[sold]);
    assert!(book.lead_layers.is_empty());

    let after = prune(&book, today());

    assert_eq!(ids(&after), [format!("{LONG_AGO}-A")]);
    assert_eq!(after.held, book.held);
}

/// The one lot that is due at the end of an order needs the order and its plan.
#[test]
fn an_exit_that_is_not_worked_out_keeps_what_it_needs() {
    let half = setup(&[follower("F", times(dec!(0.5)))]);
    let bought = dated(LONG_AGO, ended(order("A", Buy, 10)));
    let book = run(&lead_holds(0), &half, &[bought]);
    let sold = dated(LONG_AGO, ended(order("B", Sell, 1)));
    let step = step(&book, &half, &sold);

    let after = prune(&step.book, today());

    assert_eq!(plan_exit(&after, &step.copies[0]).1, 1);
    assert_eq!(after.exiting, step.book.exiting);
}

#[test]
fn an_order_that_an_entry_waits_for_stays() {
    let step = step(
        &lead_holds(0),
        &one_to_one(),
        &dated(LONG_AGO, order("A", Buy, 10)),
    );
    // The lead has closed it again, and the entry still waits.
    let gone = Book {
        lead_layers: vec![],
        still_held: vec![],
        ..step.book
    };

    let after = prune(&gone, today());

    assert_eq!(ids(&after), [format!("{LONG_AGO}-A")]);
}

/// A broker corrects an order after its end. The lot at the end of B was sold.
#[test]
fn an_order_that_grows_after_its_end_gives_no_second_lot() {
    let half = setup(&[follower("F", times(dec!(0.5)))]);
    let bought = dated(YESTERDAY, ended(order("A", Buy, 10)));
    let sold = |units| dated(YESTERDAY, ended(order("B", Sell, units)));
    let book = run(&lead_holds(0), &half, &[bought, sold(4)]);
    assert_eq!(held_by_f(&book), 3);

    let after = prune(&book, today());

    assert_eq!(held_by_f(&run(&after, &half, &[sold(5)])), 3);
}

#[test]
fn an_order_that_grows_after_its_end_gives_no_entry_for_a_new_size() {
    let bought = |units| dated(YESTERDAY, ended(order("A", Buy, units)));
    let sold = dated(YESTERDAY, ended(order("B", Sell, 10)));
    let double = setup(&[follower("F", times(dec!(2)))]);
    let book = run(&lead_holds(0), &double, &[bought(10), sold]);

    let after = prune(&book, today());

    assert_eq!(held_by_f(&run(&after, &one_to_one(), &[bought(11)])), 0);
}

/// It was open when the service was stopped, and no end of it ever came.
#[test]
fn an_old_order_that_never_ended_is_over() {
    let setup = one_to_one();
    let bought = dated(LONG_AGO, order("A", Buy, 10));
    let unfilled = dated(LONG_AGO, order("C", Buy, 0));
    let book = run(&lead_holds(0), &setup, &[bought, unfilled]);

    let after = prune(&book, today());

    assert_eq!(ids(&after), [format!("{LONG_AGO}-A")]);
    assert!(after.lead_orders[0].1.is_done);
}

#[test]
fn an_old_order_that_never_ended_leaves_no_plan() {
    let setup = one_to_one();
    let bought = dated(LONG_AGO, order("A", Buy, 10));
    let sold = dated(LONG_AGO, order("B", Sell, 10));
    let book = run(&lead_holds(0), &setup, &[bought, sold]);

    let after = prune(&book, today());

    assert_eq!((ids(&after).len(), after.planned), (0, vec![]));
}

/// Only the lead has units of it, because F copies later.
#[test]
fn an_order_with_only_a_layer_stays() {
    let bought = dated(LONG_AGO, ended(order("A", Buy, 10)));
    let book = run(&lead_holds(0), &setup(&[]), &[bought]);

    assert_eq!(prune(&book, today()), book);
}

/// Its end can still come with the first list of orders, and gives the last
/// exit then.
#[test]
fn an_order_of_yesterday_can_still_end() {
    let half = setup(&[follower("F", times(dec!(0.5)))]);
    let bought = dated(YESTERDAY, ended(order("A", Buy, 10)));
    let sold = dated(YESTERDAY, order("B", Sell, 1));
    let book = run(&lead_holds(0), &half, &[bought, sold.clone()]);
    assert_eq!(held_by_f(&book), 5);

    let after = prune(&book, today());

    assert_eq!(held_by_f(&run(&after, &half, &[ended(sold)])), 4);
}

/// Also when it comes to 0: a price of today can still be corrected.
#[test]
fn an_empty_row_stays_until_its_day_is_over() {
    let book = round_trip(&lead_holds(0), LONG_AGO);
    assert_eq!(
        (book.held[0].units, book.held[0].realised_today),
        (0, dec!(0))
    );
    let tomorrow = today() + Days::new(1);

    let same_day = prune(&morning(&book, today()), today());
    let next_day = prune(&morning(&book, tomorrow), tomorrow);

    assert_eq!(same_day.held, book.held);
    assert_eq!(next_day.held, vec![]);
}

#[test]
fn a_row_stays_while_a_copy_of_it_is_open() {
    let step = step(&lead_holds(0), &one_to_one(), &order("A", Buy, 10));
    let entry = &step.copies[0];
    let part = on_copy_filled(&step.book, entry, 10, dec!(100), dec!(1), today());
    let empty = tradinx_core::on_units_gone(&part, &account("F"), &key("I1"), 0);
    assert_eq!(empty.waiting.len(), 1);

    let tomorrow = today() + Days::new(1);
    assert_eq!(prune(&empty, tomorrow).held, empty.held);
}

/// F holds nothing, and an exit of it is on its way or nobody knows its end.
#[test]
fn a_row_stays_while_an_exit_of_it_is_open() {
    let bought = ended(order("A", Buy, 10));
    let book = run(&lead_holds(0), &one_to_one(), &[bought]);
    let step = step(&book, &one_to_one(), &order("B", Sell, 10));
    let (book, units) = plan_exit(&step.book, &step.copies[0]);
    let exit = Copy {
        units,
        ..step.copies[0].clone()
    };
    let lost = on_exit_unknown(&book, &exit);
    let nothing = |book: &Book| Book {
        held: vec![Held {
            units: 0,
            shares: vec![],
            ..book.held[0].clone()
        }],
        ..book.clone()
    };

    for book in [nothing(&book), nothing(&lost)] {
        let tomorrow = today() + Days::new(1);
        assert_eq!(prune(&book, tomorrow).held, book.held);
    }
}

/// The account lost its units, and the lead still holds its own. The row is of
/// yesterday, because it holds nothing.
#[test]
fn a_row_with_a_share_stays() {
    let bought = ended(order("A", Buy, 10));
    let book = run(&lead_holds(0), &one_to_one(), &[bought]);
    let ahead = Book {
        held: vec![Held {
            units: 0,
            ..book.held[0].clone()
        }],
        ..book
    };

    let tomorrow = today() + Days::new(1);
    assert_eq!(prune(&ahead, tomorrow).held, ahead.held);
}

/// An entry that was given up fills when its order is forgotten. Only the fill
/// counts, so the follower owes the same units.
#[test]
fn a_late_fill_of_a_forgotten_order_still_counts() {
    let bought = step(
        &lead_holds(0),
        &one_to_one(),
        &dated(LONG_AGO, ended(order("A", Buy, 10))),
    );
    let entry = &bought.copies[0];
    let given_up = on_copy_ended(&bought.book, &entry.id);
    let sold = dated(LONG_AGO, ended(order("B", Sell, 10)));
    let whole = run(&given_up, &one_to_one(), &[sold]);
    let pruned = prune(&whole, today());
    assert_eq!(ids(&pruned), Vec::<&str>::new());

    let late = |book: &Book| on_late_fill(book, entry, 10, dec!(100), dec!(1), today()).book;
    let (whole, pruned) = (late(&whole), late(&pruned));

    assert_eq!(
        (pruned.held.clone(), held_by_f(&pruned)),
        (whole.held.clone(), 10)
    );
    let due = |book: &Book| catch_up(book, &one_to_one(), &account("F"), &key("I1"), "c", now());
    let units = |book: &Book| match due(book) {
        CatchUp::Exit(exit) => plan_exit(&exit.0, &exit.1).1,
        _ => 0,
    };
    assert_eq!((units(&whole), units(&pruned)), (10, 10));
}
