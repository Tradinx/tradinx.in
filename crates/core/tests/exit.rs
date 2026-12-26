use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::exit_units;

/// The exits of a follower while one lead order closes 10 lots one by one.
fn exits_for_ten_partial_fills(at_start: i64) -> [i64; 10] {
    let (mut held, mut exited) = (at_start, 0);
    std::array::from_fn(|i| {
        let left = 9 - i as i64;
        let kept = Decimal::from(at_start * left) / dec!(10);
        let units = exit_units(held, kept, 1, left == 0 && exited == 0);
        (held, exited) = (held - units, exited + units);
        units
    })
}

#[test]
fn exits_the_same_share_as_the_lead() {
    // lead closes 5 of 10 lots, follower holds 4 lots of 75
    assert_eq!(exit_units(300, dec!(150), 75, true), 150);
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
    let third = Decimal::ONE / dec!(3);
    assert_eq!(exit_units(2, dec!(2) - third - third, 1, false), 0);
    assert_eq!(exit_units(2, dec!(2) - third - third - third, 1, false), 1);
}

#[test]
fn what_is_not_sent_stays_owed() {
    // 8 of 10 lots: 0.8 per fill
    assert_eq!(exit_units(8, dec!(7.2), 1, false), 0);
    assert_eq!(exit_units(8, dec!(6.4), 1, false), 1);
    assert_eq!(exit_units(7, dec!(5.6), 1, false), 1);
}

#[test]
fn at_least_one_lot_when_the_order_ends() {
    assert_eq!(exit_units(2, dec!(1.8), 1, true), 1);
    assert_eq!(exit_units(2, dec!(1.8), 1, false), 0);
    assert_eq!(exit_units(300, dec!(299), 75, true), 75);
    // More than one lot is owed: no extra one.
    assert_eq!(exit_units(8, dec!(5.5), 1, true), 2);
}

#[test]
fn no_forced_lot_when_nothing_is_owed() {
    assert_eq!(exit_units(2, dec!(2), 1, true), 0);
    assert_eq!(exit_units(9, dec!(9.8), 1, true), 0);
    // Rounding noise is not a debt.
    assert_eq!(exit_units(9, dec!(8.9999999999999999), 1, true), 0);
}

#[test]
fn flat_lead_exits_everything() {
    assert_eq!(exit_units(230, dec!(0), 75, false), 230);
}

#[test]
fn never_more_than_held_now() {
    assert_eq!(exit_units(50, dec!(45), 75, true), 50);
    assert_eq!(exit_units(5, dec!(0), 1, false), 5);
}

#[test]
fn nothing_held_gives_zero() {
    for kept in [dec!(0), dec!(0.5)] {
        assert_eq!(exit_units(0, kept, 75, true), 0);
    }
}

#[test]
fn too_much_exited_before_means_nothing_now() {
    assert_eq!(exit_units(8, dec!(9), 1, false), 0);
    assert_eq!(exit_units(8, dec!(100), 1, true), 0);
}

#[test]
fn part_of_a_lot_goes_only_with_everything() {
    assert_eq!(exit_units(100, dec!(20), 75, false), 75);
    assert_eq!(exit_units(100, dec!(0), 75, false), 100);
}

#[test]
fn huge_sizes_do_not_overflow() {
    assert_eq!(exit_units(i64::MAX, dec!(1), 1, false), i64::MAX - 1);
    assert_eq!(exit_units(i64::MAX, dec!(0), 1, false), i64::MAX);
}
