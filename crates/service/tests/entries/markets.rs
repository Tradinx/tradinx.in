//! The hours of a market do not hold an entry back.

use tradinx_core::{CopyState, LeadOrder, Side};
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

/// From 10:30 to 20:30, in India, with real accounts. Cirrus does not say what the last
/// one is.
#[tokio::test]
async fn an_entry_goes_out_at_any_hour() {
    let mut desk = Desk::new("any_hour", &["F1"]).await;
    desk.use_broker("F1", Some("some-broker"));
    desk.jump(until(20, 30)).await;
    let all = [
        instrument("STOCK", "NSE", "EQUITY", "ACME"),
        instrument("OPTION", "NSE", "OPTIDX", "NIFTY"),
        instrument("COTTON", "MCX", "FUTCOM", "COTTON"),
        instrument("ODD", "NEWEX", "EQUITY", "ACME"),
        instrument("LOST", "NSE", "EQUITY", "ACME"),
    ];
    for (number, instrument) in all.iter().enumerate() {
        desk.fake().add_instrument(instrument.clone());
        if instrument.id == "LOST" {
            let code = "instruments_unavailable";
            desk.fake()
                .script(Behaviour::RefuseReads { code, times: 9 });
        }
        let order = LeadOrder {
            key: key(&instrument.id),
            ..lead_order(&number.to_string(), Side::Buy, LOT)
        };
        let copies = desk.step(&order).await.copies;
        let sent = desk.send(&copies).await;
        assert_eq!(states(&sent), [CopyState::Sent], "{}", instrument.id);
    }
    assert_eq!(desk.orders_of("F1").len(), all.len());
}
