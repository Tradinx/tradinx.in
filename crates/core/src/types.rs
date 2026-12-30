use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AccountId(pub String);

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct InstrumentId(pub String);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Side {
    Buy,
    Sell,
}

impl Side {
    /// The direction a fill moves a position: 1 for buy, -1 for sell.
    pub fn sign(self) -> i64 {
        match self {
            Side::Buy => 1,
            Side::Sell => -1,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Product {
    Mis,
    Carryforward,
    Delivery,
    Mtf,
}

impl Product {
    /// False for the products that are never copied.
    pub fn is_supported(self) -> bool {
        self != Product::Mtf
    }

    /// True for shares that an account owns. They leave its positions overnight without
    /// an order and go on as holdings. They are never short: whoever sells more than was
    /// bought here sells shares from before.
    pub fn is_owned(self) -> bool {
        matches!(self, Product::Delivery | Product::Mtf)
    }

    /// What a follower chooses to get this product. For a stock, carrying it forward is
    /// a delivery.
    pub fn choice(self) -> Product {
        match self {
            Product::Delivery => Product::Carryforward,
            product => product,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Segment {
    IntradayStocks,
    Futures,
    Options,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PositionKey {
    pub instrument: InstrumentId,
    pub product: Product,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum OrderState {
    Submitted,
    Open,
    TriggerPending,
    PartiallyFilled,
    Filled,
    Cancelled,
    Rejected,
    Expired,
    Unknown,
}

impl OrderState {
    /// True when the order can no longer change.
    pub fn is_final(self) -> bool {
        matches!(
            self,
            OrderState::Filled | OrderState::Cancelled | OrderState::Rejected | OrderState::Expired
        )
    }
}
