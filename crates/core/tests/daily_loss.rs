//! When a follower stops for the day, and when it goes on.

mod common;

use std::collections::BTreeMap;

use chrono::{Days, NaiveDate};
use common::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    check_state, day_pnls, resume, stop_for_loss, with_prices, AccountId, Follower, FollowerState,
    InstrumentId, Setup, SetupState, Side, SkipReason,
};
use FollowerState::{On, Paused, Stopped};

fn tomorrow() -> NaiveDate {
    today() + Days::new(1)
}

/// F and G, that stop at a loss of 1000.
fn two(state: FollowerState) -> Setup {
    let one = |name| Follower {
        daily_loss: dec!(1000),
        state: state.clone(),
        ..follower(name, times(dec!(1)))
    };
    setup(&[one("F"), one("G")])
}

fn states(setup: &Setup) -> Vec<FollowerState> {
    let followers = setup.followers.iter();
    followers.map(|follower| follower.state.clone()).collect()
}

fn losses(rows: &[(&str, Decimal)]) -> BTreeMap<AccountId, Decimal> {
    let rows = rows.iter();
    rows.map(|(name, pnl)| (account(name), *pnl)).collect()
}

#[test]
fn a_follower_that_lost_its_limit_waits_until_tomorrow() {
    let pnl = losses(&[("F", dec!(-1000)), ("G", dec!(-999.99))]);

    let (after, stopped) = stop_for_loss(&two(On), &pnl, today());

    let until = Some(tomorrow());
    assert_eq!(states(&after), [Paused { until }, On]);
    assert_eq!(stopped, [account("F")]);
}

#[test]
fn a_gain_or_an_unknown_result_stops_nobody() {
    let pnl = losses(&[("F", dec!(5000))]);

    assert_eq!(
        stop_for_loss(&two(On), &pnl, today()),
        (two(On), Vec::new())
    );
}

/// It is told once a day.
#[test]
fn a_follower_that_waits_is_not_stopped_again() {
    let pnl = losses(&[("F", dec!(-5000)), ("G", dec!(-5000))]);
    let (waiting, _) = stop_for_loss(&two(On), &pnl, today());

    assert_eq!(
        stop_for_loss(&waiting, &pnl, today()),
        (waiting.clone(), Vec::new())
    );
}

/// The pause of the user has no end, and a stopped follower stays stopped.
#[test]
fn what_the_user_chose_stays() {
    let pnl = losses(&[("F", dec!(-5000))]);
    for state in [Paused { until: None }, Stopped] {
        let setup = two(state);
        assert_eq!(stop_for_loss(&setup, &pnl, today()), (setup, Vec::new()));
    }
}

/// The new day has come, and nobody has turned it on yet.
#[test]
fn a_wait_that_is_over_does_not_hide_a_new_loss() {
    let until = Some(today());
    let pnl = losses(&[("F", dec!(-5000))]);

    let (after, stopped) = stop_for_loss(&two(Paused { until }), &pnl, today());

    assert_eq!(stopped, [account("F")]);
    assert_eq!(
        states(&after)[0],
        Paused {
            until: Some(tomorrow())
        }
    );
}

#[test]
fn a_setup_that_is_off_stops_nobody_and_a_paused_one_does() {
    let pnl = losses(&[("F", dec!(-5000))]);
    let with = |state| Setup { state, ..two(On) };

    let (off, none) = stop_for_loss(&with(SetupState::Off), &pnl, today());
    let (_, one) = stop_for_loss(&with(SetupState::Paused), &pnl, today());

    assert_eq!((off, none), (with(SetupState::Off), Vec::new()));
    assert_eq!(one, [account("F")]);
}

/// Exits go on, and entries do not.
#[test]
fn a_stop_for_the_day_is_a_pause() {
    let pnl = losses(&[("F", dec!(-5000))]);

    let (after, _) = stop_for_loss(&two(On), &pnl, today());

    assert!(after.is_copying(&account("F")));
    let state = check_state(&after, &after.followers[0], now());
    assert_eq!(state, Err(SkipReason::FollowerPaused));
}

#[test]
fn a_wait_ends_on_its_day() {
    let waiting = two(Paused {
        until: Some(tomorrow()),
    });

    assert_eq!(resume(&waiting, today()), (waiting.clone(), Vec::new()));
    let both = vec![account("F"), account("G")];
    assert_eq!(resume(&waiting, tomorrow()), (two(On), both.clone()));
    assert_eq!(resume(&waiting, tomorrow() + Days::new(3)), (two(On), both));
}

#[test]
fn a_new_day_ends_no_pause_of_the_user() {
    for state in [Paused { until: None }, Stopped, On] {
        let setup = two(state);
        assert_eq!(resume(&setup, tomorrow()), (setup, Vec::new()));
    }
}

fn instrument(id: &str) -> InstrumentId {
    InstrumentId(id.into())
}

#[test]
fn a_price_that_is_not_known_leaves_the_last_one() {
    let known = with_prices(
        &BTreeMap::new(),
        &[
            (instrument("I1"), Some(dec!(100))),
            (instrument("I2"), Some(dec!(50))),
            (instrument("I3"), Some(dec!(20))),
        ],
    );

    let news = [
        (instrument("I1"), None),
        (instrument("I2"), Some(dec!(0))),
        (instrument("I3"), Some(dec!(21))),
    ];
    let after = with_prices(&known, &news);

    let expected = [("I1", dec!(100)), ("I2", dec!(50)), ("I3", dec!(21))];
    let expected = expected.map(|(id, price)| (instrument(id), price));
    assert_eq!(after, BTreeMap::from(expected));
}

#[test]
fn every_follower_has_its_own_result() {
    let setup = setup(&[
        follower("F", times(dec!(1))),
        follower("G", times(dec!(2))),
        follower("H", times(dec!(0.01))),
    ]);
    let book = run(&lead_holds(0), &setup, &[order("A", Side::Buy, 10)]);
    let prices = BTreeMap::from([(instrument("I1"), dec!(90))]);

    let pnls = day_pnls(&book.held, &setup, &BTreeMap::new(), &prices, today());

    let expected = losses(&[("F", dec!(-100)), ("G", dec!(-200)), ("H", dec!(0))]);
    assert_eq!(pnls, expected);
}
