//! Units that the lead does not hold any more, by who takes care of them.

mod common;

use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{
    on_exit_dropped, on_exit_failed, on_exit_unknown, on_late_fill, open_units, plan_exit,
    units_due, units_too_many, Book, Copy, FollowerState, LeadOrder, OpenUnits, OrderState, Setup,
    Side,
};
use Side::{Buy, Sell};

const LOT: i64 = 75;

fn lots(id: &str, side: Side, lots: i64) -> LeadOrder {
    LeadOrder {
        lot_size: LOT,
        ..ended(order(id, side, lots * LOT))
    }
}

fn stopped() -> Setup {
    let mut setup = one_to_one();
    setup.followers[0].state = FollowerState::Stopped;
    setup
}

fn open(book: &Book, setup: &Setup) -> OpenUnits {
    open_units(book, Some(setup), &account("F"), &key("I1"))
}

fn left(units: i64) -> OpenUnits {
    OpenUnits {
        left: units,
        ..OpenUnits::default()
    }
}

fn exiting(units: i64) -> OpenUnits {
    OpenUnits {
        exiting: units,
        ..OpenUnits::default()
    }
}

/// F holds what the lead has bought.
fn holding(units: i64) -> Book {
    run(&lead_holds(0), &one_to_one(), &[lots("A", Buy, units)])
}

/// The lead sells, and the exit has its units.
fn sold(book: &Book, id: &str, units: i64) -> (Book, Copy) {
    let step = step(book, &one_to_one(), &lots(id, Sell, units));
    let exit = &step.copies[0];
    let (book, units) = plan_exit(&step.book, exit);
    let exit = Copy {
        units,
        ..exit.clone()
    };
    (book, exit)
}

#[test]
fn an_exit_takes_care_of_its_units_until_it_ends() {
    let setup = one_to_one();
    assert_eq!(open(&holding(2), &setup), left(0));
    let (book, exit) = sold(&holding(2), "B", 1);
    assert_eq!(open(&book, &setup), exiting(75));
    assert_eq!(open(&fill(&book, &exit, 75), &setup), left(0));
    assert_eq!(open(&on_exit_failed(&book, &exit), &setup), left(75));
    let lost = on_exit_unknown(&book, &exit);
    let doubt = OpenUnits {
        in_doubt: vec![(exit.id.clone(), 75)],
        ..OpenUnits::default()
    };
    assert_eq!(open(&lost, &setup), doubt);
}

/// One that copies gets the next exit for whatever is still owed.
#[test]
fn an_exit_takes_only_its_own_units_when_none_follows() {
    let (book, first) = sold(&holding(3), "B", 1);
    let book = on_exit_failed(&book, &first);
    let (book, _) = sold(&book, "C", 1);
    assert_eq!(open(&book, &one_to_one()), exiting(150));
    assert_eq!(open(&book, &stopped()), exiting(150), "it was planned so");

    let (book, first) = sold(&holding(3), "B", 1);
    let step = step(&book, &one_to_one(), &lots("C", Sell, 2));
    let dropped = on_exit_dropped(&step.book, &step.copies[0]);
    assert_eq!(open(&dropped, &one_to_one()), exiting(225));
    let two = OpenUnits {
        exiting: 75,
        left: 150,
        ..OpenUnits::default()
    };
    assert_eq!(open(&dropped, &stopped()), two);
    assert_eq!(
        open(&on_exit_failed(&dropped, &first), &stopped()),
        left(225)
    );
}

/// No exit is given for these before the lead has left, also not later.
#[test]
fn closes_that_were_missed_are_open() {
    let missed = run(&holding(3), &stopped(), &[lots("B", Sell, 1)]);
    for setup in [stopped(), one_to_one()] {
        assert_eq!(open(&missed, &setup), left(75));
    }
    let (book, _) = sold(&missed, "C", 1);
    let both = OpenUnits {
        exiting: 75,
        left: 75,
        ..OpenUnits::default()
    };
    assert_eq!(open(&book, &one_to_one()), both);
}

/// A third of the one lot that was closed is no lot, and one is due all the
/// same.
#[test]
fn one_lot_that_was_due_stays_open_when_it_is_not_sold() {
    let third = setup(&[follower("F", times(dec!(0.34)))]);
    let book = run(&lead_holds(0), &third, &[lots("A", Buy, 6)]);
    let sold = step(&book, &third, &lots("B", Sell, 1));
    let exit = &sold.copies[0];
    assert_eq!(open(&on_exit_dropped(&sold.book, exit), &third), left(75));
    let (book, units) = plan_exit(&sold.book, exit);
    assert_eq!(units, 75);
    assert_eq!(units_too_many(&book, exit, 75), 0);
    let exit = Copy {
        units,
        ..exit.clone()
    };
    assert_eq!(open(&on_exit_failed(&book, &exit), &third), left(75));
}

/// The order of the lead goes on, so a lot of it may still come.
#[test]
fn less_than_a_lot_that_is_not_due_is_not_open() {
    let third = setup(&[follower("F", times(dec!(0.34)))]);
    let book = run(&lead_holds(0), &third, &[lots("A", Buy, 6)]);
    let going_on = LeadOrder {
        state: OrderState::PartiallyFilled,
        ..lots("B", Sell, 1)
    };
    let sold = step(&book, &third, &going_on);
    let book = on_exit_dropped(&sold.book, &sold.copies[0]);
    assert_eq!(open(&book, &third), left(0));
}

#[test]
fn a_part_of_a_lot_that_was_not_sold_is_open() {
    let (book, exit) = sold(&holding(2), "B", 1);
    let part = fill(&book, &exit, 30);
    assert_eq!(open(&part, &one_to_one()), exiting(45));
    let exit = Copy {
        filled_units: 30,
        average_price: Some(dec!(100)),
        ..exit
    };
    assert_eq!(units_too_many(&part, &exit, 75), 0);
    let failed = on_exit_failed(&part, &exit);
    assert_eq!(open(&failed, &one_to_one()), left(45));
}

/// The first exit seemed lost and was sent anew. Then its order shows up.
#[test]
fn units_that_were_exited_twice_are_too_many() {
    let (book, first) = sold(&holding(2), "B", 1);
    assert_eq!(units_too_many(&book, &first, 75), 0);
    let ended = on_exit_failed(&book, &first);
    assert_eq!(units_too_many(&ended, &first, 75), 0, "none was sold");
    let exited = fill(&book, &first, 75);
    assert_eq!(units_too_many(&exited, &first, 75), 75, "the lead's own");
}

/// An order from before has closed the unit that the exit was for. The exit
/// still goes, so it closes the one that the lead sells after that.
#[test]
fn a_planned_exit_takes_care_of_as_many_units_as_it_has() {
    let (book, _) = sold(&holding(3), "B", 1);
    let late = Copy {
        id: "late".into(),
        side: Sell,
        ..step(&lead_holds(0), &one_to_one(), &lots("Z", Buy, 1)).copies[0].clone()
    };
    let book = on_late_fill(&book, &late, 75, dec!(100), dec!(1), today()).book;
    assert_eq!(open(&book, &stopped()), left(0));
    let book = run(&book, &stopped(), &[lots("C", Sell, 1)]);
    assert_eq!(open(&book, &stopped()), exiting(75));
    assert_eq!(open(&book, &one_to_one()), exiting(75));
}

/// The position has turned since the exit was given, so it closes nothing.
#[test]
fn an_exit_for_the_other_side_takes_care_of_nothing() {
    let sold = step(&holding(1), &one_to_one(), &lots("B", Sell, 1));
    assert_eq!(open(&sold.book, &stopped()), exiting(75));
    let late = Copy {
        id: "late".into(),
        side: Sell,
        ..step(&lead_holds(0), &one_to_one(), &lots("Z", Buy, 1)).copies[0].clone()
    };
    let late = |units| on_late_fill(&sold.book, &late, units, dec!(100), dec!(1), today()).book;
    let turned = late(150);
    assert_eq!(turned.held[0].units, -75);
    assert_eq!(open(&turned, &stopped()), left(75));
    assert_eq!(open(&turned, &one_to_one()), exiting(75), "the next one");
}

/// F holds three lots and the lead one, and both exits have their units. Then
/// the first one closes two lots.
#[test]
fn nothing_is_due_once_a_late_order_has_closed_it() {
    let (book, first) = sold(&holding(3), "B", 1);
    let ended = on_exit_failed(&fill(&book, &first, 75), &first);
    let (book, second) = sold(&ended, "C", 1);
    assert_eq!((second.units, units_due(&book, &second)), (75, 75));
    let first = Copy {
        filled_units: 75,
        average_price: Some(dec!(100)),
        ..first
    };
    let book = fill(&book, &first, 150);
    assert_eq!((held_by_f(&book), units_due(&book, &second)), (75, 0));
    // Not even a part of what the lead holds.
    let book = fill(&book, &second, 30);
    assert_eq!(units_too_many(&book, &second, 75), 75);
}

#[test]
fn units_in_doubt_are_not_due() {
    let (book, first) = sold(&holding(3), "B", 1);
    let book = on_exit_unknown(&book, &first);
    let (book, second) = sold(&book, "C", 1);
    assert_eq!(units_due(&book, &second), 75);
}

/// 25 units of the last entry never came, so what F keeps is no whole lot. One
/// whole lot of the rest goes all the same.
#[test]
fn a_whole_lot_that_is_owed_is_due_beside_a_part_of_one() {
    let third = setup(&[follower("F", times(dec!(0.34)))]);
    let book = run(&lead_holds(0), &third, &[lots("A", Buy, 3)]);
    let bought = step(&book, &third, &lots("B", Buy, 3));
    let book = fill(&bought.book, &bought.copies[0], 25);
    let sold = step(&book, &third, &lots("C", Sell, 3));
    let exit = &sold.copies[0];
    let (book, units) = plan_exit(&sold.book, exit);
    assert_eq!((held_by_f(&book), units), (100, 75));
    assert_eq!(units_due(&book, exit), 75);
    assert_eq!(units_too_many(&book, exit, 75), 0);
}
