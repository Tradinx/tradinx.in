//! All the state of the fake, in one place.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use chrono::Utc;
use rust_decimal::Decimal;
use tradinx_core::{OrderState, Product, Side};

use crate::model::{FakeAccount, FakeInstrument, FakeOrder, Recorded};
use crate::reply::{failure, Reply};
use crate::script::Behaviour;

pub struct Key {
    pub fingerprint: String,
    /// None while the first request runs.
    pub answer: Option<Reply>,
}

#[derive(Default)]
pub struct World {
    tokens: BTreeSet<String>,
    /// Account ID to the token of its user and the account.
    pub accounts: BTreeMap<String, (String, FakeAccount)>,
    pub instruments: BTreeMap<String, FakeInstrument>,
    pub orders: Vec<FakeOrder>,
    positions: BTreeMap<(String, String, Product), i64>,
    pub keys: HashMap<(String, String), Key>,
    pub script: VecDeque<Behaviour>,
    pub requests: Vec<Recorded>,
    pub placed: u64,
    sequence: u64,
}

/// What an order in the broker's book is made from.
pub struct NewOrder<'a> {
    pub account: &'a str,
    pub instrument: &'a str,
    pub product: Product,
    pub side: Side,
    pub order_type: &'static str,
    pub quantity: i64,
    pub price: Decimal,
    pub client_tag: Option<&'a str>,
}

impl World {
    pub fn add_user(&mut self, token: &str) {
        self.tokens.insert(token.into());
    }

    pub fn add_account(&mut self, token: &str, account: FakeAccount) {
        self.accounts
            .insert(account.id.clone(), (token.into(), account));
    }

    pub fn add_instrument(&mut self, instrument: FakeInstrument) {
        self.instruments.insert(instrument.id.clone(), instrument);
    }

    pub fn knows(&self, token: &str) -> bool {
        self.tokens.contains(token)
    }

    pub fn script(&mut self, behaviour: Behaviour) {
        match behaviour {
            Behaviour::RevokeAccess => self.tokens.clear(),
            other => self.script.push_back(other),
        }
    }

    pub fn forget_keys(&mut self) {
        self.keys.clear();
    }

    /// The account, if it is this user's.
    pub fn owned(&self, token: &str, account: &str) -> Result<&FakeAccount, Reply> {
        match self.accounts.get(account) {
            Some((owner, found)) if owner == token => Ok(found),
            _ => Err(failure(
                "account_not_found",
                "no linked account with this id",
                Some("account"),
            )),
        }
    }

    pub fn position(&self, account: &str, instrument: &str, product: Product) -> i64 {
        let key = (account.to_string(), instrument.to_string(), product);
        self.positions.get(&key).copied().unwrap_or(0)
    }

    /// Fills up to `units` of an order and moves the position with it.
    pub fn fill(&mut self, index: usize, units: i64) {
        let Some(order) = self.orders.get_mut(index) else {
            return;
        };
        let units = units.clamp(0, order.open_units());
        order.filled += units;
        order.state = match order.filled {
            0 => OrderState::Open,
            filled if filled < order.quantity => OrderState::PartiallyFilled,
            _ => OrderState::Filled,
        };
        let key = (
            order.account.clone(),
            order.instrument.clone(),
            order.product,
        );
        *self.positions.entry(key).or_insert(0) += order.side.sign() * units;
    }

    /// Puts an open order in the book and returns its place there.
    pub fn open_order(&mut self, new: NewOrder<'_>) -> usize {
        self.sequence += 1;
        let number = self.sequence;
        self.orders.push(FakeOrder {
            order_id: format!("B{number}"),
            // The shape of a ULID: 26 characters.
            order_tag: format!("{number:026}"),
            client_tag: new.client_tag.map(String::from),
            account: new.account.into(),
            instrument: new.instrument.into(),
            side: new.side,
            product: new.product,
            order_type: new.order_type,
            quantity: new.quantity,
            price: new.price,
            filled: 0,
            state: OrderState::Open,
            created_at: Utc::now(),
        });
        self.orders.len() - 1
    }

    pub fn lead_fill(
        &mut self,
        account: &str,
        instrument: &str,
        product: Product,
        side: Side,
        quantity: i64,
        price: Decimal,
    ) -> String {
        let index = self.open_order(NewOrder {
            account,
            instrument,
            product,
            side,
            order_type: "LIMIT",
            quantity,
            price,
            client_tag: None,
        });
        self.fill(index, quantity);
        self.orders[index].order_id.clone()
    }
}
