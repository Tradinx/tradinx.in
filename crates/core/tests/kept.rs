//! What a follower has lost today stays when its book ends.

mod common;

use std::collections::BTreeMap;

use chrono::Days;
use common::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    day_pnls, kept_today, on_copy_ended, on_copy_filled, on_lead_order, plan_exit, resume,
    stop_for_loss, AccountId, Book, Follower, FollowerState, InstrumentId, Seen, Setup, Side,
    SkipReason,
};
use Side::{Buy, Sell};

type Prices = BTreeMap<InstrumentId, Decimal>;
type Results = BTreeMap<AccountId, Decimal>;

fn prices(rows: &[(&str, Decimal)]) -> Prices {
    let rows = rows.iter();
    rows.map(|(id, price)| (key(id).instrument, *price))
        .collect()
}

fn results(rows: &[(&str, Decimal)]) -> Results {
    let rows = rows.iter();
    rows.map(|(name, pnl)| (account(name), *pnl)).collect()
}

/// Each follower stops at a loss of 1000.
fn copying(names: &[&str]) -> Setup {
    let one = |name: &&str| Follower {
        daily_loss: Some(dec!(1000)),
        ..follower(name, times(dec!(1)))
    };
    setup(&names.iter().map(one).collect::<Vec<_>>())
}

/// The lead's order, filled for every follower at this price.
fn filled(book: &Book, setup: &Setup, id: &str, on: &str, side: Side, price: Decimal) -> Book {
    let mut order = ended(order(id, side, 10));
    order.key = key(on);
    let step = step(book, setup, &order);
    step.copies.iter().fold(step.book.clone(), |book, copy| {
        let (book, units) = plan_exit(&book, copy);
        let units = if units == 0 { copy.units } else { units };
        let book = on_copy_filled(&book, copy, units, price, dec!(1), today());
        on_copy_ended(&book, &copy.id)
    })
}

/// 10 units of I1 and of I2 for each follower, bought at 100.
fn two_positions(setup: &Setup) -> Book {
    let book = filled(&lead_holds(0), setup, "A", "I1", Buy, dec!(100));
    filled(&book, setup, "B", "I2", Buy, dec!(100))
}

#[test]
fn an_open_loss_is_kept_and_an_open_profit_is_not() {
    let book = two_positions(&copying(&["F"]));
    let kept =
        |last: &[(&str, Decimal)]| kept_today(&BTreeMap::new(), &book, &prices(last), today());

    let lost = kept(&[("I1", dec!(80)), ("I2", dec!(90))]);
    assert_eq!(lost, results(&[("F", dec!(-300))]));
    let won = kept(&[("I1", dec!(120)), ("I2", dec!(130))]);
    assert_eq!(won, results(&[("F", dec!(0))]));
    // The profit of one position does not make up for the loss of the other.
    let both = kept(&[("I1", dec!(80)), ("I2", dec!(900))]);
    assert_eq!(both, results(&[("F", dec!(-200))]));
    // Nothing is known of a position without a price.
    let unknown = kept(&[("I1", dec!(80))]);
    assert_eq!(unknown, results(&[("F", dec!(-200))]));
}

#[test]
fn what_is_booked_is_kept_be_it_a_profit_or_a_loss() {
    let setup = copying(&["F"]);
    let sold = |price| filled(&two_positions(&setup), &setup, "C", "I1", Sell, price);
    let kept = |book: &Book| {
        let last = prices(&[("I1", dec!(1)), ("I2", dec!(95))]);
        kept_today(&BTreeMap::new(), book, &last, today())
    };

    assert_eq!(kept(&sold(dec!(130))), results(&[("F", dec!(250))]));
    assert_eq!(kept(&sold(dec!(70))), results(&[("F", dec!(-350))]));
    // What was booked on an earlier day is not of today.
    let tomorrow = today() + Days::new(1);
    let later = kept_today(
        &BTreeMap::new(),
        &sold(dec!(70)),
        &BTreeMap::new(),
        tomorrow,
    );
    assert_eq!(later, results(&[("F", dec!(0))]));
}

/// Off and on twice in a day, also with an account that only the first had.
#[test]
fn the_results_of_all_books_of_the_day_add_up() {
    let last = prices(&[("I1", dec!(80)), ("I2", dec!(100))]);
    let first = two_positions(&copying(&["F", "G"]));
    let second = two_positions(&copying(&["F"]));

    let kept = kept_today(&BTreeMap::new(), &first, &last, today());
    let kept = kept_today(&kept, &second, &last, today());

    assert_eq!(kept, results(&[("F", dec!(-400)), ("G", dec!(-200))]));
}

/// A new book, a setup that was made again, or another one: the account counts.
#[test]
fn a_new_book_goes_on_with_what_was_kept() {
    let kept = results(&[("F", dec!(-900)), ("G", dec!(-700))]);
    let setup = Setup {
        id: "S2".into(),
        ..copying(&["F", "H"])
    };
    let book = filled(&lead_holds(0), &setup, "A", "I1", Buy, dec!(100));
    let result = |last| {
        let last = prices(&[("I1", last)]);
        day_pnls(&book, &setup, &kept, &last, today())
    };

    let expected = results(&[("F", dec!(-990)), ("H", dec!(-90))]);
    assert_eq!(result(dec!(91)), expected);
    assert_eq!(stop_for_loss(&setup, &result(dec!(91)), today()).1, []);
    let stopped = stop_for_loss(&setup, &result(dec!(90)), today());
    assert_eq!(stopped.1, [account("F")]);
}

/// The same numbers go to the check of each entry.
#[test]
fn an_entry_is_refused_for_what_was_kept() {
    let setup = copying(&["F", "G"]);
    let kept = results(&[("F", dec!(-1000)), ("G", dec!(-999))]);
    let mut conditions = conditions(&setup);
    conditions.day_pnl = day_pnls(&lead_holds(0), &setup, &kept, &BTreeMap::new(), today());

    let given = on_lead_order(
        &lead_holds(0),
        &setup,
        &order("A", Buy, 10),
        dec!(0.05),
        OWN_APP,
        Seen::Live,
        &conditions,
    );

    let reasons = given.copies.iter().map(|copy| copy.reason);
    let expected = [Some(SkipReason::DailyLoss), None];
    assert_eq!(reasons.collect::<Vec<_>>(), expected);
}

/// Turning a setup off and on changes no state of a follower.
#[test]
fn a_follower_that_waits_goes_on_waiting_with_a_new_book() {
    let kept = results(&[("F", dec!(-1000))]);
    let on = copying(&["F"]);
    let pnls = day_pnls(&lead_holds(0), &on, &kept, &BTreeMap::new(), today());
    let (waiting, _) = stop_for_loss(&on, &pnls, today());

    let state = |setup: &Setup| setup.followers[0].state.clone();
    let tomorrow = today() + Days::new(1);
    let until = Some(tomorrow);
    assert_eq!(state(&waiting), FollowerState::Paused { until });
    assert_eq!(resume(&waiting, today()), (waiting.clone(), vec![]));
    let empty = day_pnls(
        &lead_holds(0),
        &waiting,
        &BTreeMap::new(),
        &BTreeMap::new(),
        today(),
    );
    assert_eq!(stop_for_loss(&waiting, &empty, today()).0, waiting);
    assert_eq!(state(&resume(&waiting, tomorrow).0), FollowerState::On);
}
