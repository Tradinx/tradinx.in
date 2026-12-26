//! All the state of the fake, in one place.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use tradinx_core::{OrderState, Product, Side};

use crate::control::broker_id;
use crate::model::{FakeAccount, FakeInstrument, FakeOrder, Recorded, Split};
use crate::oauth::{OAuth, Tokens};
use crate::reply::{failure, Reply};
use crate::script::Behaviour;
use crate::stream::{Streams, CLOSE_NO_ACCESS};

/// How long an answer is remembered under its key.
const KEY_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

pub struct Key {
    pub fingerprint: String,
    /// None while the first request runs.
    pub answer: Option<Reply>,
    /// The time that had passed when the key was first used.
    pub used_at: Duration,
}

#[derive(Default)]
pub struct World {
    tokens: Tokens,
    pub oauth: OAuth,
    /// Account ID to its user and the account.
    pub accounts: BTreeMap<String, (String, FakeAccount)>,
    pub instruments: BTreeMap<String, FakeInstrument>,
    pub orders: Vec<FakeOrder>,
    pub positions: BTreeMap<(String, String, Product), i64>,
    pub keys: HashMap<(String, String), Key>,
    pub script: VecDeque<Behaviour>,
    pub requests: Vec<Recorded>,
    pub placed: u64,
    /// Order tag to the lookups that will still miss it.
    pub hidden: HashMap<String, u32>,
    /// The time the test has let pass.
    pub now: Duration,
    /// The time of day, when the test has its own.
    pub clock: Option<Box<dyn Fn() -> DateTime<Utc> + Send>>,
    pub streams: Streams,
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
    pub fn add_token(&mut self, user: &str, token: &str) {
        self.tokens.add(user, token, None);
    }

    /// A token that a login gave, which ends by itself.
    pub fn add_issued_token(&mut self, user: &str, token: &str, ends_at: Duration) {
        self.tokens.add(user, token, Some(ends_at));
    }

    pub fn drop_issued_tokens(&mut self, user: &str) {
        self.tokens.drop_issued(user);
    }

    pub fn revoke(&mut self, token: &str) {
        self.tokens.remove(token);
    }

    pub fn add_account(&mut self, user: &str, account: FakeAccount) {
        self.accounts
            .insert(account.id.clone(), (user.into(), account));
    }

    pub fn add_instrument(&mut self, instrument: FakeInstrument) {
        self.instruments.insert(instrument.id.clone(), instrument);
    }

    pub fn user_of(&self, token: &str) -> Option<&String> {
        self.tokens.user_of(token, self.now)
    }

    pub fn script(&mut self, behaviour: Behaviour) {
        match behaviour {
            Behaviour::RevokeAccess => {
                self.tokens.clear();
                self.disconnect_all();
                self.streams.close_all(CLOSE_NO_ACCESS);
            }
            Behaviour::DropStream => self.streams.drop_all(),
            Behaviour::SkipSeq => self.streams.skip_all(),
            other => self.script.push_back(other),
        }
    }

    pub fn pass_time(&mut self, time: Duration) {
        self.now += time;
        let now = self.now;
        self.keys
            .retain(|_, key| key.answer.is_none() || now - key.used_at < KEY_LIFETIME);
    }

    pub fn forget_keys(&mut self) {
        self.keys.clear();
    }

    /// The account, if it is this user's.
    pub fn owned(&self, user: &str, account: &str) -> Result<&FakeAccount, Reply> {
        match self.accounts.get(account) {
            Some((owner, found)) if owner == user => Ok(found),
            _ => Err(failure(
                "account_not_found",
                "no linked account with this id",
                Some("account"),
            )),
        }
    }

    pub fn accounts_of<'a>(&'a self, user: &'a str) -> impl Iterator<Item = &'a FakeAccount> {
        let all = self.accounts.values();
        all.filter(move |(owner, _)| owner == user)
            .map(|(_, account)| account)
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
        let tag = order_tag(self.sequence);
        self.orders.push(FakeOrder {
            order_id: Some(broker_id(&tag)),
            order_tag: tag,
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
            created_at: self.time_of_day(),
            app: None,
            split_from: None,
            hides_price: false,
        });
        self.orders.len() - 1
    }

    fn time_of_day(&self) -> DateTime<Utc> {
        self.clock.as_ref().map_or_else(Utc::now, |clock| clock())
    }

    /// The broker makes two orders out of this one. The first keeps the tag,
    /// and the ID of the placed order is gone. Returns the tag of the second.
    pub fn split(&mut self, index: usize, first: i64) -> String {
        self.sequence += 1;
        let tag = order_tag(self.sequence);
        let placed = self.orders[index].clone();
        assert!((1..placed.quantity).contains(&first), "not a part of it");
        assert_eq!(placed.filled, 0, "it has filled already");
        let part = |tag: &str, id: String, quantity| FakeOrder {
            order_tag: tag.into(),
            order_id: Some(id),
            quantity,
            split_from: Some(Split {
                order_id: placed.order_id.clone(),
                order_tag: placed.order_tag.clone(),
                quantity: placed.quantity,
            }),
            ..placed.clone()
        };
        let first_id = format!("{}-1", broker_id(&placed.order_tag));
        self.orders[index] = part(&placed.order_tag, first_id, first);
        let second = part(&tag, broker_id(&tag), placed.quantity - first);
        self.orders.push(second);
        tag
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
        broker_id(&self.orders[index].order_tag)
    }
}

/// The shape of a ULID: 26 characters.
fn order_tag(sequence: u64) -> String {
    format!("{sequence:026}")
}
