//! Which units of the exits in doubt are still due when another order has closed
//! some.

mod common;

use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{
    on_copy_ended, on_exit_failed, on_exit_unknown, on_late_fill, open_units, plan_exit, units_due,
    Book, Copy, Held, InDoubt, LeadOrder, OpenUnits, Side,
};
use Side::{Buy, Sell};

const LOT: i64 = 75;

fn lots(id: &str, side: Side, lots: i64) -> LeadOrder {
    LeadOrder {
        lot_size: LOT,
        ..ended(order(id, side, lots * LOT))
    }
}

fn open(book: &Book) -> OpenUnits {
    open_units(book, Some(&one_to_one()), &account("F"), &key("I1"))
}

fn in_doubt(exits: &[&Copy]) -> OpenUnits {
    OpenUnits {
        in_doubt: exits.iter().map(|exit| (exit.id.clone(), LOT)).collect(),
        ..OpenUnits::default()
    }
}

/// F holds what the lead has bought.
fn holding(units: i64) -> Book {
    run(&lead_holds(0), &one_to_one(), &[lots("A", Buy, units)])
}

/// The lead sells a lot, and the exit has its units.
fn sold(book: &Book, id: &str) -> (Book, Copy) {
    let step = step(book, &one_to_one(), &lots(id, Sell, 1));
    let (book, units) = plan_exit(&step.book, &step.copies[0]);
    let exit = Copy {
        units,
        ..step.copies[0].clone()
    };
    assert_eq!(units, LOT);
    (book, exit)
}

fn lost(book: &Book, id: &str) -> (Book, Copy) {
    let (book, exit) = sold(book, id);
    (on_exit_unknown(&book, &exit), exit)
}

/// An order that is no exit closes a lot.
fn closed_by_another(book: &Book) -> Book {
    late(book, Sell)
}

/// An entry that the lead does not hold any more fills late.
fn late(book: &Book, side: Side) -> Book {
    let late = Copy {
        id: "late".into(),
        side,
        ..step(&lead_holds(0), &one_to_one(), &lots("Z", Buy, 1)).copies[0].clone()
    };
    on_late_fill(book, &late, LOT, dec!(100), dec!(1), today()).book
}

#[test]
fn units_that_are_owed_go_before_those_in_doubt() {
    let (book, first) = lost(&holding(3), "B");
    let (book, second) = sold(&book, "C");
    let book = on_exit_failed(&book, &second);
    let both = OpenUnits {
        left: LOT,
        ..in_doubt(&[&first])
    };
    assert_eq!(open(&book), both);

    assert_eq!(open(&closed_by_another(&book)), in_doubt(&[&first]));
}

#[test]
fn units_of_the_exit_that_was_lost_last_go_first() {
    let (book, first) = lost(&holding(3), "B");
    let (book, second) = lost(&book, "C");
    assert_eq!(open(&book), in_doubt(&[&first, &second]));

    assert_eq!(open(&closed_by_another(&book)), in_doubt(&[&first]));
}

/// One exit is lost and the next one on its way when another order closes a lot.
/// So the two are for a lot too many, and what the next one then sells is not due
/// for the lost one.
#[test]
fn an_exit_on_its_way_counts_when_another_order_closes_units() {
    let (book, first) = lost(&holding(3), "B");
    let (book, second) = sold(&book, "C");

    let book = fill(&closed_by_another(&book), &second, LOT);

    assert_eq!((held_by_f(&book), open(&book)), (LOT, OpenUnits::default()));
    let lost = &book.in_doubt[0];
    assert_eq!((&lost.copy_id, lost.not_due), (&first.id, LOT));
}

/// The lost exit may have sold the lot that is left to sell, and the one on its
/// way has not. So that one sends nothing.
#[test]
fn an_exit_on_its_way_gives_way_to_one_that_may_have_sold_its_units() {
    let (book, first) = lost(&holding(4), "B");
    let (book, second) = sold(&book, "C");

    let book = closed_by_another(&book);

    assert_eq!(units_due(&book, &second), 0);
    assert_eq!(open(&book), in_doubt(&[&first]));
    let found = on_copy_ended(&fill(&book, &first, LOT), &first.id);
    let ended = on_copy_ended(&found, &second.id);
    assert_eq!(
        (held_by_f(&ended), open(&ended)),
        (150, OpenUnits::default())
    );
    // When it was never placed, the one on its way sells them.
    assert_eq!(units_due(&on_copy_ended(&book, &first.id), &second), LOT);
}

/// Two exits are lost, and other orders have closed as many units. While the next
/// exit is on its way, an entry fills late that the lead has sold already. Only
/// the lot of that exit waits for the lost ones, and the new one is still to be
/// sold.
#[test]
fn an_exit_that_ends_leaves_no_more_than_its_own_units_to_the_lost_ones() {
    let (book, _) = lost(&holding(6), "B");
    let (book, _) = lost(&book, "C");
    let book = closed_by_another(&closed_by_another(&book));
    let (book, third) = sold(&book, "D");
    let book = late(&book, Buy);

    let book = on_exit_failed(&book, &third);

    assert_eq!(
        (held_by_f(&book), due(&book)),
        (375, vec![(LOT, 0), (0, 0)])
    );
    assert_eq!(open(&book).left, LOT);
}

/// An exit is on its way when another order closes a lot, and all that is left
/// may be sold by the lost ones. However it ends, what it was for is due there.
#[test]
fn units_of_an_exit_that_cannot_be_sent_are_due_for_those_in_doubt() {
    let (book, _) = lost(&holding(4), "B");
    let (book, _) = lost(&book, "C");
    let (book, third) = sold(&book, "D");
    let book = closed_by_another(&closed_by_another(&book));
    // The first may have sold it, and the third has not yet.
    assert_eq!(
        (held_by_f(&book), due(&book)),
        (150, vec![(LOT, 0), (0, 0)])
    );
    assert_eq!(units_due(&book, &third), 0);

    for (book, others) in [
        (on_exit_failed(&book, &third), 0),
        (on_exit_unknown(&book, &third), 1),
    ] {
        let of_the_last = vec![(0, 0); others];
        assert_eq!(due(&book), [vec![(LOT, 0), (0, 0)], of_the_last].concat());
        assert_eq!(open(&book).left, 0);
    }
}

/// The lead still holds the lot that is left.
#[test]
fn nothing_is_due_of_an_exit_whose_units_another_order_has_closed() {
    let (book, _) = lost(&holding(3), "B");
    let (book, second) = sold(&book, "C");
    let book = closed_by_another(&closed_by_another(&book));

    let book = on_exit_failed(&book, &second);

    assert_eq!((held_by_f(&book), due(&book)), (LOT, vec![(0, 0)]));
}

/// The lead is flat and then goes short, so F gets one more exit.
#[test]
fn no_more_is_due_than_is_held() {
    let sells = |book: &Book, id, units| step(book, &one_to_one(), &lots(id, Sell, units));
    let planned = |book: &Book, exit: &Copy| {
        let (book, units) = plan_exit(book, exit);
        let exit = Copy {
            units,
            ..exit.clone()
        };
        (book, exit)
    };
    let step = sells(&holding(3), "B", 2);
    let (book, first) = planned(&step.book, &step.copies[0]);
    let (book, second) = sold(&on_exit_unknown(&book, &first), "C");
    let book = fill(&closed_by_another(&book), &second, LOT);
    let book = on_copy_ended(&book, &second.id);
    assert_eq!((held_by_f(&book), due(&book)), (LOT, vec![(LOT, 0)]));

    let step = sells(&book, "D", 1);

    assert_eq!(plan_exit(&step.book, &step.copies[0]).1, 0);
}

/// All that is held may be sold by the lost exit, although it is not due. So
/// nothing is sent.
#[test]
fn an_exit_sends_nothing_that_may_be_sold() {
    let (book, first) = lost(&holding(2), "B");
    let book = closed_by_another(&book);
    let book = run(&book, &one_to_one(), &[lots("C", Buy, 1)]);
    let (book, second) = sold(&book, "D");
    assert_eq!((held_by_f(&book), units_due(&book, &second)), (150, LOT));

    let sells = step(&book, &one_to_one(), &lots("E", Sell, 1));
    let book = closed_by_another(&sells.book);

    assert_eq!(units_due(&book, &second), 0);
    assert_eq!(book.in_doubt[0].copy_id, first.id);
}

/// F holds these units, a lot of them is due, and so many exits are in doubt.
fn with_a_lot_due(units: i64, in_doubt: &[(&str, i64, i64, i64)]) -> Book {
    let book = holding(units / LOT);
    let rows = in_doubt.iter().map(|(id, units, not_due, lot)| InDoubt {
        copy_id: (*id).into(),
        account: account("F"),
        key: key("I1"),
        side: Sell,
        units: *units,
        is_by_hand: false,
        not_due: *not_due,
        lot: *lot,
    });
    let held = book.held.iter().map(|row| Held {
        lot_due: LOT,
        ..row.clone()
    });
    Book {
        held: held.collect(),
        in_doubt: rows.collect(),
        ..book.clone()
    }
}

/// How many units of each exit in doubt are due, and how many of the lot.
fn due(book: &Book) -> Vec<(i64, i64)> {
    let rows = book.in_doubt.iter();
    rows.map(|row| (row.units - row.not_due, row.lot)).collect()
}

/// It is due once, however often it is asked for.
#[test]
fn a_lot_that_must_wait_for_an_exit_in_doubt_is_due_there() {
    let book = with_a_lot_due(150, &[("old", 150, 150, 0)]);
    let exit = sold(&holding(2), "B").1;
    for _ in 0..2 {
        let (planned, units) = plan_exit(&book, &exit);
        assert_eq!((units, due(&planned)), (0, vec![(LOT, LOT)]));
        let (again, units) = plan_exit(&planned, &exit);
        assert_eq!((units, due(&again)), (0, vec![(LOT, LOT)]));
    }
}

/// The first and the last one in doubt are of another account.
#[test]
fn units_are_only_due_for_exits_of_the_same_account() {
    let of_others = |book: Book| {
        let [first, own, last] = <[InDoubt; 3]>::try_from(book.in_doubt).unwrap();
        let of_g = |lost: InDoubt| InDoubt {
            account: account("G"),
            ..lost
        };
        Book {
            in_doubt: vec![of_g(first), own, of_g(last)],
            ..book
        }
    };
    let wait = ["first", "own", "last"].map(|id| (id, 150, 150, 0));
    let book = of_others(with_a_lot_due(150, &wait));
    let (planned, _) = plan_exit(&book, &sold(&holding(2), "B").1);
    assert_eq!(due(&planned), [(0, 0), (LOT, LOT), (0, 0)]);

    let are_due = ["first", "own", "last"].map(|id| (id, LOT, 0, 0));
    let book = of_others(with_a_lot_due(150, &are_due));
    assert_eq!(due(&closed_by_another(&book)), [(LOT, 0), (0, 0), (LOT, 0)]);
}

#[test]
fn a_lot_of_an_exit_that_was_never_placed_is_due_with_the_one_in_doubt() {
    let book = with_a_lot_due(LOT, &[("first", LOT, 0, LOT), ("second", LOT, LOT, 0)]);

    assert_eq!(due(&on_copy_ended(&book, "first")), [(LOT, LOT)]);
}

#[test]
fn a_lot_that_another_order_has_closed_is_not_due_for_the_one_in_doubt() {
    let book = with_a_lot_due(150, &[("old", LOT, 0, LOT)]);

    assert_eq!(due(&closed_by_another(&book)), [(0, 0)]);
}

#[test]
fn no_more_is_due_of_an_exit_than_it_has_units() {
    let lost = [
        ("first", 150, 0, 0),
        ("second", 150, LOT, 0),
        ("third", LOT, LOT, 0),
    ];
    let book = with_a_lot_due(150, &lost);

    assert_eq!(due(&on_copy_ended(&book, "first")), [(150, 0), (LOT, 0)]);
}
