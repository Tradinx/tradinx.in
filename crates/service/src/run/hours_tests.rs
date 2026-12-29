use super::Purpose::{Entry, Exit};
use super::*;

/// On days of which nothing special is known.
fn is_open(market: Option<&Market>, purpose: Purpose, now: DateTime<Utc>) -> bool {
    super::is_open(contract(market), purpose, now, &Known::default())
}

fn has_opened(market: Option<&Market>, now: DateTime<Utc>) -> bool {
    super::has_opened(contract(market), now, &Known::default())
}

fn contract(market: Option<&Market>) -> Contract<'_> {
    Contract {
        instrument: None,
        market,
    }
}

/// 2027-01-15 is a Friday, in the winter of the US.
const WINTER: &str = "2027-01-15";
const SUMMER: &str = "2027-07-15";

fn india(day: &str, time: &str) -> DateTime<Utc> {
    format!("{day}T{time}+05:30").parse().expect("a time")
}

fn market(exchange: &str, kind: &str, underlying: &str, expiry: &str) -> Market {
    let given = |text: &str| (!text.is_empty()).then(|| text.to_string());
    Market {
        exchange: exchange.into(),
        kind: given(kind),
        underlying: given(underlying),
        expiry: given(expiry),
    }
}

/// Open from the first time on, and closed from the second one on.
fn assert_hours(market: Option<&Market>, purpose: Purpose, day: &str, hours: [&str; 2]) {
    let is_open = |time: &str| is_open(market, purpose, india(day, time));
    let before = |time: &str| {
        let time: NaiveTime = time.parse().unwrap();
        (time - chrono::TimeDelta::seconds(1)).to_string()
    };
    let [start, end] = hours;
    let seen = [&before(start), start, &before(end), end].map(is_open);
    let wanted = [false, true, true, false];
    assert_eq!(seen, wanted, "{market:?} {purpose:?} {day} {hours:?}");
}

const STOCK: [&str; 2] = ["09:15:00", "15:30:00"];
const CONTRACT: [&str; 2] = ["09:15:00", "15:45:00"];
const DAY: [&str; 2] = ["09:00:00", "17:00:00"];
const LATE: [&str; 2] = ["09:00:00", "23:55:00"];
const LATE_IN_SUMMER: [&str; 2] = ["09:00:00", "23:30:00"];

#[test]
fn each_market_has_its_hours() {
    for (market, day, hours) in [
        (market("NSE", "EQUITY", "ACME", ""), WINTER, STOCK),
        (market("BSE", "ETF", "", ""), WINTER, STOCK),
        (
            market("NSE", "OPTIDX", "NIFTY", "2027-01-21"),
            WINTER,
            CONTRACT,
        ),
        (
            market("BSE", "FUTIDX", "SENSEX", "2027-01-15"),
            WINTER,
            STOCK,
        ),
        (
            market("NSE", "OPTIDX", "NIFTY", "2027-01-15"),
            WINTER,
            STOCK,
        ),
        (
            market("NSE", "OPTSTK", "ACME", "2027-01-15"),
            WINTER,
            CONTRACT,
        ),
        (market("NSE", "FUTSTK", "ACME", ""), WINTER, CONTRACT),
        (
            market("NFO", "OPTIDX", "NIFTY", "2027-01-21"),
            WINTER,
            CONTRACT,
        ),
        (
            market("BFO", "OPTIDX", "SENSEX", "2027-01-15"),
            WINTER,
            STOCK,
        ),
        (market("CDS", "FUTCUR", "USDINR", "2027-01-27"), WINTER, DAY),
        (market("BCD", "FUTCUR", "USDINR", "2027-01-27"), WINTER, DAY),
        (market("MCX", "FUTCOM", "GOLDM", "2027-02-05"), WINTER, LATE),
        (
            market("MCX", "OPTFUT", "CRUDEOIL", ""),
            SUMMER,
            LATE_IN_SUMMER,
        ),
    ] {
        for purpose in [Entry, Exit] {
            assert_hours(Some(&market), purpose, day, hours);
        }
    }
}

#[test]
fn what_is_not_known_is_short_for_an_entry_and_long_for_an_exit() {
    for (market, entry, exit) in [
        (None, STOCK, LATE),
        (Some(market("NEWEX", "EQUITY", "", "")), STOCK, LATE),
        // It could be a contract.
        (Some(market("NSE", "", "", "")), STOCK, CONTRACT),
        // The date alone says that it is a contract.
        (
            Some(market("NSE", "", "", "2027-01-21")),
            CONTRACT,
            CONTRACT,
        ),
        // It could be on an index, and today could be the last day.
        (Some(market("NFO", "", "", "2027-01-15")), STOCK, CONTRACT),
        (Some(market("NSE", "OPTIDX", "", "")), STOCK, CONTRACT),
        (Some(market("NSE", "OPTIDX", "", "soon")), STOCK, CONTRACT),
        (
            Some(market("NFO", "", "", "2027-01-21")),
            CONTRACT,
            CONTRACT,
        ),
        (Some(market("MCX", "FUTCOM", "", "")), DAY, LATE),
    ] {
        assert_hours(market.as_ref(), Entry, WINTER, entry);
        assert_hours(market.as_ref(), Exit, WINTER, exit);
    }
}

/// Contracts on an index trade late too, and new commodities appear.
#[test]
fn a_commodity_that_is_not_in_the_list_is_not_known_for_sure() {
    for underlying in ["COTTON", "BULLDEX", ""] {
        let market = market("MCX", "FUTCOM", underlying, "");
        for (day, late) in [(WINTER, LATE), (SUMMER, LATE_IN_SUMMER)] {
            assert_hours(Some(&market), Entry, day, DAY);
            assert_hours(Some(&market), Exit, day, late);
        }
    }
}

#[test]
fn the_evening_is_shorter_while_the_us_is_on_summer_time() {
    let gold = market("MCX", "FUTCOM", "GOLD", "");
    let late = |day: &str| is_open(Some(&gold), Entry, india(day, "23:40:00"));
    // The second Sunday of March 2027 is the 14th, the first of November the
    // 7th. In 2026 they are the 8th and the 1st.
    for (day, is_late) in [
        ("2027-03-12", true),
        ("2027-03-15", false),
        ("2027-11-05", false),
        ("2027-11-08", true),
        ("2026-03-06", true),
        ("2026-03-09", false),
        ("2026-10-30", false),
        ("2026-11-02", true),
    ] {
        assert_eq!(late(day), is_late, "{day}");
    }
    let summer = |day: &str| is_us_summer(day.parse().unwrap());
    assert_eq!(
        ["2027-03-14", "2027-03-15", "2027-11-07", "2027-11-08"].map(summer),
        [false, true, true, false]
    );
}

#[test]
fn nothing_is_open_on_a_weekend() {
    for day in ["2027-01-16", "2027-01-17"] {
        for purpose in [Entry, Exit] {
            let gold = market("MCX", "FUTCOM", "GOLD", "");
            for market in [None, Some(&gold)] {
                assert!(!is_open(market, purpose, india(day, "11:00:00")));
            }
        }
    }
    assert!(is_open(None, Entry, india("2027-01-18", "11:00:00")));
}

#[test]
fn a_market_has_opened_until_the_day_is_over() {
    let stock = market("NSE", "EQUITY", "ACME", "");
    let gold = market("MCX", "FUTCOM", "GOLD", "2027-02-05");
    let opens = [
        (Some(&stock), "09:15:00"),
        (Some(&gold), "09:00:00"),
        // It can be any. A price from before the opening of its market can come
        // with an old close, so the last one counts.
        (None, "09:15:00"),
    ];
    for (market, opens) in opens {
        let has_opened = |time: &str| has_opened(market, india(WINTER, time));
        let seen = ["00:00:00", "08:59:59", opens, "15:30:00", "23:59:59"].map(has_opened);
        assert_eq!(seen, [false, false, true, true, true], "{market:?}");
    }
    for market in [Some(&stock), None] {
        assert!(!has_opened(market, india(WINTER, "09:14:59")));
    }
    // Nothing is traded on a Saturday.
    assert!(!has_opened(None, india("2027-01-16", "12:00:00")));
}

#[test]
fn a_market_has_closed_from_the_end_of_its_hours() {
    let gold = market("MCX", "FUTCOM", "GOLD", "2027-02-05");
    // On its last day an index contract ends earlier than the others.
    let index = market("NSE", "OPTIDX", "NIFTY", WINTER);
    let ends = [
        (Some(&index), "15:30:00"),
        (Some(&gold), "23:55:00"),
        (None, "15:30:00"),
    ];
    for (market, ends) in ends {
        let has_closed = |time: &str| has_closed(market, india(WINTER, time));
        let seen = ["00:00:00", "09:15:00", "15:29:59", ends, "23:59:59"].map(has_closed);
        assert_eq!(seen, [false, false, false, true, true], "{market:?}");
    }
    assert!(!has_closed(Some(&gold), india(WINTER, "23:54:59")));
}
