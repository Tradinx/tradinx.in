//! A contract that is over, and one whose price-unit factor becomes known.

mod common;

use common::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    day_pnl, on_copy_ended, on_copy_filled, on_exit_unknown, on_expired, plan_exit,
    with_multiplier, Book, CopyKind, InstrumentId, Side,
};

fn instrument(id: &str) -> InstrumentId {
    InstrumentId(id.into())
}

/// F holds 10 units of I1 and 5 of I2, like the lead.
fn holds_both() -> Book {
    let other = tradinx_core::LeadOrder {
        key: key("I2"),
        ..order("B", Side::Buy, 5)
    };
    run(
        &lead_holds(0),
        &one_to_one(),
        &[ended(order("A", Side::Buy, 10)), ended(other)],
    )
}

#[test]
fn an_expired_contract_is_gone_from_the_book() {
    let book = holds_both();

    let after = on_expired(&book, &instrument("I1"));

    assert_eq!((held_by_f(&after), net(&after, &key("I1"))), (0, 0));
    let row = after.held_by(&account("F"), &key("I1")).unwrap();
    assert!(row.shares.is_empty() && row.missed.is_empty());
    assert!(after.lead_layers.iter().all(|layer| layer.key != key("I1")));
    assert!(after.still_held.iter().all(|row| row.key != key("I1")));
    assert_eq!(held(&after, "F", &key("I2")), 5);
    assert_eq!(net(&after, &key("I2")), 5);
    assert_eq!(after.lead_orders, book.lead_orders);
}

#[test]
fn nothing_of_an_expired_contract_is_in_doubt() {
    let step = step(&holds_both(), &one_to_one(), &order("C", Side::Sell, 10));
    let (book, units) = plan_exit(&step.book, &step.copies[0]);
    let exit = tradinx_core::Copy {
        units,
        ..step.copies[0].clone()
    };
    let book = on_exit_unknown(&book, &exit);
    assert_eq!(book.in_doubt.len(), 1);

    let after = on_expired(&book, &instrument("I1"));

    assert_eq!(after.in_doubt, vec![]);
}

/// The copy itself ends on its own, and finds nothing to send.
#[test]
fn an_exit_that_waits_finds_nothing_after_the_expiry() {
    let step = step(&holds_both(), &one_to_one(), &order("C", Side::Sell, 10));

    let after = on_expired(&step.book, &instrument("I1"));

    assert_eq!(after.exiting, step.book.exiting);
    assert_eq!(plan_exit(&after, &step.copies[0]).1, 0);
}

#[test]
fn the_money_booked_today_stays_after_the_expiry() {
    let sold = tradinx_core::LeadOrder {
        average_price: Some(dec!(100)),
        ..order("C", Side::Sell, 5)
    };
    let step = step(&holds_both(), &one_to_one(), &sold);
    let (book, units) = plan_exit(&step.book, &step.copies[0]);
    let copy = &step.copies[0];
    let book = on_copy_filled(&book, copy, units, dec!(90), dec!(1), today());

    let after = on_expired(&book, &instrument("I1"));

    let pnl = day_pnl(&after.held, &account("F"), &Default::default(), today());
    assert_eq!(pnl, dec!(-50));
}

#[test]
fn the_factor_of_a_contract_is_corrected() {
    let book = holds_both();
    let factors = |book: &Book| -> Vec<Decimal> {
        let rows = book.held.iter();
        rows.map(|row| row.multiplier).collect()
    };

    let after = with_multiplier(&book, &account("F"), &instrument("I1"), dec!(100));

    assert_eq!(factors(&after), [dec!(100), dec!(1)]);
    assert_eq!(
        with_multiplier(&after, &account("F"), &instrument("I1"), dec!(100)),
        after
    );
    assert_eq!(
        with_multiplier(&after, &account("F"), &instrument("I1"), dec!(0)),
        after
    );
}

/// It was booked with the factor that was not right.
#[test]
fn the_money_of_the_day_follows_the_factor() {
    let step = step(&holds_both(), &one_to_one(), &order("C", Side::Sell, 5));
    let (book, units) = plan_exit(&step.book, &step.copies[0]);
    let copy = &step.copies[0];
    let book = on_copy_filled(&book, copy, units, dec!(90), dec!(1), today());

    let after = with_multiplier(&book, &account("F"), &instrument("I1"), dec!(100));

    let row = after.held_by(&account("F"), &key("I1")).unwrap();
    assert_eq!(row.realised_today, dec!(-5000));
}

/// F lost its units before, and still had a share.
#[test]
fn a_share_without_units_ends_with_the_contract() {
    let book = holds_both();
    let share = vec![("A".to_string(), dec!(10))];
    let ahead = tradinx_core::Held {
        units: 0,
        shares: share.clone(),
        missed: share,
        ..book.held[0].clone()
    };
    let book = Book {
        held: vec![ahead, book.held[1].clone()],
        ..book
    };

    let after = on_expired(&book, &instrument("I1"));

    let row = after.held_by(&account("F"), &key("I1")).unwrap();
    assert!(row.shares.is_empty() && row.missed.is_empty());
    assert_eq!(after.held[1], book.held[1]);
}

/// One fill of F: what it buys or sells, at what price, and the factor that was
/// known then.
type Counted = (Side, i64, Decimal, Decimal);

/// The day's result of F after the fills, once the factor is known to be 100.
/// Nothing is open at another price than the last one.
fn result_of(fills: &[Counted]) -> Decimal {
    let known = dec!(100);
    let start = lead_holds(0);
    let book = fills
        .iter()
        .enumerate()
        .fold(start, |book, (i, &(side, units, price, factor))| {
            let order = order(&format!("O{i}"), side, units);
            let step = step(&book, &one_to_one(), &order);
            step.copies.iter().fold(step.book.clone(), |book, copy| {
                let (book, units) = match copy.kind {
                    CopyKind::Exit { .. } => plan_exit(&book, copy),
                    CopyKind::Entry { .. } => (book, copy.units),
                };
                let book = on_copy_filled(&book, copy, units, price, factor, today());
                on_copy_ended(&book, &copy.id)
            })
        });
    let book = with_multiplier(&book, &account("F"), &instrument("I1"), known);
    let last = [(instrument("I1"), fills[fills.len() - 1].2)].into();
    day_pnl(&book.held, &account("F"), &last, today())
}

/// The factor is 1 after every start, until the broker has told it. 5 units
/// lose 1 each with the factor 100, and 5 more are down as much.
#[test]
fn the_day_is_right_whenever_the_factor_becomes_known() {
    let (one, known) = (dec!(1), dec!(100));
    let buy = |units, price, factor| (Side::Buy, units, price, factor);
    let sell = |factor| (Side::Sell, 5, dec!(99), factor);

    let rows = [
        vec![buy(10, dec!(100), one), sell(known)],
        vec![
            buy(10, dec!(100), known),
            sell(known),
            buy(5, dec!(99), one),
        ],
        vec![buy(10, dec!(100), one), sell(one), buy(5, dec!(99), known)],
        vec![buy(10, dec!(100), known), sell(one)],
    ];

    let results = rows.map(|row| result_of(&row));
    assert_eq!(results, [dec!(-1000); 4]);
}

/// Two brokers can give another factor for the same contract.
#[test]
fn the_factor_is_that_of_one_account() {
    let setup = setup(&[follower("F", times(dec!(1))), follower("G", times(dec!(1)))]);
    let book = run(&lead_holds(0), &setup, &[order("A", Side::Buy, 10)]);

    let after = with_multiplier(&book, &account("F"), &instrument("I1"), dec!(100));

    let factor = |name| {
        after
            .held_by(&account(name), &key("I1"))
            .unwrap()
            .multiplier
    };
    assert_eq!((factor("F"), factor("G")), (dec!(100), dec!(1)));
}

#[test]
fn a_factor_of_0_is_replaced() {
    let step = step(&lead_holds(0), &one_to_one(), &order("A", Side::Buy, 10));
    let copy = &step.copies[0];
    let book = on_copy_filled(&step.book, copy, 10, dec!(100), dec!(0), today());

    let after = with_multiplier(&book, &account("F"), &instrument("I1"), dec!(100));

    assert_eq!(after.held[0].multiplier, dec!(100));
}

/// After a new start the fills say 1 again.
#[test]
fn a_fill_brings_the_factor_and_never_takes_it_away() {
    let step = step(&lead_holds(0), &one_to_one(), &order("A", Side::Buy, 10));
    let copy = &step.copies[0];
    let factor_after = |book: &Book, factor, units| {
        let book = on_copy_filled(book, copy, units, dec!(100), factor, today());
        (book.held[0].multiplier, book)
    };

    let (first, book) = factor_after(&step.book, dec!(1), 2);
    let (second, book) = factor_after(&book, dec!(100), 4);
    let (third, _) = factor_after(&book, dec!(1), 6);

    assert_eq!((first, second, third), (dec!(1), dec!(100), dec!(100)));
}
