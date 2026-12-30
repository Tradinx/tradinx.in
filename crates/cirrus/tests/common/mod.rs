//! Shared setup. Not every test file uses all of it.
#![allow(dead_code)]

use std::time::Duration;

use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_cirrus::{http_client, Cirrus, CirrusError, EntryOrder, ExitOrder, Timeouts};
use tradinx_core::{AccountId, InstrumentId, Product, Secret, Side};
use tradinx_fake_cirrus::{FakeAccount, FakeCirrus, FakeInstrument};
use url::Url;

pub const TOKEN: &str = "token-a";
pub const OTHER_TOKEN: &str = "token-b";
pub const USER: &str = "user-a";
pub const OTHER_USER: &str = "user-b";
pub const INSTRUMENT: &str = "CT:TEST:X";
pub const LOT: i64 = 75;

pub fn token() -> Secret {
    Secret::new(TOKEN)
}

pub fn client(base: Url) -> Cirrus {
    client_with_total(base, Duration::from_secs(5))
}

pub fn client_with_total(base: Url, total: Duration) -> Cirrus {
    let timeouts = Timeouts {
        connect: Duration::from_secs(2),
        total,
    };
    Cirrus::new(base, http_client(timeouts).expect("http client"))
}

/// For requests the client does not make.
pub fn by_hand() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("http client")
}

/// One user with a lead L1 and a follower F1, a second user with Z1.
pub async fn fake() -> FakeCirrus {
    let fake = FakeCirrus::start().await;
    fake.add_token(USER, TOKEN);
    fake.add_account(USER, FakeAccount::ready("L1"));
    fake.add_account(USER, FakeAccount::ready("F1"));
    fake.add_token(OTHER_USER, OTHER_TOKEN);
    fake.add_account(OTHER_USER, FakeAccount::ready("Z1"));
    fake.add_instrument(FakeInstrument::new(INSTRUMENT, LOT, dec!(103.35)));
    fake
}

pub fn entry(account: &str, quantity: i64, price: Decimal) -> EntryOrder {
    EntryOrder {
        instrument_token: InstrumentId(INSTRUMENT.into()),
        side: Side::Buy,
        product: Product::Mis,
        quantity,
        price: Some(price),
        accounts: vec![AccountId(account.into())],
        client_tag: Some("tdx-01J...".into()),
    }
}

pub fn exit(account: &str, quantity: i64) -> ExitOrder {
    ExitOrder {
        account: AccountId(account.into()),
        instrument_token: InstrumentId(INSTRUMENT.into()),
        product: Product::Mis,
        quantity,
    }
}

pub fn refused(error: CirrusError) -> (u16, String) {
    match error {
        CirrusError::Refused { status, code, .. } => (status, code),
        other => panic!("expected a refusal, got {other:?}"),
    }
}
