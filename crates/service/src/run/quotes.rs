//! What position rows say about contracts: the last price, the close of the day
//! before, and the last day. It is kept in memory only, and over the night: a
//! position whose close does not come counts from its last price.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use tradinx_cirrus::PositionRow;
use tradinx_core::{with_prices, InstrumentId};

pub type Prices = BTreeMap<InstrumentId, Decimal>;

#[derive(Default)]
struct Inner {
    last: Prices,
    /// With the day on which it was heard.
    closes: BTreeMap<InstrumentId, (NaiveDate, Decimal)>,
    expiries: BTreeMap<InstrumentId, NaiveDate>,
}

#[derive(Default)]
pub struct Quotes(Mutex<Inner>);

impl Quotes {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn take(&self, rows: &[PositionRow], today: NaiveDate) {
        let instrument = |row: &PositionRow| row.instrument_token.clone();
        let prices: Vec<_> = rows.iter().map(|row| (instrument(row), row.ltp)).collect();
        let closes = rows.iter().filter_map(|row| {
            let close = row.prev_close.filter(|close| *close > Decimal::ZERO)?;
            Some((instrument(row), (today, close)))
        });
        let expiries = rows.iter().filter_map(|row| {
            let last_day = row.expiry.as_deref()?.parse::<NaiveDate>().ok()?;
            Some((instrument(row), last_day))
        });
        let mut inner = self.inner();
        inner.last = with_prices(&inner.last, &prices);
        inner.closes.extend(closes);
        for (instrument, last_day) in expiries {
            // An account can still list the contract that had this number before.
            let known = inner.expiries.entry(instrument).or_insert(last_day);
            *known = last_day.max(*known);
        }
    }

    /// The last ones that are known, whatever their day.
    pub fn last(&self) -> Prices {
        self.inner().last.clone()
    }

    /// The previous closes that were heard on this day.
    pub fn closes(&self, today: NaiveDate) -> Prices {
        let inner = self.inner();
        let heard = inner.closes.iter().filter(|(_, (day, _))| *day == today);
        heard.map(|(id, (_, close))| (id.clone(), *close)).collect()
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

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;
    use serde_json::json;

    use super::*;

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn row(instrument: &str, ltp: f64, close: f64, expiry: Option<&str>) -> PositionRow {
        let row = json!({
            "account": "F1", "instrument_token": instrument, "tradingsymbol": instrument,
            "product": "NRML", "net_qty": 75, "ltp": ltp, "prev_close": close, "expiry": expiry,
        });
        serde_json::from_value(row).unwrap()
    }

    fn id(name: &str) -> InstrumentId {
        InstrumentId(name.into())
    }

    #[test]
    fn a_price_stays_until_there_is_another_one() {
        let (quotes, friday, monday) = (Quotes::default(), day("2027-01-15"), day("2027-01-18"));
        quotes.take(
            &[row("I1", 101.0, 90.0, None), row("I2", 5.0, 4.0, None)],
            friday,
        );
        quotes.take(&[row("I1", 102.0, 90.0, None)], friday);
        // 0 is not a price.
        quotes.take(&[row("I2", 0.0, 0.0, None)], monday);

        let wanted = [(id("I1"), dec!(102)), (id("I2"), dec!(5))];
        assert_eq!(quotes.last(), wanted.into());
    }

    /// The close that was heard yesterday is that of the day before.
    #[test]
    fn a_close_is_only_good_on_the_day_it_was_heard() {
        let (quotes, friday, monday) = (Quotes::default(), day("2027-01-15"), day("2027-01-18"));
        quotes.take(
            &[row("I1", 101.0, 90.0, None), row("I2", 5.0, 4.0, None)],
            friday,
        );
        quotes.take(
            &[row("I1", 101.0, 95.0, None), row("I2", 5.0, 0.0, None)],
            monday,
        );

        assert_eq!(quotes.closes(monday), [(id("I1"), dec!(95))].into());
    }

    #[test]
    fn the_last_day_of_a_contract_is_remembered() {
        let (quotes, today) = (Quotes::default(), day("2027-01-15"));
        let odd = row("I3", 1.0, 1.0, Some("soon"));
        quotes.take(&[row("I1", 1.0, 1.0, Some("2027-01-28")), odd], today);
        // A row that does not say it takes nothing away.
        quotes.take(&[row("I1", 1.0, 1.0, None)], today);

        let of = [id("I1"), id("I2"), id("I3")].into();
        assert_eq!(quotes.expiries(&of), [(id("I1"), day("2027-01-28"))]);
    }
}
