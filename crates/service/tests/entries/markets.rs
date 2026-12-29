//! Each market has its hours. An order that is sent after them could be kept
//! for the next day.

use tradinx_core::{CopyState, LeadOrder, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, FakeInstrument};

use crate::desk::*;

/// The desk opens at 10:30.
pub const fn until(hour: u64, minute: u64) -> u64 {
    (hour * 60 + minute - (10 * 60 + 30)) * 60
}

pub fn instrument(id: &str, exchange: &str, kind: &str, underlying: &str) -> FakeInstrument {
    let is_contract = kind.starts_with("FUT") || kind.starts_with("OPT");
    FakeInstrument {
        exchange: exchange.into(),
        kind: Some(kind.into()),
        underlying_symbol: Some(underlying.into()),
        expiry: is_contract.then(|| "2027-01-28".into()),
        ..FakeInstrument::new(id, LOT, PRICE)
    }
}

/// Whether an entry for each of these goes out at this time.
async fn are_sent(name: &str, seconds: u64, instruments: &[FakeInstrument]) -> Vec<bool> {
    let mut desk = Desk::new(name, &["F1"]).await;
    desk.jump(seconds).await;
    let mut sent = Vec::new();
    for (number, instrument) in instruments.iter().enumerate() {
        desk.fake().add_instrument(instrument.clone());
        let order = LeadOrder {
            key: key(&instrument.id),
            ..lead_order(&number.to_string(), Side::Buy, LOT)
        };
        let copies = desk.step(&order).await.copies;
        let copy = desk.send(&copies).await.remove(0);
        if copy.state == CopyState::Skipped {
            assert_eq!(copy.reason, Some(SkipReason::MarketClosed));
        }
        sent.push(copy.state == CopyState::Sent);
    }
    sent
}

#[tokio::test]
async fn contracts_go_out_longer_than_stocks() {
    let all = [
        instrument("STOCK", "NSE", "EQUITY", "ACME"),
        instrument("OPTION", "NSE", "OPTIDX", "NIFTY"),
        instrument("FUTURE", "BSE", "FUTSTK", "ACME"),
    ];
    let sent = are_sent("hours_1540", until(15, 40), &all).await;
    assert_eq!(sent, [false, true, true]);
    let sent = are_sent("hours_1545", until(15, 45), &all).await;
    assert_eq!(sent, [false; 3]);
}

#[tokio::test]
async fn only_some_commodities_go_out_in_the_evening() {
    let all = [
        instrument("COPPER", "MCX", "FUTCOM", "COPPER"),
        instrument("COTTON", "MCX", "FUTCOM", "COTTON"),
        instrument("RUPEE", "CDS", "FUTCUR", "USDINR"),
    ];
    let sent = are_sent("hours_1659", until(16, 59), &all).await;
    assert_eq!(sent, [true; 3]);
    let sent = are_sent("hours_1700", until(17, 0), &all).await;
    assert_eq!(sent, [true, false, false]);
}

/// It goes out only while every market is open.
#[tokio::test]
async fn an_unknown_exchange_has_the_shortest_hours() {
    let unknown = [instrument("ODD", "NEWEX", "EQUITY", "ACME")];
    let sent = are_sent("hours_odd_1529", until(15, 29), &unknown).await;
    assert_eq!(sent, [true]);
    let sent = are_sent("hours_odd_1530", until(15, 30), &unknown).await;
    assert_eq!(sent, [false]);
}

/// Cirrus does not say what the instrument is.
#[tokio::test]
async fn without_a_lookup_an_entry_goes_out_only_while_all_markets_are_open() {
    for (name, seconds, state) in [
        ("lookup_open", 0, CopyState::Sent),
        ("lookup_closed", until(15, 35), CopyState::Skipped),
    ] {
        let mut desk = Desk::new(name, &["F1"]).await;
        desk.fake()
            .add_instrument(instrument(INSTRUMENT, "NSE", "OPTIDX", "NIFTY"));
        desk.jump(seconds).await;
        let copies = desk.buy(75).await;
        let code = "instruments_unavailable";
        desk.fake()
            .script(Behaviour::RefuseReads { code, times: 9 });
        assert_eq!(states(&desk.send(&copies).await), [state], "{name}");
    }
}
