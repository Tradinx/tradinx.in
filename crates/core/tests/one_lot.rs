//! The one lot that a follower exits at the end of a lead order, although it
//! owes less. When it is not sold at once, everything after it must be the same
//! as if it had been.
//!
//! F copies a third. The lead buys 6 lots, so F holds 2, and with each lot that
//! the lead sells a third of one is owed.

mod common;

use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{
    catch_up, on_copy_ended, on_exit_dropped, on_exit_failed, on_exit_unknown, on_late_fill,
    on_units_gone, open_units, owed_units, plan_exit, units_due, units_too_many, Book, CatchUp,
    Copy, CopyKind, LeadOrder, OpenUnits, Setup, SetupState, Side,
};
use Side::{Buy, Sell};

const LOT: i64 = 75;

fn a_third() -> Setup {
    setup(&[follower("F", times(dec!(0.34)))])
}

fn lots(id: &str, side: Side, lots: i64) -> LeadOrder {
    LeadOrder {
        lot_size: LOT,
        ..ended(order(id, side, lots * LOT))
    }
}

fn holding() -> Book {
    run(&lead_holds(0), &a_third(), &[lots("A", Buy, 6)])
}

/// The lead sells one lot, and the exit has its units.
fn sold(book: &Book, id: &str) -> (Book, Copy) {
    let step = step(book, &a_third(), &lots(id, Sell, 1));
    planned(&step.book, &step.copies[0])
}

fn planned(book: &Book, exit: &Copy) -> (Book, Copy) {
    let (book, units) = plan_exit(book, exit);
    let exit = Copy {
        units,
        ..exit.clone()
    };
    (book, exit)
}

fn filled(book: &Book, exit: &Copy) -> Book {
    on_copy_ended(&fill(book, exit, exit.units), &exit.id)
}

fn next(book: &Book) -> Option<(Book, Copy)> {
    let (f, key) = (account("F"), key("I1"));
    match catch_up(book, &a_third(), &f, &key, "next", now()) {
        CatchUp::Exit(due) => Some(planned(&due.0, &due.1)),
        _ => None,
    }
}

fn open(book: &Book) -> OpenUnits {
    open_units(book, Some(&a_third()), &account("F"), &key("I1"))
}

fn owed(book: &Book) -> i64 {
    owed_units(book, &account("F"), &key("I1"))
}

/// The lead sells the 5 lots that are left, one by one. What each exit is for,
/// and what F holds then.
fn sold_to_the_end(book: &Book) -> Vec<(i64, i64)> {
    let ids = ["V", "W", "X", "Y", "Z"];
    let sells = ids.iter().scan(book.clone(), |book, id| {
        let step = step(book, &a_third(), &lots(id, Sell, 1));
        let exit = step.copies.first().map(|exit| planned(&step.book, exit));
        let (after, units) = match exit {
            Some((after, exit)) => (filled(&after, &exit), exit.units),
            // It holds nothing, so there is no exit.
            None => (step.book, 0),
        };
        *book = after;
        Some((units, held_by_f(book)))
    });
    sells.collect()
}

/// The first exit is answered normally.
fn answered() -> Book {
    let (book, exit) = sold(&holding(), "B");
    assert_eq!(exit.units, 75);
    filled(&book, &exit)
}

/// The same units, the same shares and the same exits from now on.
fn assert_is_answered(book: &Book) {
    let answered = answered();
    let shares = |book: &Book| (book.held[0].units, book.held[0].shares.clone());
    assert_eq!(shares(book), shares(&answered));
    assert_eq!((open(book), owed(book)), (OpenUnits::default(), 0));
    assert_eq!(next(book), None);
    assert_eq!(sold_to_the_end(book), sold_to_the_end(&answered));
}

#[test]
fn the_lot_is_open_while_its_exit_is_on_its_way() {
    let (book, _) = sold(&holding(), "B");
    assert_eq!((open(&book).exiting, open(&book).left), (75, 0));
}

#[test]
fn after_the_one_lot_the_next_sell_is_for_nothing() {
    let (book, second) = sold(&answered(), "C");
    assert_eq!((second.units, held_by_f(&book)), (0, 75));
    let to_the_end = [(0, 75), (0, 75), (75, 0), (0, 0), (0, 0)];
    assert_eq!(sold_to_the_end(&answered()), to_the_end);
}

#[test]
fn a_lost_lot_that_is_found_filled_changes_nothing() {
    let (book, exit) = sold(&holding(), "B");
    let lost = on_exit_unknown(&book, &exit);
    assert_eq!(open(&lost).in_doubt, [(exit.id.clone(), 75)]);
    assert_eq!((owed(&lost), next(&lost)), (75, None));
    assert_eq!(units_too_many(&lost, &exit, 75), 0);
    assert_is_answered(&filled(&lost, &exit));
}

/// The lead sells again before it is found.
#[test]
fn a_lost_lot_counts_as_sold_until_it_is_found() {
    let (book, first) = sold(&holding(), "B");
    let (book, second) = sold(&on_exit_unknown(&book, &first), "C");
    assert_eq!((second.units, units_due(&book, &second)), (0, 0));
    let book = on_copy_ended(&book, &second.id);
    let normal = filled(&sold(&answered(), "C").0, &second);
    let found = filled(&book, &first);
    assert_eq!(found.held[0].shares, normal.held[0].shares);
    assert_eq!(
        (held_by_f(&found), open(&found)),
        (75, OpenUnits::default())
    );

    let (book, late) = next(&on_copy_ended(&book, &first.id)).expect("it was never placed");
    assert_eq!(late.units, 75);
    let sold = filled(&book, &late);
    assert_eq!(sold.held[0].shares, normal.held[0].shares);
    assert_eq!((held_by_f(&sold), next(&sold)), (75, None));
}

#[test]
fn a_lot_that_failed_goes_with_the_next_exit() {
    let (book, first) = sold(&holding(), "B");
    let failed = on_exit_failed(&book, &first);
    assert_eq!((open(&failed).left, owed(&failed)), (75, 75));
    let (book, second) = sold(&failed, "C");
    assert_eq!((second.units, units_due(&book, &second)), (75, 75));
    let book = filled(&book, &second);
    assert_eq!((held_by_f(&book), open(&book)), (75, OpenUnits::default()));
    let normal = sold(&answered(), "C").0;
    assert_eq!(book.held[0].shares, normal.held[0].shares);
    assert_eq!(sold(&book, "D").1.units, 0);
}

/// Of the exit that takes the lot along, 30 units fill and the rest does not.
#[test]
fn a_part_of_the_lot_stays_due() {
    let (book, first) = sold(&holding(), "B");
    let (book, second) = sold(&on_exit_failed(&book, &first), "C");
    let book = fill(&book, &second, 30);
    let second = Copy {
        filled_units: 30,
        average_price: Some(dec!(100)),
        ..second
    };
    assert_eq!(open(&book).exiting, 45);
    let failed = on_exit_failed(&book, &second);
    assert_eq!((open(&failed).left, held_by_f(&failed)), (45, 120));
    let (_, third) = sold(&failed, "D");
    assert_eq!(third.units, 45);
}

#[test]
fn a_dropped_lot_stays_due() {
    let step = step(&holding(), &a_third(), &lots("B", Sell, 1));
    let dropped = on_exit_dropped(&step.book, &step.copies[0]);
    assert_eq!(open(&dropped).left, 75);
    let (book, exit) = next(&dropped).expect("it is due");
    assert_is_answered(&filled(&book, &exit));
}

/// Its order fills after it had failed.
#[test]
fn a_late_order_sells_the_lot_that_was_due() {
    let (book, exit) = sold(&holding(), "B");
    let failed = on_exit_failed(&book, &exit);
    assert_eq!(units_too_many(&failed, &exit, 75), 0);
    assert_is_answered(&filled(&failed, &exit));
}

/// The same when the next exit has taken the lot along already.
#[test]
fn a_late_order_leaves_nothing_to_the_exit_that_took_the_lot_along() {
    let (book, first) = sold(&holding(), "B");
    let (book, second) = sold(&on_exit_failed(&book, &first), "C");
    let book = fill(&book, &first, 75);
    assert_eq!((held_by_f(&book), units_due(&book, &second)), (75, 0));
    let book = on_copy_ended(&book, &second.id);
    assert_eq!((open(&book), next(&book)), (OpenUnits::default(), None));
    // Sent all the same, it sells what the lead holds.
    assert_eq!(units_too_many(&book, &second, 75), 75);
}

/// F has sold 1 of the other side before, which comes late.
#[test]
fn a_late_entry_that_closes_the_lot_ends_it() {
    let late = Copy {
        id: "late".into(),
        side: Sell,
        ..step(&lead_holds(0), &a_third(), &lots("Z", Buy, 3)).copies[0].clone()
    };
    let (book, exit) = sold(&holding(), "B");
    let sells_late = |book: &Book| on_late_fill(book, &late, 75, dec!(100), dec!(1), today());
    for book in [on_exit_failed(&book, &exit), on_exit_unknown(&book, &exit)] {
        let after = sells_late(&book);
        assert_eq!(after.holds_less, None, "it was not to be held any more");
        assert_eq!(
            (held_by_f(&after.book), open(&after.book)),
            (75, OpenUnits::default())
        );
        // What the lost one has sold is told, and nothing else goes.
        assert_eq!(units_too_many(&after.book, &exit, 75), 75);
        assert_eq!(next(&on_copy_ended(&after.book, &exit.id)), None);
    }
    let after = sells_late(&answered());
    assert!(after.holds_less.is_some(), "the lot was sold already");
}

/// The user has sold a part of the lot.
#[test]
fn a_part_of_the_lot_that_is_gone_is_not_due() {
    let (book, exit) = sold(&holding(), "B");
    let failed = on_exit_failed(&book, &exit);
    let book = on_units_gone(&failed, &account("F"), &key("I1"), 100);
    assert_eq!((held_by_f(&book), owed(&book)), (100, 25));
}

/// The user has sold everything, and later the lead buys again.
#[test]
fn a_lot_that_is_gone_is_not_due_any_more() {
    let (book, exit) = sold(&holding(), "B");
    let gone = |book: &Book| on_units_gone(book, &account("F"), &key("I1"), 0);
    let books = [
        gone(&on_exit_failed(&book, &exit)),
        on_copy_ended(&gone(&on_exit_unknown(&book, &exit)), &exit.id),
        on_exit_failed(&gone(&book), &exit),
    ];
    for book in books {
        assert_eq!((held_by_f(&book), owed(&book)), (0, 0));
        let bought = run(&book, &a_third(), &[lots("C", Buy, 3)]);
        assert_eq!(
            (held_by_f(&bought), open(&bought)),
            (75, OpenUnits::default())
        );
        assert_eq!(next(&bought), None);
    }
}

/// The lead sells so many lots, and F copies half of them.
fn half_sold(book: &Book, id: &str, count: i64) -> (Book, Copy) {
    let half = setup(&[follower("F", times(dec!(0.5)))]);
    let step = step(book, &half, &lots(id, Sell, count));
    planned(&step.book, &step.copies[0])
}

/// The first of three lots is lost, and an exit of a whole lot fills after it.
/// The first turns out to be unsold while the third exit waits.
#[test]
fn an_exit_beside_a_lost_lot_leaves_it_due() {
    let half = setup(&[follower("F", times(dec!(0.5)))]);
    let bought = [lots("Z", Buy, 2), lots("A", Buy, 4)];
    let book = run(&lead_holds(0), &half, &bought);
    let (book, first) = half_sold(&book, "B", 1);
    let (book, second) = half_sold(&on_exit_unknown(&book, &first), "C", 3);
    assert_eq!((first.units, second.units), (75, 75));
    let book = filled(&book, &second);
    let third = step(&book, &half, &lots("D", Sell, 1));
    let settled = on_copy_ended(&third.book, &first.id);
    let (book, third) = planned(&settled, &third.copies[0]);
    // Its own lot, and the one that was due before.
    assert_eq!(third.units, 150);
    assert_eq!(held_by_f(&filled(&book, &third)), 0);
}

/// The first lot is lost, and the second fails. The third exit takes that along
/// and fills in two parts. The first is still in doubt then.
#[test]
fn an_exit_sells_only_its_own_part_of_what_is_due() {
    let half = setup(&[follower("F", times(dec!(0.5)))]);
    let book = run(&lead_holds(0), &half, &[lots("A", Buy, 16)]);
    let (book, first) = half_sold(&book, "B", 1);
    let (book, second) = half_sold(&on_exit_unknown(&book, &first), "C", 2);
    assert_eq!((first.units, second.units), (75, 75));
    let (book, third) = half_sold(&on_exit_failed(&book, &second), "D", 3);
    assert_eq!((third.units, book.held[0].lot_due), (150, 150));
    let running = fill(&book, &third, 75);
    let found = fill(&on_exit_unknown(&book, &third), &third, 75);
    let half_filled = Copy {
        filled_units: 75,
        average_price: Some(dec!(100)),
        ..third
    };
    let lost = on_exit_unknown(&running, &half_filled);
    for book in [&running, &found, &lost] {
        assert_eq!(book.held[0].lot_due, 75);
        assert_eq!(fill(book, &half_filled, 150).held[0].lot_due, 75);
    }
}

/// At 0.5x F holds 3 of the 7 lots. An exit of a whole lot is lost, and the next
/// order leaves less than another one, so one lot is due. That counts on the
/// lost one: both are due then.
#[test]
fn a_lost_exit_before_the_lot_stays_in_doubt_once_the_lot_is_sold() {
    let half = setup(&[follower("F", times(dec!(0.5)))]);
    let book = run(&lead_holds(0), &half, &[lots("A", Buy, 7)]);
    let (book, first) = half_sold(&book, "B", 3);
    assert_eq!((held_by_f(&book), first.units), (225, 75));

    let normal = filled(&book, &first);
    let (normal, second) = half_sold(&normal, "C", 1);
    let normal = filled(&normal, &second);
    assert_eq!((second.units, held_by_f(&normal)), (75, 75));

    let (book, second) = half_sold(&on_exit_unknown(&book, &first), "C", 1);
    assert_eq!((second.units, open(&book).exiting), (75, 75));
    let failed = on_exit_failed(&book, &second);
    assert_eq!((open(&failed).left, open(&failed).in_doubt.len()), (75, 1));
    let book = filled(&book, &second);
    assert_eq!(open(&book).in_doubt, [(first.id.clone(), 75)]);
    assert_eq!(units_too_many(&book, &first, 75), 0);
    let found = filled(&book, &first);
    assert_eq!(held_by_f(&found), 75);
    assert_eq!(found.held[0].shares, normal.held[0].shares);
    // And when it was never placed, it still goes.
    assert_eq!(open(&on_copy_ended(&book, &first.id)).left, 75);
}

/// The lead leaves while copying is off, and turns with an order that only
/// opens. The exit for the lot that F still holds fails. The end of that order
/// asks for no other one, but the lot stays open and goes with the next order.
#[test]
fn a_lot_left_behind_is_not_asked_for_again_when_an_opening_order_ends() {
    let off = Setup {
        state: SetupState::Off,
        ..a_third()
    };
    let book = run(&lead_holds(0), &a_third(), &[lots("A", Buy, 3)]);
    let (book, exit) = sold(&book, "B");
    assert_eq!((exit.units, held_by_f(&book)), (75, 75));
    let book = on_exit_failed(&book, &exit);
    let book = step(&book, &off, &lots("C", Sell, 2)).book;
    let opening = LeadOrder {
        lot_size: LOT,
        ..order("D", Sell, LOT)
    };
    let turned = step(&book, &a_third(), &opening);
    let (book, exit) = planned(&turned.book, &turned.copies[0]);
    assert_eq!(exit.units, 75);
    let book = on_exit_failed(&book, &exit);

    let end = step(&book, &a_third(), &ended(opening));

    let is_exit = |copy: &&Copy| matches!(copy.kind, CopyKind::Exit { .. });
    assert_eq!(end.copies.iter().find(is_exit), None);
    assert_eq!((open(&end.book).left, owed(&end.book)), (75, 75));
    let (book, exit) = sold(&end.book, "E");
    assert_eq!(exit.units, 75);
    assert_eq!(held_by_f(&filled(&book, &exit)), 0);
}

/// F holds 4 lots, and with every third lot that the lead sells one is due. Two
/// of those exits are lost. The third is on its way when another order closes a
/// lot, and it sells all the same. So one lot is left that is due, and a lost
/// exit may have sold it.
#[test]
fn an_exit_whose_lot_was_closed_takes_only_one_more() {
    let mut book = run(&lead_holds(0), &a_third(), &[lots("A", Buy, 12)]);
    for id in ["B", "C", "D", "E", "F", "G"] {
        let (after, exit) = sold(&book, id);
        book = match exit.units {
            0 => on_copy_ended(&after, &exit.id),
            _ => on_exit_unknown(&after, &exit),
        };
    }
    let (book, third) = sold(&book, "H");
    assert_eq!((third.units, book.held[0].lot_due), (LOT, 3 * LOT));
    let late = Copy {
        id: "late".into(),
        side: Sell,
        ..step(&lead_holds(0), &a_third(), &lots("Z", Buy, 3)).copies[0].clone()
    };
    let book = on_late_fill(&book, &late, LOT, dec!(100), dec!(1), today()).book;
    assert_eq!(units_due(&book, &third), 0);

    let book = fill(&book, &third, LOT);

    assert_eq!((held_by_f(&book), book.held[0].lot_due), (150, LOT));
    let due = book.in_doubt.iter().map(|lost| lost.units - lost.not_due);
    assert_eq!((due.collect::<Vec<_>>(), owed(&book)), (vec![LOT, 0], LOT));
}
