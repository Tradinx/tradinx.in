mod common;

use chrono::{Days, NaiveDate};
use common::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    holds_other_side, on_copy_ended, on_copy_filled, plan_exit, Book, Copy, CopyKind, Held, Part,
    Share, Side,
};
use Side::{Buy, Sell};

/// A pending entry of `units` and the book that waits for it.
fn entry(side: Side, units: i64) -> (Book, Copy) {
    let step = step(&lead_holds(0), &one_to_one(), &order("A", side, units));
    (step.book, step.copies[0].clone())
}

fn exit(side: Side, share: Share) -> Copy {
    Copy {
        id: "L:X:1:F:exit".to_string(),
        lead_order_id: "X".to_string(),
        kind: CopyKind::Exit { share },
        units: 0,
        ..entry(side, 1).1
    }
}

/// The lead closed units that its order Z opened.
fn part(closes: i64, units_before: i64) -> Share {
    let part = Part {
        order_id: "Z".to_string(),
        closes,
        units_before,
    };
    Share {
        parts: vec![part],
        is_flat: closes == units_before,
    }
}

/// Units that were all entered for the lead's order Z.
fn row(units: i64, average: Decimal) -> Held {
    Held {
        account: account("F"),
        key: key("I1"),
        units,
        lot_size: 1,
        average_price: average,
        multiplier: dec!(1),
        day_base_price: average,
        realised_today: dec!(0),
        day: today(),
        carried: None,
        shares: shares(&[("Z", units.abs())]),
        missed: vec![],
        lot_due: 0,
        fills: 0,
    }
}

fn shares(units: &[(&str, i64)]) -> Vec<(String, Decimal)> {
    let shares = units
        .iter()
        .map(|(id, units)| (id.to_string(), Decimal::from(*units)));
    shares.collect()
}

fn holding(row: Held) -> Book {
    Book {
        held: vec![row],
        ..lead_holds(0)
    }
}

fn fill_at(book: &Book, copy: &Copy, units: i64, average: Decimal) -> Book {
    on_copy_filled(book, copy, units, average, dec!(1), today())
}

fn next_day() -> NaiveDate {
    today() + Days::new(1)
}

#[test]
fn an_entry_from_flat_starts_at_the_fill_price() {
    let (book, copy) = entry(Sell, 5);
    let book = on_copy_filled(&book, &copy, 2, dec!(100), dec!(10), today());
    let expected = Held {
        fills: 1,
        multiplier: dec!(10),
        shares: shares(&[("A", 2)]),
        ..row(-2, dec!(100))
    };
    assert_eq!(book.held, vec![expected]);
    assert_eq!(book.waiting[0].units, 3);
}

#[test]
fn both_averages_are_blended_by_units() {
    let copy = entry(Buy, 1).1;
    let book = holding(Held {
        day_base_price: dec!(110),
        ..row(3, dec!(100))
    });
    let held = &fill_at(&book, &copy, 1, dec!(120)).held[0];
    assert_eq!(
        (held.units, held.average_price, held.day_base_price),
        (4, dec!(105), dec!(112.5))
    );
}

#[test]
fn a_new_part_is_priced_from_the_change_in_value() {
    let (book, copy) = entry(Buy, 4);
    let book = fill_at(&book, &copy, 2, dec!(100));
    let copy = Copy {
        filled_units: 2,
        average_price: Some(dec!(100)),
        ..copy
    };
    // 4 at 101 means the last 2 filled at 102
    let held = &fill_at(&book, &copy, 4, dec!(101)).held[0];
    assert_eq!((held.units, held.average_price), (4, dec!(101)));
}

#[test]
fn an_impossible_change_in_value_uses_the_reported_average() {
    let copy = Copy {
        filled_units: 2,
        average_price: Some(dec!(100)),
        ..entry(Buy, 3).1
    };
    let held = &fill_at(&lead_holds(0), &copy, 3, dec!(50)).held[0];
    assert_eq!((held.units, held.average_price), (1, dec!(50)));
}

#[test]
fn a_total_that_is_not_higher_changes_nothing() {
    let (book, copy) = entry(Buy, 4);
    let copy = Copy {
        filled_units: 2,
        average_price: Some(dec!(100)),
        ..copy
    };
    assert_eq!(fill_at(&book, &copy, 2, dec!(101)), book);
    assert_eq!(fill_at(&book, &copy, 1, dec!(101)), book);
}

#[test]
fn an_exit_books_the_profit_since_the_day_base() {
    let long = Held {
        day_base_price: dec!(105),
        realised_today: dec!(7),
        multiplier: dec!(10),
        ..row(5, dec!(100))
    };
    let copy = exit(Sell, part(2, 5));
    let sold = on_copy_filled(
        &holding(long.clone()),
        &copy,
        2,
        dec!(108),
        dec!(10),
        today(),
    );
    let expected = Held {
        fills: 1,
        units: 3,
        realised_today: dec!(67),
        ..long
    };
    assert_eq!(sold.held, vec![expected]);
}

#[test]
fn a_short_gains_when_the_price_falls() {
    let copy = exit(Buy, part(2, 5));
    let held = &fill_at(&holding(row(-5, dec!(100))), &copy, 2, dec!(90)).held[0];
    assert_eq!((held.units, held.realised_today), (-3, dec!(20)));
}

#[test]
fn an_exit_never_goes_past_zero_and_keeps_the_row() {
    let book = holding(row(2, dec!(100)));
    let held = &fill_at(&book, &exit(Sell, part(5, 5)), 5, dec!(101)).held[0];
    assert_eq!((held.units, held.realised_today), (0, dec!(2)));
}

#[test]
fn an_exit_with_nothing_to_close_is_not_a_position() {
    let copy = exit(Sell, part(5, 5));
    assert_eq!(fill_at(&lead_holds(0), &copy, 5, dec!(100)).held, vec![]);
    let short = holding(row(-2, dec!(100)));
    assert_eq!(fill_at(&short, &copy, 5, dec!(100)), short);
}

#[test]
fn an_entry_against_an_old_holding_closes_it_first() {
    let book = holding(row(3, dec!(100)));
    let copy = entry(Sell, 5).1;
    let even = &fill_at(&book, &copy, 3, dec!(110)).held[0];
    assert_eq!((even.units, even.realised_today), (0, dec!(30)));
    let over = &fill_at(&book, &copy, 5, dec!(110)).held[0];
    assert_eq!(
        (over.units, over.average_price, over.realised_today),
        (-2, dec!(110), dec!(30))
    );
}

#[test]
fn rows_of_an_earlier_day_move_to_the_new_day_first() {
    let book = holding(Held {
        realised_today: dec!(50),
        ..row(5, dec!(100))
    });
    let copy = exit(Sell, part(1, 5));
    let held = on_copy_filled(&book, &copy, 1, dec!(103), dec!(1), next_day());
    assert_eq!(
        (held.held[0].day, held.held[0].realised_today),
        (next_day(), dec!(3))
    );
}

#[test]
fn an_ended_copy_leaves_the_lists() {
    let (book, copy) = entry(Buy, 5);
    assert_eq!(on_copy_ended(&book, "other"), book);
    assert_eq!(on_copy_ended(&book, &copy.id).waiting, vec![]);

    let long = run(&lead_holds(0), &one_to_one(), &[order("A", Buy, 5)]);
    let step = step(&long, &one_to_one(), &order("B", Sell, 5));
    assert_eq!(step.book.exiting.len(), 1);
    let ended = on_copy_ended(&step.book, &step.copies[0].id);
    assert_eq!(ended.exiting, vec![]);
}

#[test]
fn plan_exit_saves_the_share_and_what_was_sent() {
    let (book, units) = plan_exit(&holding(row(8, dec!(100))), &exit(Sell, part(2, 10)));
    let expected = vec![("Z".to_string(), dec!(6.4))];
    assert_eq!((units, &book.held[0].shares), (1, &expected));
    assert_eq!((book.held[0].units, book.planned.len()), (8, 1));
    let planned = &book.planned[0];
    assert_eq!((planned.exit_units, planned.has_closed), (1, true));
}

#[test]
fn plan_exit_leaves_the_same_side_alone() {
    let short = holding(Held {
        shares: shares(&[("Y", 2)]),
        ..row(-2, dec!(100))
    });
    let (book, units) = plan_exit(&short, &exit(Sell, part(5, 5)));
    assert_eq!((&book.held, units), (&short.held, 0));
}

/// The exit was for units on the other side. They were sold already, and an
/// entry has filled since. The lead has closed a part of what that one opened.
#[test]
fn an_exit_takes_its_close_also_when_the_position_has_turned() {
    let left_behind = Share {
        is_flat: true,
        ..part(3, 4)
    };
    let long = holding(row(4, dec!(100)));
    let (book, units) = plan_exit(&long, &exit(Buy, left_behind));
    assert_eq!((units, &book.held[0].shares), (0, &shares(&[("Z", 1)])));
}

#[test]
fn plan_exit_of_an_entry_is_nothing() {
    let (book, copy) = entry(Buy, 5);
    assert_eq!(plan_exit(&book, &copy), (book.clone(), 0));
}

#[test]
fn the_other_side_is_only_about_held_units() {
    let book = holding(row(3, dec!(100)));
    let is_held = |side| holds_other_side(&book, &account("F"), &key("I1"), side);
    assert_eq!((is_held(Buy), is_held(Sell)), (false, true));
    assert!(!holds_other_side(&book, &account("G"), &key("I1"), Sell));
    assert!(!holds_other_side(&book, &account("F"), &key("I2"), Sell));
    // Also while a full exit is on its way: it may be a later one in the queue.
    let long = run(&lead_holds(0), &one_to_one(), &[order("A", Buy, 5)]);
    let leaving = step(&long, &one_to_one(), &order("B", Sell, 5)).book;
    assert!(holds_other_side(&leaving, &account("F"), &key("I1"), Sell));
}

fn share_ids(book: &Book) -> Vec<&str> {
    let shares = book.held[0].shares.iter();
    shares.map(|(id, _)| id.as_str()).collect()
}

#[test]
fn entries_add_to_the_share_of_their_lead_order() {
    let copy = entry(Buy, 5).1;
    let held = &fill_at(&holding(row(3, dec!(100))), &copy, 2, dec!(100)).held[0];
    assert_eq!(held.shares, shares(&[("Z", 3), ("A", 2)]));
    let earlier = Copy {
        filled_units: 2,
        ..copy
    };
    let more = fill_at(&holding(held.clone()), &earlier, 5, dec!(100));
    assert_eq!(more.held[0].shares, shares(&[("Z", 3), ("A", 5)]));
}

#[test]
fn an_exit_fill_drops_only_shares_without_a_layer_and_only_at_zero() {
    let lead = run(&lead_holds(0), &setup(&[]), &[order("Z", Buy, 5)]);
    let book = Book {
        held: vec![Held {
            shares: shares(&[("Y", 2), ("Z", 3)]),
            ..row(5, dec!(100))
        }],
        ..lead
    };
    let copy = exit(Sell, part(5, 5));
    let part = fill_at(&book, &copy, 4, dec!(100));
    assert_eq!(part.held[0].shares, book.held[0].shares);
    let all = fill_at(&book, &copy, 5, dec!(100));
    assert_eq!(all.held[0].units, 0);
    assert_eq!(all.held[0].shares, shares(&[("Z", 3)]));
}

#[test]
fn an_entry_that_turns_the_row_around_drops_the_old_shares() {
    let book = holding(row(3, dec!(100)));
    let copy = entry(Sell, 5).1;
    let at_once = fill_at(&book, &copy, 5, dec!(100));
    assert_eq!(at_once.held[0].shares, shares(&[("A", 2)]));

    let to_zero = fill_at(&book, &copy, 3, dec!(100));
    let copy = Copy {
        filled_units: 3,
        ..copy
    };
    let in_parts = fill_at(&to_zero, &copy, 5, dec!(100));
    assert_eq!(in_parts.held[0].shares, shares(&[("A", 2)]));
}

#[test]
fn a_flat_lead_ends_every_share() {
    let book = holding(Held {
        shares: shares(&[("Y", 2), ("Z", 3)]),
        ..row(5, dec!(100))
    });
    let (book, units) = plan_exit(&book, &exit(Sell, part(3, 3)));
    assert_eq!((units, share_ids(&book).len()), (5, 0));
}

#[test]
fn a_close_takes_only_from_the_orders_it_names() {
    let book = holding(Held {
        shares: shares(&[("Y", 2), ("Z", 3)]),
        ..row(5, dec!(100))
    });
    let not_flat = Share {
        is_flat: false,
        ..part(3, 3)
    };
    let (book, units) = plan_exit(&book, &exit(Sell, not_flat));
    assert_eq!((units, share_ids(&book)), (3, vec!["Y"]));
}

#[test]
fn an_order_that_took_from_no_share_forces_no_lot() {
    let book = holding(Held {
        shares: vec![("Y".to_string(), dec!(4.5))],
        ..row(5, dec!(100))
    });
    // X is done, but it closed units of Z, which the follower never copied.
    let done = step(&book, &setup(&[]), &ended(order("X", Sell, 1))).book;
    let not_flat = Share {
        is_flat: false,
        ..part(3, 3)
    };
    let (planned, units) = plan_exit(&done, &exit(Sell, not_flat));
    assert_eq!((units, planned.planned), (0, vec![]));
}

#[test]
fn huge_shares_do_not_overflow() {
    let share = Share {
        is_flat: false,
        ..part(i64::MAX - 1, i64::MAX)
    };
    let (_, units) = plan_exit(&holding(row(i64::MAX, dec!(100))), &exit(Sell, share));
    assert!(units >= i64::MAX - 2, "{units}");
}
