//! "Exit now" for units that the rules may exit too: they are put aside first.

mod common;

use common::hand::*;
use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{
    done_by_hand, done_in_doubt, on_copy_ended, on_exit_failed, on_exit_unknown, on_late_fill,
    on_units_closed_unseen, open_units, plan_exit, put_aside, Book, CatchUp, Copy, FollowerState,
    Halt, NotYet, Setup, SetupState, Side, Whose,
};
use Side::{Buy, Sell};

const NOT_OF_THE_LEAD: Whose = Whose::AtLeast(0);

fn aside(book: &Book, whose: Whose) -> Book {
    put_aside(book, &account("F"), &i1(), whose).expect("nothing is on its way")
}

fn stopped() -> Setup {
    let setup = one_to_one();
    let followers = setup.followers.iter().map(|row| tradinx_core::Follower {
        state: FollowerState::Stopped,
        ..row.clone()
    });
    Setup {
        followers: followers.collect(),
        ..setup.clone()
    }
}

/// F stopped, and the lead closed 4 of 10 units. No exit came for them.
fn missed_four() -> Book {
    run(&both_hold(), &stopped(), &[ended(order("B", Sell, 4))])
}

#[test]
fn units_without_an_exit_go_and_those_of_the_lead_stay() {
    let before = missed_four();
    assert_eq!((parts(&before), left(&before)), ((10, 0), 4));

    let book = aside(&before, NOT_OF_THE_LEAD);

    assert_eq!((parts(&book), left(&book)), ((6, 4), 4));
    let (book, exit) = pressed(&book, "now");
    assert_eq!((exit.units, exit.side), (4, Sell));
    let book = on_copy_ended(&fill(&book, &exit, 4), &exit.id);
    assert_eq!((parts(&book), left(&book)), ((6, 0), 0));
    // Copying goes on with what is left.
    let half = [ended(order("C", Sell, 3))];
    assert_eq!(parts(&run(&book, &one_to_one(), &half)), (3, 0));
    let all = [ended(order("C", Sell, 6))];
    assert_eq!(parts(&run(&book, &one_to_one(), &all)), (0, 0));
}

/// They filled after F had stopped, and the lead still holds its own.
#[test]
fn units_that_were_named_go_although_the_lead_holds_them() {
    assert_eq!(left(&both_hold()), 0);

    let book = aside(&both_hold(), Whose::AtLeast(4));

    assert_eq!((parts(&book), left(&book)), ((6, 4), 4));
    // They are among those that are named, and none goes twice.
    let missed = aside(&missed_four(), Whose::AtLeast(4));
    assert_eq!((parts(&missed), left(&missed)), ((6, 4), 4));
    assert_eq!(aside(&book, Whose::AtLeast(4)), book);
    // What is left is exited with the lead's own, and never more.
    let half = [ended(order("B", Sell, 5))];
    assert_eq!(parts(&run(&book, &one_to_one(), &half)), (3, 4));
    let all = aside(&both_hold(), Whose::AtLeast(99));
    assert_eq!(parts(&all), (0, 10));
}

/// Otherwise the next login would sell them once more.
#[test]
fn an_exit_that_failed_goes_by_hand_and_no_rule_has_it_any_more() {
    let step = step(&both_hold(), &one_to_one(), &ended(order("B", Sell, 10)));
    let failed = on_exit_failed(&step.book, &step.copies[0]);
    assert!(matches!(asked(&failed), CatchUp::Exit(_)));

    let book = aside(&failed, NOT_OF_THE_LEAD);

    assert_eq!(parts(&book), (0, 10));
    let (given, exit) = pressed(&book, "now");
    for book in [&book, &given, &on_exit_failed(&given, &exit)] {
        assert_eq!(asked(book), CatchUp::Nothing);
    }
    assert_eq!(left(&on_exit_failed(&given, &exit)), 10);
}

#[test]
fn all_of_them_go_when_the_user_wants_that() {
    let book = aside(&both_hold(), Whose::All);

    assert_eq!((parts(&book), left(&book)), ((0, 10), 10));
    // The lead closes, and there is nothing more to exit for it.
    let closed = step(&book, &one_to_one(), &ended(order("B", Sell, 10)));
    assert_eq!((closed.copies, parts(&closed.book)), (vec![], (0, 10)));
    assert_eq!(aside(&book, Whose::All), book);
}

#[test]
fn what_may_be_sold_already_stays_where_it_is() {
    let sold = step(&both_hold(), &one_to_one(), &ended(order("B", Sell, 4)));
    let (book, units) = plan_exit(&sold.book, &sold.copies[0]);
    let exit = Copy {
        units,
        ..sold.copies[0].clone()
    };
    let lost = on_exit_unknown(&book, &exit);
    let doubted = open(&lost, &one_to_one()).in_doubt;
    for whose in [NOT_OF_THE_LEAD, Whose::All] {
        let book = aside(&lost, whose);
        let open = open_units(&book, None, &account("F"), &i1());
        assert_eq!(open.in_doubt, doubted, "{whose:?}");
        assert_eq!(open.left, parts(&book).1, "{whose:?}");
        // It was never sold, so it is owed again.
        let found = on_exit_failed(&book, &exit);
        assert_eq!(left(&found), doubted[0].1 + parts(&book).1, "{whose:?}");
    }
}

#[test]
fn it_is_refused_while_an_order_is_on_its_way() {
    let exiting = step(&both_hold(), &one_to_one(), &ended(order("B", Sell, 4))).book;
    let entering = step(&both_hold(), &one_to_one(), &ended(order("B", Buy, 4))).book;
    let by_hand = pressed(&taken(&both_hold(), 4), "now").0;
    for book in [exiting, entering, by_hand] {
        for whose in [NOT_OF_THE_LEAD, Whose::All] {
            let refused = put_aside(&book, &account("F"), &i1(), whose);
            assert_eq!(refused, Err(NotYet::OnItsWay));
            // Another account or contract has nothing to do with it.
            let other = put_aside(&book, &account("G"), &i1(), whose);
            assert_eq!(other.as_ref(), Ok(&book));
            let other = put_aside(&book, &account("F"), &key("I2"), whose);
            assert_eq!(other.as_ref(), Ok(&book));
        }
    }
}

/// An order of the lead that the user has given up fills after all.
#[test]
fn units_that_come_later_are_copied_as_ever() {
    let entering = step(&both_hold(), &one_to_one(), &ended(order("B", Buy, 4)));
    let entry = &entering.copies[0];
    let given_up = on_copy_ended(&entering.book, &entry.id);
    let book = aside(&given_up, Whose::All);

    let late = on_late_fill(&book, entry, 4, dec!(100), dec!(1), today()).book;

    assert_eq!((parts(&late), left(&late)), ((4, 10), 10));
}

#[test]
fn a_halt_grows_from_a_stop_to_off() {
    let of = |setup: &Setup, name: &str| setup.halt_of(&account(name));
    let off = Setup {
        state: SetupState::Off,
        ..one_to_one()
    };
    let paused = Setup {
        state: SetupState::Paused,
        ..one_to_one()
    };
    let all = [
        of(&paused, "F"),
        of(&stopped(), "F"),
        of(&stopped(), "X"),
        of(&off, "F"),
    ];
    assert_eq!(all, [Halt::No, Halt::Stopped, Halt::Removed, Halt::Off]);
    assert!(all.is_sorted());
}

#[test]
fn an_exit_in_doubt_by_hand_stays_in_doubt() {
    let (book, exit) = pressed(&aside(&missed_four(), NOT_OF_THE_LEAD), "now");
    let lost = on_exit_unknown(&book, &exit);

    let again = aside(&lost, NOT_OF_THE_LEAD);

    assert_eq!(again, lost);
    let press = tradinx_core::exit_by_hand(&again, &account("F"), &i1(), "x", now());
    assert_eq!(press, None::<(Book, Copy)>);
}

/// Nobody answered the exit of 4 of 10 units.
fn lost_four() -> (Book, Copy) {
    let sold = step(&both_hold(), &one_to_one(), &ended(order("B", Sell, 4)));
    let (book, units) = plan_exit(&sold.book, &sold.copies[0]);
    let exit = Copy {
        units,
        ..sold.copies[0].clone()
    };
    (on_exit_unknown(&book, &exit), exit)
}

/// The user has looked, and nobody sells them any more, whatever the exit did.
#[test]
fn units_in_doubt_that_are_done_leave_the_book() {
    let (lost, exit) = lost_four();

    let book = done_in_doubt(&lost, &exit.id).unwrap();

    assert_eq!((parts(&book), left(&book)), ((6, 0), 0));
    assert_eq!(open(&book, &one_to_one()).in_doubt, []);
    assert_eq!(asked(&on_exit_failed(&book, &exit)), CatchUp::Nothing);
    let all = [ended(order("C", Sell, 6))];
    let sold = step(&book, &one_to_one(), &all[0]);
    assert_eq!(plan_exit(&sold.book, &sold.copies[0]).1, 6);
    assert_eq!(done_in_doubt(&book, &exit.id), Ok(book.clone()));
}

#[test]
fn units_in_doubt_by_hand_that_are_done_leave_those() {
    let aside = aside(&both_hold(), Whose::AtLeast(4));
    let (given, exit) = pressed(&aside, "now");
    let lost = on_exit_unknown(&given, &exit);
    // They stay with the others, because the exit may have sold them.
    assert_eq!(parts(&done_by_hand(&lost, &account("F"), &i1())), (6, 4));

    let book = done_in_doubt(&lost, &exit.id).unwrap();

    assert_eq!((parts(&book), left(&book)), ((6, 0), 0));
}

/// All of the rules' units are gone, so the lost exit may have sold some of these.
#[test]
fn units_in_doubt_that_the_rules_do_not_hold_are_taken_from_those_by_hand() {
    let (lost, exit) = lost_four();
    let aside = aside(&lost, Whose::AtLeast(3));
    let order = ended(order("C", Sell, 6));
    let next = step(&aside, &one_to_one(), &order);
    let (book, units) = plan_exit(&next.book, &next.copies[0]);
    let others = Copy {
        units,
        ..next.copies[0].clone()
    };
    // It sells more than its own, as a late order can.
    let sold = on_copy_ended(&fill(&book, &others, 7), &others.id);
    let before = parts(&sold);
    assert_eq!(before.0 + before.1, 3);

    let book = done_in_doubt(&sold, &exit.id).unwrap();

    assert_eq!(parts(&book), (0, 0));
}

#[test]
fn what_is_in_doubt_is_not_done_while_an_order_is_on_its_way() {
    let (lost, exit) = lost_four();
    let next = step(&lost, &one_to_one(), &ended(order("C", Sell, 6)));

    assert_eq!(done_in_doubt(&next.book, &exit.id), Err(NotYet::OnItsWay));
}

/// An order of an earlier book has sold them, so no exit may sell as many again.
#[test]
fn units_that_an_unknown_order_has_closed_leave_the_book() {
    let less = |book: &Book, units| on_units_closed_unseen(book, &account("F"), &i1(), units);

    let book = less(&both_hold(), 4);

    let sold = step(&book, &one_to_one(), &ended(order("B", Sell, 10)));
    assert_eq!(plan_exit(&sold.book, &sold.copies[0]).1, 6);
    // Those by hand go first, and what is in doubt stays so.
    assert_eq!(
        parts(&less(&aside(&both_hold(), Whose::AtLeast(4)), 5)),
        (5, 0)
    );
    let (lost, _) = lost_four();
    let book = less(&lost, 3);
    assert_eq!(parts(&book), (7, 0));
    assert_eq!(book.in_doubt, lost.in_doubt);
    assert_eq!(parts(&less(&lost, 99)), (0, 0));
}

/// An exit of 3 was lost, and the user exits 3 instead. The lead holds as many as are
/// left, so what it closes next goes too, and not only once the lost exit is found.
#[test]
fn units_that_go_instead_of_a_lost_exit_are_not_due_from_it() {
    let exit_for = |book: &Book, id: &str, units: i64| {
        let sold = step(book, &one_to_one(), &ended(order(id, Sell, units)));
        let copy = sold.copies[0].clone();
        let (book, units) = plan_exit(&sold.book, &copy);
        (book, Copy { units, ..copy })
    };
    let (book, lost) = exit_for(&both_hold(), "B", 3);
    let lost = on_exit_unknown(&book, &lost);

    let book = aside(&lost, Whose::AtLeast(3));

    assert_eq!(parts(&book), (7, 3));
    assert_eq!(exit_for(&book, "C", 1).1.units, 1);
    // It may have sold 3 of the 7, and those are not sold again.
    assert_eq!(exit_for(&book, "C", 7).1.units, 4);
}
