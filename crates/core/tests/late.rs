//! Entries that fill after they were given up, and the exits that catch up.

mod common;

use common::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    catch_up, on_copy_ended, on_exit_failed, on_late_fill, on_units_gone, plan_exit, Book, CatchUp,
    Copy, CopyKind, CopyState, Follower, FollowerState, HoldsLess, LateFill, PositionKey, Setup,
    SetupState, Share, Side,
};
use Side::{Buy, Sell};

const ID: &str = "L:A:100:F:entry:late:100";

/// The lead opened `units` with order A, and the entry for it was given up
/// before anything of it filled.
fn given_up(units: i64) -> (Book, Copy) {
    let step = step(&lead_holds(0), &one_to_one(), &order("A", Buy, units));
    let entry = step.copies[0].clone();
    (on_copy_ended(&step.book, &entry.id), entry)
}

fn lead_trades(book: &Book, id: &str, side: Side, units: i64) -> Book {
    let step = step(book, &one_to_one(), &order(id, side, units));
    assert_eq!(step.copies, vec![], "nothing is held, so nothing is copied");
    step.book
}

fn late(book: &Book, entry: &Copy, units: i64) -> Book {
    late_fill(book, entry, units).book
}

fn late_fill(book: &Book, entry: &Copy, units: i64) -> LateFill {
    on_late_fill(book, entry, units, dec!(100), dec!(1), today())
}

fn caught_up(book: &Book, setup: &Setup) -> CatchUp {
    catch_up(book, setup, &account("F"), &key("I1"), ID, now())
}

fn exit_due(book: &Book, setup: &Setup) -> (Book, Copy) {
    match caught_up(book, setup) {
        CatchUp::Exit(due) => *due,
        other => panic!("{other:?} is no exit"),
    }
}

fn share_of(book: &Book, order_id: &str) -> Decimal {
    let shares = &book.held[0].shares;
    let found = shares.iter().find(|(id, _)| id == order_id);
    found.map_or(Decimal::ZERO, |(_, units)| *units)
}

/// Sends the exit and fills it.
fn exited(book: &Book, exit: &Copy) -> (Book, i64) {
    let (book, sent, _) = settle_part(book, exit, 10);
    (book, sent)
}

#[test]
fn a_late_fill_gets_only_what_the_lead_still_holds_of_its_order() {
    let (book, entry) = given_up(100);
    let book = lead_trades(&book, "B", Sell, 50);

    let book = late(&book, &entry, 100);
    assert_eq!((held_by_f(&book), share_of(&book, "A")), (100, dec!(50)));

    let (book, exit) = exit_due(&book, &one_to_one());
    let (book, sent) = exited(&book, &exit);
    assert_eq!((sent, held_by_f(&book)), (50, 50));
    assert_eq!(caught_up(&book, &one_to_one()), CatchUp::Nothing);
}

#[test]
fn a_late_fill_after_the_lead_left_is_exited_completely() {
    let (book, entry) = given_up(100);
    let book = lead_trades(&book, "B", Sell, 100);
    let book = late(&book, &entry, 100);
    assert_eq!(book.held[0].shares, vec![]);

    let (book, exit) = exit_due(&book, &one_to_one());

    let share = Share {
        parts: vec![],
        is_flat: true,
    };
    assert_eq!(exit.id, ID);
    assert_eq!(exit.kind, CopyKind::Exit { share });
    assert_eq!((exit.side, exit.state), (Sell, CopyState::Pending));
    assert_eq!((exit.units, exit.created_at), (0, now()));
    assert_eq!(book.exiting[0].copy_id, ID);
    assert!(book.exiting[0].is_flat);
    let (book, sent) = exited(&book, &exit);
    assert_eq!((sent, held_by_f(&book)), (100, 0));
    assert_eq!(book.exiting, vec![]);
}

#[test]
fn a_late_fill_keeps_its_share_while_the_lead_holds_all_of_the_order() {
    let (book, entry) = given_up(100);
    let book = late(&book, &entry, 60);
    assert_eq!((held_by_f(&book), share_of(&book, "A")), (60, dec!(60)));
    assert_eq!(caught_up(&book, &one_to_one()), CatchUp::Nothing);
}

#[test]
fn each_late_part_gets_its_own_share() {
    let (book, entry) = given_up(100);
    let book = late(&book, &entry, 40);
    let sold = step(&book, &one_to_one(), &order("B", Sell, 50));
    let book = settle_all(&sold);
    assert_eq!((held_by_f(&book), share_of(&book, "A")), (20, dec!(20)));
    let entry = Copy {
        filled_units: 40,
        average_price: Some(dec!(100)),
        ..entry
    };
    // Half of the 60 new ones.
    let book = late(&book, &entry, 100);
    assert_eq!((held_by_f(&book), share_of(&book, "A")), (80, dec!(50)));
}

/// F holds 10 of another order. The exit for the lead's close is made, but not
/// worked out yet, when the entry fills late. It will take its part itself.
#[test]
fn an_exit_that_is_still_to_come_does_not_take_its_part_twice() {
    let setup = one_to_one();
    let book = run(&lead_holds(0), &setup, &[order("Z", Buy, 10)]);
    let opened = step(&book, &setup, &order("A", Buy, 100));
    let entry = opened.copies[0].clone();
    let book = on_copy_ended(&opened.book, &entry.id);
    let closed = step(&book, &setup, &order("B", Sell, 50));
    let exit = closed.copies[0].clone();

    let book = late(&closed.book, &entry, 100);
    assert_eq!(share_of(&book, "A"), dec!(100));
    let (book, sent) = exited(&book, &exit);

    assert_eq!((sent, share_of(&book, "A")), (50, dec!(50)));
    assert_eq!(held_by_f(&book), 60);
}

/// The same exit is worked out and still on its way, or it ended without that.
/// Either way the lead has closed half.
#[test]
fn a_late_fill_counts_an_exit_that_is_worked_out_or_has_ended() {
    let setup = one_to_one();
    let book = run(&lead_holds(0), &setup, &[order("Z", Buy, 10)]);
    let opened = step(&book, &setup, &order("A", Buy, 100));
    let entry = opened.copies[0].clone();
    let book = on_copy_ended(&opened.book, &entry.id);
    let closed = step(&book, &setup, &order("B", Sell, 50));
    let exit = &closed.copies[0];
    for book in [
        plan_exit(&closed.book, exit).0,
        on_copy_ended(&closed.book, &exit.id),
    ] {
        let book = late(&book, &entry, 100);
        assert_eq!(share_of(&book, "A"), dec!(50));
    }
}

#[test]
fn a_late_fill_against_what_is_held_closes_it_first() {
    let (book, entry) = given_up(100);
    let setup = one_to_one();
    // The lead turned to short 30, and F followed.
    let sold = step(&book, &setup, &order("B", Sell, 130));
    let book = settle_all(&sold);
    assert_eq!(held_by_f(&book), -30);

    let book = late(&book, &entry, 100);
    assert_eq!((held_by_f(&book), &book.held[0].shares), (70, &vec![]));

    let (book, exit) = exit_due(&book, &setup);
    assert_eq!(exited(&book, &exit).1, 70);
}

#[test]
fn nothing_is_caught_up_for_who_does_not_copy() {
    let (book, entry) = given_up(100);
    let book = lead_trades(&book, "B", Sell, 100);
    let book = late(&book, &entry, 100);
    let with = |state| Follower {
        state,
        ..one_to_one().followers[0].clone()
    };

    assert_eq!(
        caught_up(&book, &setup(&[with(FollowerState::Stopped)])),
        CatchUp::Nothing
    );
    assert_eq!(caught_up(&book, &setup(&[])), CatchUp::Nothing);
    let off = Setup {
        state: SetupState::Off,
        ..one_to_one()
    };
    assert_eq!(caught_up(&book, &off), CatchUp::Nothing);

    // A pause only stops entries.
    let paused = with(FollowerState::Paused { until: None });
    exit_due(&book, &setup(&[paused]));
    let paused = Setup {
        state: SetupState::Paused,
        ..one_to_one()
    };
    exit_due(&book, &paused);
}

#[test]
fn a_full_exit_on_its_way_is_waited_for() {
    let (book, entry) = given_up(100);
    let book = lead_trades(&book, "B", Sell, 100);
    let book = late(&book, &entry, 100);
    let (book, exit) = exit_due(&book, &one_to_one());

    assert_eq!(caught_up(&book, &one_to_one()), CatchUp::Later);
    // It ends without a fill, so the units are still owed.
    let (planned, _) = plan_exit(&book, &exit);
    let book = on_copy_ended(&planned, &exit.id);
    exit_due(&book, &one_to_one());
}

#[test]
fn less_than_a_lot_is_not_caught_up() {
    let setup = one_to_one();
    let lots = |order| tradinx_core::LeadOrder {
        lot_size: 75,
        ..order
    };
    let opened = step(&lead_holds(0), &setup, &lots(order("A", Buy, 150)));
    let entry = opened.copies[0].clone();
    let book = on_copy_ended(&opened.book, &entry.id);
    let half_lot = step(&book, &setup, &lots(order("B", Sell, 74))).book;
    let one_lot = step(&book, &setup, &lots(order("B", Sell, 75))).book;

    let book = late(&half_lot, &entry, 150);
    assert_eq!(caught_up(&book, &setup), CatchUp::Nothing);

    let book = late(&one_lot, &entry, 150);
    let (book, exit) = exit_due(&book, &setup);
    assert_eq!(exit.lot_size, 75);
    assert_eq!(exited(&book, &exit).1, 75);
}

#[test]
fn nothing_held_is_nothing_to_catch_up() {
    let book = lead_holds(0);
    let other = PositionKey {
        product: tradinx_core::Product::Carryforward,
        ..key("I1")
    };
    assert_eq!(caught_up(&book, &one_to_one()), CatchUp::Nothing);
    let (book, entry) = given_up(100);
    let book = late(&lead_trades(&book, "B", Sell, 100), &entry, 100);
    let found = catch_up(&book, &one_to_one(), &account("F"), &other, ID, now());
    assert_eq!(found, CatchUp::Nothing);
}

/// A buys 50, B sells 50, A buys 50 more. One of the two entries fills late.
fn one_of_two_entries_is_late(is_first_late: bool) -> Book {
    let setup = one_to_one();
    let first = step(&lead_holds(0), &setup, &order("A", Buy, 50));
    let entry = first.copies[0].clone();
    let book = match is_first_late {
        true => on_copy_ended(&first.book, &entry.id),
        false => settle_all(&first),
    };
    let book = settle_all(&step(&book, &setup, &order("B", Sell, 50)));
    assert_eq!(held_by_f(&book), 0);
    let second = step(&book, &setup, &order("A", Buy, 100));
    let (book, entry) = match is_first_late {
        true => (settle_all(&second), entry),
        false => {
            let entry = second.copies[0].clone();
            (on_copy_ended(&second.book, &entry.id), entry)
        }
    };
    let book = late(&book, &entry, 50);
    match caught_up(&book, &setup) {
        CatchUp::Exit(due) => exited(&due.0, &due.1).0,
        CatchUp::Nothing => book,
        CatchUp::Later => panic!("no full exit is on its way"),
    }
}

/// What the lead closed belongs to the entry before it, not to the one after.
#[test]
fn a_late_fill_counts_what_was_closed_since_its_own_entry() {
    for is_first_late in [true, false] {
        let book = one_of_two_entries_is_late(is_first_late);
        assert_eq!(held_by_f(&book), 50, "first is late: {is_first_late}");
        assert_eq!(share_of(&book, "A"), dec!(50));
    }
}

/// At three times the size: the lead has 1 from before and sells 3, and the
/// follower's sell of 6 is late. The lead buys 3, the follower buys 3, and then
/// the 6 fill. They close the 3, and nothing buys those back.
#[test]
fn a_late_fill_says_when_the_follower_ends_with_less() {
    let setup = setup(&[follower("F", times(dec!(3)))]);
    let sold = step(&lead_holds(1), &setup, &order("A", Sell, 3));
    let entry = sold.copies[0].clone();
    assert_eq!((entry.side, entry.units), (Sell, 6));
    let book = on_copy_ended(&sold.book, &entry.id);
    let book = settle_all(&step(&book, &setup, &order("B", Buy, 3)));
    assert_eq!(held_by_f(&book), 3);

    let late = late_fill(&book, &entry, 6);

    let less = HoldsLess {
        side: Buy,
        units: 0,
        share: dec!(3),
    };
    assert_eq!(late.holds_less, Some(less));
    let (book, exit) = exit_due(&late.book, &setup);
    let (book, sent) = exited(&book, &exit);
    assert_eq!((sent, held_by_f(&book)), (3, 0));
}

/// A part of what it held was still owed, and more than that is gone.
#[test]
fn only_units_that_were_rightly_held_count_as_less() {
    let (book, entry) = given_up(100);
    // The lead turned to short 30 and back to short 10. The last exit did not
    // fill, so F holds 30 of which 20 are owed.
    let setup = one_to_one();
    let book = settle_all(&step(&book, &setup, &order("B", Sell, 130)));
    let closed = step(&book, &setup, &order("C", Buy, 20));
    let (planned, _) = plan_exit(&closed.book, &closed.copies[0]);
    let book = on_copy_ended(&planned, &closed.copies[0].id);
    assert_eq!(held_by_f(&book), -30);

    assert_eq!(late_fill(&book, &entry, 20).holds_less, None);
    let less = HoldsLess {
        side: Sell,
        units: 5,
        share: dec!(10),
    };
    assert_eq!(late_fill(&book, &entry, 25).holds_less, Some(less));
}

#[test]
fn a_late_fill_that_crosses_nothing_is_no_loss() {
    let (book, entry) = given_up(100);
    assert_eq!(late_fill(&book, &entry, 100).holds_less, None);
    assert_eq!(late_fill(&book, &entry, 0).holds_less, None);
}

/// The exit of the units on the old side fails, and they leave the account some
/// other way. The lead is flat before the entry for the new side has filled. So
/// the next exit is for the wrong side, and its end leads to the right one.
#[test]
fn an_exit_that_comes_too_late_for_its_side_leads_to_one_for_the_other() {
    let setup = one_to_one();
    let book = run(&lead_holds(0), &setup, &[ended(order("A", Side::Buy, 75))]);
    let turned = step(&book, &setup, &ended(order("B", Side::Sell, 225)));
    let [exit, entry] = &turned.copies[..] else {
        panic!("{:?}", turned.copies);
    };
    let (book, units) = plan_exit(&turned.book, exit);
    assert_eq!(units, 75);
    let book = on_exit_failed(&book, exit);
    let back = step(&book, &setup, &ended(order("C", Side::Buy, 150)));
    let [old] = &back.copies[..] else {
        panic!("{:?}", back.copies);
    };
    let book = on_units_gone(&back.book, &account("F"), &key("I1"), 0);
    let book = settle(&book, entry);
    assert_eq!((held_by_f(&book), old.side), (-150, Side::Sell));

    let (book, units) = plan_exit(&book, old);
    let book = on_copy_ended(&book, &old.id);

    assert_eq!(units, 0);
    let next = catch_up(&book, &setup, &account("F"), &key("I1"), "next", now());
    let CatchUp::Exit(next) = next else {
        panic!("{next:?}");
    };
    assert_eq!(
        (next.1.side, plan_exit(&next.0, &next.1).1),
        (Side::Buy, 150)
    );
}
