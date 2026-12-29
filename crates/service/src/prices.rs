//! The last price of a contract, as it is saved. After a start it says from which
//! price the loss of the day counts when no close of the day before comes.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use tradinx_core::InstrumentId;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptPrice {
    pub instrument: InstrumentId,
    /// The day of the price, in India.
    pub day: NaiveDate,
    pub price: Decimal,
    /// The last day on which it was still the current one, also without a trade. It
    /// is missing in what an older version has saved.
    #[serde(default)]
    pub seen_on: Option<NaiveDate>,
    /// The last one of a day before that, when it is known.
    pub earlier: Option<Decimal>,
    #[serde(default)]
    pub earlier_seen_on: Option<NaiveDate>,
}
