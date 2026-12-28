//! What position rows say about contracts: the last price, the close of the day
//! before, and the last day. It is kept in memory only, and over the night: a
//! position whose close does not come counts from its last price.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use tradinx_cirrus::PositionRow;
use tradinx_core::{broker_time, InstrumentId};

use crate::india;

pub type Prices = BTreeMap<InstrumentId, Decimal>;

/// The last price of a contract, and the last one of a day before that.
#[derive(Clone, Copy)]
struct Last {
    day: NaiveDate,
    price: Decimal,
    earlier: Option<Decimal>,
}

/// The previous close that came with a price of this time.
#[derive(Clone, Copy)]
struct Close {
    at: DateTime<Utc>,
    price: Decimal,
}

#[derive(Default)]
struct Inner {
    last: BTreeMap<InstrumentId, Last>,
    closes: BTreeMap<InstrumentId, Close>,
    expiries: BTreeMap<InstrumentId, NaiveDate>,
}

#[derive(Default)]
pub struct Quotes(Mutex<Inner>);

impl Quotes {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn take(&self, rows: &[PositionRow], now: DateTime<Utc>) {
        let mut inner = self.inner();
        for row in rows {
            let instrument = &row.instrument_token;
            let at = broker_time(row.ltp_at, now);
            if let Some(price) = known(row.ltp) {
                // A price without a time is one of now.
                let day = india::day(at.unwrap_or(now));
                let last = inner.last.get(instrument).copied();
                let last = Last::after(last, day, price);
                inner.last.insert(instrument.clone(), last);
            }
            if let Some((at, price)) = at.zip(known(row.prev_close)) {
                let before = inner.closes.get(instrument);
                if before.is_none_or(|before| before.at <= at) {
                    let close = Close { at, price };
                    inner.closes.insert(instrument.clone(), close);
                }
            }
            let last_day = row.expiry.as_deref().map(str::parse::<NaiveDate>);
            if let Some(Ok(last_day)) = last_day {
                // An account can still list the contract that had this number
                // before.
                let known = inner.expiries.entry(instrument.clone());
                let known = known.or_insert(last_day);
                *known = last_day.max(*known);
            }
        }
    }

    /// The last ones that are known, whatever their day.
    pub fn last(&self) -> Prices {
        let inner = self.inner();
        let last = inner.last.iter();
        last.map(|(id, last)| (id.clone(), last.price)).collect()
    }

    /// The last ones of a day before this one. When none is known, the one that
    /// is: what was lost before it is not known either.
    pub fn before(&self, today: NaiveDate) -> Prices {
        let inner = self.inner();
        let before = inner.last.iter().map(|(id, last)| {
            let earlier = last.earlier.filter(|_| last.day >= today);
            (id.clone(), earlier.unwrap_or(last.price))
        });
        before.collect()
    }

    /// The previous closes, except those that came with a price for which
    /// `is_of_today` is false. Until the first price of a day, Cirrus sends the
    /// close that came with the last one before.
    pub fn closes(&self, is_of_today: impl Fn(&InstrumentId, DateTime<Utc>) -> bool) -> Prices {
        let inner = self.inner();
        let of_today = inner
            .closes
            .iter()
            .filter(|(id, close)| is_of_today(id, close.at));
        of_today
            .map(|(id, close)| (id.clone(), close.price))
            .collect()
    }

    /// The last days of these contracts, as far as they are known.
    pub fn expiries(&self, of: &BTreeSet<InstrumentId>) -> Vec<(InstrumentId, NaiveDate)> {
        let inner = self.inner();
        let known = of.iter().filter_map(|id| {
            let last_day = inner.expiries.get(id)?;
            Some((id.clone(), *last_day))
        });
        known.collect()
    }
}

impl Last {
    fn after(before: Option<Last>, day: NaiveDate, price: Decimal) -> Last {
        let earlier = match before {
            Some(last) if last.day < day => Some(last.price),
            Some(last) => last.earlier,
            None => None,
        };
        Last {
            day,
            price,
            earlier,
        }
    }
}

/// 0 is not a price.
fn known(price: Option<Decimal>) -> Option<Decimal> {
    price.filter(|price| *price > Decimal::ZERO)
}

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;
    use serde_json::json;

    use super::*;

    fn time(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    /// Friday and Monday, 10:00 in India.
    fn friday() -> DateTime<Utc> {
        time("2027-01-15T04:30:00Z")
    }

    fn monday() -> DateTime<Utc> {
        time("2027-01-18T04:30:00Z")
    }

    /// A row of a contract with this price and close.
    fn row(instrument: &str, money: (f64, f64), at: Option<DateTime<Utc>>) -> PositionRow {
        let row = json!({
            "account": "F1", "instrument_token": instrument, "tradingsymbol": instrument,
            "product": "NRML", "net_qty": 75, "ltp": money.0, "prev_close": money.1, "ltp_at": at,
        });
        serde_json::from_value(row).unwrap()
    }

    fn ends(expiry: Option<&str>) -> PositionRow {
        PositionRow {
            expiry: expiry.map(Into::into),
            ..row("I1", (1.0, 1.0), None)
        }
    }

    fn id(name: &str) -> InstrumentId {
        InstrumentId(name.into())
    }

    fn all(_: &InstrumentId, _: DateTime<Utc>) -> bool {
        true
    }

    #[test]
    fn a_price_stays_until_there_is_another_one() {
        let quotes = Quotes::default();
        let rows = [("I1", 101.0), ("I2", 5.0)];
        quotes.take(
            &rows.map(|(id, price)| row(id, (price, 0.0), None)),
            friday(),
        );
        quotes.take(&[row("I1", (102.0, 0.0), None)], friday());
        // 0 is not a price.
        quotes.take(&[row("I2", (0.0, 0.0), None)], monday());

        let wanted = [(id("I1"), dec!(102)), (id("I2"), dec!(5))];
        assert_eq!(quotes.last(), wanted.into());
    }

    /// Whether a row says how old its price is or not.
    #[test]
    fn the_last_price_of_an_earlier_day_is_kept() {
        for (then, now) in [(None, None), (Some(friday()), Some(monday()))] {
            let quotes = Quotes::default();
            quotes.take(&[row("I1", (100.0, 0.0), then)], friday());
            quotes.take(&[row("I1", (101.0, 0.0), then)], friday());
            let of = |today| quotes.before(india::day(today));
            assert_eq!(of(monday()), [(id("I1"), dec!(101))].into());

            quotes.take(&[row("I1", (86.0, 0.0), now)], monday());
            quotes.take(&[row("I1", (85.0, 0.0), now)], monday());

            assert_eq!(quotes.last(), [(id("I1"), dec!(85))].into());
            assert_eq!(of(monday()), [(id("I1"), dec!(101))].into());
        }
        // Heard for the first time today, and it is of Friday.
        let quotes = Quotes::default();
        quotes.take(&[row("I1", (101.0, 0.0), Some(friday()))], monday());
        quotes.take(&[row("I1", (86.0, 0.0), Some(monday()))], monday());
        let before = quotes.before(india::day(monday()));
        assert_eq!(before, [(id("I1"), dec!(101))].into());
    }

    #[test]
    fn a_close_is_as_old_as_the_price_that_it_came_with() {
        let quotes = Quotes::default();
        quotes.take(&[row("I1", (101.0, 115.0), Some(friday()))], monday());
        let of_monday = |_: &InstrumentId, at| india::day(at) == india::day(monday());
        assert_eq!(quotes.closes(of_monday), Prices::new());
        assert_eq!(quotes.closes(all), [(id("I1"), dec!(115))].into());

        quotes.take(&[row("I1", (99.0, 101.0), Some(monday()))], monday());
        // Of another account, for which Cirrus has not read the price again.
        quotes.take(&[row("I1", (101.0, 115.0), Some(friday()))], monday());

        assert_eq!(quotes.closes(of_monday), [(id("I1"), dec!(101))].into());
    }

    /// Some feeds send the time of India as if it were UTC.
    #[test]
    fn a_close_without_a_time_that_can_be_is_no_close() {
        let far_ahead = friday() + chrono::TimeDelta::minutes(330);
        for at in [None, Some(far_ahead)] {
            let quotes = Quotes::default();
            quotes.take(&[row("I1", (101.0, 115.0), at)], friday());
            assert_eq!(quotes.closes(all), Prices::new());
            assert_eq!(quotes.last(), [(id("I1"), dec!(101))].into());
        }
    }

    #[test]
    fn the_last_day_of_a_contract_is_remembered() {
        let quotes = Quotes::default();
        let odd = PositionRow {
            instrument_token: id("I3"),
            ..ends(Some("soon"))
        };
        quotes.take(&[ends(Some("2027-01-28")), odd], friday());
        // A row that does not say it takes nothing away.
        quotes.take(&[ends(None)], friday());

        let of = [id("I1"), id("I2"), id("I3")].into();
        let last_day = "2027-01-28".parse().unwrap();
        assert_eq!(quotes.expiries(&of), [(id("I1"), last_day)]);
    }
}
