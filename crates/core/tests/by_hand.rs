//! The user has seen that the lead holds something else than its orders say. The
//! book takes it over, and what followers hold too much goes only by hand.

mod common;

use common::hand::*;
use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{
    done_by_hand, holds_other_side, is_within_maximum, lead_differs, on_copy_ended, on_exit_failed,
    on_expired, on_late_fill, on_units_gone, open_units, plan_exit, prune, take_lead_position,
    Book, CatchUp, CopyKind, CopyState, Follower, FollowerState, LeadOrder, NotYet, Setup, Share,
    Side, SkipReason,
};
use Side::{Buy, Sell};

/// A login, a restart (the book comes from the database) and an opening market
/// send nothing. Then "Exit now" does.
fn goes_only_by_hand(book: &Book, units: i64) {
    let held = held_by_f(book);
    assert_eq!((asked(book), left(book)), (CatchUp::Nothing, units));

    let (book, exit) = pressed(book, "hand");

    assert_eq!((exit.units, exit.side), (units, Sell));
    let book = on_copy_ended(&fill(&book, &exit, units), &exit.id);
    assert_eq!((parts(&book), left(&book)), ((held, 0), 0));
}

#[test]
fn a_lead_that_is_flat() {
    let book = taken(&both_hold(), 0);

    assert_eq!((net(&book, &i1()), parts(&book)), (0, (0, 10)));
    assert_eq!(lead_differs(&book, &[]), []);
    goes_only_by_hand(&book, 10);
}

#[test]
fn a_lead_that_holds_less() {
    let book = taken(&both_hold(), 4);

    assert_eq!((net(&book, &i1()), parts(&book)), (4, (4, 6)));
    assert_eq!(lead_differs(&book, &[(i1(), 4)]), []);
    goes_only_by_hand(&book, 6);
}

/// What it has in addition is its own, like what it held before the start.
#[test]
fn a_lead_that_holds_more() {
    let book = taken(&both_hold(), 15);

    assert_eq!((net(&book, &i1()), parts(&book)), (15, (10, 0)));
    assert_eq!((asked(&book), left(&book)), (CatchUp::Nothing, 0));
    // The copied units go first, and the others exit nothing.
    let book = run(&book, &one_to_one(), &[ended(order("B", Sell, 10))]);
    assert_eq!(parts(&book), (0, 0));
    let step = step(&book, &one_to_one(), &order("C", Sell, 5));
    assert_eq!((net(&step.book, &i1()), step.copies), (0, vec![]));
}

/// The lead had 3 units of its own before the start.
#[test]
fn its_own_units_are_one_layer() {
    let bought = [ended(order("A", Buy, 10))];
    let book = run(&lead_holds(3), &one_to_one(), &bought);

    let more = taken(&book, 20);
    assert_eq!(more.lead_layers.len(), 2);
    let less = taken(&book, 5);
    assert_eq!(parts(&less), (2, 8));
    let sold = run(&less, &one_to_one(), &[ended(order("B", Sell, 2))]);
    assert_eq!((net(&sold, &i1()), parts(&sold)), (3, (0, 8)));
}

#[test]
fn a_lead_that_has_turned() {
    let book = taken(&both_hold(), -5);

    assert_eq!((net(&book, &i1()), parts(&book)), (-5, (0, 10)));
    // Closing its own units exits nothing.
    let step = step(&book, &one_to_one(), &order("B", Buy, 5));
    let entries = step.copies.len();
    assert_eq!((entries, parts(&step.book)), (0, (0, 10)));
    goes_only_by_hand(&book, 10);
}

#[test]
fn a_short_position_and_an_unknown_one() {
    let sold = [ended(order("A", Sell, 10))];
    let short = taken(&run(&lead_holds(0), &one_to_one(), &sold), -4);
    assert_eq!(parts(&short), (-4, -6));
    let (_, exit) = pressed(&short, "hand");
    assert_eq!((exit.units, exit.side), (6, Buy));

    let new = take_lead_position(&both_hold(), &key("I2"), 7, &[], today()).unwrap();
    assert_eq!((net(&new, &key("I2")), parts(&new)), (7, (10, 0)));
}

#[test]
fn the_same_position_changes_only_the_day_it_was_seen_on() {
    let traded = vec![(i1().instrument, today())];
    let book = both_hold();
    assert_eq!(taken(&book, 10), Book { traded, ..book });
    let book = both_hold();
    assert_eq!(taken(&taken(&book, 4), 4), taken(&book, 4));
}

/// The lead goes on: it closes the rest, opens again and closes that.
#[test]
fn the_next_orders_of_the_lead_leave_them_alone() {
    let book = taken(&both_hold(), 4);

    let closed = run(&book, &one_to_one(), &[ended(order("B", Sell, 4))]);
    assert_eq!(parts(&closed), (0, 6));
    let opened = run(&closed, &one_to_one(), &[ended(order("C", Buy, 3))]);
    assert_eq!(parts(&opened), (3, 6));
    let closed = run(&opened, &one_to_one(), &[ended(order("D", Sell, 3))]);

    assert_eq!((parts(&closed), left(&closed)), ((0, 6), 6));
    assert_eq!(asked(&closed), CatchUp::Nothing);
}

/// An entry of the other side would close them, also when the lead turns with
/// one order and all others are leaving.
#[test]
fn an_entry_of_the_other_side_is_refused() {
    for book in [taken(&both_hold(), 0), taken(&both_hold(), 4)] {
        let step = step(&book, &one_to_one(), &order("B", Sell, 9));

        let entry = step.copies.last().unwrap();
        assert_eq!(entry.reason, Some(SkipReason::HoldsOtherSide));
        assert!(holds_other_side(&book, &account("F"), &i1(), Sell));
        assert!(!holds_other_side(&book, &account("F"), &i1(), Buy));
    }
}

#[test]
fn they_count_for_the_maximum() {
    let setup = setup(&[Follower {
        max_lots: Some(12),
        ..follower("F", times(dec!(1)))
    }]);
    let book = taken(&both_hold(), 0);

    let entry = |units| step(&book, &setup, &order("B", Buy, units)).copies[0].clone();

    assert_eq!(entry(2).state, CopyState::Pending);
    assert_eq!(entry(3).reason, Some(SkipReason::MaxLots));
    assert!(is_within_maximum(&book, &entry(2), Some(12)));
    assert!(!is_within_maximum(&book, &entry(2), Some(11)));
}

#[test]
fn each_account_has_its_own_maximum() {
    let limited = |name: &str| Follower {
        max_lots: Some(12),
        ..follower(name, times(dec!(1)))
    };
    let bought = [ended(order("A", Buy, 10))];
    let first = run(&lead_holds(0), &setup(&[limited("F")]), &bought);
    let book = taken(&first, 0);

    let step = step(&book, &setup(&[limited("G")]), &order("B", Buy, 12));

    assert_eq!(step.copies[0].state, CopyState::Pending);
}

/// Units that were owed before go like before, also by themselves.
#[test]
fn what_was_owed_before_is_still_owed() {
    let sold = step(&both_hold(), &one_to_one(), &order("B", Sell, 3));
    let (book, _) = plan_exit(&sold.book, &sold.copies[0]);
    let failed = on_exit_failed(&book, &sold.copies[0]);

    let book = taken(&failed, 2);

    assert_eq!(parts(&book), (5, 5));
    let CatchUp::Exit(due) = asked(&book) else {
        panic!("3 units are owed")
    };
    assert_eq!(plan_exit(&due.0, &due.1).1, 3);
}

/// F still holds units of a position that the lead has left. When the lead has
/// units of its own on that side now, they are owed all the same.
#[test]
fn units_left_over_do_not_become_those_of_the_lead() {
    let stopped = with_state(FollowerState::Stopped);
    let book = run(&both_hold(), &stopped, &[ended(order("B", Sell, 10))]);
    assert_eq!((net(&book, &i1()), parts(&book)), (0, (10, 0)));

    let book = taken(&book, 5);

    assert_eq!((parts(&book), left(&book)), ((10, 0), 10));
    let CatchUp::Exit(due) = asked(&book) else {
        panic!("10 units are owed")
    };
    assert_eq!(plan_exit(&due.0, &due.1).1, 10);
}

fn with_state(state: FollowerState) -> Setup {
    setup(&[Follower {
        state,
        ..follower("F", times(dec!(1)))
    }])
}

/// What the lead closed while the follower was stopped goes with them, and does
/// not sell itself when the follower goes on.
#[test]
fn a_stopped_follower_holds_them_too() {
    let stopped = with_state(FollowerState::Stopped);
    let book = run(&both_hold(), &stopped, &[ended(order("B", Sell, 3))]);

    let book = taken(&book, 0);

    assert_eq!((parts(&book), open(&book, &stopped).left), ((0, 10), 10));
    assert_eq!(asked(&book), CatchUp::Nothing);
    let off = open_units(&book, None, &account("F"), &i1());
    assert_eq!(off.left, 10);
}

/// Only whole lots go by hand. The rest goes with the next close.
#[test]
fn part_of_a_lot_stays_with_the_rest() {
    let half = setup(&[follower("F", times(dec!(0.5)))]);
    let bought = [ended(order("A", Buy, 10))];
    let book = run(&lead_holds(0), &half, &bought);

    let book = taken(&book, 7);

    // The share is 3.5 now.
    assert_eq!(parts(&book), (4, 1));
    let sold = run(&book, &half, &[ended(order("B", Sell, 1))]);
    assert_eq!(parts(&sold), (3, 1));
    assert_eq!(parts(&taken(&book, 0)), (0, 5));
}

/// F has sold its one lot before the lead sold all of its own, so it holds
/// nothing and still has a share. It must not count for the next position.
#[test]
fn a_share_without_units_ends_too() {
    let third = setup(&[follower("F", times(dec!(0.34)))]);
    let ahead = [ended(order("A", Buy, 3)), ended(order("B", Sell, 1))];
    let ahead = run(&lead_holds(0), &third, &ahead);
    assert_eq!((held_by_f(&ahead), ahead.held[0].shares.len()), (0, 1));

    let book = taken(&ahead, 0);

    let next = [ended(order("C", Buy, 6)), ended(order("D", Sell, 3))];
    let book = run(&book, &third, &next);
    assert_eq!(parts(&book), (1, 0));
    assert_eq!(book.held[0].shares, [("C".to_string(), dec!(1))]);
}

#[test]
fn the_user_marks_them_as_done() {
    let book = taken(&both_hold(), 4);

    let done = done_by_hand(&book, &account("F"), &i1());

    assert_eq!((parts(&done), left(&done)), ((4, 0), 0));
    let other = done_by_hand(&book, &account("G"), &i1());
    assert_eq!(other, book);
}

#[test]
fn they_end_with_the_contract_and_with_the_position() {
    let book = taken(&both_hold(), 4);
    let gone = |left| parts(&on_units_gone(&book, &account("F"), &i1(), left));

    assert_eq!(parts(&on_expired(&book, &i1().instrument)), (0, 0));
    assert_eq!(on_expired(&book, &key("I2").instrument), book);
    // A night can forget the empty row of the units that rules may exit.
    let alone = Book {
        held: vec![],
        ..taken(&both_hold(), 0)
    };
    assert_eq!(parts(&on_expired(&alone, &i1().instrument)), (0, 0));
    assert_eq!(on_expired(&alone, &key("I2").instrument), alone);
    // The user has sold some, and those go first.
    assert_eq!([gone(20), gone(10), gone(7)], [(4, 6), (4, 6), (4, 3)]);
    assert_eq!([gone(4), gone(3), gone(0)], [(4, 0), (3, 0), (0, 0)]);
}

#[test]
fn a_night_keeps_them() {
    let book = taken(&both_hold(), 0);
    let later = today() + chrono::Days::new(30);

    assert_eq!(parts(&prune(&book, later)), (0, 10));
    let done = done_by_hand(&book, &account("F"), &i1());
    assert_eq!(prune(&done, later).by_hand, []);
}

/// What an entry on its way will hold is not known yet.
#[test]
fn the_book_waits_for_an_entry() {
    let step = step(&both_hold(), &one_to_one(), &order("B", Buy, 5));

    assert_eq!(
        take_lead_position(&step.book, &i1(), 0, &[], today()),
        Err(NotYet::OnItsWay)
    );
    assert!(take_lead_position(&step.book, &key("I2"), 5, &[], today()).is_ok());
    let filled = settle_all(&step);
    assert_eq!(parts(&taken(&filled, 0)), (0, 15));
}

/// An entry that was given up can still fill. What the lead does not hold any
/// more is owed at once, like after an order of the lead.
#[test]
fn a_late_fill_of_what_the_lead_lost_is_owed() {
    let bought = step(&lead_holds(0), &one_to_one(), &order("A", Buy, 10));
    let entry = &bought.copies[0];
    let given_up = on_copy_ended(&bought.book, &entry.id);

    let book = taken(&given_up, 4);
    let late = on_late_fill(&book, entry, 10, dec!(100), dec!(1), today()).book;

    assert_eq!((parts(&late), left(&late)), ((10, 0), 6));
    let CatchUp::Exit(due) = asked(&late) else {
        panic!("6 units are owed")
    };
    assert_eq!(plan_exit(&due.0, &due.1).1, 6);
}

/// An entry that was given up sold after all. The account has as many less.
#[test]
fn a_late_fill_of_the_other_side_closes_them_first() {
    let short = step(&lead_holds(0), &one_to_one(), &order("S", Sell, 15));
    let entry = &short.copies[0];
    let book = taken(&both_hold(), 4);
    let late = |units| on_late_fill(&book, entry, units, dec!(90), dec!(1), today());

    let some = late(5);
    assert_eq!((parts(&some.book), some.holds_less), ((4, 1), None));
    // One unit that F rightly held.
    let more = late(7);
    let missing = more.holds_less.map(|less| (less.side, less.units));
    assert_eq!((parts(&more.book), missing), ((3, 0), Some((Buy, 3))));
    assert_eq!(parts(&late(15).book), (-5, 0));
}

#[test]
fn both_reasons_say_what_to_do() {
    let texts = [NotYet::OnItsWay, NotYet::InDoubt].map(|reason| reason.to_string());

    assert!(texts[0].contains("Try again"), "{}", texts[0]);
    assert!(texts[1].contains("Choose \"Done\""), "{}", texts[1]);
}

/// It belongs to no order of the lead, and takes no part of what it holds.
#[test]
fn an_exit_by_hand_is_an_exit_of_no_lead_order() {
    let (_, exit) = pressed(&taken(&both_hold(), 4), "hand");

    assert_eq!((exit.id.as_str(), exit.units, exit.side), ("hand", 6, Sell));
    assert_eq!((exit.lead_order_id, exit.fill_id), Default::default());
    assert_eq!(
        (exit.setup_id, exit.state),
        ("S1".into(), CopyState::Pending)
    );
    let share = Share {
        parts: vec![],
        is_flat: false,
    };
    assert_eq!(exit.kind, CopyKind::Exit { share });
}

/// What belongs to units that rules may exit does not go with them.
#[test]
fn they_have_no_share_and_no_lot_that_is_due() {
    let mut book = both_hold();
    book.held[0].lot_due = 1;

    let book = taken(&book, 4);

    let row = &book.by_hand[0];
    assert_eq!((row.shares.len(), row.missed.len()), (0, 0));
    assert_eq!((row.lot_due, row.fills), (0, 0));
    assert_eq!((parts(&book), book.held[0].lot_due), ((5, 5), 1));
}

/// Nothing that waits for another position stands in the way.
#[test]
fn an_exit_of_another_position_does_not_matter() {
    let i2 = |id, side, units| LeadOrder {
        key: key("I2"),
        ..order(id, side, units)
    };
    let both = run(&both_hold(), &one_to_one(), &[ended(i2("X", Buy, 5))]);
    let sold = step(&both, &one_to_one(), &i2("Y", Sell, 3));
    let (planned, _) = plan_exit(&sold.book, &sold.copies[0]);
    // The user has sold 3 of the 5, so the exit of 3 is for more than is due.
    let mut book = planned.clone();
    book.held.iter_mut().for_each(|row| {
        if row.key == key("I2") {
            row.units = 2;
            row.shares = vec![("X".into(), 2.into())];
        }
    });

    assert_eq!(
        take_lead_position(&book, &key("I2"), 0, &[], today()),
        Err(NotYet::OnItsWay)
    );
    assert_eq!(parts(&taken(&book, 4)), (4, 6));
}
