//! When an order can still fill today. Cirrus could keep one that is sent after
//! closing for the next day, so nothing is sent then. Holidays need no list,
//! because the lead cannot fill on one.
//!
//! All hours are in the table below, in India time. The start belongs to them
//! and the end does not.

use chrono::{DateTime, Datelike, NaiveDate, NaiveTime, Utc, Weekday};
use tradinx_cirrus::InstrumentRow;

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

/// `market` is None when Cirrus did not say what the instrument is.
pub fn is_open(market: Option<&Market>, purpose: Purpose, now: DateTime<Utc>) -> bool {
    let local = local(now);
    if matches!(local.weekday(), Weekday::Sat | Weekday::Sun) {
        return false;
    }
    let possible = possible_hours(market, local.date());
    let mut is_open = possible.iter().map(|hours| hours.has(local.time()));
    match purpose {
        Purpose::Entry => is_open.all(|is_open| is_open),
        Purpose::Exit => is_open.any(|is_open| is_open),
    }
}

/// True once the market has opened on this day, also after it has closed. When it
/// is not known which one that is, the latest opening of those possible counts.
pub fn has_opened(market: Option<&Market>, now: DateTime<Utc>) -> bool {
    let local = local(now);
    if matches!(local.weekday(), Weekday::Sat | Weekday::Sun) {
        return false;
    }
    let mut possible = possible_hours(market, local.date()).into_iter();
    possible.all(|hours| hours.start <= local.time())
}

/// True once the market may have closed on this day.
pub fn has_closed(market: Option<&Market>, now: DateTime<Utc>) -> bool {
    let local = local(now);
    let mut possible = possible_hours(market, local.date()).into_iter();
    possible.any(|hours| hours.end <= local.time())
}

fn possible_hours(market: Option<&Market>, day: NaiveDate) -> Vec<Hours> {
    market.map_or_else(any_hours, |market| market.possible_hours(day))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hours {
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

    fn has(&self, time: NaiveTime) -> bool {
        (self.start..self.end).contains(&time)
    }
}

const fn time((hour, minute): (u32, u32)) -> NaiveTime {
    match NaiveTime::from_hms_opt(hour, minute, 0) {
        Some(time) => time,
        None => panic!("not a time of day"),
    }
}

/// The shortest and the longest hours that there are.
fn any_hours() -> Vec<Hours> {
    vec![STOCKS, LATE_COMMODITIES]
}

impl Market {
    /// One, or more when what is known fits more than one line of the table.
    fn possible_hours(&self, day: NaiveDate) -> Vec<Hours> {
        match self.exchange.as_str() {
            "NSE" | "BSE" if self.is_contract() => self.contract_hours(day),
            "NSE" | "BSE" if self.kind.is_some() => vec![STOCKS],
            "NSE" | "BSE" => vec![STOCKS, CONTRACTS],
            "NFO" | "BFO" => self.contract_hours(day),
            "CDS" | "BCD" => vec![CURRENCIES],
            "MCX" => self.commodity_hours(day),
            _ => any_hours(),
        }
    }

    /// The exchange alone does not tell: Cirrus also lists contracts on `NSE`
    /// and `BSE`.
    fn is_contract(&self) -> bool {
        let is_kind = |kind: &str| kind.starts_with("FUT") || kind.starts_with("OPT");
        self.expiry.is_some() || self.kind.as_deref().is_some_and(is_kind)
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
