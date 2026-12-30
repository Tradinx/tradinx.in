use super::super::hours::Purpose::{Entry, Exit};
use super::super::hours::{has_opened, is_open, open_now, Purpose};
use super::DayKind::{Holiday, SpecialSession};
use super::*;

/// A Friday, and the day after it.
const FRIDAY: &str = "2027-01-15";
const SATURDAY: &str = "2027-01-16";

fn india(day: &str, time: &str) -> DateTime<Utc> {
    format!("{day}T{time}:00+05:30").parse().expect("a time")
}

fn market(exchange: &str, kind: &str, underlying: &str) -> Market {
    Market {
        exchange: exchange.into(),
        kind: Some(kind.into()),
        underlying: Some(underlying.into()),
        expiry: None,
    }
}

fn stock() -> Market {
    market("NSE", "EQUITY", "ACME")
}

fn option() -> Market {
    Market {
        expiry: Some("2027-01-28".into()),
        ..market("NFO", "OPTIDX", "NIFTY")
    }
}

fn gold() -> Market {
    market("MCX", "FUTCOM", "GOLD")
}

fn on(date: &str, kind: DayKind, exchanges: &[&str]) -> MarketDay {
    MarketDay {
        date: date.parse().unwrap(),
        kind,
        exchanges: exchanges.iter().map(|name| name.to_string()).collect(),
    }
}

fn known(days: &[MarketDay]) -> Known {
    Known {
        days: days.to_vec(),
        proofs: Vec::new(),
    }
}

/// The lead has filled in this one, once.
fn filled(known: &Known, instrument: &str, market: Option<Market>, at: DateTime<Utc>) -> Known {
    let proof = Proof {
        instrument: InstrumentId(instrument.into()),
        market,
        first: at,
        last: at,
    };
    Known {
        proofs: [&known.proofs[..], &[proof]].concat(),
        ..known.clone()
    }
}

fn of(market: &Market) -> Contract<'_> {
    Contract {
        instrument: None,
        market: Some(market),
    }
}

/// For an entry and for an exit.
fn both(known: &Known, contract: Contract<'_>, at: DateTime<Utc>) -> [bool; 2] {
    [Entry, Exit].map(|purpose: Purpose| is_open(contract, purpose, at, known))
}

#[test]
fn a_holiday_closes_the_exchanges_that_it_names_and_no_other() {
    let known = known(&[on(FRIDAY, Holiday, &["NSE", "BSE"])]);
    let noon = india(FRIDAY, "12:00");
    let currency = market("CDS", "FUTCUR", "USDINR");
    for market in [stock(), option(), market("BFO", "OPTIDX", "SENSEX")] {
        assert_eq!(both(&known, of(&market), noon), [false; 2], "{market:?}");
        assert!(!has_opened(of(&market), noon, &known));
    }
    for market in [gold(), currency] {
        assert_eq!(both(&known, of(&market), noon), [true; 2], "{market:?}");
        assert!(has_opened(of(&market), noon, &known));
    }
    // The day before is like any other.
    let before = india("2027-01-14", "12:00");
    assert_eq!(both(&known, of(&stock()), before), [true; 2]);
}

/// It can be on MCX, which is open.
#[test]
fn on_a_holiday_what_is_not_known_goes_out_and_not_in() {
    let known = known(&[on(FRIDAY, Holiday, &["NSE", "BSE"])]);
    let noon = india(FRIDAY, "12:00");
    assert_eq!(both(&known, Contract::default(), noon), [false, true]);
    assert!(!has_opened(Contract::default(), noon, &known));
}

#[test]
fn a_holiday_of_mcx_may_have_an_evening() {
    let known = known(&[on(FRIDAY, Holiday, &["MCX"])]);
    for (time, is_open) in [("12:00", false), ("16:59", false), ("17:00", true)] {
        let seen = both(&known, of(&gold()), india(FRIDAY, time));
        assert_eq!(seen, [is_open; 2], "{time}");
    }
    // One that is not traded in the evening.
    let cotton = market("MCX", "FUTCOM", "COTTON");
    let evening = india(FRIDAY, "18:00");
    assert_eq!(both(&known, of(&cotton), evening), [false, true]);
}

#[test]
fn a_day_that_names_no_exchange_says_nothing() {
    let noon = india(FRIDAY, "12:00");
    for kind in [Holiday, SpecialSession] {
        for names in [&[][..], &["NEWEX"]] {
            let known = known(&[on(FRIDAY, kind, names)]);
            assert_eq!(both(&known, of(&stock()), noon), [true; 2]);
        }
    }
}

/// The calendar does not say when the session is.
#[test]
fn a_special_session_is_open_once_the_lead_has_filled_in_it() {
    let known = known(&[on(FRIDAY, SpecialSession, &["NSE"])]);
    let at = |time: &str| india(FRIDAY, time);
    assert_eq!(both(&known, of(&option()), at("18:10")), [false; 2]);

    let known = filled(&known, "I1", Some(option()), at("18:10"));

    for (time, is_open) in [("18:10", true), ("19:09", true), ("19:10", false)] {
        assert_eq!(
            both(&known, of(&option()), at(time)),
            [is_open; 2],
            "{time}"
        );
        // Another segment and another exchange need not be open.
        for other in [stock(), market("BFO", "OPTIDX", "SENSEX")] {
            assert_eq!(both(&known, of(&other), at(time)), [false; 2], "{time}");
        }
    }
    // It has opened, also when it is over.
    assert!(has_opened(of(&option()), at("22:00"), &known));
}

#[test]
fn a_fill_on_a_day_without_a_session_proves_its_market_open() {
    let holiday = known(&[on(FRIDAY, Holiday, &["NSE"])]);
    for (known, day) in [(holiday, FRIDAY), (Known::default(), SATURDAY)] {
        let at = |time: &str| india(day, time);
        assert_eq!(both(&known, of(&stock()), at("10:00")), [false; 2]);
        assert!(!has_opened(of(&stock()), at("10:00"), &known));

        let known = filled(&known, "I1", Some(stock()), at("10:00"));

        // In its usual hours, so they count for the rest of the day.
        for (time, is_open) in [("10:00", true), ("15:29", true), ("15:30", false)] {
            assert_eq!(both(&known, of(&stock()), at(time)), [is_open; 2], "{time}");
        }
        assert!(has_opened(of(&stock()), at("10:00"), &known));
        // MCX is another matter.
        assert_eq!(both(&known, of(&gold()), at("10:00"))[0], day == FRIDAY);
    }
}

/// Nobody knows the market yet, but the lead has just traded this contract.
#[test]
fn a_fill_proves_the_contract_itself_without_its_market() {
    let at = india(SATURDAY, "18:10");
    let (own, other) = (InstrumentId("I1".into()), InstrumentId("I2".into()));
    let known = filled(&Known::default(), "I1", None, at);
    let contract = |instrument| Contract {
        instrument: Some(instrument),
        market: None,
    };
    assert_eq!(both(&known, contract(&own), at), [true; 2]);
    assert_eq!(both(&known, contract(&other), at), [false; 2]);
}

/// Cirrus could keep an order that is sent after closing for the next day.
#[test]
fn a_fill_opens_nothing_on_a_day_like_any_other() {
    let late = india(FRIDAY, "15:50");
    let known = filled(&Known::default(), "I1", Some(stock()), late);
    assert_eq!(both(&known, of(&stock()), late), [false; 2]);
    // And nothing on the next one.
    let next = india(SATURDAY, "10:00");
    let early = filled(
        &Known::default(),
        "I1",
        Some(stock()),
        india(FRIDAY, "15:00"),
    );
    assert_eq!(both(&early, of(&stock()), next), [false; 2]);
}

/// What failed because its market was closed is asked for when one is new here.
#[test]
fn each_market_that_opens_is_seen_to_open() {
    let days = known(&[on(FRIDAY, Holiday, &["NSE", "BSE", "MCX"])]);
    let opened = |known: &Known, before: &str, after: &str| {
        let [before, after] = [before, after].map(|time| open_now(india(FRIDAY, time), known));
        after.difference(&before).count()
    };
    let usual = Known::default();
    assert_eq!(opened(&usual, "08:59", "09:00"), 3);
    assert_eq!(opened(&usual, "09:14", "09:15"), 2);
    assert_eq!(opened(&usual, "09:15", "15:00"), 0);
    // The evening of MCX.
    assert_eq!(opened(&days, "09:14", "09:15"), 0);
    assert_eq!(opened(&days, "16:59", "17:00"), 1);
    // A lead that fills again after a long time.
    let filled = filled(&days, "I1", Some(stock()), india(FRIDAY, "18:10"));
    let evening = india(FRIDAY, "18:10");
    let [before, after] = [&days, &filled].map(|known| open_now(evening, known));
    assert_eq!(after.difference(&before).count(), 1);
}

#[test]
fn an_event_of_cirrus_is_a_day_with_its_exchanges() {
    let event = |date: &str, kind: &str, detail: serde_json::Value| CalendarEvent {
        date: date.into(),
        kind: kind.into(),
        detail,
    };
    let both = serde_json::json!({ "exchanges": ["BSE", "NSE"], "more": 1 });
    let read = MarketDay::of(&event(FRIDAY, "holiday", both.clone()));
    assert_eq!(read, Some(on(FRIDAY, Holiday, &["BSE", "NSE"])));
    let read = MarketDay::of(&event(FRIDAY, "special_session", both.clone()));
    assert_eq!(read, Some(on(FRIDAY, SpecialSession, &["BSE", "NSE"])));
    for odd in [
        serde_json::Value::Null,
        serde_json::json!({ "exchanges": "NSE" }),
        serde_json::json!({ "exchanges": [7] }),
    ] {
        let read = MarketDay::of(&event(FRIDAY, "holiday", odd));
        assert_eq!(read, Some(on(FRIDAY, Holiday, &[])));
    }
    assert_eq!(MarketDay::of(&event(FRIDAY, "expiry", both.clone())), None);
    assert_eq!(MarketDay::of(&event("soon", "holiday", both)), None);
}
