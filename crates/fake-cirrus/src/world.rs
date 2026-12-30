//! All the state of the fake, in one place.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use rust_decimal::Decimal;
use tradinx_core::{OrderState, Product, Side};

use crate::calendar::Calendar;
use crate::control::broker_id;
use crate::model::{FakeAccount, FakeInstrument, FakeOrder, Recorded, Split};
use crate::oauth::{OAuth, Tokens};
use crate::positions::Position;
use crate::reply::{failure, Reply};
use crate::script::Behaviour;
use crate::stream::Streams;

/// How long an answer is remembered under its key.
const KEY_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
/// So many refused calls of one address in a minute, and Cirrus takes none any more.
const MOST_REFUSED: usize = 30;

pub struct Key {
    pub fingerprint: String,
    /// None while the first request runs.
    pub answer: Option<Reply>,
    /// The time that had passed when the key was first used.
    pub used_at: Duration,
}

/// By account, instrument and product.
pub type Positions = BTreeMap<(String, String, Product), Position>;

/// What the broker says as the time of a change of an order.
#[derive(Clone, Copy, Debug, Default)]
pub enum BrokerClock {
    #[default]
    Right,
    Ahead(TimeDelta),
    /// It says none.
    Silent,
}

#[derive(Default)]
pub struct World {
    tokens: Tokens,
    pub oauth: OAuth,
    /// Account ID to its user and the account.
    pub accounts: BTreeMap<String, (String, FakeAccount)>,
    pub instruments: BTreeMap<String, FakeInstrument>,
    pub calendar: Calendar,
    pub orders: Vec<FakeOrder>,
    pub positions: Positions,
    /// Shares from before today, by account and instrument.
    pub holdings: BTreeMap<(String, String), i64>,
    /// The positions of accounts that Cirrus only reads when it is asked to, as
    /// it has read them, with the time of that read.
    pub read_positions: BTreeMap<String, (DateTime<Utc>, Positions)>,
    /// When Cirrus last read the order book of an account from the broker.
    pub read_orders: BTreeMap<String, DateTime<Utc>>,
    /// The accounts whose order book Cirrus does not read anew.
    pub unread_books: BTreeSet<String>,
    /// True while the broker's own order book leaves out the unseen orders.
    pub is_book_short: bool,
    pub keys: HashMap<(String, String), Key>,
    pub script: VecDeque<Behaviour>,
    pub requests: Vec<Recorded>,
    pub placed: u64,
    /// Order tag to the lookups that will still miss it.
    pub hidden: HashMap<String, u32>,
    pub broker_clock: BrokerClock,
    /// The time the test has let pass.
    pub now: Duration,
    /// The time of day, when the test has its own.
    pub clock: Option<Box<dyn Fn() -> DateTime<Utc> + Send>>,
    pub streams: Streams,
    /// How many calls were refused because of their login.
    pub refused_calls: usize,
    /// True when Cirrus stops after too many of them. For a test the minute never
    /// ends.
    pub counts_refused_calls: bool,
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
        self.end_refused_streams();
    }

    pub fn revoke(&mut self, token: &str) {
        self.tokens.remove(token);
        self.end_refused_streams();
    }

    pub fn add_account(&mut self, user: &str, account: FakeAccount) {
        self.accounts
            .insert(account.id.clone(), (user.into(), account));
    }

    pub fn add_instrument(&mut self, instrument: FakeInstrument) {
        let instrument = FakeInstrument {
            ltp_at: instrument.ltp_at.or(Some(self.time_of_day())),
            ..instrument
        };
        self.instruments.insert(instrument.id.clone(), instrument);
    }

    pub fn is_stopped(&self) -> bool {
        self.counts_refused_calls && self.refused_calls >= MOST_REFUSED
    }

    pub fn user_of(&self, token: &str) -> Option<&String> {
        self.tokens.user_of(token, self.now)
    }

    pub fn script(&mut self, behaviour: Behaviour) {
        match behaviour {
            Behaviour::RevokeAccess => {
                self.tokens.clear();
                self.disconnect_all();
                self.end_refused_streams();
            }
            Behaviour::DropStream => self.streams.drop_all(),
            Behaviour::SkipSeq => self.streams.skip_all(),
            other => self.script.push_back(other),
        }
    }

    pub fn pass_time(&mut self, time: Duration) {
        self.now += time;
        self.end_refused_streams();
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

    /// Fills up to `units` of an order and moves the position with it.
    pub fn fill(&mut self, index: usize, units: i64) {
        let units = units.clamp(0, self.orders[index].open_units());
        self.alter(index, |order| {
            order.filled += units;
            order.state = working_state(order.filled, order.quantity);
        });
        let order = self.orders[index].clone();
        self.move_position(&order, units);
    }

    /// Changes an order at the broker, which writes down when.
    pub fn alter(&mut self, index: usize, change: impl FnOnce(&mut FakeOrder)) {
        let now = self.time_of_day();
        let order = &mut self.orders[index];
        change(order);
        // Later than before, also when the clock of the test stands still.
        order.updated_at = now.max(order.updated_at + TimeDelta::milliseconds(1));
    }

    /// Puts an open order in the book and returns its place there.
    pub fn open_order(&mut self, new: NewOrder<'_>) -> usize {
        self.sequence += 1;
        let tag = order_tag(self.sequence);
        let now = self.time_of_day();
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
            created_at: now,
            updated_at: now,
            app: None,
            split_from: None,
            hides_price: false,
            is_unseen: false,
        });
        self.orders.len() - 1
    }

    pub fn time_of_day(&self) -> DateTime<Utc> {
        self.clock.as_ref().map_or_else(Utc::now, |clock| clock())
    }

    /// An instrument whose price is of now. The time stays away when the feed has never
    /// said it.
    pub fn price_now(&mut self, instrument: &str) -> &mut FakeInstrument {
        let now = self.time_of_day();
        let found = self.instruments.get_mut(instrument);
        let found = found.expect("a known instrument");
        found.ltp_at = found.ltp_at.map(|_| now);
        found
    }

    /// The broker makes two orders out of this one. The first keeps the tag,
    /// and the ID of the placed order is gone. What has filled is in the first,
    /// as far as it fits. Returns the tag of the second.
    pub fn split(&mut self, index: usize, first: i64) -> String {
        self.sequence += 1;
        let tag = order_tag(self.sequence);
        let placed = self.orders[index].clone();
        assert!((1..placed.quantity).contains(&first), "not a part of it");
        assert!(!placed.state.is_final(), "the order is finished");
        let part = |tag: &str, id: String, quantity, filled| FakeOrder {
            order_tag: tag.into(),
            order_id: Some(id),
            quantity,
            filled,
            state: working_state(filled, quantity),
            split_from: Some(Split {
                order_id: placed.order_id.clone(),
                order_tag: placed.order_tag.clone(),
                quantity: placed.quantity,
            }),
            ..placed.clone()
        };
        let first_id = format!("{}-1", broker_id(&placed.order_tag));
        let filled = placed.filled.min(first);
        let whole = part(&placed.order_tag, first_id, first, filled);
        let (units, filled) = (placed.quantity - first, placed.filled - filled);
        self.orders.push(part(&tag, broker_id(&tag), units, filled));
        self.alter(index, |order| *order = whole);
        self.alter(self.orders.len() - 1, |_| {});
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

fn working_state(filled: i64, quantity: i64) -> OrderState {
    match filled {
        0 => OrderState::Open,
        filled if filled < quantity => OrderState::PartiallyFilled,
        _ => OrderState::Filled,
    }
}

/// The shape of a ULID: 26 characters.
fn order_tag(sequence: u64) -> String {
    format!("{sequence:026}")
}
