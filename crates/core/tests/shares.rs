//! A lead close undoes the most recent opens first: what followers hold then.

mod common;

use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{
    is_within_maximum, on_copy_ended, plan_exit, Book, Copy, CopyKind, FollowerState, Held,
    LeadOrder, Setup, SetupState, Side, Size, SkipReason, Step,
};
use Side::{Buy, Sell};

fn only(size: Size) -> Setup {
    setup(&[follower("F", size)])
}

/// A finished order.
fn done(id: &str, side: Side, units: i64) -> LeadOrder {
    ended(order(id, side, units))
}

/// The follower's units after each of 30 times "buys 1, sells 1".
fn after_round_trips(book: &Book, setup: &Setup) -> Vec<i64> {
    let trips = (0..30).scan(book.clone(), |book, i| {
        let trip = [
            done(&format!("B{i}"), Buy, 1),
            done(&format!("S{i}"), Sell, 1),
        ];
        *book = run(book, setup, &trip);
        Some(held_by_f(book))
    });
    trips.collect()
}

/// The follower's units after each order.
fn after_each(book: &Book, setup: &Setup, orders: &[LeadOrder]) -> Vec<i64> {
    let steps = orders.iter().scan(book.clone(), |book, order| {
        *book = run(book, setup, std::slice::from_ref(order));
        Some(held_by_f(book))
    });
    steps.collect()
}

/// The book after one lead order whose exit is refused.
fn refused(book: &Book, setup: &Setup, order: &LeadOrder) -> Book {
    let step = step(book, setup, order);
    let next = |book: Book, copy: &Copy| match copy.kind {
        CopyKind::Exit { .. } => settle_part(&book, copy, 0).0,
        CopyKind::Entry { .. } => settle(&book, copy),
    };
    step.copies.iter().fold(step.book.clone(), next)
}

/// Side and units of each copy, sent one after the other.
fn sent(step: &Step) -> Vec<(Side, i64)> {
    let copies = step.copies.iter().scan(step.book.clone(), |book, copy| {
        let (next, units, _) = settle_part(book, copy, 10);
        *book = next;
        Some((copy.side, units))
    });
    copies.collect()
}

/// The lead bought 10 with A and 10 with B. `is_copied` is false for the ones
/// that F skipped.
fn after_buying(is_copied: [bool; 2]) -> Book {
    let late = |order: LeadOrder| LeadOrder {
        broker_updated_at: Some("2027-01-15T04:59:00Z".parse().unwrap()),
        ..order
    };
    let orders = [("A", is_copied[0]), ("B", is_copied[1])].map(|(id, is_copied)| {
        let bought = done(id, Buy, 10);
        if is_copied {
            bought
        } else {
            late(bought)
        }
    });
    let first = step(&lead_holds(0), &one_to_one(), &orders[0]);
    let reason = (!is_copied[0]).then_some(SkipReason::TooLate);
    assert_eq!(first.copies[0].reason, reason);
    run(&settle_all(&first), &one_to_one(), &orders[1..])
}

#[test]
fn round_trips_beside_an_old_position_change_nothing() {
    let book = run(&lead_holds(100), &one_to_one(), &[done("A", Buy, 2)]);
    assert_eq!(after_round_trips(&book, &one_to_one()), [2; 30]);
}

#[test]
fn round_trips_with_fixed_lots_change_nothing() {
    let fixed = only(Size::FixedLots(1));
    let book = run(&lead_holds(0), &fixed, &[done("A", Buy, 10)]);
    assert_eq!(after_round_trips(&book, &fixed), [1; 30]);
}

#[test]
fn a_big_sell_undoes_the_copied_buy_first() {
    let orders = [done("A", Buy, 2), done("B", Sell, 50)];
    let units = after_each(&lead_holds(100), &one_to_one(), &orders);
    assert_eq!(units, [2, 0]);
}

#[test]
fn units_sold_from_before_the_start_and_bought_back_are_copied() {
    let orders = [done("A", Sell, 4), done("B", Buy, 4), done("C", Sell, 4)];
    let units = after_each(&lead_holds(10), &one_to_one(), &orders);
    assert_eq!(units, [0, 4, 0]);
}

#[test]
fn half_of_the_lead_position_is_half_of_the_followers() {
    let lots = |order: LeadOrder| LeadOrder {
        lot_size: 75,
        ..order
    };
    let fixed = only(Size::FixedLots(4));
    let book = run(&lead_holds(0), &fixed, &[lots(done("A", Buy, 750))]);
    assert_eq!(held_by_f(&book), 300);
    let step = step(&book, &fixed, &lots(done("B", Sell, 375)));
    assert_eq!(plan_exit(&step.book, &step.copies[0]).1, 150);
}

#[test]
fn one_order_that_closes_unit_by_unit_exits_in_time() {
    let setup = only(times(dec!(0.2)));
    let book = run(&lead_holds(0), &setup, &[done("A", Buy, 10)]);
    let sells: Vec<_> = (1..=10).map(|total| order("B", Sell, total)).collect();
    let units = after_each(&book, &setup, &sells);
    assert_eq!(units, [2, 2, 2, 2, 1, 1, 1, 1, 1, 0]);
}

#[test]
fn small_finished_sells_do_not_empty_the_follower() {
    let setup = only(times(dec!(0.1)));
    let book = run(&lead_holds(0), &setup, &[done("Z", Buy, 100)]);
    assert_eq!(held_by_f(&book), 10);
    let sells: Vec<_> = (0..10).map(|i| done(&format!("A{i}"), Sell, 1)).collect();
    assert_eq!(held_by_f(&run(&book, &setup, &sells)), 9);
}

#[test]
fn cancelling_an_old_order_leaves_a_newer_position_alone() {
    let updates = [
        order("Z", Buy, 10),
        order("A", Sell, 1),
        order("C", Sell, 9),
        order("B", Buy, 10),
        done("A", Sell, 1),
    ];
    let book = run(&lead_holds(0), &only(times(dec!(0.2))), &updates);
    assert_eq!((held_by_f(&book), net(&book, &key("I1"))), (2, 10));
}

#[test]
fn a_close_exits_only_what_was_copied_of_the_closed_order() {
    let sold = [done("C", Sell, 10)];
    let only_second = after_buying([false, true]);
    assert_eq!(held_by_f(&only_second), 10);
    assert_eq!(held_by_f(&run(&only_second, &one_to_one(), &sold)), 0);

    let only_first = after_buying([true, false]);
    assert_eq!(held_by_f(&only_first), 10);
    assert_eq!(held_by_f(&run(&only_first, &one_to_one(), &sold)), 10);
}

#[test]
fn a_refused_exit_is_part_of_the_next_one() {
    let setup = one_to_one();
    let book = run(&lead_holds(0), &setup, &[done("A", Buy, 4)]);
    let first = step(&book, &setup, &done("B", Sell, 2));
    let (planned, units) = plan_exit(&first.book, &first.copies[0]);
    assert_eq!(units, 2);
    let refused = on_copy_ended(&planned, &first.copies[0].id);
    let second = step(&refused, &setup, &done("C", Sell, 1));
    assert_eq!(plan_exit(&second.book, &second.copies[0]).1, 3);
    assert_eq!(held_by_f(&settle_all(&second)), 1);
}

#[test]
fn crossing_zero_exits_everything_and_enters_the_rest() {
    let orders = [done("A", Buy, 3), done("B", Sell, 5)];
    let units = after_each(&lead_holds(0), &one_to_one(), &orders);
    assert_eq!(units, [3, -2]);
}

#[test]
fn a_share_is_cut_while_nothing_is_held() {
    let setup = only(times(dec!(0.6)));
    // The first sell takes a full lot of a share of half a lot. The second one
    // takes the rest of that share, though the follower holds nothing then.
    let orders = [
        done("A", Buy, 2),
        done("B", Sell, 1),
        done("C", Sell, 1),
        done("D", Buy, 4),
        done("E", Sell, 4),
    ];
    let units = after_each(&lead_holds(100), &setup, &orders);
    assert_eq!(units, [1, 0, 0, 2, 0]);
}

/// The setup with its follower stopped, and with the setup off.
fn idle(setup: &Setup) -> [Setup; 2] {
    let mut stopped = setup.clone();
    stopped.followers[0].state = FollowerState::Stopped;
    let off = Setup {
        state: SetupState::Off,
        ..setup.clone()
    };
    [stopped, off]
}

#[test]
fn a_share_is_cut_while_nothing_is_held_and_copying_is_off() {
    let tenth = only(times(dec!(0.1)));
    let orders = [done("A", Buy, 10), done("B", Sell, 1)];
    let ahead = run(&lead_holds(100), &tenth, &orders);
    let share = vec![("A".to_string(), dec!(0.9))];
    assert_eq!((held_by_f(&ahead), &ahead.held[0].shares), (0, &share));
    for idle in idle(&tenth) {
        let missed = run(&ahead, &idle, &[done("C", Sell, 9)]);
        assert_eq!(missed.held[0].shares, vec![]);
        let orders = [done("D", Buy, 2), done("E", Sell, 2)];
        assert_eq!(after_each(&missed, &one_to_one(), &orders), [2, 0]);
    }
}

/// F was short a lot less than its share of Z when an old entry made it long.
#[test]
fn a_close_also_takes_the_share_of_a_position_that_has_turned() {
    let setup = one_to_one();
    let short = step(&lead_holds(0), &setup, &done("Z", Sell, 5));
    let entry = &short.copies[0];
    let book = fill(&short.book, entry, 5);
    let turned = Book {
        held: vec![Held {
            units: 4,
            ..book.held[0].clone()
        }],
        ..on_copy_ended(&book, &entry.id)
    };
    for idle in idle(&setup) {
        let closed = run(&turned, &idle, &[done("C", Buy, 3)]);
        let left = vec![("Z".to_string(), dec!(2))];
        assert_eq!((held_by_f(&closed), &closed.held[0].shares), (4, &left));
    }
}

#[test]
fn units_held_while_copying_is_off_stay_until_the_lead_is_flat() {
    let setup = one_to_one();
    let book = run(&lead_holds(100), &setup, &[done("A", Buy, 2)]);
    for idle in idle(&setup) {
        let missed = run(&book, &idle, &[done("B", Sell, 2)]);
        let shares = |book: &Book| book.held[0].shares.clone();
        assert_eq!((held_by_f(&missed), shares(&missed)), (2, shares(&book)));
        let orders = [done("C", Buy, 3), done("D", Sell, 3), done("E", Sell, 100)];
        assert_eq!(after_each(&missed, &setup, &orders), [5, 2, 0]);
    }
}

#[test]
fn an_order_that_ends_exits_what_the_lead_left_while_copying_was_off() {
    let setup = only(Size::FixedLots(2));
    let orders = [done("A", Buy, 3), order("B", Sell, 1)];
    let book = run(&lead_holds(0), &setup, &orders);
    assert_eq!(held_by_f(&book), 2);
    for idle in idle(&setup) {
        let missed = run(&book, &idle, &[done("C", Sell, 5)]);
        assert_eq!((held_by_f(&missed), net(&missed, &key("I1"))), (2, -3));
        let end = [done("B", Sell, 1)];
        assert_eq!(after_each(&missed, &setup, &end), [0]);
    }
}

#[test]
fn a_close_reaches_the_units_from_before_the_start_last() {
    let updates = [
        order("Z", Buy, 1),
        order("A", Sell, 1),
        order("C", Sell, 8),
        order("B", Buy, 9),
        order("A", Sell, 9),
    ];
    let units = after_each(&lead_holds(9), &one_to_one(), &updates);
    assert_eq!(units, [1, 0, 0, 9, 1]);
}

#[test]
fn closing_orders_in_turns_undo_what_was_copied() {
    let updates = [
        order("Z", Buy, 8),
        order("A", Sell, 1),
        order("C", Sell, 1),
        done("A", Sell, 6),
        done("C", Sell, 2),
    ];
    let units = after_each(&lead_holds(2), &one_to_one(), &updates);
    assert_eq!(units, [8, 7, 6, 1, 0]);
}

/// F bought 3 with A. B sold 5 and F's exit was refused, so F is still 3 long
/// and the lead is 2 short.
fn left_long() -> Book {
    let book = run(&lead_holds(0), &one_to_one(), &[done("A", Buy, 3)]);
    let left = refused(&book, &one_to_one(), &done("B", Sell, 5));
    assert_eq!((held_by_f(&left), net(&left, &key("I1"))), (3, -2));
    left
}

#[test]
fn a_refused_full_exit_is_tried_again_when_the_lead_goes_flat() {
    let step = step(&left_long(), &one_to_one(), &done("C", Buy, 2));
    assert_eq!(sent(&step), [(Sell, 3)]);
    assert_eq!(held_by_f(&settle_all(&step)), 0);
}

#[test]
fn a_full_exit_missed_while_stopped_comes_with_the_next_lead_fill() {
    let book = run(&lead_holds(0), &one_to_one(), &[done("A", Buy, 3)]);
    for idle in idle(&one_to_one()) {
        let missed = run(&book, &idle, &[done("B", Sell, 5)]);
        assert_eq!(held_by_f(&missed), 3);
        let step = step(&missed, &one_to_one(), &done("C", Buy, 2));
        assert_eq!(sent(&step), [(Sell, 3)]);
    }
}

#[test]
fn a_refused_full_exit_comes_before_the_next_entry_on_the_other_side() {
    let step = step(&left_long(), &one_to_one(), &done("C", Sell, 1));
    assert_eq!(sent(&step), [(Sell, 3), (Sell, 1)]);
    let ids: Vec<_> = step.copies.iter().map(|copy| copy.id.as_str()).collect();
    assert_eq!(ids, ["L:C:1:F:exit", "L:C:1:F:entry"]);
    assert_eq!(held_by_f(&settle_all(&step)), -1);
}

#[test]
fn a_full_exit_on_its_way_is_not_given_twice() {
    let book = run(&lead_holds(0), &one_to_one(), &[done("A", Buy, 3)]);
    let closing = step(&book, &one_to_one(), &done("B", Sell, 5));
    assert_eq!(closing.copies.len(), 2);
    // A second full exit would cancel B's entry, which still waits.
    let more = step(&closing.book, &one_to_one(), &done("C", Sell, 1));
    let ids: Vec<_> = more.copies.iter().map(|copy| copy.id.as_str()).collect();
    assert_eq!(ids, ["L:C:1:F:entry"]);
    assert_eq!(more.copies[0].reason, None);
}

#[test]
fn the_end_of_an_old_order_does_not_repeat_a_full_exit() {
    let setup = only(times(dec!(0.2)));
    let orders = [done("Z", Buy, 10), order("A", Sell, 1)];
    let book = run(&lead_holds(0), &setup, &orders);
    let closing = step(&book, &setup, &done("C", Sell, 14));
    assert_eq!(closing.copies.len(), 2);
    let end = step(&closing.book, &setup, &done("A", Sell, 1));
    assert_eq!(end.copies, vec![]);
}

#[test]
fn an_entry_that_waits_on_the_other_side_still_gets_its_exit() {
    let book = run(&lead_holds(0), &one_to_one(), &[done("A", Buy, 3)]);
    let closing = step(&book, &one_to_one(), &done("B", Sell, 5));
    // The exit of 3 long is on its way, and B's entry of 2 short waits behind it.
    let flat = step(&closing.book, &one_to_one(), &done("C", Buy, 2));
    assert_eq!((flat.copies.len(), flat.copies[0].side), (1, Buy));
    let copies = closing.copies.iter().chain(&flat.copies);
    let book = copies.fold(flat.book.clone(), |book, copy| settle(&book, copy));
    assert_eq!(held_by_f(&book), 0);
}

#[test]
fn a_refused_exit_is_tried_again_while_the_lead_sells_older_units() {
    let book = run(&lead_holds(100), &one_to_one(), &[done("A", Buy, 2)]);
    let owing = refused(&book, &one_to_one(), &done("B", Sell, 2));
    assert_eq!(held_by_f(&owing), 2);
    let step = step(&owing, &one_to_one(), &done("C", Sell, 99));
    assert_eq!(sent(&step), [(Sell, 2)]);
}

#[test]
fn a_share_without_a_layer_ends_when_nothing_is_held() {
    let tenth = only(times(dec!(0.1)));
    let orders = [done("A", Buy, 10), order("B", Sell, 1)];
    let book = run(&lead_holds(100), &tenth, &orders);
    let [stopped, _] = idle(&tenth);
    let missed = run(&book, &stopped, &[done("C", Sell, 9)]);
    let orders = [
        done("D", Buy, 2),
        done("E", Sell, 1),
        done("F", Sell, 1),
        done("G", Buy, 4),
        done("H", Sell, 4),
    ];
    let units = after_each(&missed, &only(times(dec!(0.5))), &orders);
    assert_eq!(units, [2, 1, 0, 2, 0]);
}

#[test]
fn units_left_over_are_exited_when_the_lead_comes_back_in_one_order() {
    let step = step(&left_long(), &one_to_one(), &done("C", Buy, 5));
    assert_eq!(sent(&step), [(Sell, 3), (Buy, 3)]);
    let ids: Vec<_> = step.copies.iter().map(|copy| copy.id.as_str()).collect();
    assert_eq!(ids, ["L:C:5:F:exit", "L:C:5:F:entry"]);
    let book = settle_all(&step);
    assert_eq!((held_by_f(&book), net(&book, &key("I1"))), (3, 3));
}

#[test]
fn units_left_over_are_exited_when_a_flat_lead_opens_again() {
    let book = run(&lead_holds(0), &one_to_one(), &[done("A", Buy, 3)]);
    let left = refused(&book, &one_to_one(), &done("B", Sell, 3));
    let step = step(&left, &one_to_one(), &done("C", Buy, 2));
    assert_eq!(sent(&step), [(Sell, 3), (Buy, 2)]);
}

#[test]
fn units_left_over_do_not_count_against_the_maximum() {
    let mut setup = one_to_one();
    setup.followers[0].max_lots = Some(3);
    let fits = step(&left_long(), &setup, &done("C", Buy, 5));
    let reasons: Vec<_> = fits.copies.iter().map(|copy| copy.reason).collect();
    assert_eq!(reasons, [None, None]);
    let over = step(&left_long(), &setup, &done("C", Buy, 6));
    let reasons: Vec<_> = over.copies.iter().map(|copy| copy.reason).collect();
    assert_eq!(reasons, [None, Some(SkipReason::MaxLots)]);
}

#[test]
fn units_left_over_that_are_refused_again_go_with_the_next_close() {
    let setup = one_to_one();
    let book = refused(&left_long(), &setup, &done("C", Buy, 5));
    assert_eq!(held_by_f(&book), 6);
    let step = step(&book, &setup, &done("D", Sell, 1));
    assert_eq!(sent(&step), [(Sell, 4)]);
    assert_eq!(held_by_f(&settle_all(&step)), 2);
}

#[test]
fn a_first_open_gives_no_exit() {
    let first = step(&lead_holds(0), &one_to_one(), &done("A", Buy, 3));
    assert_eq!(sent(&first), [(Buy, 3)]);
    // The same after a position that ended without anything left over.
    let ended = [done("A", Buy, 3), done("B", Sell, 3)];
    let book = run(&lead_holds(0), &one_to_one(), &ended);
    let again = step(&book, &one_to_one(), &done("C", Buy, 2));
    assert_eq!(sent(&again), [(Buy, 2)]);
}

#[test]
fn an_entry_is_dropped_when_the_exit_before_it_made_no_room() {
    let mut setup = one_to_one();
    setup.followers[0].max_lots = Some(3);
    let step = step(&left_long(), &setup, &done("C", Buy, 5));
    let [exit, entry] = &step.copies[..] else {
        panic!("{:?}", step.copies);
    };
    let (gone, _, _) = settle_part(&step.book, exit, 10);
    assert!(is_within_maximum(&gone, entry, Some(3)));
    // Refused again: 3 held and 3 more would be 6.
    let (stays, _, _) = settle_part(&step.book, exit, 0);
    assert!(!is_within_maximum(&stays, entry, Some(3)));
    assert!(is_within_maximum(&stays, entry, Some(6)));
}

#[test]
fn only_earlier_entries_count_just_before_sending() {
    let first = step(&lead_holds(0), &one_to_one(), &done("A", Buy, 3));
    let second = step(&first.book, &one_to_one(), &done("B", Buy, 2));
    let fits = |copy, most| is_within_maximum(&second.book, copy, most);
    assert_eq!(
        (
            fits(&first.copies[0], Some(3)),
            fits(&first.copies[0], Some(2))
        ),
        (true, false)
    );
    assert_eq!(
        (
            fits(&second.copies[0], Some(5)),
            fits(&second.copies[0], Some(4))
        ),
        (true, false)
    );
    let other = Copy {
        follower: account("G"),
        ..second.copies[0].clone()
    };
    assert!(fits(&other, Some(2)));
}
