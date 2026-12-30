use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use tradinx_core::{OrderState, Product, Side};

/// An account as `GET /v1/accounts` lists it. The texts are the wire values.
#[derive(Clone, Debug)]
pub struct FakeAccount {
    pub id: String,
    /// Left out of the answer when it is None.
    pub broker: Option<String>,
    /// The broker as people write it.
    pub broker_name: Option<String>,
    /// The account is listed a second time, with this broker.
    pub second_broker: Option<String>,
    pub supported: bool,
    pub status: &'static str,
    pub updates: Option<&'static str>,
    /// The user's own factor, for requests that ask for it.
    pub multiplier: Decimal,
    /// The kind of its data that is only from an earlier day, for example
    /// `positions`. Orders never are.
    pub stale_kind: Option<&'static str>,
}

impl FakeAccount {
    /// An account with real money that can trade and lead.
    pub fn ready(id: &str) -> Self {
        FakeAccount {
            id: id.into(),
            broker: Some("some-broker".into()),
            broker_name: None,
            second_broker: None,
            supported: true,
            status: "ready",
            updates: Some("stream"),
            multiplier: Decimal::ONE,
            stale_kind: None,
        }
    }

    pub(crate) fn can_trade(&self) -> bool {
        self.supported && self.status == "ready"
    }
}

#[derive(Clone, Debug)]
pub struct FakeInstrument {
    pub id: String,
    /// What Cirrus calls it when it is asked for by its ID. None for the ID.
    pub symbol: Option<String>,
    pub lot_size: i64,
    pub tick_size: Decimal,
    /// Larger orders are split into slices of at most this many units.
    pub freeze_qty: Option<i64>,
    /// The price a market order fills at.
    pub last_price: Decimal,
    pub prev_close: Decimal,
    /// When the exchange gave these two. None when the feed did not say. The
    /// fake fills it in when the instrument is added.
    pub ltp_at: Option<DateTime<Utc>>,
    pub exchange: String,
    /// The type, for example `FUTIDX`. The field `instrument` of the API.
    pub kind: Option<String>,
    pub underlying_symbol: Option<String>,
    /// `YYYY-MM-DD`
    pub expiry: Option<String>,
    /// `CE` or `PE`, for an option.
    pub option_type: Option<String>,
    /// Of its price, on the position rows.
    pub multiplier: Option<Decimal>,
}

impl FakeInstrument {
    /// Tick size 0.05 and no freeze quantity.
    pub fn new(id: &str, lot_size: i64, last_price: Decimal) -> Self {
        FakeInstrument {
            id: id.into(),
            symbol: None,
            lot_size,
            tick_size: Decimal::new(5, 2),
            freeze_qty: None,
            last_price,
            prev_close: last_price,
            ltp_at: None,
            exchange: "TEST".into(),
            kind: None,
            underlying_symbol: None,
            expiry: None,
            option_type: None,
            multiplier: None,
        }
    }

    /// Stops a test that adds what cannot be. Prices are divided by the tick
    /// size.
    pub(crate) fn check(&self) {
        let FakeInstrument { id, tick_size, .. } = self;
        assert!(
            *tick_size > Decimal::ZERO,
            "the tick size of {id} must be above 0"
        );
    }
}

/// One order in the broker's book.
#[derive(Clone, Debug, PartialEq)]
pub struct FakeOrder {
    /// None while the broker has not acknowledged the order.
    pub order_id: Option<String>,
    pub order_tag: String,
    pub client_tag: Option<String>,
    pub account: String,
    pub instrument: String,
    pub side: Side,
    pub product: Product,
    pub order_type: &'static str,
    pub quantity: i64,
    pub price: Decimal,
    pub filled: i64,
    pub state: OrderState,
    pub created_at: DateTime<Utc>,
    /// The time of the last change at the broker. No two changes have the same.
    pub updated_at: DateTime<Utc>,
    /// The app that placed it.
    pub app: Option<String>,
    pub split_from: Option<Split>,
    /// The broker does not say at what price it filled.
    pub hides_price: bool,
    /// The broker has it, and Cirrus does not list it yet. It does once it has
    /// read the order book anew.
    pub is_unseen: bool,
}

/// An order as it was placed, before the broker made parts of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Split {
    pub order_id: Option<String>,
    pub order_tag: String,
    pub quantity: i64,
}

impl FakeOrder {
    /// Units that may still fill.
    pub(crate) fn open_units(&self) -> i64 {
        if self.state.is_final() {
            0
        } else {
            self.quantity - self.filled
        }
    }
}

/// How an unsettled order turns out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settlement {
    Filled,
    Resting,
    Rejected,
    NeverPlaced,
}

/// A request as it arrived. Tests use made-up tokens only.
#[derive(Clone, Debug)]
pub struct Recorded {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub authorization: Option<String>,
    pub idempotency_key: Option<String>,
    pub body: String,
}
