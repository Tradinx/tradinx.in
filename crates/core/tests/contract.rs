//! A contract that is over, and one whose price-unit factor becomes known.

mod common;

use common::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    day_pnl, on_exit_unknown, on_expired, plan_exit, with_multiplier, Book, InstrumentId, Side,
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
    let book = tradinx_core::on_copy_filled(&book, copy, units, dec!(90), dec!(1), today());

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

    let after = with_multiplier(&book, &instrument("I1"), dec!(100));

    assert_eq!(factors(&after), [dec!(100), dec!(1)]);
    assert_eq!(with_multiplier(&after, &instrument("I1"), dec!(100)), after);
    assert_eq!(with_multiplier(&after, &instrument("I1"), dec!(0)), after);
}

/// It was booked with the factor that was not right.
#[test]
fn the_money_of_the_day_follows_the_factor() {
    let step = step(&holds_both(), &one_to_one(), &order("C", Side::Sell, 5));
    let (book, units) = plan_exit(&step.book, &step.copies[0]);
    let copy = &step.copies[0];
    let book = tradinx_core::on_copy_filled(&book, copy, units, dec!(90), dec!(1), today());

    let after = with_multiplier(&book, &instrument("I1"), dec!(100));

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
