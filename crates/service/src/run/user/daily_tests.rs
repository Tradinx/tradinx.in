use rust_decimal_macros::dec;
use tradinx_core::{Follower, InstrumentId, Size};

use super::*;
use crate::samples::held;

fn friday() -> NaiveDate {
    "2027-01-15".parse().unwrap()
}

fn until(days: u64) -> FollowerState {
    FollowerState::Paused {
        until: Some(friday() + Later::new(days)),
    }
}

/// F0, F1 and so on in these states.
fn setup(states: &[FollowerState]) -> Setup {
    let account = |number| AccountId(format!("F{number}"));
    let followers = states.iter().enumerate().map(|(number, state)| Follower {
        state: state.clone(),
        ..Follower::with_starting_limits(account(number), Size::FixedLots(1))
    });
    Setup {
        id: "S1".into(),
        user: "U1".into(),
        lead: AccountId("L1".into()),
        followers: followers.collect(),
        state: SetupState::On,
    }
}

#[test]
fn only_a_follower_that_would_copy_is_paused_for_a_stop() {
    let by_the_user = FollowerState::Paused { until: None };
    let on = FollowerState::On;
    let before = [on.clone(), until(0), by_the_user, FollowerState::Stopped];
    let all = (0..4).map(|number| AccountId(format!("F{number}")));

    let after = paused(&setup(&before), &all.collect(), friday());

    let [_, _, user, stopped] = before.clone();
    assert_eq!(after, setup(&[until(1), until(1), user, stopped]));
    // Somebody else was stopped.
    let other = [AccountId("F9".into())].into();
    assert_eq!(paused(&setup(&before), &other, friday()), setup(&before));
}

/// F1 lost 50 today and is 20 down with what is open. F2 is up, and the
/// book ended for F3 yesterday.
#[test]
fn a_result_is_only_of_today_and_has_no_open_profit() {
    let row = |account, units, day| Held {
        day,
        realised_today: dec!(-50),
        ..held(account, "I1", units)
    };
    let yesterday = friday() - Later::new(1);
    let book = Book {
        held: vec![row("F1", 10, friday()), row("F3", 10, yesterday)],
        by_hand: vec![row("F2", -10, friday())],
        ..Book::begin("S1", &[], &[])
    };
    let prices = [(InstrumentId("I1".into()), dec!(98))].into();
    let kept = [("F1", dec!(-70)), ("F2", dec!(-50))];
    let kept = kept.map(|(name, result)| (AccountId(name.into()), result));
    assert_eq!(results(&book, &prices, friday()), kept.into());
}
