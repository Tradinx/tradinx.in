//! The close of the day before can come at any time of the day.

use std::collections::BTreeSet;

use chrono::Days;
use tradinx_core::{
    day_pnl, on_copy_filled, on_units_gone, start_day, with_closes, Copy, CopyKind,
};

use crate::*;

#[derive(Clone, Debug)]
enum Happens {
    /// Above 0 is bought, below 0 is sold.
    Trades { units: i64, price: i64 },
    /// So many of the units are gone.
    Loses(i64),
}

fn happens() -> impl Strategy<Value = Happens> {
    let units = prop_oneof![-9..0i64, 1..10i64];
    prop_oneof![
        5 => (units, 80..120i64).prop_map(|(units, price)| Happens::Trades { units, price }),
        1 => (1..4i64).prop_map(Happens::Loses),
    ]
}

fn after(book: &Book, happens: &Happens) -> Book {
    let day = today() + Days::new(1);
    match happens {
        Happens::Trades { units, price } => {
            let side = if *units > 0 { Buy } else { Sell };
            let order = order("A", side, units.abs());
            let copy = Copy {
                kind: CopyKind::Entry { limit: None },
                ..step(&lead_holds(0), &one_to_one(), &order).copies[0].clone()
            };
            let (price, factor) = (Decimal::from(*price), Decimal::TWO);
            on_copy_filled(book, &copy, units.abs(), price, factor, day)
        }
        Happens::Loses(units) => {
            let held = held_by_f(book).abs();
            on_units_gone(book, &account("F"), &key("I1"), held - units)
        }
    }
}

/// Each row's units, and its base price, booked money and result.
fn rows(book: &Book) -> Vec<(i64, [Decimal; 3])> {
    let last = BTreeMap::from([(key("I1").instrument, Decimal::ONE_HUNDRED)]);
    let day = today() + Days::new(1);
    let rows = book.held.iter().map(|row| {
        let pnl = day_pnl(
            &holding_rows(std::slice::from_ref(row)),
            &row.account,
            &last,
            day,
        );
        let open = if row.units == 0 {
            Decimal::ZERO
        } else {
            row.day_base_price
        };
        (row.units, [open, row.realised_today, pnl])
    });
    rows.collect()
}

fn check(one: &Book, other: &Book) -> Checked {
    let (one, other) = (rows(one), rows(other));
    prop_assert_eq!(one.len(), other.len());
    for ((units, money), (other_units, other_money)) in one.iter().zip(&other) {
        prop_assert_eq!(units, other_units);
        let mut both = money.iter().zip(other_money);
        let is_same = both.all(|(one, other)| is_about(*one, *other));
        prop_assert!(is_same, "{:?} and {:?}", money, other_money);
    }
    Ok(())
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn a_close_counts_the_same_whenever_it_comes(
        units in prop_oneof![-9..0i64, 1..10i64], close in 80..120i64,
        day in prop::collection::vec(happens(), 0..10), at in 0..11usize,
    ) {
        let bought = after(&lead_holds(0), &Happens::Trades { units, price: 97 });
        let instrument = key("I1").instrument;
        let closes = BTreeMap::from([(instrument.clone(), Decimal::from(close))]);
        let opened = BTreeSet::from([instrument]);
        let tomorrow = today() + Days::new(2);
        let started = |closes: &BTreeMap<_, _>| {
            start_day(&bought, closes, &BTreeMap::new(), tomorrow)
        };
        let comes = |book: Book| with_closes(&book, &closes, &opened);

        let (early, late) = day.split_at(at.min(day.len()));
        let whole = day.iter().fold(started(&closes), |book, event| after(&book, event));
        let book = early.iter().fold(started(&BTreeMap::new()), |book, event| after(&book, event));
        let book = late.iter().fold(comes(book), |book, event| after(&book, event));

        check(&book, &whole)?;
    }
}
