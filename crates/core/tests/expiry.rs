//! When a contract ends is saved with the units, because nobody tells it any
//! more once it is over.

mod common;

use chrono::{Days, NaiveDate};
use common::hand::*;
use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{
    before_late, done_by_hand, is_over, lead_differs, on_copy_ended, on_copy_filled, prune,
    with_expired, with_expiry, Book, CopyKind, InstrumentId, LeadOrder, Side,
};
use Side::{Buy, Sell};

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
    let sold = step(&heard, &one_to_one(), &ended(order("O", Sell, 3)));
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
    let copy = &step.copies[0];
    let book = on_copy_filled(&step.book, copy, 4, dec!(100), dec!(1), day);
    on_copy_ended(&book, &copy.id)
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

/// The last day of the old contract, which nobody knew in time.
fn old_day() -> NaiveDate {
    today() - Days::new(10)
}

/// The old last day is heard again for as long as the market is known, also after a
/// new start.
fn heard_again(book: &Book) -> Book {
    let saved = serde_json::to_string(book).unwrap();
    let started: Book = serde_json::from_str(&saved).unwrap();
    let known = with_expiry(&started, &instrument(), old_day(), today());
    with_expired(&known, today())
}

/// 4 of the old contract, which the broker has taken out, and 2 of the new one.
fn old_and_new() -> Book {
    let first = ended(order(&id_of(old_day() - Days::new(1)), Buy, 4));
    let before = run(&lead_holds(0), &one_to_one(), &[first]);
    let bought = [ended(order(&id_of(today()), Buy, 2))];
    let heard = heard_again(&run(&before, &one_to_one(), &bought));
    assert_eq!((parts(&heard), net(&heard, &i1())), ((6, 0), 6));
    heard
}

/// The user is told of a difference only for a contract that is not over.
fn is_told(book: &Book, held: i64) -> bool {
    !is_over(book, &instrument()) && !lead_differs(book, &[(i1(), held)]).is_empty()
}

/// Otherwise nobody hears that the old units are still counted, and followers get
/// orders for a position that the lead does not have.
#[test]
fn the_rest_of_an_old_contract_is_told_until_done() {
    let start = old_and_new();
    assert!(is_told(&start, 2));
    // It sells its 2, goes short by 2 and buys them back.
    let trades = [(Sell, 0, 4), (Sell, -2, 2), (Buy, 0, 4)];
    let numbered = trades.into_iter().enumerate();
    let end = numbered.fold(start, |book, (i, (side, held, counted))| {
        let traded = ended(order(&format!("{}{i}", id_of(today())), side, 2));
        let after = heard_again(&run(&book, &one_to_one(), &[traded]));
        assert_eq!(net(&after, &i1()), counted, "{i}");
        assert!(is_told(&after, held), "{i}");
        after
    });

    let done = heard_again(&taken(&end, 0));

    assert_eq!((parts(&done), net(&done, &i1())), ((0, 4), 0));
    assert!(!is_told(&done, 0));
}

/// All that is left is under the order of the old units, and nothing goes by hand.
#[test]
fn a_difference_is_told_also_after_done() {
    let done = heard_again(&taken(&old_and_new(), 2));
    let ended = heard_again(&done_by_hand(&done, &account("F"), &i1()));
    assert_eq!((parts(&ended), net(&ended, &i1())), ((2, 0), 2));
    assert!(!is_told(&ended, 2));
    assert!(is_told(&ended, 5));
}

/// What stays after "Done" can carry the order of the old units.
#[test]
fn an_old_last_day_that_ended_nothing_is_not_asked_again_after_done() {
    let again = heard_again(&taken(&old_and_new(), 2));

    assert_eq!((parts(&again), net(&again, &i1())), ((2, 4), 2));
    let sold = step(&again, &one_to_one(), &ended(order("O", Sell, 2)));
    let kinds: Vec<_> = sold.copies.iter().map(|copy| &copy.kind).collect();
    assert!(matches!(kinds[..], [CopyKind::Exit { .. }]), "{kinds:?}");
    // The new one ends on its own last day.
    let own = with_expiry(&again, &instrument(), today(), today());
    assert_eq!(parts(&with_expired(&own, tomorrow())), (0, 0));
}

/// The user has said today that the lead holds 2. That was no order, and the old last
/// day is heard only after it.
#[test]
fn what_the_user_has_confirmed_does_not_end_with_the_old_contract() {
    let old = bought_on(old_day());
    let done = heard_again(&taken(&old, 2));
    assert_eq!((parts(&done), net(&done, &i1())), ((2, 2), 2));
    // Nothing of it was confirmed.
    let flat = heard_again(&taken(&old, 0));
    assert_eq!((parts(&flat), net(&flat, &i1())), ((0, 0), 0));
}

/// The lead held it before the setup was turned on. An order that has not filled
/// says nothing about those units.
#[test]
fn what_filled_before_the_start_ends_with_its_contract() {
    for (filled, left) in [(4, 0), (0, 4)] {
        let seen = LeadOrder {
            filled_units: filled,
            ..ended(order(&id_of(today()), Buy, 4))
        };
        let book = Book::begin("S1", &[seen], &[(i1(), 4)]);
        let known = with_expiry(&book, &instrument(), today(), tomorrow());
        assert_eq!(net(&with_expired(&known, tomorrow()), &i1()), left);
    }
}

/// Nothing of the new contract is held any more when a night passes.
#[test]
fn a_night_does_not_make_a_new_contract_the_old_one() {
    let over = with_expired(&on_the_last_day(), tomorrow());
    let of = |side| ended(order(&format!("{}{side:?}", id_of(tomorrow())), side, 4));
    let book = run(&over, &one_to_one(), &[of(Buy), of(Sell)]);
    assert_eq!(net(&book, &i1()), 0);

    let next = prune(&book, tomorrow() + Days::new(1));

    assert!(!is_over(&next, &instrument()));
}

/// The broker corrects an order of the old contract after the new one was bought.
#[test]
fn an_order_that_is_heard_late_does_not_make_new_units_old() {
    let late = ended(order(&id_of(old_day() - Days::new(2)), Buy, 1));
    let book = run(&bought_on(today()), &one_to_one(), &[late]);
    assert_eq!(parts(&heard_again(&book)), (5, 0));
}

/// The lead holds -3 of the new contract, and the old 3 make the book flat with it. A
/// night later the broker corrects the old order from 3 to 4, and only then the last
/// day of the old contract is heard.
#[test]
fn a_night_does_not_forget_when_a_flat_contract_was_traded() {
    let old = |filled| ended(order(&id_of(today()), Buy, filled));
    let new = ended(order(&format!("{}8", id_of(tomorrow())), Sell, 3));
    let book = run(&lead_holds(0), &one_to_one(), &[old(3), new]);
    assert_eq!(net(&book, &i1()), 0);
    let now = tomorrow() + Days::new(1);
    let book = run(&prune(&book, now), &one_to_one(), &[old(4)]);

    let known = with_expiry(&book, &instrument(), today(), now);

    let after = with_expired(&known, now);
    assert_eq!((parts(&after), net(&after, &i1())), ((1, 0), 1));
    // So the user is asked to compare.
    assert!(!is_over(&after, &instrument()));
    assert_eq!(lead_differs(&after, &[(i1(), -3)]).len(), 1);
}

/// It is heard on that day itself, and the lead held the units before the start.
#[test]
fn a_last_day_that_is_heard_on_that_day_ends_units_from_before_the_start() {
    let book = Book::begin("S1", &[], &[(i1(), 4)]);
    let left = |heard_on| {
        let known = with_expiry(&book, &instrument(), today(), heard_on);
        net(&with_expired(&known, tomorrow()), &i1())
    };
    assert_eq!([left(today()), left(tomorrow())], [0, 4]);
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
    let by_hand = taken(&bought_on(today()), 0);
    assert_eq!(parts(&by_hand), (0, 4));
    let known = with_expiry(&by_hand, &instrument(), today(), tomorrow());
    assert_eq!(parts(&with_expired(&known, tomorrow())), (0, 0));
}

/// The service was down over the last day, and the lead has traded on that day, on
/// the next one and today.
#[test]
fn an_order_is_counted_with_what_was_held_on_its_day() {
    let book = on_the_last_day();
    let of = |day| ended(order(&id_of(day), Buy, 4));
    let now = tomorrow() + Days::new(1);
    let before = |day| before_late(&book, &of(day), now).map(|book| parts(&book));
    assert_eq!(before(today()), Some((4, 6)));
    assert_eq!(before(tomorrow()), Some((0, 0)));
    // More is known about the book of today.
    assert_eq!(before(now), None);
    assert_eq!(before_late(&book, &order("N", Buy, 4), now), None);
}
