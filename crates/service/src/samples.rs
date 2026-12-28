//! What unit tests of several parts share.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use tradinx_core::{AccountId, Held, InstrumentId, PositionKey, Product};

pub fn key(instrument: &str) -> PositionKey {
    PositionKey {
        instrument: InstrumentId(instrument.into()),
        product: Product::Mis,
    }
}

/// Units that cost 100 each on 2027-01-15, a Friday.
pub fn held(account: &str, instrument: &str, units: i64) -> Held {
    Held {
        account: AccountId(account.into()),
        key: key(instrument),
        units,
        lot_size: 1,
        average_price: Decimal::ONE_HUNDRED,
        multiplier: Decimal::ONE,
        day_base_price: Decimal::ONE_HUNDRED,
        realised_today: Decimal::ZERO,
        day: NaiveDate::from_ymd_opt(2027, 1, 15).expect("a day"),
        carried: None,
        shares: Vec::new(),
        missed: Vec::new(),
        lot_due: 0,
        fills: 1,
    }
}
