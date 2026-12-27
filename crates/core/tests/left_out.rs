//! What the random tests of open units and of lost exits leave out, by hand and
//! on to the next sells.

mod common;

use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{
    catch_up, holds_other_side, on_copy_ended, on_exit_failed, on_exit_unknown, on_late_fill,
    open_units, plan_exit, units_too_many, Book, CatchUp, Copy, CopyKind, LeadOrder, OpenUnits,
    Setup, Side,
};
use Side::{Buy, Sell};

const LOT: i64 = 75;

fn lots(id: &str, side: Side, lots: i64) -> LeadOrder {
    LeadOrder {
        lot_size: LOT,
        ..ended(order(id, side, lots * LOT))
    }
}

fn planned(book: &Book, exit: &Copy) -> (Book, Copy) {
    let (book, units) = plan_exit(book, exit);
    let exit = Copy {
        units,
        ..exit.clone()
    };
    (book, exit)
}

fn sold(book: &Book, setup: &Setup, id: &str, count: i64) -> (Book, Copy) {
    let step = step(book, setup, &lots(id, Sell, count));
    planned(&step.book, &step.copies[0])
}

fn filled(book: &Book, exit: &Copy) -> Book {
    on_copy_ended(&fill(book, exit, exit.units), &exit.id)
}

fn open(book: &Book, setup: &Setup) -> OpenUnits {
    open_units(book, Some(setup), &account("F"), &key("I1"))
}

/// An exit of whole lots fails, so the shares ask for them again. The next exit
/// has whole lots then, and no single one is due beside them. So F can be one
/// lot behind the usual run, with less than a lot owed, until the lead is flat.
#[test]
fn whole_lots_that_failed_are_rounded_with_the_next_sell() {
    let half = setup(&[follower("F", times(dec!(0.5)))]);
    let book = run(&lead_holds(0), &half, &[lots("A", Buy, 7)]);
    let (book, first) = sold(&book, &half, "B", 3);
    assert_eq!((held_by_f(&book), first.units), (225, 75));
    let usual = filled(&book, &first);
    let failed = on_exit_failed(&book, &first);
    assert_eq!(open(&failed, &half).left, 75);
    let sells = [("C", 1), ("D", 1), ("E", 1), ("G", 1)];
    let held = |start: &Book| {
        let held = sells.iter().scan(start.clone(), |book, (id, count)| {
            *book = run(book, &half, &[lots(id, Sell, *count)]);
            assert_eq!(open(book, &half), OpenUnits::default());
            Some(held_by_f(book))
        });
        held.collect::<Vec<_>>()
    };
    assert_eq!(held(&usual), [75, 0, 0, 0]);
    assert_eq!(held(&failed), [150, 75, 0, 0]);
}

/// The lead turns while the exit is lost. An entry for the other side is not
/// sent, because it could close what F still holds.
#[test]
fn a_turn_is_not_copied_while_an_exit_is_lost() {
    let setup = one_to_one();
    let book = run(&lead_holds(0), &setup, &[lots("A", Buy, 2)]);
    let (book, exit) = sold(&book, &setup, "B", 2);
    let lost = on_exit_unknown(&book, &exit);
    let turned = step(&lost, &setup, &lots("C", Sell, 1));
    let entries = |copy: &&Copy| matches!(copy.kind, CopyKind::Entry { .. });
    let entry = turned.copies.iter().find(entries).unwrap();
    let (f, key) = (account("F"), key("I1"));
    assert!(holds_other_side(&turned.book, &f, &key, Sell));
    // Whatever else is given with it has nothing to sell.
    let exits = turned.copies.iter().filter(|copy| !entries(copy));
    let book = exits.fold(turned.book.clone(), |book, exit| {
        let (book, exit) = planned(&book, exit);
        assert_eq!(exit.units, 0);
        on_copy_ended(&book, &exit.id)
    });
    let book = filled(&on_copy_ended(&book, &entry.id), &exit);
    assert_eq!(
        (held_by_f(&book), open(&book, &setup)),
        (0, OpenUnits::default())
    );
    let book = run(&book, &setup, &[lots("D", Buy, 1), lots("E", Buy, 1)]);
    assert_eq!(held_by_f(&book), 75, "only the units of the new long side");
    let book = run(&book, &setup, &[lots("G", Sell, 1)]);
    assert_eq!(held_by_f(&book), 0);
}

/// An entry is given up after the first of two sells. So the first has an exit
/// and the second has none, and the entry fills before that exit is worked out.
#[test]
fn a_sell_without_an_exit_counts_beside_one_that_waits() {
    let setup = one_to_one();
    let given = step(&lead_holds(0), &setup, &lots("A", Buy, 3));
    let entry = given.copies[0].clone();
    let first = step(&given.book, &setup, &lots("B", Sell, 1));
    let exit = first.copies[0].clone();
    let book = on_copy_ended(&first.book, &entry.id);
    let second = step(&book, &setup, &lots("C", Sell, 1));
    assert_eq!(second.copies, vec![]);
    let late = on_late_fill(&second.book, &entry, 225, dec!(100), dec!(1), today());
    let (book, exit) = planned(&late.book, &exit);
    assert_eq!(exit.units, 150);
    let book = filled(&book, &exit);
    assert_eq!(
        (held_by_f(&book), open(&book, &setup)),
        (75, OpenUnits::default())
    );
    let book = run(&book, &setup, &[lots("D", Sell, 1)]);
    assert_eq!(held_by_f(&book), 0);
}

/// Two exits are settled as never placed, and both orders show up filled after
/// all. The second one was settled when it was known already that the first had
/// closed its units. So nothing says any more that the second may have sold
/// something, and what the exit in between has not sold is sold again. That is
/// one lot too many, and it is told.
#[test]
fn two_orders_that_show_up_after_their_exits_were_settled_sell_too_much() {
    let setup = one_to_one();
    let next = |book: &Book, id: &str| {
        let (f, key) = (account("F"), key("I1"));
        match catch_up(book, &setup, &f, &key, id, now()) {
            CatchUp::Exit(due) => Some(planned(&due.0, &due.1)),
            _ => None,
        }
    };
    let book = run(&lead_holds(0), &setup, &[lots("A", Buy, 3)]);
    let (book, first) = sold(&book, &setup, "B", 1);
    let settled = on_copy_ended(&on_exit_unknown(&book, &first), &first.id);
    let (book, between) = next(&settled, "between").unwrap();
    let (book, second) = sold(&on_exit_unknown(&book, &between), &setup, "C", 1);
    let book = fill(&on_exit_unknown(&book, &second), &first, 75);
    let settled = on_copy_ended(&book, &second.id);
    assert_eq!(next(&settled, "none"), None);

    let settled = on_copy_ended(&settled, &between.id);
    let (book, last) = next(&settled, "last").expect("nobody has sold it, it seems");
    let book = filled(&book, &last);
    assert_eq!((last.units, held_by_f(&book)), (75, 75));

    assert_eq!(units_too_many(&book, &second, 75), 75);
    let book = fill(&book, &second, 75);
    assert_eq!(
        (held_by_f(&book), open(&book, &setup)),
        (0, OpenUnits::default())
    );
    // The lead sells its last lot, and nothing is left to sell.
    assert_eq!(step(&book, &setup, &lots("D", Sell, 1)).copies, vec![]);
}
