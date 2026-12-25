//! Profit and loss of what followers hold.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::book::Held;
use crate::types::InstrumentId;

/// Today's profit or loss over these rows: what was booked today plus what the
/// open units are up or down. `prices` holds the last price and the multiplier.
/// A row without a price adds only what is booked.
pub fn day_pnl(
    held: &[Held],
    prices: &BTreeMap<InstrumentId, (Decimal, Decimal)>,
    today: NaiveDate,
) -> Decimal {
    held.iter()
        .map(|row| booked(row, today) + open(row, prices))
        .sum()
}

fn booked(row: &Held, today: NaiveDate) -> Decimal {
    if row.day < today {
        Decimal::ZERO
    } else {
        row.realised_today
    }
}

fn open(row: &Held, prices: &BTreeMap<InstrumentId, (Decimal, Decimal)>) -> Decimal {
    match prices.get(&row.key.instrument) {
        Some((last, multiplier)) => {
            Decimal::from(row.units) * (*last - row.average_price) * *multiplier
        }
        None => Decimal::ZERO,
    }
}
