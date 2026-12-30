//! When an order can still fill today. Cirrus could keep one that is sent after
//! closing for the next day, so nothing is sent then.
//!
//! The usual hours are in the table below, in India time. The start belongs to
//! them and the end does not. `special` knows the days that are different.

use std::collections::BTreeSet;

use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, Utc, Weekday};
use tradinx_cirrus::InstrumentRow;
use tradinx_core::InstrumentId;

use super::special::{Contract, Known, Place};
use crate::india::local;

const STOCKS: Hours = Hours::new((9, 15), (15, 30));
const CONTRACTS: Hours = Hours::new((9, 15), (15, 45));
/// Contracts on an index, on their last day.
const EXPIRING: Hours = Hours::new((9, 15), (15, 30));
const CURRENCIES: Hours = Hours::new((9, 0), (17, 0));
const COMMODITIES: Hours = Hours::new((9, 0), (17, 0));
/// Those that are also traded in the US.
const LATE_COMMODITIES: Hours = Hours::new((9, 0), (23, 55));
/// The same while the US is on summer time.
const LATE_COMMODITIES_IN_SUMMER: Hours = Hours::new((9, 0), (23, 30));

/// The second session of MCX begins.
pub(super) const EVENING: NaiveTime = time((17, 0));

/// The underlying symbols of the late commodities.
const LATE_UNDERLYINGS: [&str; 19] = [
    "GOLD",
    "GOLDM",
    "GOLDGUINEA",
    "GOLDPETAL",
    "SILVER",
    "SILVERM",
    "SILVERMIC",
    "CRUDEOIL",
    "CRUDEOILM",
    "NATURALGAS",
    "NATGASMINI",
    "COPPER",
    "ZINC",
    "ZINCMINI",
    "ALUMINIUM",
    "ALUMINI",
    "LEAD",
    "LEADMINI",
    "NICKEL",
];

const INDEX_CONTRACTS: [&str; 2] = ["FUTIDX", "OPTIDX"];

/// What an order is for. When something is not known, an entry is only sent
/// while it is certain that the market is open, and an exit as long as it may
/// be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Entry,
    Exit,
}

/// What says on which market an instrument is, as Cirrus gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Market {
    pub exchange: String,
    /// The type, for example `OPTIDX`.
    pub kind: Option<String>,
    pub underlying: Option<String>,
    /// `YYYY-MM-DD`
    pub expiry: Option<String>,
}

impl From<InstrumentRow> for Market {
    fn from(row: InstrumentRow) -> Market {
        Market {
            exchange: row.exchange,
            kind: row.instrument,
            underlying: row.underlying_symbol,
            expiry: row.expiry,
        }
    }
}

/// The market is None when Cirrus did not say what the instrument is.
pub fn is_open(of: Contract<'_>, purpose: Purpose, now: DateTime<Utc>, known: &Known) -> bool {
    if known.is_proven(of, now) {
        return true;
    }
    let local = local(now);
    let possible = possible_hours(of.market, local.date()).into_iter();
    let mut is_open =
        possible.map(|line| line.1.has(local.time()) && known.is_usual(of, line, now));
    match purpose {
        Purpose::Entry => is_open.all(|is_open| is_open),
        Purpose::Exit => is_open.any(|is_open| is_open),
    }
}

/// True once the market has opened on this day, also after it has closed. When it
/// is not known which one that is, the latest opening of those possible counts.
pub fn has_opened(of: Contract<'_>, now: DateTime<Utc>, known: &Known) -> bool {
    let local = local(now);
    let mut possible = possible_hours(of.market, local.date()).into_iter();
    known.was_proven(of, now)
        || possible.all(|line| line.1.start <= local.time() && known.is_usual(of, line, now))
}

/// What is open for certain: a place, or a contract in which a lead has just
/// filled on a day that is not like others.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Open {
    Place(Place),
    Contract(InstrumentId),
}

/// Something new in it means that a market has opened.
pub fn open_now(now: DateTime<Utc>, known: &Known) -> BTreeSet<Open> {
    let time = local(now).time();
    let is_open =
        |line: &(Place, Hours)| line.1.has(time) && known.is_usual(Contract::default(), *line, now);
    let places = PLACES.into_iter().filter(is_open);
    let places = places.map(|(place, _)| Open::Place(place));
    let proofs = known.proofs.iter().map(|proof| &proof.instrument);
    let is_proven = |instrument: &&InstrumentId| {
        let of = Contract {
            instrument: Some(instrument),
            market: None,
        };
        known.is_proven(of, now)
    };
    let proven = proofs.filter(is_proven).cloned().map(Open::Contract);
    places.chain(proven).collect()
}

/// True once the market may have closed on this day.
pub fn has_closed(market: Option<&Market>, now: DateTime<Utc>) -> bool {
    let local = local(now);
    let mut possible = possible_hours(market, local.date()).into_iter();
    possible.any(|(_, hours)| hours.end <= local.time())
}

fn possible_hours(market: Option<&Market>, day: NaiveDate) -> Vec<(Place, Hours)> {
    market.map_or_else(any_hours, |market| market.possible_hours(day))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Hours {
    start: NaiveTime,
    end: NaiveTime,
}

impl Hours {
    const fn new(start: (u32, u32), end: (u32, u32)) -> Hours {
        Hours {
            start: time(start),
            end: time(end),
        }
    }

    pub(super) fn has(&self, time: NaiveTime) -> bool {
        (self.start..self.end).contains(&time)
    }
}

const fn time((hour, minute): (u32, u32)) -> NaiveTime {
    match NaiveTime::from_hms_opt(hour, minute, 0) {
        Some(time) => time,
        None => panic!("not a time of day"),
    }
}

const PLACES: [(Place, Hours); 5] = [
    (Place::Nse, STOCKS),
    (Place::Bse, STOCKS),
    (Place::NseCurrencies, CURRENCIES),
    (Place::BseCurrencies, CURRENCIES),
    (Place::Mcx, LATE_COMMODITIES),
];

/// The shortest and the longest hours that there are.
fn any_hours() -> Vec<(Place, Hours)> {
    vec![
        (Place::Nse, STOCKS),
        (Place::Bse, STOCKS),
        (Place::Mcx, LATE_COMMODITIES),
    ]
}

impl Market {
    /// One, or more when what is known fits more than one line of the table.
    fn possible_hours(&self, day: NaiveDate) -> Vec<(Place, Hours)> {
        let Some(place) = Place::of(&self.exchange) else {
            return any_hours();
        };
        let hours = self.hours_of(place, day).into_iter();
        hours.map(|hours| (place, hours)).collect()
    }

    fn hours_of(&self, place: Place, day: NaiveDate) -> Vec<Hours> {
        match place {
            Place::NseCurrencies | Place::BseCurrencies => vec![CURRENCIES],
            Place::Mcx => self.commodity_hours(day),
            Place::Nse | Place::Bse if self.is_contract() => self.contract_hours(day),
            Place::Nse | Place::Bse if self.kind.is_some() => vec![STOCKS],
            Place::Nse | Place::Bse => vec![STOCKS, CONTRACTS],
        }
    }

    /// The same exchange and segment.
    pub(super) fn is_traded_with(&self, other: &Market) -> bool {
        let place = |market: &Market| Place::of(&market.exchange);
        place(self).is_some()
            && place(self) == place(other)
            && self.is_contract() == other.is_contract()
    }

    /// The exchange alone does not tell: Cirrus also lists contracts on `NSE`
    /// and `BSE`.
    fn is_contract(&self) -> bool {
        let is_kind = |kind: &str| kind.starts_with("FUT") || kind.starts_with("OPT");
        let has_stocks = matches!(self.exchange.as_str(), "NSE" | "BSE");
        !has_stocks || self.expiry.is_some() || self.kind.as_deref().is_some_and(is_kind)
    }

    fn contract_hours(&self, day: NaiveDate) -> Vec<Hours> {
        let is_index = self
            .kind
            .as_deref()
            .map(|kind| INDEX_CONTRACTS.contains(&kind));
        let expiry = self.expiry.as_deref();
        let is_last_day = expiry
            .and_then(|date| date.parse::<NaiveDate>().ok())
            .map(|expiry| expiry == day);
        match (is_index, is_last_day) {
            (Some(false), _) | (_, Some(false)) => vec![CONTRACTS],
            (Some(true), Some(true)) => vec![EXPIRING],
            _ => vec![EXPIRING, CONTRACTS],
        }
    }

    fn commodity_hours(&self, day: NaiveDate) -> Vec<Hours> {
        let late = match is_us_summer(day) {
            true => LATE_COMMODITIES_IN_SUMMER,
            false => LATE_COMMODITIES,
        };
        match self.underlying.as_deref() {
            Some(symbol) if LATE_UNDERLYINGS.contains(&symbol) => vec![late],
            // Contracts on an index trade late too, and new ones appear.
            _ => vec![COMMODITIES, late],
        }
    }
}

/// From the day after the second Sunday of March to the first Sunday of
/// November. The evening of a Sunday in the US is already Monday in India.
fn is_us_summer(day: NaiveDate) -> bool {
    let sunday = |month, number| {
        NaiveDate::from_weekday_of_month_opt(day.year(), month, Weekday::Sun, number)
    };
    let (start, end) = (sunday(3, 2), sunday(11, 1));
    start.is_some_and(|start| day > start) && end.is_some_and(|end| day <= end)
}

#[cfg(test)]
#[path = "hours_tests.rs"]
mod tests;
