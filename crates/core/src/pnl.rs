//! Profit and loss of what followers hold.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::book::Held;
use crate::setup::Setup;
use crate::types::{AccountId, InstrumentId};

/// The rows as they stand at the start of `today`. A row from an earlier day
/// has booked nothing yet and counts from the previous close. Without a close
/// above 0 it keeps its old base price.
pub fn start_day(
    held: &[Held],
    previous_closes: &BTreeMap<InstrumentId, Decimal>,
    today: NaiveDate,
) -> Vec<Held> {
    held.iter()
        .map(|row| {
            if row.day >= today {
                return row.clone();
            }
            let close = previous_closes.get(&row.key.instrument).copied();
            Held {
                day: today,
                realised_today: Decimal::ZERO,
                day_base_price: close
                    .filter(|price| *price > Decimal::ZERO)
                    .unwrap_or(row.day_base_price),
                ..row.clone()
            }
        })
        .collect()
}

/// The last prices after some news. A price of 0 or none is not known, and then
/// the last one stays.
pub fn with_prices(
    known: &BTreeMap<InstrumentId, Decimal>,
    news: &[(InstrumentId, Option<Decimal>)],
) -> BTreeMap<InstrumentId, Decimal> {
    let news = news.iter().filter_map(|(instrument, price)| {
        let price = price.filter(|price| *price > Decimal::ZERO)?;
        Some((instrument.clone(), price))
    });
    let known = known.iter().map(|(id, price)| (id.clone(), *price));
    known.chain(news).collect()
}

/// `day_pnl` of every follower of the setup, for `Conditions` and
/// `stop_for_loss`.
pub fn day_pnls(
    held: &[Held],
    setup: &Setup,
    prices: &BTreeMap<InstrumentId, Decimal>,
    today: NaiveDate,
) -> BTreeMap<AccountId, Decimal> {
    let accounts = setup.followers.iter().map(|follower| &follower.account);
    let rows = accounts.map(|account| (account.clone(), day_pnl(held, account, prices, today)));
    rows.collect()
}

/// One account's profit or loss today: what was booked today plus what the open
/// units are up or down since their base price. `prices` holds last prices. A
/// row without a price adds only what is booked.
pub fn day_pnl(
    held: &[Held],
    account: &AccountId,
    prices: &BTreeMap<InstrumentId, Decimal>,
    today: NaiveDate,
) -> Decimal {
    held.iter()
        .filter(|row| row.account == *account)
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

fn open(row: &Held, prices: &BTreeMap<InstrumentId, Decimal>) -> Decimal {
    match prices.get(&row.key.instrument) {
        Some(last) => Decimal::from(row.units) * (*last - row.day_base_price) * row.multiplier,
        None => Decimal::ZERO,
    }
}
