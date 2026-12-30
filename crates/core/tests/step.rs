mod common;

use chrono::TimeDelta;
use common::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    holds_other_side, on_copy_ended, on_lead_order, Book, Copy, CopyKind, CopyState, Exiting,
    Follower, FollowerState, LeadOrder, OrderState, Part, Seen, SetupState, Share, Side, Size,
    SkipReason, Step, Waiting, AT_MARKET,
};
use Side::{Buy, Sell};

fn unpriced(order: LeadOrder) -> LeadOrder {
    LeadOrder {
        average_price: None,
        ..order
    }
}

fn paused(follower: Follower) -> Follower {
    Follower {
        state: FollowerState::Paused { until: None },
        ..follower
    }
}

fn stopped(follower: Follower) -> Follower {
    Follower {
        state: FollowerState::Stopped,
        ..follower
    }
}

fn f(size: Size) -> Follower {
    follower("F", size)
}

fn limit(copy: &Copy) -> Option<Decimal> {
    match copy.kind {
        CopyKind::Entry { limit } => limit,
        CopyKind::Exit { .. } => panic!("{} is an exit", copy.id),
    }
}

fn share(copy: &Copy) -> Share {
    match &copy.kind {
        CopyKind::Exit { share } => share.clone(),
        CopyKind::Entry { .. } => panic!("{} is an entry", copy.id),
    }
}

fn ids(step: &Step) -> Vec<&str> {
    step.copies.iter().map(|copy| copy.id.as_str()).collect()
}

fn reasons(step: &Step) -> Vec<Option<SkipReason>> {
    step.copies.iter().map(|copy| copy.reason).collect()
}

fn part(order_id: &str, closes: i64, units_before: i64) -> Part {
    Part {
        order_id: order_id.to_string(),
        closes,
        units_before,
    }
}

/// The book after follower F copied a lead buy of `units`.
fn long(units: i64) -> Book {
    run(&lead_holds(0), &one_to_one(), &[order("Z", Buy, units)])
}

#[test]
fn one_lead_buy_gives_one_entry_per_follower() {
    let wide = Follower {
        max_gap_pct: Some(dec!(2)),
        ..follower("G", Size::FixedLots(3))
    };
    let setup = setup(&[f(times(dec!(0.5))), wide]);
    let update = LeadOrder {
        lot_size: 75,
        ..order("A", Buy, 300)
    };
    let step = step(&lead_holds(0), &setup, &update);
    assert_eq!(ids(&step), ["L:A:300:F:entry", "L:A:300:G:entry"]);
    let sizes: Vec<_> = step
        .copies
        .iter()
        .map(|c| (c.units, limit(c), c.state, c.side))
        .collect();
    assert_eq!(
        sizes,
        [
            (150, Some(dec!(101)), CopyState::Pending, Buy),
            (225, Some(dec!(102)), CopyState::Pending, Buy)
        ]
    );
}

#[test]
fn a_new_copy_leaves_the_service_fields_empty() {
    let step = step(&lead_holds(0), &one_to_one(), &order("A", Buy, 5));
    let expected = Copy {
        id: "L:A:5:F:entry".to_string(),
        setup_id: "S1".to_string(),
        fill_id: "L:A:5".to_string(),
        lead_order_id: "A".to_string(),
        follower: account("F"),
        key: key("I1"),
        kind: CopyKind::Entry {
            limit: Some(dec!(101)),
        },
        side: Buy,
        units: 5,
        lot_size: 1,
        state: CopyState::Pending,
        reason: None,
        message: None,
        client_tag: None,
        order_ids: vec![],
        refused: vec![],
        tries: vec![],
        is_written_off: false,
        still_open: Vec::new(),
        found_gone: 0,
        closed_late: 0,
        never_placed: 0,
        closed_too_many: 0,
        maybe_too_many: 0,
        known_too_many: 0,
        is_left_behind: false,
        asked_while: None,
        filled_units: 0,
        average_price: None,
        attempt: 0,
        created_at: now(),
        sent_at: None,
    };
    assert_eq!(step.copies, vec![expected]);
    let waiting = Waiting {
        copy_id: "L:A:5:F:entry".to_string(),
        lead_order_id: "A".to_string(),
        account: account("F"),
        key: key("I1"),
        side: Buy,
        units: 5,
        lot_size: 1,
        cover_day: None,
    };
    assert_eq!(step.book.waiting, vec![waiting]);
    assert_eq!(step.book.planned[0].entry_lots, 5);
}

#[test]
fn crossing_zero_gives_exit_then_entry() {
    let step = step(&long(3), &one_to_one(), &order("A", Sell, 5));
    assert_eq!(ids(&step), ["L:A:5:F:exit", "L:A:5:F:entry"]);
    let expected = Share {
        parts: vec![part("Z", 3, 3)],
        is_flat: true,
    };
    assert_eq!(
        (share(&step.copies[0]), step.copies[0].units),
        (expected, 0)
    );
    assert_eq!((step.copies[1].side, step.copies[1].units), (Sell, 2));
    let exiting = Exiting {
        copy_id: "L:A:5:F:exit".to_string(),
        account: account("F"),
        key: key("I1"),
        side: Sell,
        is_flat: true,
        to_take: Some(share(&step.copies[0])),
        units: 0,
        is_by_hand: false,
        lot: 0,
    };
    assert_eq!(step.book.exiting, vec![exiting]);
    assert_eq!(held_by_f(&settle_all(&step)), -2);
}

#[test]
fn all_exits_come_before_all_entries() {
    let setup = setup(&[f(times(dec!(1))), follower("G", times(dec!(1)))]);
    let book = run(&lead_holds(0), &setup, &[order("Z", Buy, 3)]);
    let step = step(&book, &setup, &order("A", Sell, 5));
    assert_eq!(
        ids(&step),
        [
            "L:A:5:F:exit",
            "L:A:5:G:exit",
            "L:A:5:F:entry",
            "L:A:5:G:entry"
        ]
    );
}

#[test]
fn paused_follower_still_exits() {
    let setup = setup(&[paused(f(times(dec!(1))))]);
    let step = step(&long(3), &setup, &order("A", Sell, 5));
    assert_eq!(reasons(&step), [None, Some(SkipReason::FollowerPaused)]);
    assert_eq!(held_by_f(&settle_all(&step)), 0);
}

#[test]
fn paused_setup_still_exits() {
    let mut setup = one_to_one();
    setup.state = SetupState::Paused;
    let step = step(&long(3), &setup, &order("A", Sell, 5));
    assert_eq!(reasons(&step), [None, Some(SkipReason::SetupPaused)]);
    assert_eq!(held_by_f(&settle_all(&step)), 0);
}

#[test]
fn limits_do_not_stop_an_exit() {
    let setup = one_to_one();
    let mut conditions = conditions(&setup);
    conditions.logged_in.clear();
    conditions.day_pnl = [(account("F"), dec!(-1000000))].into();
    let update = LeadOrder {
        segment: None,
        ..order("A", Sell, 3)
    };
    let step = on_lead_order(
        &long(3),
        &setup,
        &update,
        dec!(0),
        OWN_APP,
        Seen::AfterReconnect,
        &conditions,
    );
    assert_eq!(ids(&step), ["L:A:3:F:exit"]);
    assert_eq!(held_by_f(&settle_all(&step)), 0);
}

/// Up to a minute ahead is a clock that is a little off.
#[test]
fn a_fill_with_a_time_far_ahead_is_only_exited() {
    let setup = setup(&[f(times(dec!(1)))]);
    let given = |book: &Book, order: LeadOrder, ahead, seen| {
        let update = LeadOrder {
            broker_updated_at: Some(now() + TimeDelta::seconds(ahead)),
            ..order
        };
        let conditions = conditions(&setup);
        on_lead_order(book, &setup, &update, dec!(0), OWN_APP, seen, &conditions)
    };
    for seen in [Seen::Live, Seen::AfterReconnect] {
        let entry = |ahead| given(&lead_holds(0), order("A", Buy, 1), ahead, seen);
        let why = |step: Step| (step.copies[0].state, step.copies[0].reason);
        assert_eq!(why(entry(60)), (CopyState::Pending, None));
        let too_late = (CopyState::Skipped, Some(SkipReason::TooLate));
        assert_eq!(why(entry(61)), too_late);

        let exit = given(&long(3), order("A", Sell, 3), 19_800, seen);
        assert_eq!(ids(&exit), ["L:A:3:F:exit"]);
        assert_eq!(held_by_f(&settle_all(&exit)), 0);
    }
}

#[test]
fn stopped_follower_gets_nothing() {
    let setup = setup(&[stopped(f(times(dec!(1))))]);
    let step = step(&long(3), &setup, &ended(order("A", Sell, 5)));
    assert_eq!(step.copies, vec![]);
    assert_eq!(net(&step.book, &key("I1")), -2);
}

#[test]
fn a_setup_that_is_off_only_follows_the_lead() {
    let mut setup = one_to_one();
    setup.state = SetupState::Off;
    let step = step(&long(3), &setup, &ended(order("A", Sell, 5)));
    assert_eq!(step.copies, vec![]);
    assert_eq!(net(&step.book, &key("I1")), -2);
}

#[test]
fn skipped_entry_is_not_caught_up_later() {
    let setup = one_to_one();
    let late = LeadOrder {
        broker_updated_at: Some("2027-01-15T04:59:00Z".parse().unwrap()),
        ..order("A", Buy, 3)
    };
    let first = step(&lead_holds(0), &setup, &late);
    assert_eq!(reasons(&first), [Some(SkipReason::TooLate)]);
    assert_eq!(
        (first.copies[0].units, first.copies[0].state),
        (3, CopyState::Skipped)
    );
    assert_eq!(first.book.waiting, vec![]);
    let second = step(&first.book, &setup, &order("A", Buy, 5));
    assert_eq!((second.copies.len(), second.copies[0].units), (1, 2));
}

#[test]
fn fixed_lots_go_once_per_lead_order() {
    let setup = setup(&[f(Size::FixedLots(3))]);
    let first = step(&lead_holds(0), &setup, &order("A", Buy, 1));
    assert_eq!(first.copies[0].units, 3);
    let second = step(&first.book, &setup, &order("A", Buy, 2));
    assert_eq!(second.copies, vec![]);
}

// A follower that is turned on in the middle of an order.
#[test]
fn a_follower_turned_on_mid_order_does_not_catch_up() {
    for size in [times(dec!(1)), Size::FixedLots(1)] {
        let off = setup(&[stopped(f(size.clone()))]);
        let missed = step(&lead_holds(0), &off, &order("A", Buy, 5));
        let on = setup(&[f(size.clone())]);
        let next = step(&missed.book, &on, &order("A", Buy, 6));
        let units: Vec<_> = next.copies.iter().map(|copy| copy.units).collect();
        let expected = match size {
            Size::Multiplier(_) => vec![1],
            Size::FixedLots(_) => vec![],
        };
        assert_eq!(units, expected);
    }
}

#[test]
fn a_setup_turned_on_mid_order_does_not_catch_up() {
    let mut off = one_to_one();
    off.state = SetupState::Off;
    let missed = step(&lead_holds(0), &off, &order("A", Buy, 5));
    let next = step(&missed.book, &one_to_one(), &order("A", Buy, 6));
    assert_eq!(next.copies[0].units, 1);
}

#[test]
fn a_bigger_size_mid_order_counts_from_the_next_fill() {
    let first = step(&lead_holds(0), &one_to_one(), &order("A", Buy, 5));
    let double = setup(&[f(times(dec!(2)))]);
    let next = step(&first.book, &double, &order("A", Buy, 6));
    assert_eq!(next.copies[0].units, 2);
}

// An order must not close what the follower entered after its fills.
#[test]
fn an_exit_does_not_count_older_closes() {
    let sold = order("A", Sell, 3);
    let book = run(
        &lead_holds(3),
        &one_to_one(),
        &[sold.clone(), order("B", Buy, 5), ended(sold)],
    );
    assert_eq!((held_by_f(&book), net(&book, &key("I1"))), (5, 5));

    let sold = order("A", Sell, 5);
    let book = run(
        &lead_holds(10),
        &one_to_one(),
        &[sold.clone(), order("B", Buy, 5), ended(sold)],
    );
    assert_eq!((held_by_f(&book), net(&book, &key("I1"))), (5, 10));
}

// One order closes more than the lead held when it started.
#[test]
fn an_order_may_close_more_than_was_held_at_its_start() {
    let updates = [
        order("Z", Buy, 10),
        order("A", Sell, 1),
        order("B", Buy, 90),
        order("A", Sell, 50),
    ];
    let book = run(&lead_holds(0), &one_to_one(), &updates);
    assert_eq!((held_by_f(&book), net(&book, &key("I1"))), (50, 50));
}

// An entry without a price gets it from the next priced fill.
#[test]
fn a_later_fill_prices_an_entry_that_waits() {
    let setup = one_to_one();
    let first = step(&lead_holds(0), &setup, &unpriced(order("A", Buy, 1)));
    assert_eq!(
        (limit(&first.copies[0]), first.copies[0].state),
        (None, CopyState::Pending)
    );
    assert_eq!((first.book.waiting.len(), &first.late_price), (1, &None));
    let second = step(&first.book, &setup, &order("A", Buy, 2));
    assert_eq!(second.late_price, Some(("A".to_string(), dec!(100))));
    assert_eq!(limit(&second.copies[0]), Some(dec!(101)));
}

#[test]
fn a_late_price_is_given_out_only_to_a_waiting_entry() {
    let setup = one_to_one();
    let first = step(&lead_holds(0), &setup, &unpriced(order("A", Buy, 1)));
    let priced = step(&first.book, &setup, &order("A", Buy, 1));
    assert_eq!(priced.late_price, Some(("A".to_string(), dec!(100))));
    assert_eq!((priced.fill, priced.copies), (None, vec![]));

    let done = on_copy_ended(&first.book, &first.copies[0].id);
    let unused = step(&done, &setup, &order("A", Buy, 1));
    assert_eq!(unused.late_price, None);
    assert_eq!(unused.book.lead_orders, priced.book.lead_orders);
    let first_fill = step(&lead_holds(0), &setup, &order("A", Buy, 1));
    assert_eq!(first_fill.late_price, None);
}

#[test]
fn without_a_price_limit_entries_go_out_at_the_market_price() {
    let mut setup = one_to_one();
    setup.followers[0].max_gap_pct = None;
    let priced = order("A", Buy, 1);
    let not_priced = LeadOrder {
        average_price: None,
        ..priced.clone()
    };
    for order in [priced, not_priced] {
        let step = step(&lead_holds(0), &setup, &order);
        assert_eq!(reasons(&step), [None]);
        let limit = Some(AT_MARKET);
        assert_eq!(step.copies[0].kind, CopyKind::Entry { limit });
    }
}

#[test]
fn a_limit_of_zero_is_skipped_as_no_price() {
    let mut setup = one_to_one();
    setup.followers[0].max_gap_pct = Some(dec!(100));
    let (book, sale, no_tick) = (lead_holds(0), order("A", Sell, 1), dec!(0));
    let at = conditions(&setup);
    let step = on_lead_order(&book, &setup, &sale, no_tick, OWN_APP, Seen::Live, &at);
    assert_eq!(reasons(&step), [Some(SkipReason::NoPrice)]);
    assert_eq!(step.book.waiting, vec![]);
}

#[test]
fn an_old_holding_on_the_other_side_is_exited_before_the_entry() {
    let off = setup(&[stopped(f(times(dec!(1))))]);
    let book = run(&long(3), &off, &[order("A", Sell, 3)]);
    assert_eq!((held_by_f(&book), net(&book, &key("I1"))), (3, 0));
    let step = step(&book, &one_to_one(), &order("B", Sell, 2));
    assert_eq!(ids(&step), ["L:B:2:F:exit", "L:B:2:F:entry"]);
    assert_eq!(reasons(&step), [None, None]);
    assert_eq!(held_by_f(&settle_all(&step)), -2);
}

#[test]
fn a_reversal_waits_for_a_full_exit_from_an_earlier_step() {
    let setup = one_to_one();
    let closing = step(&long(3), &setup, &order("A", Sell, 3));
    let reversal = step(&closing.book, &setup, &order("B", Sell, 2));
    assert_eq!(reasons(&reversal), [None]);
    // The exit ends without a fill: the check before sending stops the entry.
    let rejected = on_copy_ended(&reversal.book, &closing.copies[0].id);
    assert!(holds_other_side(&rejected, &account("F"), &key("I1"), Sell));
    // The next lead fill gives the exit again, before its own entry.
    let again = step(&rejected, &setup, &order("C", Sell, 2));
    assert_eq!(ids(&again), ["L:C:2:F:exit", "L:C:2:F:entry"]);
}

fn at_most(max_lots: u32) -> tradinx_core::Setup {
    setup(&[Follower {
        max_lots: Some(max_lots),
        ..f(times(dec!(1)))
    }])
}

// A full reversal at the maximum.
#[test]
fn a_full_reversal_at_the_maximum_is_allowed() {
    let setup = at_most(20);
    let same_order = step(&long(20), &setup, &order("A", Sell, 40));
    assert_eq!(reasons(&same_order), [None, None]);

    let closing = step(&long(20), &setup, &order("A", Sell, 20));
    let reversal = step(&closing.book, &setup, &order("B", Sell, 20));
    assert_eq!(reasons(&reversal), [None]);
    let over = step(&reversal.book, &setup, &order("C", Sell, 1));
    assert_eq!(reasons(&over), [Some(SkipReason::MaxLots)]);
}

#[test]
fn a_reversal_does_not_count_entries_that_still_wait_on_the_old_side() {
    let setup = at_most(5);
    let buying = step(&lead_holds(0), &setup, &order("A", Buy, 5));
    let reversal = step(&buying.book, &setup, &order("B", Sell, 10));
    assert_eq!(reasons(&reversal), [None, None]);
}

#[test]
fn coming_back_on_the_same_side_does_not_count_units_on_their_way_out() {
    let setup = at_most(5);
    let closing = step(&long(5), &setup, &order("A", Sell, 5));
    let again = step(&closing.book, &setup, &order("B", Buy, 4));
    assert_eq!(ids(&again), ["L:B:4:F:entry"]);
    assert_eq!(reasons(&again), [None]);
    // B's entry waits behind the exit and counts.
    let last = step(&again.book, &setup, &order("C", Buy, 1));
    assert_eq!(reasons(&last), [None]);
    let over = step(&last.book, &setup, &order("D", Buy, 1));
    assert_eq!(reasons(&over), [Some(SkipReason::MaxLots)]);
}

#[test]
fn open_lots_are_held_and_waiting_over_all_instruments() {
    let setup = at_most(6);
    let on = |name: &str, order: LeadOrder| LeadOrder {
        key: key(name),
        lot_size: 10,
        ..order
    };
    let book = run(
        &lead_holds(0),
        &setup,
        &[
            on("I1", order("A", Buy, 20)),
            on("I2", order("B", Sell, 20)),
        ],
    );
    let waits = step(&book, &setup, &on("I3", order("C", Buy, 10)));
    let fits = step(&waits.book, &setup, &on("I1", order("D", Buy, 10)));
    assert_eq!(reasons(&fits), [None]);
    let over = step(&waits.book, &setup, &on("I1", order("D", Buy, 20)));
    assert_eq!(reasons(&over), [Some(SkipReason::MaxLots)]);
}

#[test]
fn order_ending_under_one_lot_is_shown() {
    let setup = setup(&[f(times(dec!(0.5)))]);
    let update = LeadOrder {
        state: OrderState::Filled,
        ..order("A", Buy, 1)
    };
    let step = step(&lead_holds(0), &setup, &update);
    assert_eq!(ids(&step), ["L:A:1:F:entry"]);
    assert_eq!(reasons(&step), [Some(SkipReason::BelowOneLot)]);
    assert_eq!(
        (step.copies[0].units, step.copies[0].state),
        (0, CopyState::Skipped)
    );
}

#[test]
fn a_cancelled_order_under_one_lot_is_shown_once() {
    let half = f(times(dec!(0.5)));
    let setup = setup(&[
        half.clone(),
        stopped(Follower {
            account: account("G"),
            ..half
        }),
    ]);
    let first = step(&lead_holds(0), &setup, &order("A", Buy, 1));
    assert_eq!(first.copies, vec![]);
    let end = step(&first.book, &setup, &ended(order("A", Buy, 1)));
    assert_eq!(ids(&end), ["L:A:1:F:entry-end"]);
    assert_eq!(reasons(&end), [Some(SkipReason::BelowOneLot)]);
    let again = step(&end.book, &setup, &ended(order("A", Buy, 1)));
    assert_eq!(again.copies, vec![]);
}

#[test]
fn a_missed_full_lot_is_not_shown_as_below_one_lot() {
    let off = setup(&[stopped(f(times(dec!(1))))]);
    let missed = step(&lead_holds(0), &off, &order("A", Buy, 5));
    let end = step(&missed.book, &one_to_one(), &ended(order("A", Buy, 5)));
    assert_eq!(end.copies, vec![]);
}

#[test]
fn cancelled_lead_order_ends_its_exit_share() {
    let setup = setup(&[f(times(dec!(0.2)))]);
    let book = run(&lead_holds(0), &setup, &[order("Z", Buy, 10)]);
    assert_eq!(held_by_f(&book), 2);
    let part = run(&book, &setup, &[order("A", Sell, 1)]);
    assert_eq!(held_by_f(&part), 2);
    let end = step(&part, &setup, &ended(order("A", Sell, 1)));
    assert_eq!(ids(&end), ["L:A:1:F:exit-end"]);
    assert_eq!(end.copies[0].fill_id, "L:A:1");
    let expected = Share {
        parts: vec![],
        is_flat: false,
    };
    assert_eq!(share(&end.copies[0]), expected);
    assert_eq!(held_by_f(&settle_all(&end)), 1);
}

#[test]
fn the_last_lot_is_not_added_when_the_order_exited_before() {
    let setup = setup(&[f(times(dec!(0.2)))]);
    let updates = [
        order("Z", Buy, 10),
        order("A", Sell, 5),
        ended(order("A", Sell, 6)),
    ];
    assert_eq!(held_by_f(&run(&lead_holds(0), &setup, &updates)), 1);
}

#[test]
fn no_end_copy_for_an_order_that_exited_before() {
    let setup = one_to_one();
    let sold = order("A", Sell, 5);
    let book = run(&long(10), &setup, std::slice::from_ref(&sold));
    assert_eq!(held_by_f(&book), 5);
    let buying = step(&book, &setup, &order("B", Buy, 5));
    let end = step(&buying.book, &setup, &ended(sold));
    assert_eq!(end.copies, vec![]);
    assert_eq!(end.book.waiting.len(), 1);
}

#[test]
fn an_order_done_with_its_fill_makes_no_end_copy() {
    let done = ended(order("A", Sell, 1));
    let first = step(&long(10), &one_to_one(), &done);
    assert_eq!(ids(&first), ["L:A:1:F:exit"]);
    assert_eq!(step(&first.book, &one_to_one(), &done).copies, vec![]);
}

#[test]
fn no_end_copy_when_the_lead_is_flat_already() {
    let book = step(&long(3), &one_to_one(), &order("A", Sell, 3)).book;
    let end = step(&book, &one_to_one(), &ended(order("A", Sell, 3)));
    assert_eq!(end.copies, vec![]);
}

#[test]
fn no_copy_when_nothing_was_copied() {
    let step = step(&lead_holds(10), &one_to_one(), &ended(order("A", Sell, 5)));
    assert_eq!(step.copies, vec![]);
    let flat = run(&step.book, &one_to_one(), &[order("B", Sell, 5)]);
    assert_eq!((flat.held, flat.exiting), (vec![], vec![]));
}

#[test]
fn a_waiting_entry_is_enough_for_an_exit() {
    let waits = step(&lead_holds(0), &one_to_one(), &order("A", Buy, 5));
    let closing = step(&waits.book, &one_to_one(), &order("B", Sell, 5));
    assert_eq!(ids(&closing), ["L:B:5:F:exit"]);
}

#[test]
fn the_same_update_again_changes_nothing() {
    let updates = [
        unpriced(order("A", Buy, 3)),
        order("A", Buy, 3),
        ended(order("A", Buy, 5)),
        order("B", Sell, 2),
        ended(order("B", Sell, 2)),
        order("C", Sell, 9),
    ];
    let mut book = lead_holds(0);
    for update in updates {
        let first = step(&book, &one_to_one(), &update);
        let second = step(&first.book, &one_to_one(), &update);
        assert_eq!(second.book, first.book);
        assert_eq!((second.fill, second.copies), (None, vec![]));
        book = first.book;
    }
}

#[test]
fn own_orders_give_no_copies() {
    let own = LeadOrder {
        client_tag: Some("tdx-1".to_string()),
        ..ended(order("A", Buy, 5))
    };
    let step = step(&lead_holds(0), &one_to_one(), &own);
    assert_eq!((step.book, step.copies), (lead_holds(0), vec![]));
}

#[test]
fn a_waiting_entry_gets_an_exit_only_for_its_own_order() {
    let off = setup(&[stopped(f(times(dec!(1))))]);
    let missed = run(&lead_holds(0), &off, &[order("Z", Buy, 3)]);
    let waits = step(&missed, &one_to_one(), &order("A", Buy, 5));
    let closing = step(&waits.book, &one_to_one(), &order("B", Sell, 5));
    assert_eq!(ids(&closing), ["L:B:5:F:exit"]);
    // Now B closes a unit of Z, which the follower never had.
    let more = step(&closing.book, &one_to_one(), &order("B", Sell, 6));
    assert_eq!(more.copies, vec![]);
}

#[test]
fn a_close_from_before_the_start_makes_no_copy() {
    let bought = run(&lead_holds(10), &one_to_one(), &[order("Z", Buy, 2)]);
    let off = setup(&[stopped(f(times(dec!(1))))]);
    let missed = run(&bought, &off, &[order("A", Sell, 2)]);
    // The follower owes nothing: it missed the close of Z.
    let step = step(&missed, &one_to_one(), &order("B", Sell, 5));
    assert_eq!((held_by_f(&step.book), step.copies), (2, vec![]));
}

#[test]
fn an_order_that_ends_before_its_exit_is_sent_still_exits_one_lot() {
    let setup = setup(&[f(times(dec!(0.2)))]);
    let book = run(&lead_holds(0), &setup, &[order("Z", Buy, 10)]);
    let closing = step(&book, &setup, &order("A", Sell, 1));
    let end = step(&closing.book, &setup, &ended(order("A", Sell, 1)));
    assert_eq!(end.copies, vec![]);
    let settled = settle_all(&Step {
        book: end.book,
        ..closing
    });
    assert_eq!(held_by_f(&settled), 1);
}
