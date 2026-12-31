use rust_decimal_macros::dec;
use tradinx_core::{start_day, Follower, InstrumentId, Size};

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
        max_lots: Some(20),
        daily_loss: Some(dec!(10000)),
        max_delay_secs: Some(10),
        max_gap_pct: Some(dec!(1)),
        ..Follower::new(account(number), Size::FixedLots(1))
    });
    Setup {
        id: "S1".into(),
        user: "U1".into(),
        lead: AccountId("L1".into()),
        followers: followers.collect(),
        state: SetupState::On,
        combine_ms: None,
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

/// F1 has sold what it held over a night without any price. Its loss of today is not
/// known, and there is no open row any more that could say so.
#[test]
fn units_that_were_sold_without_a_base_are_told() {
    let yesterday = friday() - Later::new(1);
    let over_night = |account| Held {
        day: yesterday,
        ..held(account, "I1", 10)
    };
    let book = Book {
        held: vec![over_night("F1")],
        ..Book::begin("S1", &[], &[])
    };
    let prices = [(InstrumentId("I1".into()), dec!(98))].into();
    let sold = |before: &Prices| {
        let book = start_day(&book, &Prices::new(), before, friday());
        let held = book.held.iter().map(|row| Held {
            units: 0,
            ..row.clone()
        });
        Book {
            held: held.collect(),
            ..book.clone()
        }
    };

    let unknown = without_price(&sold(&Prices::new()), &prices, friday());
    let known = without_price(&sold(&prices), &prices, friday());

    assert_eq!((unknown, known), (vec![AccountId("F1".into())], vec![]));
}

#[test]
fn a_book_is_kept_only_for_an_account_that_has_left_it() {
    let book = |began_at| BookId {
        setup_id: "S1".into(),
        began_at,
    };
    let account = AccountId("F0".into());
    let made = |result: Decimal| BTreeMap::from([(account.clone(), result)]);
    // For a new book of the setup, all others count.
    let kept = |days: &Days| {
        days.kept(&book(2))
            .get(&account)
            .copied()
            .unwrap_or_default()
    };
    let follows = setup(&[FollowerState::On]);
    let none = setup(&[]);

    let days = kept_of(Days::default(), &book(1), made(dec!(-10)), Some(&follows));
    assert_eq!(kept(&days), dec!(0));
    let left = kept_of(days, &book(1), made(dec!(-20)), Some(&none));
    assert_eq!(kept(&left), dec!(-20));
    let later = kept_of(left, &book(1), made(dec!(-90)), None);
    assert_eq!(kept(&later), dec!(-20));
    let back = kept_of(later, &book(1), made(dec!(-30)), Some(&follows));
    assert_eq!(kept(&back), dec!(0));
    let left = kept_of(back, &book(1), made(dec!(-40)), Some(&none));
    assert_eq!(kept(&left), dec!(-40));
}
