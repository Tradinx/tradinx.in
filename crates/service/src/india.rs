//! The day in India, where every market of the copied orders is.

use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, Utc};

/// India is this far ahead of UTC, all year.
const OFFSET: TimeDelta = TimeDelta::minutes(5 * 60 + 30);

pub(crate) fn local(at: DateTime<Utc>) -> NaiveDateTime {
    (at + OFFSET).naive_utc()
}

pub(crate) fn day(at: DateTime<Utc>) -> NaiveDate {
    local(at).date()
}

/// The start of the India day.
pub(crate) fn midnight(now: DateTime<Utc>) -> DateTime<Utc> {
    start_of(day(now))
}

pub(crate) fn start_of(day: NaiveDate) -> DateTime<Utc> {
    day.and_time(NaiveTime::MIN).and_utc() - OFFSET
}

/// The start of every order ID of this day. A broker uses its numbers again on
/// another day.
pub(crate) fn day_prefix(day: NaiveDate) -> String {
    format!("{}-", day.format("%Y%m%d"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_day_starts_at_midnight_in_india() {
        let last: DateTime<Utc> = "2027-01-15T18:29:59Z".parse().unwrap();
        let first = last + TimeDelta::seconds(1);
        assert_eq!(day_prefix(day(last)), "20270115-");
        assert_eq!(day_prefix(day(first)), "20270116-");
        assert_eq!(midnight(first), first);
        assert_eq!(midnight(last), first - TimeDelta::days(1));
    }
}
