//! When an order can still fill today. Cirrus could keep one that is sent after
//! closing for the next day, so nothing is sent then. Holidays need no list,
//! because the lead cannot fill on one.

use chrono::{DateTime, Datelike, NaiveTime, Utc, Weekday};

use crate::india::local;

/// The exchange that opens earlier and closes later than all others.
const COMMODITIES: &str = "MCX";

const fn time(hour: u32, minute: u32) -> NaiveTime {
    match NaiveTime::from_hms_opt(hour, minute, 0) {
        Some(time) => time,
        None => panic!("not a time of day"),
    }
}

const FIRST_OPEN: NaiveTime = time(9, 0);
const OPEN: NaiveTime = time(9, 15);
const CLOSE: NaiveTime = time(15, 30);
const LAST_CLOSE: NaiveTime = time(23, 55);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hours {
    Closed,
    /// Only for commodities. This is the only time when it matters on which
    /// exchange an instrument is.
    CommoditiesOnly,
    Open,
}

impl Hours {
    pub fn at(now: DateTime<Utc>) -> Hours {
        let local = local(now);
        let time = local.time();
        if matches!(local.weekday(), Weekday::Sat | Weekday::Sun) {
            return Hours::Closed;
        }
        match time {
            _ if (OPEN..CLOSE).contains(&time) => Hours::Open,
            _ if (FIRST_OPEN..LAST_CLOSE).contains(&time) => Hours::CommoditiesOnly,
            _ => Hours::Closed,
        }
    }
}

pub fn is_open(exchange: &str, now: DateTime<Utc>) -> bool {
    match Hours::at(now) {
        Hours::Closed => false,
        Hours::CommoditiesOnly => exchange == COMMODITIES,
        Hours::Open => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2027-01-15 is a Friday.
    fn india(time: &str) -> DateTime<Utc> {
        let text = format!("2027-01-{time}+05:30");
        text.parse().expect("a time")
    }

    #[test]
    fn each_market_has_its_hours() {
        for (time, stocks, commodities) in [
            ("15T08:59:59", false, false),
            ("15T09:00:00", false, true),
            ("15T09:14:59", false, true),
            ("15T09:15:00", true, true),
            ("15T15:29:59", true, true),
            ("15T15:30:00", false, true),
            ("15T23:54:59", false, true),
            ("15T23:55:00", false, false),
            ("16T11:00:00", false, false),
            ("17T11:00:00", false, false),
            ("18T11:00:00", true, true),
        ] {
            let now = india(time);
            let open = ["NSE", "NFO", "BFO", "MCX"].map(|exchange| is_open(exchange, now));
            assert_eq!(open, [stocks, stocks, stocks, commodities], "{time}");
        }
    }
}
