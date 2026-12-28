//! The factor of a contract can become known at any time.

use tradinx_core::{on_copy_filled, with_multiplier, Copy};

use crate::*;

/// The factor that the broker gives. Until then it counts as 1.
const FACTOR: Decimal = Decimal::from_parts(125, 0, 0, false, 1);

/// What F trades, at what price, and what was known of the factor then.
#[derive(Clone, Debug)]
struct Trade {
    side: Side,
    units: i64,
    price: i64,
    is_known: bool,
    /// The positions of the account came just before it.
    is_told: bool,
}

fn trades() -> impl Strategy<Value = Vec<Trade>> {
    let side = prop_oneof![Just(Buy), Just(Sell)];
    let trade = (side, 1..9i64, 80..120i64, any::<bool>(), any::<bool>());
    let trade = trade.prop_map(|(side, units, price, is_known, is_told)| Trade {
        side,
        units,
        price,
        is_known,
        is_told,
    });
    prop::collection::vec(trade, 1..12)
}

/// An entry of F for a fill of the lead.
fn entry() -> Copy {
    let step = step(&lead_holds(0), &one_to_one(), &order("A", Buy, 1));
    step.copies[0].clone()
}

fn told(book: &Book) -> Book {
    let instrument = key("I1").instrument;
    with_multiplier(book, &account("F"), &instrument, FACTOR)
}

fn counted(trades: &[Trade], factor: impl Fn(&Trade) -> Decimal) -> Book {
    trades.iter().fold(lead_holds(0), |book, trade| {
        let copy = Copy {
            side: trade.side,
            units: trade.units,
            ..entry()
        };
        let book = if trade.is_told { told(&book) } else { book };
        let price = Decimal::from(trade.price);
        on_copy_filled(&book, &copy, trade.units, price, factor(trade), today())
    })
}

/// Averages have more decimals than a number can hold.
fn rounded(book: &Book) -> Vec<Held> {
    let rows = book.held.iter().map(|row| Held {
        realised_today: row.realised_today.round_dp(12),
        ..row.clone()
    });
    rows.collect()
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn the_result_does_not_depend_on_when_the_factor_is_known(trades in trades()) {
        let known = |trade: &Trade| if trade.is_known { FACTOR } else { Decimal::ONE };

        let late = counted(&trades, known);
        // One fill that brings it is enough, whatever the later ones say.
        let is_known = trades.iter().any(|trade| trade.is_known);
        let late = if is_known { late } else { told(&late) };
        let always = counted(&trades, |_| FACTOR);

        prop_assert_eq!(rounded(&late), rounded(&always));
    }
}
