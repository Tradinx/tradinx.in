use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use tradinx_core::{OrderState, Product, Side};

/// An account as `GET /v1/accounts` lists it. The texts are the wire values.
#[derive(Clone, Debug)]
pub struct FakeAccount {
    pub id: String,
    pub broker: String,
    pub supported: bool,
    pub status: &'static str,
    pub updates: Option<&'static str>,
    /// The user's own factor, for requests that ask for it.
    pub multiplier: Decimal,
}

impl FakeAccount {
    /// A paper account that can trade and lead.
    pub fn ready(id: &str) -> Self {
        FakeAccount {
            id: id.into(),
            broker: "paper".into(),
            supported: true,
            status: "ready",
            updates: Some("stream"),
            multiplier: Decimal::ONE,
        }
    }

    pub(crate) fn can_trade(&self) -> bool {
        self.supported && self.status == "ready"
    }
}

#[derive(Clone, Debug)]
pub struct FakeInstrument {
    pub id: String,
    pub lot_size: i64,
    pub tick_size: Decimal,
    /// Larger orders are split into slices of at most this many units.
    pub freeze_qty: Option<i64>,
    /// The price a market order fills at.
    pub last_price: Decimal,
    pub exchange: String,
    /// Of its price, on the position rows.
    pub multiplier: Option<Decimal>,
}

impl FakeInstrument {
    /// Tick size 0.05 and no freeze quantity.
    pub fn new(id: &str, lot_size: i64, last_price: Decimal) -> Self {
        FakeInstrument {
            id: id.into(),
            lot_size,
            tick_size: Decimal::new(5, 2),
            freeze_qty: None,
            last_price,
            exchange: "TEST".into(),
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
    /// The app that placed it.
    pub app: Option<String>,
    pub split_from: Option<Split>,
    /// The broker does not say at what price it filled.
    pub hides_price: bool,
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
