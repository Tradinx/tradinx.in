//! What position rows say about contracts: the last price, the close of the day
//! before, and the last day. It is kept in memory, and over the night: a position
//! whose close does not come counts from its last price. Only the last prices are
//! saved too, for a start on the next day.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use tradinx_cirrus::{HoldingRow, PositionRow};
use tradinx_core::{broker_time, InstrumentId};

use crate::india;
use crate::prices::KeptPrice;

pub type Prices = BTreeMap<InstrumentId, Decimal>;

/// A price, and the last day on which it was known as the current one.
#[derive(Clone, Copy)]
struct Seen {
    price: Decimal,
    on: NaiveDate,
}

/// The last price of a contract, and the last one of a day before that.
#[derive(Clone, Copy)]
struct Last {
    /// The day of the price.
    day: NaiveDate,
    /// None when its row does not say it.
    at: Option<DateTime<Utc>>,
    seen: Seen,
    earlier: Option<Seen>,
    /// The last one since this start. A saved one is a base and nothing more: what
    /// has been lost since it was saved is not in it.
    heard: Option<Decimal>,
}

/// The previous close that came with a price of this time.
#[derive(Clone, Copy)]
struct Close {
    at: DateTime<Utc>,
    price: Decimal,
}

impl Close {
    /// Another close next to the same price of an earlier day can be the one for
    /// today. Taken as one of that day, it would not be new any more when the first
    /// price of today comes with it.
    fn follows(&self, before: &Close, now: DateTime<Utc>) -> bool {
        before.at < self.at || before.at == self.at && india::day(self.at) == india::day(now)
    }
}

#[derive(Default)]
struct Inner {
    last: BTreeMap<InstrumentId, Last>,
    closes: BTreeMap<InstrumentId, Close>,
    expiries: BTreeMap<InstrumentId, NaiveDate>,
    /// What was saved before this start was taken in.
    has_saved: bool,
}

/// The last price, its time, and the close of the day before.
type Told = (Option<Decimal>, Option<DateTime<Utc>>, Option<Decimal>);

impl Inner {
    fn take(&mut self, instrument: &InstrumentId, (ltp, ltp_at, close): Told, now: DateTime<Utc>) {
        let at = broker_time(ltp_at, now);
        if let Some(price) = known(ltp) {
            let last = self.last.get(instrument).copied();
            let last = Last::after(last, at, price, now);
            self.last.insert(instrument.clone(), last);
        }
        let Some((at, price)) = at.zip(known(close)) else {
            return;
        };
        let close = Close { at, price };
        let before = self.closes.get(instrument);
        if before.is_none_or(|before| close.follows(before, now)) {
            self.closes.insert(instrument.clone(), close);
        }
    }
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
            inner.take(instrument, (row.ltp, row.ltp_at, row.prev_close), now);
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

    /// Shares have no last day.
    pub fn take_holdings(&self, rows: &[HoldingRow], now: DateTime<Utc>) {
        let mut inner = self.inner();
        for row in rows {
            let prices = (row.ltp, row.ltp_at, row.prev_close);
            inner.take(&row.instrument_token, prices, now);
        }
    }

    /// The last ones that were heard since this start, whatever their day.
    pub fn last(&self) -> Prices {
        let inner = self.inner();
        let last = inner.last.iter();
        last.filter_map(|(id, last)| Some((id.clone(), last.heard?)))
            .collect()
    }

    /// The last ones of a day before this one. One that was not known as the current
    /// one since the last weekday is too old: what was lost since then is not all of
    /// today. When there is none, the first one of today: what was lost before it is
    /// not known either. Until the saved ones were read, one of an earlier day can
    /// still come.
    pub fn before(&self, today: NaiveDate) -> Prices {
        let inner = self.inner();
        let oldest = india::weekday_before(today);
        let before = inner.last.iter().filter_map(|(id, last)| {
            let is_of_today = last.day >= today;
            let earlier = if is_of_today {
                last.earlier
            } else {
                Some(last.seen)
            };
            let earlier = earlier.filter(|seen| seen.on >= oldest);
            let first = (is_of_today && inner.has_saved).then_some(last.seen);
            Some((id.clone(), earlier.or(first)?.price))
        });
        before.collect()
    }

    /// Positions with these contracts are known today, so their prices are the
    /// current ones, however old they are.
    pub fn are_current(&self, contracts: &BTreeSet<InstrumentId>, today: NaiveDate) {
        let mut inner = self.inner();
        let own = inner
            .last
            .iter_mut()
            .filter(|(id, _)| contracts.contains(id));
        for (_, last) in own.filter(|(_, last)| last.heard.is_some()) {
            last.seen.on = last.seen.on.max(today);
        }
    }

    pub fn has_saved(&self) -> bool {
        self.inner().has_saved
    }

    /// Takes in what was saved before this start. Newer prices can be here already.
    pub fn take_saved(&self, saved: &[KeptPrice]) {
        let mut inner = self.inner();
        for row in saved {
            let seen = |(price, on)| Seen { price, on };
            let saved = Last {
                day: row.day,
                at: None,
                seen: seen((row.price, row.seen_on.unwrap_or(row.day))),
                earlier: row.earlier.zip(row.earlier_seen_on).map(seen),
                heard: None,
            };
            let last = inner.last.get(&row.instrument);
            let last = last.map_or(saved, |last| last.with_saved(saved));
            inner.last.insert(row.instrument.clone(), last);
        }
        inner.has_saved = true;
    }

    /// What is saved for these contracts.
    pub fn to_save(&self, contracts: &BTreeSet<InstrumentId>) -> Vec<KeptPrice> {
        let inner = self.inner();
        let last = inner.last.iter().filter(|(id, _)| contracts.contains(id));
        let last = last.map(|(id, last)| KeptPrice {
            instrument: id.clone(),
            day: last.day,
            price: last.seen.price,
            seen_on: Some(last.seen.on),
            earlier: last.earlier.map(|seen| seen.price),
            earlier_seen_on: last.earlier.map(|seen| seen.on),
        });
        last.collect()
    }

    /// The previous close, and the time of the price that it came with. Until the
    /// first price of a day, Cirrus sends the one that came with the last before.
    pub fn close(&self, of: &InstrumentId) -> Option<(DateTime<Utc>, Decimal)> {
        let inner = self.inner();
        inner.closes.get(of).map(|close| (close.at, close.price))
    }

    /// The last day of this contract, as far as it is known.
    pub fn expiry(&self, of: &InstrumentId) -> Option<NaiveDate> {
        self.inner().expiries.get(of).copied()
    }
}

impl Last {
    /// Another account can still list an older price. One without a time is one of
    /// now.
    fn after(
        before: Option<Last>,
        at: Option<DateTime<Utc>>,
        price: Decimal,
        now: DateTime<Utc>,
    ) -> Last {
        let day = india::day(at.unwrap_or(now));
        if let Some(last) = before {
            let is_older = |last_at| at.is_some_and(|at| at < last_at);
            if day < last.day || last.at.is_some_and(is_older) {
                return Last {
                    heard: last.heard.or(Some(price)),
                    ..last
                };
            }
        }
        let earlier = match before {
            Some(last) if last.day < day => Some(last.seen),
            Some(last) => last.earlier,
            None => None,
        };
        let on = india::day(now);
        Last {
            day,
            at,
            seen: Seen { price, on },
            earlier,
            heard: Some(price),
        }
    }

    fn with_saved(self, saved: Last) -> Last {
        if saved.day > self.day {
            return Last {
                heard: self.heard,
                ..saved
            };
        }
        let of_before = match saved.day < self.day {
            true => Some(saved.seen),
            false => saved.earlier,
        };
        Last {
            earlier: self.earlier.or(of_before),
            ..self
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

    fn kept(day: DateTime<Utc>, price: Decimal, earlier: Option<Decimal>) -> KeptPrice {
        KeptPrice {
            instrument: id("I1"),
            day: india::day(day),
            price,
            seen_on: Some(india::day(day)),
            earlier,
            earlier_seen_on: earlier.map(|_| india::weekday_before(india::day(day))),
        }
    }

    /// The first price of Monday comes before the saved ones were read, or after.
    #[test]
    fn a_saved_price_is_the_base_on_a_later_day_only() {
        let of_friday = kept(friday(), dec!(101), Some(dec!(90)));
        let of_monday = kept(monday(), dec!(88), Some(dec!(101)));
        for saved in [of_friday, of_monday] {
            for is_heard_first in [false, true] {
                let quotes = Quotes::default();
                let hear = || quotes.take(&[row("I1", (86.0, 0.0), Some(monday()))], monday());
                if is_heard_first {
                    hear();
                    // One of an earlier day can still come.
                    assert_eq!(quotes.before(india::day(monday())), Prices::new());
                }
                quotes.take_saved(std::slice::from_ref(&saved));
                hear();
                assert_eq!(quotes.last(), [(id("I1"), dec!(86))].into());
                let before = quotes.before(india::day(monday()));
                assert_eq!(before, [(id("I1"), dec!(101))].into());
                let to_save = quotes.to_save(&[id("I1"), id("I2")].into());
                assert_eq!(to_save, [kept(monday(), dec!(86), Some(dec!(101)))]);
                assert_eq!(quotes.to_save(&BTreeSet::new()), []);
            }
        }
    }

    /// The account says only what it has heard long ago.
    #[test]
    fn a_saved_price_that_is_newer_stays() {
        let quotes = Quotes::default();
        quotes.take(&[row("I1", (90.0, 0.0), Some(friday()))], monday());
        let saved = kept(monday(), dec!(88), Some(dec!(101)));
        quotes.take_saved(std::slice::from_ref(&saved));
        assert_eq!(quotes.to_save(&[id("I1")].into()), [saved]);
        assert_eq!(quotes.last(), [(id("I1"), dec!(90))].into());
    }

    /// Nobody knows what was lost since it was saved.
    #[test]
    fn a_saved_price_is_not_one_of_now() {
        let quotes = Quotes::default();
        quotes.take_saved(&[kept(monday(), dec!(88), Some(dec!(101)))]);
        assert_eq!(quotes.last(), Prices::new());
        let before = quotes.before(india::day(monday()));
        assert_eq!(before, [(id("I1"), dec!(101))].into());
    }

    /// What was lost since it was saved is not a loss of one day.
    #[test]
    fn a_saved_price_is_no_base_when_nobody_looked_on_the_day_before() {
        let today = india::day(monday());
        let of = |days: i64| india::day(monday() - chrono::TimeDelta::days(days));
        let base = |saved: KeptPrice| {
            let quotes = Quotes::default();
            quotes.take_saved(&[saved]);
            let before = quotes.before(today).get(&id("I1")).copied();
            quotes.take(&[row("I1", (86.0, 0.0), Some(monday()))], monday());
            (before, quotes.before(today)[&id("I1")])
        };
        let saved = |day: i64, seen_on: Option<i64>| KeptPrice {
            day: of(day),
            seen_on: seen_on.map(of),
            ..kept(monday(), dec!(101), None)
        };
        // Wednesday, Thursday, and the Friday before.
        for old in [saved(5, Some(5)), saved(5, Some(4)), saved(10, None)] {
            assert_eq!(base(old), (None, dec!(86)));
        }
        // It did not trade for a while, or it is from an older version.
        for new in [saved(5, Some(3)), saved(10, Some(1)), saved(3, None)] {
            assert_eq!(base(new), (Some(dec!(101)), dec!(101)));
        }
        let earlier = |seen_on: i64| KeptPrice {
            earlier: Some(dec!(90)),
            earlier_seen_on: Some(of(seen_on)),
            ..saved(0, Some(0))
        };
        assert_eq!(base(earlier(4)).1, dec!(86));
        assert_eq!(base(earlier(3)).1, dec!(90));
    }

    /// The same without a start: there was no feed on the whole Friday.
    #[test]
    fn a_price_stays_current_only_while_its_position_is_known() {
        let thursday = friday() - chrono::TimeDelta::days(1);
        for is_known in [true, false] {
            let quotes = Quotes::default();
            quotes.take_saved(&[]);
            quotes.take(&[row("I1", (101.0, 0.0), Some(thursday))], thursday);
            if is_known {
                quotes.are_current(&[id("I1")].into(), india::day(friday()));
            }
            quotes.are_current(&[id("I2")].into(), india::day(monday()));
            quotes.take(&[row("I1", (86.0, 0.0), Some(monday()))], monday());
            let wanted = if is_known { dec!(101) } else { dec!(86) };
            let before = quotes.before(india::day(monday()));
            assert_eq!(before, [(id("I1"), wanted)].into());
        }
    }

    /// Cirrus has not read it again for another account.
    #[test]
    fn an_older_price_of_another_account_changes_nothing() {
        let quotes = Quotes::default();
        let late = friday() + chrono::TimeDelta::minutes(5);
        quotes.take(&[row("I1", (101.0, 0.0), Some(late))], late);
        quotes.take(&[row("I1", (95.0, 0.0), Some(friday()))], late);
        assert_eq!(quotes.last(), [(id("I1"), dec!(101))].into());

        quotes.take(&[row("I1", (86.0, 0.0), Some(monday()))], monday());
        quotes.take(&[row("I1", (95.0, 0.0), Some(friday()))], monday());

        assert_eq!(quotes.last(), [(id("I1"), dec!(86))].into());
        let before = quotes.before(india::day(monday()));
        assert_eq!(before, [(id("I1"), dec!(101))].into());
    }

    /// Bought elsewhere, and nothing was ever saved.
    #[test]
    fn without_a_price_of_an_earlier_day_the_first_one_is_the_base() {
        let quotes = Quotes::default();
        quotes.take(&[row("I1", (86.0, 0.0), Some(monday()))], monday());
        quotes.take_saved(&[]);
        assert!(quotes.has_saved());
        let before = quotes.before(india::day(monday()));
        assert_eq!(before, [(id("I1"), dec!(86))].into());
    }

    #[test]
    fn a_close_is_as_old_as_the_price_that_it_came_with() {
        let quotes = Quotes::default();
        quotes.take(&[row("I1", (101.0, 115.0), Some(friday()))], monday());
        assert_eq!(quotes.close(&id("I1")), Some((friday(), dec!(115))));

        quotes.take(&[row("I1", (99.0, 101.0), Some(monday()))], monday());
        // Of another account, for which Cirrus has not read the price again.
        quotes.take(&[row("I1", (101.0, 115.0), Some(friday()))], monday());

        assert_eq!(quotes.close(&id("I1")), Some((monday(), dec!(101))));
    }

    /// Nobody can say of which day it is, and the first price of today brings it again.
    /// Next to a price of today it is the right one at last.
    #[test]
    fn another_close_next_to_the_same_price_counts_only_today() {
        for (at, wanted) in [(friday(), dec!(115)), (monday(), dec!(116))] {
            let quotes = Quotes::default();
            quotes.take(&[row("I1", (101.0, 115.0), Some(at))], monday());
            quotes.take(&[row("I1", (101.0, 116.0), Some(at))], monday());
            assert_eq!(quotes.close(&id("I1")), Some((at, wanted)));
        }
    }

    /// Some feeds send the time of India as if it were UTC.
    #[test]
    fn a_close_without_a_time_that_can_be_is_no_close() {
        let far_ahead = friday() + chrono::TimeDelta::minutes(330);
        for at in [None, Some(far_ahead)] {
            let quotes = Quotes::default();
            quotes.take(&[row("I1", (101.0, 115.0), at)], friday());
            assert_eq!(quotes.close(&id("I1")), None);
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

        let last_day = "2027-01-28".parse().unwrap();
        assert_eq!(quotes.expiry(&id("I1")), Some(last_day));
        assert_eq!(quotes.expiry(&id("I2")), None);
    }
}
