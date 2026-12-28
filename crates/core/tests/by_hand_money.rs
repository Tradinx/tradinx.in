//! The results of a day are the same with units in either list.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use chrono::Days;
use common::hand::*;
use common::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    day_pnl, day_pnls, done_by_hand, kept_today, on_average_changed, on_copy_ended, on_copy_filled,
    on_units_gone, plan_exit, start_day, with_closes, with_multiplier, AccountId, Book, Copy,
    InstrumentId, Side,
};
use Side::Buy;

fn at(price: Decimal) -> BTreeMap<InstrumentId, Decimal> {
    BTreeMap::from([(i1().instrument, price)])
}

/// 10 units of F, bought today at this price and with this factor.
fn bought(price: Decimal, factor: Decimal) -> (Book, Copy) {
    let step = step(&lead_holds(0), &one_to_one(), &order("A", Buy, 10));
    let entry = step.copies[0].clone();
    let book = on_copy_filled(&step.book, &entry, 10, price, factor, today());
    (on_copy_ended(&book, &entry.id), entry)
}

fn pnl(book: &Book, last: Decimal) -> Decimal {
    day_pnl(book, &account("F"), &at(last), today())
}

fn kept(book: &Book, last: Decimal) -> Decimal {
    let kept = kept_today(&BTreeMap::new(), book, &at(last), today());
    kept.get(&account("F")).copied().unwrap_or_default()
}

fn sold_by_hand(book: &Book, units: i64, price: Decimal, factor: Decimal) -> Book {
    let (book, exit) = pressed(book, "hand");
    let book = on_copy_filled(&book, &exit, units, price, factor, today());
    on_copy_ended(&book, &exit.id)
}

#[test]
fn the_money_goes_with_the_units() {
    let (whole, _) = bought(dec!(120), dec!(2));
    for net in [0, 4] {
        let split = taken(&whole, net);
        assert_eq!(parts(&split), (net, 10 - net));

        for last in [dec!(110), dec!(125)] {
            assert_eq!(pnl(&split, last), pnl(&whole, last));
            assert_eq!(kept(&split, last), kept(&whole, last));
        }
        let all = day_pnls(
            &split,
            &one_to_one(),
            &BTreeMap::new(),
            &at(dec!(110)),
            today(),
        );
        assert_eq!(all[&account("F")], dec!(-200));
    }
}

/// 6 sold at 110 lose 10 each, with the factor that was known before.
#[test]
fn an_exit_by_hand_books_its_result() {
    let (whole, _) = bought(dec!(120), dec!(2));
    for (net, units) in [(4, 6), (0, 6)] {
        let sold = sold_by_hand(&taken(&whole, net), units, dec!(110), dec!(1));

        assert_eq!(pnl(&sold, dec!(120)), dec!(-120));
        assert_eq!(kept(&sold, dec!(120)), dec!(-120));
        assert_eq!(pnl(&sold, dec!(115)), dec!(-160));
    }
    let none = Book {
        held: vec![],
        ..taken(&whole, 0)
    };
    let sold = sold_by_hand(&none, 6, dec!(110), dec!(1));
    assert_eq!(sold.held[0].multiplier, dec!(2));
}

#[test]
fn a_factor_that_comes_later_counts_for_both_lists() {
    let (whole, _) = bought(dec!(120), dec!(1));
    let split = taken(&whole, 4);

    let told = with_multiplier(&split, &account("F"), &i1().instrument, dec!(100));
    assert_eq!(pnl(&told, dec!(119)), dec!(-1000));
    // A fill brings it too.
    let sold = sold_by_hand(&split, 1, dec!(119), dec!(100));
    assert_eq!(pnl(&sold, dec!(119)), dec!(-1000));
    let other = with_multiplier(&split, &account("G"), &i1().instrument, dec!(100));
    assert_eq!(other, split);
}

#[test]
fn both_lists_start_the_day_and_take_the_close() {
    let (whole, _) = bought(dec!(120), dec!(1));
    let split = taken(&whole, 4);
    let (unknown, tomorrow) = (BTreeMap::new(), today() + Days::new(1));
    let pnl = |book: &Book| day_pnl(book, &account("F"), &at(dec!(100)), tomorrow);
    let morning = start_day(&split, &unknown, &at(dec!(105)), tomorrow);

    assert_eq!(pnl(&morning), dec!(-50));
    let opened = BTreeSet::from([i1().instrument]);
    let late = with_closes(&morning, &at(dec!(103)), &opened);
    assert_eq!(pnl(&late), dec!(-30));
    // The first fill of a day can start it as well.
    let (book, exit) = pressed(&split, "hand");
    let sold = on_copy_filled(&book, &exit, 6, dec!(100), dec!(1), tomorrow);
    let days: Vec<_> = sold
        .held
        .iter()
        .chain(&sold.by_hand)
        .map(|row| row.day)
        .collect();
    assert_eq!(days, [tomorrow, tomorrow]);
    let late = with_closes(&sold, &at(dec!(103)), &opened);
    assert_eq!(pnl(&late), dec!(-30));
}

/// The profit of one part of a position goes against the loss of the other.
#[test]
fn both_lists_are_one_position_for_what_is_kept() {
    let (book, _) = bought(dec!(100), dec!(1));
    let split = taken(&book, 0);
    let step = step(&split, &one_to_one(), &order("C", Buy, 10));
    let more = on_copy_filled(&step.book, &step.copies[0], 10, dec!(120), dec!(1), today());

    assert_eq!(parts(&more), (10, 10));
    assert_eq!(kept(&more, dec!(110)), dec!(0));
    assert_eq!(kept(&more, dec!(108)), dec!(-40));
    assert_eq!(kept(&more, dec!(90)), dec!(-400));
}

/// The broker corrects the price of the entry, after some of it was split and
/// sold.
#[test]
fn a_corrected_average_counts_for_both_lists() {
    let (whole, entry) = bought(dec!(120), dec!(2));
    let entry = Copy {
        filled_units: 10,
        average_price: Some(dec!(120)),
        ..entry
    };
    let corrected = |book: &Book| on_average_changed(book, &entry, dec!(121), today());
    let split = taken(&whole, 4);

    let after = corrected(&split);
    assert_eq!(pnl(&after, dec!(120)), dec!(-20));
    assert_eq!(
        (after.held[0].average_price, after.by_hand[0].average_price),
        (dec!(121), dec!(121))
    );
    let sold = corrected(&sold_by_hand(&split, 2, dec!(120), dec!(2)));
    assert_eq!(pnl(&sold, dec!(120)), dec!(-20));
    let without = Book {
        held: vec![],
        ..taken(&whole, 0)
    };
    assert_eq!(pnl(&corrected(&without), dec!(120)), dec!(-20));
}

/// They were taken over in two steps, at two prices.
#[test]
fn units_of_two_times_are_one_row() {
    let (book, _) = bought(dec!(100), dec!(1));
    let first = taken(&book, 7);
    let step = step(&first, &one_to_one(), &order("C", Buy, 3));
    let more = on_copy_filled(&step.book, &step.copies[0], 3, dec!(110), dec!(1), today());
    let more = on_copy_ended(&more, &step.copies[0].id);

    let second = taken(&more, 5);

    assert_eq!((parts(&second), second.by_hand.len()), ((5, 8), 1));
    assert_eq!(pnl(&second, dec!(100)).round_dp(9), dec!(-30));
}

/// Both parts were carried over a night, from prices that nobody has corrected
/// yet. The close comes after they were put together.
#[test]
fn a_late_close_counts_for_a_joined_row() {
    let (opened, close) = (BTreeSet::from([i1().instrument]), at(dec!(90)));
    let tomorrow = today() + Days::new(1);
    let pnl = |book: &Book| day_pnl(book, &account("F"), &at(dec!(90)), tomorrow).round_dp(9);
    let none = BTreeMap::new();
    let night = |book: &Book| start_day(book, &none, &none, tomorrow);
    let first = taken(&bought(dec!(100), dec!(1)).0, 7);
    let (dear, _) = buys(&first, "C", 3, today());

    let joined = taken(&night(&dear), 5);
    assert_eq!(parts(&joined), (5, 8));
    assert_eq!(joined.by_hand[0].average_price, dec!(101.875));
    assert_eq!(pnl(&with_closes(&joined, &close, &opened)), dec!(0));

    // Those bought today do not count from the close.
    let (dear, _) = buys(&taken(&night(&first), 0), "D", 3, tomorrow);
    let joined = taken(&dear, 0);
    assert_eq!(parts(&joined), (0, 13));
    assert_eq!(pnl(&with_closes(&joined, &close, &opened)), dec!(-60));
}

/// All that was carried over the night is sold, at 95 with a close of 90, and
/// then the lead loses what it bought at 110.
#[test]
fn a_late_close_counts_for_what_was_sold_before_two_rows_were_joined() {
    let (none, tomorrow) = (BTreeMap::new(), today() + Days::new(1));
    let whole = bought(dec!(100), dec!(1)).0;
    let sells = |book: &Book, exit: &Copy| {
        let (book, units) = plan_exit(book, exit);
        let book = on_copy_filled(&book, exit, units, dec!(95), dec!(1), tomorrow);
        on_copy_ended(&book, &exit.id)
    };
    let result = |net: i64| {
        let morning = start_day(&taken(&whole, net), &none, &none, tomorrow);
        let (book, exit) = pressed(&morning, "hand");
        let sold = step(
            &sells(&book, &exit),
            &one_to_one(),
            &ended(order("B", Side::Sell, net)),
        );
        let book = sold
            .copies
            .iter()
            .fold(sold.book, |book, exit| sells(&book, exit));
        let joined = taken(&buys(&book, "D", 3, tomorrow).0, 0);
        assert_eq!(parts(&joined), (0, 3));
        let opened = BTreeSet::from([i1().instrument]);
        let late = with_closes(&joined, &at(dec!(90)), &opened);
        day_pnl(&late, &account("F"), &at(dec!(90)), tomorrow)
    };

    assert_eq!([result(4), result(0)], [dec!(-10), dec!(-10)]);
}

/// Nothing of the row that rules may exit was carried over.
#[test]
fn a_late_close_counts_only_for_the_part_that_was_carried() {
    let (none, tomorrow) = (BTreeMap::new(), today() + Days::new(1));
    let first = taken(&bought(dec!(100), dec!(1)).0, 0);
    let morning = start_day(&first, &none, &none, tomorrow);

    let joined = taken(&buys(&morning, "D", 3, tomorrow).0, 0);

    assert_eq!(parts(&joined), (0, 13));
    let opened = BTreeSet::from([i1().instrument]);
    let late = with_closes(&joined, &at(dec!(90)), &opened);
    let pnl = day_pnl(&late, &account("F"), &at(dec!(90)), tomorrow);
    assert_eq!(pnl.round_dp(9), dec!(-60));
}

/// F buys more at 110.
fn buys(book: &Book, id: &str, units: i64, day: chrono::NaiveDate) -> (Book, Copy) {
    let step = step(book, &one_to_one(), &order(id, Buy, units));
    let entry = step.copies[0].clone();
    let book = on_copy_filled(&step.book, &entry, units, dec!(110), dec!(1), day);
    (on_copy_ended(&book, &entry.id), entry)
}

/// Nobody knows at what price they went, so a close that comes later books
/// nothing for them.
#[test]
fn units_that_are_done_have_no_result() {
    let split = taken(&bought(dec!(100), dec!(1)).0, 4);
    let (none, tomorrow) = (BTreeMap::new(), today() + Days::new(1));
    let morning = start_day(&split, &none, &none, tomorrow);

    let done = done_by_hand(&morning, &account("F"), &i1());
    let sold_some = on_units_gone(&morning, &account("F"), &i1(), 7);

    for (book, by_hand) in [(done, 0), (sold_some, 3)] {
        assert_eq!(parts(&book), (4, by_hand));
        let opened = BTreeSet::from([i1().instrument]);
        let late = with_closes(&book, &at(dec!(90)), &opened);
        let pnl = day_pnl(&late, &account("F"), &at(dec!(89)), tomorrow);
        assert_eq!(pnl, Decimal::from(-4 - by_hand));
    }
}

/// An order that opened none of them leaves them alone: one of the other side,
/// and an exit of a short position from before.
#[test]
fn a_corrected_average_of_another_order_is_not_theirs() {
    let (whole, entry) = bought(dec!(120), dec!(1));
    let split = taken(&whole, 4);
    let (_, exit) = pressed(&split, "hand");
    for (side, kind) in [(Side::Sell, entry.kind.clone()), (Buy, exit.kind)] {
        let other = Copy {
            side,
            kind,
            filled_units: 2,
            average_price: Some(dec!(120)),
            ..entry.clone()
        };

        let after = on_average_changed(&split, &other, dec!(121), today());

        assert_eq!(after.by_hand, split.by_hand);
    }
}

/// They are taken over again on the next day.
#[test]
fn what_was_booked_yesterday_does_not_count_today() {
    let (whole, _) = bought(dec!(100), dec!(1));
    let sold = sold_by_hand(&taken(&whole, 4), 6, dec!(90), dec!(1));
    let tomorrow = today() + Days::new(1);
    let morning = start_day(&sold, &at(dec!(90)), &BTreeMap::new(), tomorrow);

    let again = taken(&morning, 0);

    assert_eq!(parts(&again), (0, 4));
    let pnl = day_pnl(&again, &account("F"), &at(dec!(90)), tomorrow);
    assert_eq!(pnl, dec!(0));
}

#[test]
fn accounts_are_not_mixed() {
    let two = setup(&[follower("F", times(dec!(1))), follower("G", times(dec!(2)))]);
    let book = run(&lead_holds(0), &two, &[ended(order("A", Buy, 10))]);

    let split = taken(&book, 4);

    let of = |name: &str| day_pnl(&split, &AccountId(name.into()), &at(dec!(99)), today());
    assert_eq!((of("F"), of("G")), (dec!(-10), dec!(-20)));
    let gone = sold_by_hand(&split, 6, dec!(99), dec!(1));
    assert_eq!((parts(&gone), held(&gone, "G", &i1())), ((4, 0), 8));
    let kept = kept_today(&BTreeMap::new(), &gone, &at(dec!(99)), today());
    assert_eq!(kept[&AccountId("G".into())], dec!(-20));
    assert_eq!(gone.by_hand.iter().map(|row| row.units).sum::<i64>(), 12);
}
