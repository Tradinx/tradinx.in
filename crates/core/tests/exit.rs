use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{exit_units, Share};

fn share(closes: i64, net_before: i64, is_flat: bool, is_order_done: bool) -> Share {
    Share {
        closes,
        net_before,
        is_flat,
        is_order_done,
    }
}

/// The exits of a follower while one lead order closes 10 lots one by one.
fn exits_for_ten_partial_fills(held: i64) -> [i64; 10] {
    let (mut held, mut owed, mut exited) = (held, Decimal::ZERO, 0);
    std::array::from_fn(|i| {
        let left = 10 - i as i64;
        let share = share(1, left, left == 1, left == 1);
        let is_one_lot_due = share.is_order_done && exited == 0;
        let (units, still_owed) = exit_units(held, owed, &share, 1, is_one_lot_due);
        (held, owed, exited) = (held - units, still_owed, exited + units);
        units
    })
}

#[test]
fn exits_the_same_share_as_the_lead() {
    // lead closes 5 of 10 lots, follower holds 4 lots of 75
    let share = share(375, 750, false, true);
    assert_eq!(exit_units(300, dec!(0), &share, 75, true), (150, dec!(0)));
}

#[test]
fn small_partial_fills_of_one_order_do_not_empty_the_follower() {
    // lead closes 10 lots one by one in one order, follower holds 2 lots of 1 unit
    assert_eq!(
        exits_for_ten_partial_fills(2),
        [0, 0, 0, 0, 1, 0, 0, 0, 0, 1]
    );
}

#[test]
fn a_repeating_fraction_does_not_delay_an_exit() {
    // 2 of 6 lots: a third of a lot per fill, so one lot after three
    let (mut held, mut owed) = (2, Decimal::ZERO);
    let exits = [6, 5, 4, 3, 2].map(|net| {
        let (units, still_owed) = exit_units(held, owed, &share(1, net, false, false), 1, false);
        (held, owed) = (held - units, still_owed);
        units
    });
    assert_eq!(exits, [0, 0, 1, 0, 0]);
}

#[test]
fn what_is_not_sent_stays_owed() {
    let first = exit_units(8, dec!(0), &share(1, 10, false, false), 1, false);
    assert_eq!(first, (0, dec!(0.8)));
    // held - owed is 7.2, of which 1 in 9 is closed
    let second = exit_units(8, first.1, &share(1, 9, false, false), 1, false);
    assert_eq!(second, (1, dec!(0.6)));
}

#[test]
fn at_least_one_lot_when_the_order_ends() {
    let share = share(1, 10, false, true);
    assert_eq!(exit_units(2, dec!(0), &share, 1, true), (1, dec!(-0.8)));
    assert_eq!(exit_units(2, dec!(0), &share, 1, false), (0, dec!(0.2)));
}

#[test]
fn an_end_without_a_fill_adds_no_share() {
    let end = share(0, 9, false, true);
    assert_eq!(exit_units(2, dec!(0.2), &end, 1, true), (1, dec!(-0.8)));
    assert_eq!(exit_units(2, dec!(0.2), &end, 1, false), (0, dec!(0.2)));
}

#[test]
fn flat_lead_exits_everything() {
    let flat = share(1, 1, true, false);
    assert_eq!(exit_units(230, dec!(-40), &flat, 75, false), (230, dec!(0)));
    // Also when the numbers alone would leave something.
    let odd = share(1, 2, true, false);
    assert_eq!(exit_units(230, dec!(0), &odd, 75, false), (230, dec!(0)));
}

#[test]
fn never_more_than_held_now() {
    let end = share(1, 10, false, true);
    assert_eq!(exit_units(50, dec!(0), &end, 75, true), (50, dec!(0)));
    let most = share(9, 10, false, false);
    assert_eq!(exit_units(5, dec!(20), &most, 1, false), (5, dec!(0)));
}

#[test]
fn nothing_held_gives_zero() {
    for is_flat in [false, true] {
        let share = share(5, 10, is_flat, true);
        assert_eq!(exit_units(0, dec!(0.5), &share, 75, true), (0, dec!(0)));
    }
}

#[test]
fn too_much_exited_before_means_nothing_now() {
    let share = share(1, 10, false, false);
    assert_eq!(exit_units(8, dec!(-2), &share, 1, false), (0, dec!(-1)));
}

#[test]
fn part_of_a_lot_goes_only_with_everything() {
    let part = share(80, 100, false, false);
    assert_eq!(exit_units(100, dec!(0), &part, 75, false), (75, dec!(5)));
    let all = share(100, 100, false, false);
    assert_eq!(exit_units(100, dec!(0), &all, 75, false), (100, dec!(0)));
}

#[test]
fn huge_sizes_do_not_overflow() {
    let share = share(i64::MAX - 1, i64::MAX, false, false);
    let (units, owed) = exit_units(i64::MAX, dec!(0), &share, 1, false);
    assert!(units >= i64::MAX - 2, "{units}");
    assert!(owed < dec!(2), "{owed}");
}
