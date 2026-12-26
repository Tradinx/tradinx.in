//! Entries that fill after they were given up, and the exits that catch up.

mod common;

use common::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    catch_up, on_copy_ended, on_late_fill, plan_exit, Book, Copy, CopyKind, CopyState, Follower,
    FollowerState, PositionKey, Setup, SetupState, Share, Side,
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

fn late(book: &Book, entry: &Copy, units: i64, to_come: &[Copy]) -> Book {
    on_late_fill(book, entry, units, dec!(100), dec!(1), today(), to_come)
}

fn caught_up(book: &Book, setup: &Setup) -> Option<(Book, Copy)> {
    catch_up(book, setup, &account("F"), &key("I1"), ID, now())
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

    let book = late(&book, &entry, 100, &[]);
    assert_eq!((held_by_f(&book), share_of(&book, "A")), (100, dec!(50)));

    let (book, exit) = caught_up(&book, &one_to_one()).unwrap();
    let (book, sent) = exited(&book, &exit);
    assert_eq!((sent, held_by_f(&book)), (50, 50));
    assert_eq!(caught_up(&book, &one_to_one()), None);
}

#[test]
fn a_late_fill_after_the_lead_left_is_exited_completely() {
    let (book, entry) = given_up(100);
    let book = lead_trades(&book, "B", Sell, 100);
    let book = late(&book, &entry, 100, &[]);
    assert_eq!(book.held[0].shares, vec![]);

    let (book, exit) = caught_up(&book, &one_to_one()).unwrap();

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
    let book = late(&book, &entry, 60, &[]);
    assert_eq!((held_by_f(&book), share_of(&book, "A")), (60, dec!(60)));
    assert_eq!(caught_up(&book, &one_to_one()), None);
}

#[test]
fn each_late_part_gets_its_own_share() {
    let (book, entry) = given_up(100);
    let book = late(&book, &entry, 40, &[]);
    let book = Book {
        lead_layers: lead_trades(&given_up(100).0, "B", Sell, 50).lead_layers,
        ..book
    };
    let entry = Copy {
        filled_units: 40,
        average_price: Some(dec!(100)),
        ..entry
    };
    // Half of the 60 new ones.
    let book = late(&book, &entry, 100, &[]);
    assert_eq!((held_by_f(&book), share_of(&book, "A")), (100, dec!(70)));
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

    let book = late(&closed.book, &entry, 100, std::slice::from_ref(&exit));
    assert_eq!(share_of(&book, "A"), dec!(100));
    let (book, sent) = exited(&book, &exit);

    assert_eq!((sent, share_of(&book, "A")), (50, dec!(50)));
    assert_eq!(held_by_f(&book), 60);
}

#[test]
fn a_late_fill_against_what_is_held_closes_it_first() {
    let (book, entry) = given_up(100);
    let setup = one_to_one();
    // The lead turned to short 30, and F followed.
    let sold = step(&book, &setup, &order("B", Sell, 130));
    let book = settle_all(&sold);
    assert_eq!(held_by_f(&book), -30);

    let book = late(&book, &entry, 100, &[]);
    assert_eq!((held_by_f(&book), &book.held[0].shares), (70, &vec![]));

    let (book, exit) = caught_up(&book, &setup).unwrap();
    assert_eq!(exited(&book, &exit).1, 70);
}

#[test]
fn nothing_is_caught_up_for_who_does_not_copy() {
    let (book, entry) = given_up(100);
    let book = lead_trades(&book, "B", Sell, 100);
    let book = late(&book, &entry, 100, &[]);
    let with = |state| Follower {
        state,
        ..one_to_one().followers[0].clone()
    };

    assert_eq!(
        caught_up(&book, &setup(&[with(FollowerState::Stopped)])),
        None
    );
    assert_eq!(caught_up(&book, &setup(&[])), None);
    let off = Setup {
        state: SetupState::Off,
        ..one_to_one()
    };
    assert_eq!(caught_up(&book, &off), None);

    // A pause only stops entries.
    let paused = with(FollowerState::Paused { until: None });
    assert!(caught_up(&book, &setup(&[paused])).is_some());
    let paused = Setup {
        state: SetupState::Paused,
        ..one_to_one()
    };
    assert!(caught_up(&book, &paused).is_some());
}

#[test]
fn nothing_is_caught_up_while_a_full_exit_is_on_its_way() {
    let (book, entry) = given_up(100);
    let book = lead_trades(&book, "B", Sell, 100);
    let book = late(&book, &entry, 100, &[]);
    let (book, exit) = caught_up(&book, &one_to_one()).unwrap();

    assert_eq!(caught_up(&book, &one_to_one()), None);
    // It ends without a fill, so the units are still owed.
    let (planned, _) = plan_exit(&book, &exit);
    let book = on_copy_ended(&planned, &exit.id);
    assert!(caught_up(&book, &one_to_one()).is_some());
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

    let book = late(&half_lot, &entry, 150, &[]);
    assert_eq!(caught_up(&book, &setup), None);

    let book = late(&one_lot, &entry, 150, &[]);
    let (book, exit) = caught_up(&book, &setup).unwrap();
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
    assert_eq!(caught_up(&book, &one_to_one()), None);
    let (book, entry) = given_up(100);
    let book = late(&lead_trades(&book, "B", Sell, 100), &entry, 100, &[]);
    let found = catch_up(&book, &one_to_one(), &account("F"), &other, ID, now());
    assert_eq!(found, None);
}
