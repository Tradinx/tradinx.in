//! The calendar of the markets.

mod common;

use common::*;
use serde_json::json;
use tradinx_cirrus::wire::{HOLIDAY, SPECIAL_SESSION};
use tradinx_cirrus::CirrusError;

#[tokio::test]
async fn the_calendar_has_the_holidays_and_special_sessions_of_the_days_asked_for() {
    let fake = fake().await;
    fake.add_market_day("2027-01-26", HOLIDAY, &["NSE", "BSE"]);
    fake.add_market_day("2027-01-30", SPECIAL_SESSION, &["NSE"]);
    // Not asked for.
    fake.add_market_day("2027-01-26", "expiry", &["NSE"]);
    fake.add_market_day("2027-01-14", HOLIDAY, &["NSE"]);
    fake.add_market_day("2027-02-02", HOLIDAY, &["NSE"]);
    let (from, to) = ("2027-01-15", "2027-02-01");
    let days = (from.parse().unwrap(), to.parse().unwrap());

    let events = client(fake.url()).calendar(&token(), days).await.unwrap();

    let events: Vec<_> = events
        .into_iter()
        .map(|event| (event.date, event.kind, event.detail))
        .collect();
    let row = |date: &str, kind: &str, exchanges: serde_json::Value| {
        let detail = json!({ "exchanges": exchanges });
        (date.to_string(), kind.to_string(), detail)
    };
    assert_eq!(
        events,
        [
            row("2027-01-26", HOLIDAY, json!(["NSE", "BSE"])),
            row("2027-01-30", SPECIAL_SESSION, json!(["NSE"])),
        ]
    );
}

#[tokio::test]
async fn no_calendar_is_not_an_empty_one() {
    let fake = fake().await;
    fake.lose_calendar(true);
    let days = ("2027-01-15".parse().unwrap(), "2027-02-01".parse().unwrap());

    let read = client(fake.url()).calendar(&token(), days).await;

    assert!(matches!(read, Err(CirrusError::NoAnswer(_))), "{read:?}");
}
