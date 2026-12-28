//! When a contract ends is saved with the units, because nobody tells it any
//! more once it is over.

mod common;

use chrono::{Days, NaiveDate};
use common::hand::*;
use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{
    is_over, on_copy_filled, prune, with_expired, with_expiry, Book, CopyKind, InstrumentId, Side,
};
use Side::Buy;

fn instrument() -> InstrumentId {
    InstrumentId("I1".into())
}

fn tomorrow() -> NaiveDate {
    today() + Days::new(1)
}

/// F and the lead hold 4, and 6 go only by hand. The contract ends today.
fn on_the_last_day() -> Book {
    with_expiry(&taken(&both_hold(), 4), &instrument(), today(), today())
}

#[test]
fn a_contract_is_held_until_its_last_day_is_over() {
    let book = on_the_last_day();
    assert_eq!(with_expired(&book, today()), book);
    assert!(!is_over(&book, &instrument()));

    let after = with_expired(&book, tomorrow());

    assert_eq!((parts(&after), net(&after, &i1())), ((0, 0), 0));
    assert!(is_over(&after, &instrument()));
    assert_eq!(with_expired(&after, tomorrow()), after);
}

#[test]
fn other_contracts_and_those_without_an_end_stay() {
    let book = with_expiry(&both_hold(), &InstrumentId("I2".into()), today(), today());
    assert_eq!(parts(&with_expired(&book, tomorrow())), (10, 0));
}

#[test]
fn each_contract_ends_on_its_own_day() {
    let other = InstrumentId("I2".into());
    let last = |days| today() + Days::new(days);
    let book = with_expiry(&on_the_last_day(), &other, last(1), today());
    let ended = |days| {
        let after = (1..=days).fold(book.clone(), |book, day| with_expired(&book, last(day)));
        [is_over(&after, &instrument()), is_over(&after, &other)]
    };
    assert_eq!([ended(1), ended(2)], [[true, false], [true, true]]);
}

/// A broker gives the number of a contract that is over to a new one.
#[test]
fn a_new_contract_with_an_old_number_is_not_taken_away() {
    let over = with_expired(&on_the_last_day(), tomorrow());
    let bought = [ended(order("N", Buy, 5))];

    // Nobody has said yet when the new one ends.
    let new = run(&over, &one_to_one(), &bought);
    assert_eq!(parts(&with_expired(&new, tomorrow())), (5, 0));

    let next = tomorrow() + Days::new(7);
    let new = with_expiry(&new, &instrument(), next, tomorrow());
    assert!(!is_over(&new, &instrument()));
    // An old row can come after the new one.
    let same = with_expiry(&new, &instrument(), today(), tomorrow());
    assert_eq!(same, new);
    assert_eq!(parts(&with_expired(&new, next)), (5, 0));
    assert_eq!(parts(&with_expired(&new, next + Days::new(1))), (0, 0));
}

/// The service can hear its last day again for as long as it runs.
#[test]
fn a_contract_that_is_over_is_never_forgotten() {
    let over = with_expired(&on_the_last_day(), tomorrow());
    let after = |days| prune(&over, today() + Days::new(days));
    assert!([7, 8, 400]
        .iter()
        .all(|days| is_over(&after(*days), &instrument())));
    // One that nobody holds and that is not over yet is no burden.
    assert_eq!(prune(&on_the_last_day(), today()).expiries.len(), 1);
}

/// The number was used again after more than a week, and the old last day is heard
/// once more.
#[test]
fn a_new_contract_after_a_week_is_held_and_exited() {
    let over = with_expired(&on_the_last_day(), tomorrow());
    let day = today() + Days::new(8);
    let bought = [ended(order("N", Buy, 3))];
    let new = run(&prune(&over, day), &one_to_one(), &bought);

    let heard = with_expired(&with_expiry(&new, &instrument(), today(), day), day);

    assert_eq!((parts(&heard), net(&heard, &i1())), ((3, 0), 3));
    let sold = step(&heard, &one_to_one(), &ended(order("O", Side::Sell, 3)));
    let kinds: Vec<_> = sold.copies.iter().map(|copy| &copy.kind).collect();
    assert!(matches!(kinds[..], [CopyKind::Exit { .. }]), "{kinds:?}");
}

/// Until its own last day is heard, only the day of its orders tells it from the
/// old one.
#[test]
fn a_new_contract_is_not_over_because_of_the_old_one() {
    let over = with_expired(&on_the_last_day(), tomorrow());
    let bought = |day: NaiveDate| run(&over, &one_to_one(), &[ended(order(&id_of(day), Buy, 4))]);
    assert!(!is_over(&bought(tomorrow()), &instrument()));
    // This one was heard late, and is of the old one.
    assert!(is_over(&bought(today()), &instrument()));

    let by_hand = taken(&bought(tomorrow()), 0);
    assert_eq!(parts(&by_hand), (0, 4));
    assert!(!is_over(&by_hand, &instrument()));
}

fn id_of(day: NaiveDate) -> String {
    format!("{}-7", day.to_string().replace('-', ""))
}

/// F and the lead hold 4 of an order of this day.
fn bought_on(day: NaiveDate) -> Book {
    let setup = one_to_one();
    let step = step(&lead_holds(0), &setup, &ended(order(&id_of(day), Buy, 4)));
    on_copy_filled(&step.book, &step.copies[0], 4, dec!(100), dec!(1), day)
}

/// The service has run for longer than a book remembers a contract, and so has
/// the market that it knows of it.
#[test]
fn a_last_day_from_before_the_units_were_bought_ends_nothing() {
    let old = today() - Days::new(10);
    for held in [bought_on(today()), bought_on(today() - Days::new(9))] {
        let same = with_expiry(&held, &instrument(), old, today());
        assert_eq!(parts(&with_expired(&same, today())), (4, 0));
        // Its own last day comes later, and counts.
        let new = with_expiry(&same, &instrument(), today(), today());
        assert_eq!(parts(&with_expired(&new, today())), (4, 0));
        assert_eq!(parts(&with_expired(&new, tomorrow())), (0, 0));
    }
    // Some units are from before that day and some from after it. Then it is not
    // the last day of all of them, and nothing goes.
    let before = bought_on(today() - Days::new(11));
    let id = id_of(today() - Days::new(9));
    let both = run(&before, &one_to_one(), &[ended(order(&id, Buy, 2))]);
    assert_eq!(parts(&both), (6, 0));
    let heard = with_expiry(&both, &instrument(), old, today());
    assert_eq!(parts(&with_expired(&heard, today())), (6, 0));
    // It is not known since when the lead has this.
    let from_the_start = lead_holds(10);
    let same = with_expiry(&from_the_start, &instrument(), old, today());
    assert_eq!(same, from_the_start);
}

/// What stays after "Done" can carry the order of the old units. The old last day is
/// heard again for as long as the market is known, also after a new start.
#[test]
fn an_old_last_day_that_ended_nothing_is_not_asked_again_after_done() {
    let old = today() - Days::new(10);
    let first = ended(order(&id_of(today() - Days::new(11)), Buy, 4));
    let before = run(&lead_holds(0), &one_to_one(), &[first]);
    let bought = [ended(order(&id_of(today()), Buy, 2))];
    let both = run(&before, &one_to_one(), &bought);
    let heard = with_expired(&with_expiry(&both, &instrument(), old, today()), today());
    assert_eq!((parts(&heard), net(&heard, &i1())), ((6, 0), 6));
    let saved = serde_json::to_string(&heard).unwrap();
    let started: Book = serde_json::from_str(&saved).unwrap();

    let done = taken(&started, 2);
    let again = with_expired(&with_expiry(&done, &instrument(), old, today()), today());

    assert_eq!((parts(&again), net(&again, &i1())), ((2, 4), 2));
    let sold = step(&again, &one_to_one(), &ended(order("O", Side::Sell, 2)));
    let kinds: Vec<_> = sold.copies.iter().map(|copy| &copy.kind).collect();
    assert!(matches!(kinds[..], [CopyKind::Exit { .. }]), "{kinds:?}");
    // The new one ends on its own last day.
    let own = with_expiry(&again, &instrument(), today(), today());
    assert_eq!(parts(&with_expired(&own, tomorrow())), (0, 0));
}

/// Nobody was there on its last day, and nobody had heard of that before.
#[test]
fn a_contract_that_ended_while_nobody_looked_is_over() {
    for days in [0, 3] {
        let held = bought_on(today() - Days::new(days));
        let known = with_expiry(&held, &instrument(), today(), tomorrow());
        let after = with_expired(&known, tomorrow());
        assert_eq!((parts(&after), net(&after, &i1())), ((0, 0), 0));
    }
    // Units that go only by hand have no order any more.
    let known = with_expiry(&taken(&both_hold(), 0), &instrument(), today(), tomorrow());
    assert_eq!(parts(&with_expired(&known, tomorrow())), (0, 0));
}
