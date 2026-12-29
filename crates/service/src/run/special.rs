//! What is known of single days besides the usual hours: what the calendar of
//! Cirrus says, and what the fills of a lead prove.
//!
//! The calendar gives no hours. So a holiday closes the day, and a special
//! session is only open once a lead has filled in it. Whatever it does not say
//! is as on any other day.

use chrono::{DateTime, Datelike, NaiveDate, TimeDelta, Utc, Weekday};
use serde::{Deserialize, Serialize};
use tradinx_cirrus::wire::{CalendarEvent, HOLIDAY, SPECIAL_SESSION};
use tradinx_core::InstrumentId;

use super::hours::{Hours, Market, EVENING};
use crate::india::{day, local};

/// Nobody says when a special session ends. One takes about an hour.
const PROVEN_FOR: TimeDelta = TimeDelta::hours(1);

/// Closed or open as one. A holiday of one need not be one of the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    Nse,
    Bse,
    NseCurrencies,
    BseCurrencies,
    Mcx,
}

impl Place {
    /// None for an exchange that is not in the table of the hours.
    pub fn of(exchange: &str) -> Option<Place> {
        match exchange {
            "NSE" | "NFO" => Some(Place::Nse),
            "BSE" | "BFO" => Some(Place::Bse),
            "CDS" => Some(Place::NseCurrencies),
            "BCD" => Some(Place::BseCurrencies),
            "MCX" => Some(Place::Mcx),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DayKind {
    Holiday,
    SpecialSession,
}

/// A day of the calendar.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketDay {
    pub date: NaiveDate,
    pub kind: DayKind,
    /// As Cirrus names them. None at all says nothing about any market.
    pub exchanges: Vec<String>,
}

/// As it was read on one day, for a start on which Cirrus does not answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketCalendar {
    pub read_on: NaiveDate,
    pub days: Vec<MarketDay>,
}

impl MarketDay {
    /// None for what does not say when a market is open.
    pub fn of(event: &CalendarEvent) -> Option<MarketDay> {
        let kind = match event.kind.as_str() {
            HOLIDAY => DayKind::Holiday,
            SPECIAL_SESSION => DayKind::SpecialSession,
            _ => return None,
        };
        let names = event.detail.get("exchanges").and_then(|all| all.as_array());
        let names = names.into_iter().flatten();
        let names = names.filter_map(|name| name.as_str().map(String::from));
        Some(MarketDay {
            date: event.date.parse().ok()?,
            kind,
            exchanges: names.collect(),
        })
    }

    fn names(&self, place: Place) -> bool {
        let mut places = self.exchanges.iter().map(|name| Place::of(name));
        places.any(|named| named == Some(place))
    }
}

/// The fills of a lead in one contract on one day.
#[derive(Clone, Debug, PartialEq)]
pub struct Proof {
    pub instrument: InstrumentId,
    /// None while it is not known.
    pub market: Option<Market>,
    pub first: DateTime<Utc>,
    pub last: DateTime<Utc>,
}

/// What it is asked for. Nothing of it may be known.
#[derive(Clone, Copy, Debug, Default)]
pub struct Contract<'a> {
    pub instrument: Option<&'a InstrumentId>,
    pub market: Option<&'a Market>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Known {
    pub days: Vec<MarketDay>,
    pub proofs: Vec<Proof>,
}

impl Known {
    /// Without the proofs that say nothing new, which on most days are all.
    pub(super) fn that_matters(self) -> Known {
        let proofs = self.proofs.iter();
        let proofs = proofs.filter(|proof| self.is_unusual(Contract::default(), day(proof.last)));
        Known {
            proofs: proofs.cloned().collect(),
            ..self
        }
    }

    /// Whether this line of the table counts at that time.
    pub(super) fn is_usual(
        &self,
        of: Contract<'_>,
        (place, hours): (Place, Hours),
        at: DateTime<Utc>,
    ) -> bool {
        let is_in_hours = |time: DateTime<Utc>| hours.has(local(time).time());
        let mut proofs = self.proofs_on(of, day(at));
        !self.is_closed(place, at)
            || proofs.any(|proof| is_in_hours(proof.first) || is_in_hours(proof.last))
    }

    fn is_closed(&self, place: Place, at: DateTime<Utc>) -> bool {
        // On many holidays only the morning of MCX is closed, and the calendar
        // does not say on which.
        let may_be_evening = place == Place::Mcx && local(at).time() >= EVENING;
        let mut events = self.events_on(day(at));
        let is_holiday = events.any(|event| event.kind == DayKind::Holiday && event.names(place));
        is_weekend(day(at)) || is_holiday && !may_be_evening
    }

    /// True when a lead has filled there shortly before, on a day that is not
    /// like others.
    pub(super) fn is_proven(&self, of: Contract<'_>, now: DateTime<Utc>) -> bool {
        let mut proofs = self.proofs_on(of, day(now));
        self.is_unusual(of, day(now)) && proofs.any(|proof| now - proof.last < PROVEN_FOR)
    }

    /// The same for the whole day until now.
    pub(super) fn was_proven(&self, of: Contract<'_>, now: DateTime<Utc>) -> bool {
        self.is_unusual(of, day(now)) && self.proofs_on(of, day(now)).next().is_some()
    }

    fn is_unusual(&self, of: Contract<'_>, date: NaiveDate) -> bool {
        let place = of.market.and_then(|market| Place::of(&market.exchange));
        let is_about = |event: &MarketDay| place.is_none_or(|place| event.names(place));
        is_weekend(date) || self.events_on(date).any(is_about)
    }

    fn events_on(&self, date: NaiveDate) -> impl Iterator<Item = &MarketDay> {
        self.days.iter().filter(move |event| event.date == date)
    }

    fn proofs_on<'a>(
        &'a self,
        of: Contract<'a>,
        date: NaiveDate,
    ) -> impl Iterator<Item = &'a Proof> {
        let proofs = self.proofs.iter();
        proofs.filter(move |proof| day(proof.last) == date && proof.is_for(of))
    }
}

impl Proof {
    /// It says something about the contract itself, also when nobody knows its
    /// market, and about all others that are traded with it.
    fn is_for(&self, of: Contract<'_>) -> bool {
        let markets = self.market.as_ref().zip(of.market);
        of.instrument == Some(&self.instrument)
            || markets.is_some_and(|(own, other)| own.is_traded_with(other))
    }
}

pub(super) fn is_weekend(date: NaiveDate) -> bool {
    matches!(date.weekday(), Weekday::Sat | Weekday::Sun)
}

#[cfg(test)]
#[path = "special_tests.rs"]
mod tests;
