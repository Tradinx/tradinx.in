//! Exits that the user asks for, beside those that the rules give.

mod common;

use common::hand::*;
use common::*;
use tradinx_core::{
    done_by_hand, exit_by_hand, on_copy_ended, on_exit_dropped, on_exit_failed, on_exit_unknown,
    on_units_gone, plan_exit, plan_exit_within, take_lead_position, units_due, units_too_many,
    Book, CatchUp, Copy, NotYet, Side,
};
use Side::{Buy, Sell};

/// F has 4 units that the lead holds, and 6 that go only by hand.
fn four_and_six() -> Book {
    taken(&both_hold(), 4)
}

fn press(book: &Book) -> Option<(Book, Copy)> {
    exit_by_hand(book, &account("F"), &i1(), "again", now())
}

/// It goes back to waiting for the user, whatever ends it.
#[test]
fn an_exit_that_fails_is_not_tried_again_by_itself() {
    let (book, exit) = pressed(&four_and_six(), "hand");
    assert_eq!((left(&book), open(&book, &one_to_one()).exiting), (0, 6));
    let some = Copy {
        filled_units: 2,
        ..exit.clone()
    };
    let part = fill(&book, &exit, 2);
    let ended = [
        (on_exit_failed(&book, &exit), 6),
        (on_exit_dropped(&book, &exit), 6),
        (on_copy_ended(&part, &exit.id), 4),
        (on_exit_failed(&part, &some), 4),
    ];
    for (book, units) in ended {
        assert_eq!((parts(&book), left(&book)), ((4, units), units));
        assert_eq!(asked(&book), CatchUp::Nothing);
        assert_eq!(pressed(&book, "again").1.units, units);
    }
}

/// Until then nobody knows its units.
#[test]
fn an_exit_that_was_not_worked_out_counts_for_all_of_them() {
    let (book, exit) = press(&four_and_six()).unwrap();

    let units = open(&book, &one_to_one());
    assert_eq!((units.exiting, units.left), (6, 0));
    let dropped = on_exit_dropped(&book, &exit);
    assert_eq!((parts(&dropped), left(&dropped)), ((4, 6), 6));
}

#[test]
fn a_second_press_gives_no_second_exit() {
    let book = four_and_six();
    let (given, exit) = press(&book).unwrap();
    let (planned, _) = plan_exit(&given, &exit);

    assert_eq!(press(&given), None);
    assert_eq!(press(&planned), None);
    assert_eq!(press(&both_hold()), None);
    let other = |book: &Book| exit_by_hand(book, &account("G"), &i1(), "x", now());
    assert_eq!(other(&book), None);
}

/// The account holds fewer. The others are not in the exit, and stay as they were.
#[test]
fn an_exit_takes_no_more_than_the_account_holds() {
    let (given, exit) = press(&four_and_six()).unwrap();
    let within = |lot_size, most| {
        let exit = Copy {
            lot_size,
            ..exit.clone()
        };
        let (book, units) = plan_exit_within(&given, &exit, most);
        (units, open(&book, &one_to_one()))
    };
    for (lot_size, most, units) in [(1, 9, 6), (1, 6, 6), (1, 4, 4), (3, 5, 3), (3, 2, 0)] {
        let (planned, open) = within(lot_size, most);
        assert_eq!(planned, units, "{most} in lots of {lot_size}");
        assert_eq!((open.exiting, open.left), (units, 6 - units));
    }
    let (book, units) = plan_exit_within(&given, &exit, 4);
    let exit = Copy { units, ..exit };
    let ended = on_copy_ended(&fill(&book, &exit, 4), &exit.id);
    assert_eq!((parts(&ended), left(&ended)), ((4, 2), 2));
    assert_eq!(asked(&ended), CatchUp::Nothing);
}

/// It may have sold them. Neither the user nor a rule sells them again.
#[test]
fn an_exit_without_a_known_end_is_not_sent_again() {
    let (book, exit) = pressed(&four_and_six(), "hand");

    let lost = on_exit_unknown(&book, &exit);

    let units = open(&lost, &one_to_one());
    assert_eq!((units.exiting, units.left), (0, 0));
    assert_eq!(units.in_doubt, [("hand".to_string(), 6)]);
    assert_eq!((asked(&lost), press(&lost)), (CatchUp::Nothing, None));
    let found = on_copy_ended(&fill(&lost, &exit, 2), &exit.id);
    assert_eq!((parts(&found), left(&found)), ((4, 4), 4));
}

/// More units come to the list while one of its exits is in doubt.
#[test]
fn only_the_others_can_go_then() {
    let (book, exit) = pressed(&four_and_six(), "hand");
    let lost = on_exit_unknown(&book, &exit);

    let more = taken(&lost, 1);
    assert_eq!((parts(&more), left(&more)), ((1, 9), 3));

    let (given, next) = pressed(&more, "next");
    assert_eq!((next.units, units_due(&given, &next)), (3, 3));
}

/// More units come to the list while one of its exits is on its way. That one was
/// sent for the units of then.
#[test]
fn units_that_come_later_are_not_in_an_exit_on_its_way() {
    let (book, _) = pressed(&four_and_six(), "hand");

    let more = open(&taken(&book, 1), &one_to_one());

    assert_eq!((more.exiting, more.left), (6, 3));
}

/// A lost exit of the rules may have sold a unit that is not due from it. That
/// stays so when an exit of the user ends without a fill.
#[test]
fn the_end_of_an_exit_by_hand_makes_nothing_due() {
    let (lost, _) = lost_exit();
    let (book, exit) = pressed(&taken(&lost, 4), "hand");
    let mut book = on_exit_unknown(&book, &exit);
    book.in_doubt[0].not_due = 1;

    let ended = on_copy_ended(&book, &exit.id);

    assert_eq!(ended.in_doubt, book.in_doubt[..1]);
}

/// The lead closes the rest while the exit of the user is in doubt or on its
/// way. The exit for that takes only what the lead held.
#[test]
fn exits_of_both_kinds_do_not_touch_each_other() {
    let (book, by_hand) = pressed(&four_and_six(), "hand");
    let lost = on_exit_unknown(&book, &by_hand);
    for book in [book, lost] {
        let sold = step(&book, &one_to_one(), &order("B", Sell, 4));
        let exit = &sold.copies[0];
        let (book, units) = plan_exit(&sold.book, exit);
        let exit = &Copy {
            units,
            ..exit.clone()
        };
        assert_eq!((units, units_due(&book, exit)), (4, 4));
        assert_eq!(units_due(&book, &by_hand), 6.min(6 - doubted(&book)));

        let done = on_copy_ended(&fill(&book, exit, 4), &exit.id);
        assert_eq!(parts(&done), (0, 6));
        let done = on_copy_ended(&fill(&done, &by_hand, 6), &by_hand.id);
        assert_eq!((parts(&done), left(&done)), ((0, 0), 0));
    }
}

fn doubted(book: &Book) -> i64 {
    book.in_doubt.iter().map(|lost| lost.units).sum()
}

/// An ordinary exit that is lost does not hold back the user, and the other way
/// round.
#[test]
fn a_lost_exit_blocks_only_its_own_units() {
    let sold = step(&four_and_six(), &one_to_one(), &order("B", Sell, 4));
    let (book, units) = plan_exit(&sold.book, &sold.copies[0]);
    let exit = Copy {
        units,
        ..sold.copies[0].clone()
    };
    let lost = on_exit_unknown(&book, &exit);

    let units = open(&lost, &one_to_one());
    assert_eq!((units.left, units.in_doubt.len()), (6, 1));
    assert_eq!(pressed(&lost, "hand").1.units, 6);

    let (book, by_hand) = pressed(&four_and_six(), "hand");
    let lost = on_exit_unknown(&book, &by_hand);
    let bought = step(&lost, &one_to_one(), &order("C", Buy, 3)).book;
    let ids: Vec<String> = bought
        .waiting
        .iter()
        .map(|row| row.copy_id.clone())
        .collect();
    let bought = ids.iter().fold(bought, |book, id| on_copy_ended(&book, id));
    let flat = step(&bought, &one_to_one(), &order("D", Sell, 7));
    assert_eq!(plan_exit(&flat.book, &flat.copies[0]).1, 4);
}

/// Its exits go on, and only what no exit takes goes by hand.
#[test]
fn an_exit_on_its_way_keeps_its_units() {
    let sold = step(&both_hold(), &one_to_one(), &order("B", Sell, 3));
    let exit = &sold.copies[0];
    let (planned, units) = plan_exit(&sold.book, exit);
    assert_eq!(units, 3);
    for (net, by_hand) in [(0, 7), (5, 2)] {
        let given = taken(&sold.book, net);
        assert_eq!(
            (parts(&given), left(&given)),
            ((10 - by_hand, by_hand), by_hand)
        );
        let planned = taken(&planned, net);
        assert_eq!(parts(&planned), (10 - by_hand, by_hand));
        let units = open(&planned, &one_to_one());
        assert_eq!((units.exiting, units.left), (3, by_hand));
        assert_eq!(plan_exit(&given, exit).1, 3);
        assert_eq!(parts(&settle(&given, exit)), (net, by_hand));
    }
}

#[test]
fn an_exit_that_nobody_knows_the_end_of_keeps_its_units() {
    let lost = lost_exit();

    let book = taken(&lost.0, 0);

    let units = open(&book, &one_to_one());
    assert_eq!((parts(&book), units.left), ((3, 7), 7));
    assert_eq!(units.in_doubt, [(lost.1.id.clone(), 3)]);
    let settled = on_copy_ended(&fill(&book, &lost.1, 3), &lost.1.id);
    assert_eq!(parts(&settled), (0, 7));
}

/// An exit of 3 of the 10 units is lost.
fn lost_exit() -> (Book, Copy) {
    let sold = step(&both_hold(), &one_to_one(), &order("B", Sell, 3));
    let (book, units) = plan_exit(&sold.book, &sold.copies[0]);
    let exit = Copy {
        units,
        ..sold.copies[0].clone()
    };
    (on_exit_unknown(&book, &exit), exit)
}

/// Another order has closed units instead of the lost exit. It may have sold its
/// own all the same, so nobody knows how many F holds.
#[test]
fn the_book_waits_for_doubt_that_is_not_due() {
    let (lost, exit) = lost_exit();
    let mut book = lost.clone();
    book.in_doubt[0].not_due = 1;

    assert_eq!(
        take_lead_position(&book, &i1(), 0, &[], today()),
        Err(NotYet::InDoubt)
    );
    let known = on_copy_ended(&book, &exit.id);
    assert!(take_lead_position(&known, &i1(), 0, &[], today()).is_ok());
    // What the user asked for is due in any case.
    let (book, exit) = pressed(&four_and_six(), "hand");
    let lost = on_exit_unknown(&book, &exit);
    assert_eq!(parts(&taken(&lost, 0)), (0, 10));
}

/// The same while the exit is still on its way.
#[test]
fn the_book_waits_for_an_exit_that_is_not_due() {
    let sold = step(&both_hold(), &one_to_one(), &order("B", Sell, 3));
    let (planned, _) = plan_exit(&sold.book, &sold.copies[0]);
    // The user has sold 3, and the exit its own 3, of which nobody has heard.
    let book = on_units_gone(&planned, &account("F"), &i1(), 4);
    let book = Book {
        held: vec![tradinx_core::Held {
            shares: vec![("A".into(), 7.into())],
            ..book.held[0].clone()
        }],
        ..book
    };

    assert_eq!(
        take_lead_position(&book, &i1(), 0, &[], today()),
        Err(NotYet::OnItsWay)
    );
}

/// What the account still has does not have the units of an exit that has filled
/// and that nobody has heard of. The book still counts them, so they must not be
/// taken off twice.
#[test]
fn units_of_a_lost_exit_are_not_taken_off_twice() {
    let sold = step(&both_hold(), &one_to_one(), &order("B", Sell, 4));
    let (planned, units) = plan_exit(&sold.book, &sold.copies[0]);
    let lost = Copy {
        units,
        ..sold.copies[0].clone()
    };
    let book = taken(&on_exit_unknown(&planned, &lost), 0);
    assert_eq!(parts(&book), (4, 6));
    let seen = |book: &Book, left| on_units_gone(book, &account("F"), &i1(), left);

    // It had filled, so the account has 6.
    let (book, exit) = pressed(&seen(&book, 6), "hand");
    assert_eq!(exit.units, 6);
    // The same while the exit is on its way: 2 of it have filled.
    assert_eq!(parts(&seen(&book, 4)), (4, 6));
    let book = on_copy_ended(&fill(&book, &exit, 6), &exit.id);
    assert_eq!(parts(&book), (4, 0));
    let book = on_copy_ended(&fill(&book, &lost, 4), &lost.id);
    assert_eq!((parts(&book), left(&book)), ((0, 0), 0));
}

#[test]
fn units_of_a_lost_exit_by_hand_are_not_taken_off_twice() {
    let (book, exit) = pressed(&four_and_six(), "hand");
    let lost = on_exit_unknown(&book, &exit);

    // It had filled, and the lead and the account both hold 4.
    let seen = on_units_gone(&lost, &account("F"), &i1(), 4);

    assert_eq!(parts(&seen), (4, 6));
    let known = on_copy_ended(&fill(&seen, &exit, 6), &exit.id);
    assert_eq!((parts(&known), left(&known)), ((4, 0), 0));
    // Those that it can't have sold are gone.
    let seen = on_units_gone(&lost, &account("F"), &i1(), 1);
    assert_eq!(parts(&seen), (4, 3));
}

/// The first "Exit now" had ended and fills 4 after all, which the book takes
/// from the other list. The lost exit was for those, so it may have sold 4 of
/// the units that are left.
#[test]
fn units_that_a_lost_exit_may_have_sold_instead_are_not_offered() {
    let sold = step(&both_hold(), &one_to_one(), &order("B", Sell, 4));
    let (planned, units) = plan_exit(&sold.book, &sold.copies[0]);
    let lost = Copy {
        units,
        ..sold.copies[0].clone()
    };
    let book = taken(&on_exit_unknown(&planned, &lost), 0);
    let (book, exit) = pressed(&book, "hand");
    let book = fill(&on_exit_failed(&book, &exit), &exit, 4);
    assert_eq!(parts(&book), (0, 6));

    let (book, exit) = pressed(&book, "again");

    assert_eq!((exit.units, units_due(&book, &exit)), (2, 2));
    let book = on_copy_ended(&fill(&book, &exit, 2), &exit.id);
    assert!(press(&book).is_none());
    // It had not sold them, so the user can exit the rest.
    let (_, exit) = press(&on_exit_failed(&book, &lost)).unwrap();
    assert_eq!(units_due(&on_exit_failed(&book, &lost), &exit), 0);
    let (_, exit) = pressed(&on_exit_failed(&book, &lost), "rest");
    assert_eq!(exit.units, 4);
}

/// A lost exit that buys can't be why units are missing that were bought.
#[test]
fn a_lost_exit_of_the_other_side_does_not_explain_what_is_missing() {
    let (book, exit) = pressed(&four_and_six(), "hand");
    let mut lost = on_exit_unknown(&book, &exit);
    lost.in_doubt[0].side = Buy;

    let seen = on_units_gone(&lost, &account("F"), &i1(), 5);

    assert_eq!(parts(&seen), (4, 1));
}

/// The units by hand of the book turned to the other side. Only an entry that
/// filled late can do that.
fn turned(book: &Book) -> Book {
    let rows = book.by_hand.iter().map(|row| tradinx_core::Held {
        units: -row.units,
        ..row.clone()
    });
    Book {
        by_hand: rows.collect(),
        held: vec![],
        ..book.clone()
    }
}

/// It sells, and there is nothing to sell any more. Another sale would open a
/// short position.
#[test]
fn an_exit_by_hand_never_closes_units_of_the_other_side() {
    let (given, waits) = press(&four_and_six()).unwrap();
    assert_eq!(plan_exit(&turned(&given), &waits).1, 0);
    let (planned, exit) = pressed(&four_and_six(), "hand");
    let short = turned(&planned);
    assert_eq!(units_due(&short, &exit), 0);
    // It can't close these, so they wait for the user.
    let units = open(&short, &one_to_one());
    assert_eq!((units.left, units.exiting), (6, 0));
}

#[test]
fn a_lost_exit_by_hand_of_the_other_side_blocks_nothing() {
    let (book, exit) = pressed(&four_and_six(), "hand");
    let short = turned(&on_exit_unknown(&book, &exit));

    let units = open(&short, &one_to_one());
    assert_eq!((units.left, units.in_doubt), (6, vec![]));
    let (_, exit) = pressed(&short, "again");
    assert_eq!((exit.side, exit.units), (Buy, 6));
    assert_eq!(parts(&done_by_hand(&short, &account("F"), &i1())), (0, 0));
}

/// "Done" is for the units that the alert names, and those are not on their way.
#[test]
fn done_leaves_what_may_be_sold() {
    let (book, exit) = pressed(&four_and_six(), "hand");
    let lost = on_exit_unknown(&book, &exit);
    let done = |book: &Book| done_by_hand(book, &account("F"), &i1());

    assert_eq!(parts(&done(&book)), (4, 6));
    assert_eq!(parts(&done(&lost)), (4, 6));
    assert_eq!(parts(&done(&taken(&lost, 1))), (1, 6));
}

/// An exit of the rules fills more than was due. The units are gone from the
/// account, and the lead does not hold those that go by hand.
#[test]
fn an_exit_that_sells_too_much_takes_them_before_those_of_the_lead() {
    let sold = step(&both_hold(), &one_to_one(), &order("B", Sell, 3));
    let (planned, units) = plan_exit(&sold.book, &sold.copies[0]);
    let exit = Copy {
        units,
        ..sold.copies[0].clone()
    };
    let book = taken(&planned, 5);
    assert_eq!(parts(&book), (8, 2));

    let after = |units| parts(&fill(&book, &exit, units));
    assert_eq!([after(2), after(3), after(4)], [(6, 2), (5, 2), (5, 1)]);
    assert_eq!([after(5), after(6), after(12)], [(5, 0), (4, 0), (0, 0)]);
    let too_many = |units| units_too_many(&book, &exit, units);
    assert_eq!([too_many(3), too_many(5), too_many(6)], [0, 0, 1]);
}

/// The user sold 2 while the exit was on its way, and it fills all the same. The
/// account has 2 by then, and the 6 of the exit are not counted yet.
#[test]
fn an_exit_by_hand_that_sells_too_much_takes_what_is_owed_next() {
    let (book, exit) = pressed(&four_and_six(), "hand");
    let book = on_units_gone(&book, &account("F"), &i1(), 2);
    assert_eq!((parts(&book), units_due(&book, &exit)), ((4, 4), 4));

    assert_eq!(units_too_many(&book, &exit, 4), 0);
    assert_eq!(units_too_many(&book, &exit, 6), 2);
    assert_eq!(parts(&fill(&book, &exit, 6)), (2, 0));
}

/// What Cirrus said of the position before a fill is too old after it.
#[test]
fn a_fill_of_them_counts_as_a_fill_of_the_position() {
    let (book, exit) = pressed(&taken(&both_hold(), 0), "hand");
    let fills = |book: &Book| {
        book.held_by(&account("F"), &i1())
            .map_or(0, |row| row.fills)
    };

    assert_eq!(fills(&fill(&book, &exit, 6)), fills(&book) + 1);
    let pruned = Book {
        held: vec![],
        ..book.clone()
    };
    assert_eq!(fills(&fill(&pruned, &exit, 6)), 1);
}
