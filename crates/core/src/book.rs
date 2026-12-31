//! What is remembered about one setup between order updates.

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::cover::MissedCover;
use crate::doubt::InDoubt;
use crate::exit::Share;
use crate::layers::{at_start, Layer};
use crate::prune::day_of;
use crate::still_held::StillHeld;
use crate::types::{AccountId, InstrumentId, OrderState, PositionKey, Segment, Side};

/// An order of the lead as its broker reports it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LeadOrder {
    /// Must be unique for all time, because layers and shares outlive the day.
    /// Brokers use their numbers again, so the service puts the India day of the
    /// order in front of the broker's number.
    pub order_id: Option<String>,
    pub key: PositionKey,
    pub side: Side,
    pub state: OrderState,
    /// Total filled so far, not only the latest part.
    pub filled_units: i64,
    /// Average over all filled units.
    pub average_price: Option<Decimal>,
    pub broker_updated_at: Option<DateTime<Utc>>,
    pub lot_size: i64,
    pub segment: Option<Segment>,
    pub client_tag: Option<String>,
    pub partner_client_id: Option<String>,
}

impl LeadOrder {
    /// The average price, if the broker gave a real one. 0 means not known.
    pub(crate) fn known_average(&self) -> Option<Decimal> {
        self.average_price.filter(|price| *price > Decimal::ZERO)
    }
}

/// How far one lead order has been counted.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LeadProgress {
    pub filled_units: i64,
    /// Money value of the first `priced_units` filled units.
    pub value: Decimal,
    pub priced_units: i64,
    /// The lead's position when this order started filling.
    pub net_at_start: i64,
    pub opened_units: i64,
    pub closed_units: i64,
    pub is_done: bool,
    /// Of a piece, the order that it counts as. Everything but its fills belongs to
    /// that one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts_as: Option<String>,
}

impl LeadProgress {
    pub(crate) fn unfilled(net_at_start: i64) -> Self {
        LeadProgress {
            filled_units: 0,
            value: Decimal::ZERO,
            priced_units: 0,
            net_at_start,
            opened_units: 0,
            closed_units: 0,
            is_done: false,
            counts_as: None,
        }
    }

    /// Prices the filled units that have no price yet, from the average over
    /// all of them. None when there is nothing to price, no average, or the
    /// result is not above 0.
    pub(crate) fn priced(&self, average: Option<Decimal>) -> Option<(Decimal, LeadProgress)> {
        let unpriced = self.filled_units - self.priced_units;
        if unpriced <= 0 {
            return None;
        }
        let value = Decimal::from(self.filled_units) * average?;
        let price = (value - self.value) / Decimal::from(unpriced);
        let priced = LeadProgress {
            value,
            priced_units: self.filled_units,
            ..self.clone()
        };
        (price > Decimal::ZERO).then_some((price, priced))
    }

    /// Joins two rows of one order. The more filled one wins, then the priced one.
    /// What was counted here as opened and closed stays.
    pub(crate) fn merged(&self, other: LeadProgress) -> LeadProgress {
        let is_done = self.is_done || other.is_done;
        let is_other_ahead =
            (other.filled_units, other.priced_units) > (self.filled_units, self.priced_units);
        let kept = if is_other_ahead { other } else { self.clone() };
        LeadProgress {
            opened_units: self.opened_units,
            closed_units: self.closed_units,
            is_done,
            counts_as: self.counts_as.clone(),
            ..kept
        }
    }

    /// An order as it stood before copying started.
    pub(crate) fn before_start(order: &LeadOrder, net: i64) -> Self {
        let filled_units = order.filled_units.max(0);
        let (value, priced_units) = match order.known_average() {
            Some(average) => (Decimal::from(filled_units) * average, filled_units),
            None => (Decimal::ZERO, 0),
        };
        LeadProgress {
            filled_units,
            value,
            priced_units,
            is_done: order.state.is_final(),
            ..LeadProgress::unfilled(net)
        }
    }
}

/// A position a follower holds from copying.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub account: AccountId,
    pub key: PositionKey,
    /// Above 0 for long, below 0 for short.
    pub units: i64,
    pub lot_size: i64,
    pub average_price: Decimal,
    /// Price-unit factor of the contract: value = units x price x multiplier.
    pub multiplier: Decimal,
    /// The price today's open profit or loss counts from: the average for units
    /// opened today, the previous close for carried ones.
    pub day_base_price: Decimal,
    /// Money booked on `day`, multiplier included.
    pub realised_today: Decimal,
    pub day: NaiveDate,
    /// None when nothing was held when `day` began.
    #[serde(default)]
    pub carried: Option<Carried>,
    /// Per lead order ID, the exact units the row should still hold for it,
    /// without a sign. `units` can differ, because only whole lots are sent and
    /// an exit can be refused.
    pub shares: Vec<(String, Decimal)>,
    /// The part of the shares that the lead has closed while the follower did
    /// not copy. No exit takes it before the lead has left the side, so the user
    /// must know of it.
    #[serde(default)]
    pub missed: Vec<(String, Decimal)>,
    /// Units that go in any case and are not sold, without a sign: the one lots
    /// that were due at the end of a lead order, and what was in doubt then.
    /// Also when an exit on its way sells them. The shares are for the units
    /// without them.
    #[serde(default)]
    pub lot_due: i64,
    /// How often a fill was counted. What was seen in the account says nothing
    /// about a fill that was counted after it.
    #[serde(default)]
    pub fills: u64,
}

/// The units of a row that were held when its day began.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Carried {
    /// With their sign, also those that were closed since. Without those that
    /// the account lost and nobody knows at what price.
    pub units: Decimal,
    /// How many of them are still in `Held::day_base_price`, without a sign.
    pub left: Decimal,
    /// The price they count from.
    pub base: Decimal,
    /// False while that is only the last price that was known.
    pub is_close: bool,
    /// True while not even that is known. Then `base` is an older one, and nobody
    /// can say what the row has lost today.
    #[serde(default)]
    pub is_unknown: bool,
}

/// What has been planned for one follower for one lead order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Planned {
    pub account: AccountId,
    pub order_id: String,
    /// Lots sent and lots skipped, so skipped ones are never caught up.
    pub entry_lots: u32,
    pub exit_units: i64,
    /// True once the order has taken from a share of this follower.
    pub has_closed: bool,
}

/// When a contract ends.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Expiry {
    pub instrument: InstrumentId,
    pub last_day: NaiveDate,
    /// What was held of it is taken out of the book already. What comes after
    /// that is of a new contract with the same number.
    pub is_over: bool,
}

/// An entry that is not finished yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    pub copy_id: String,
    pub lead_order_id: String,
    pub account: AccountId,
    pub key: PositionKey,
    pub side: Side,
    /// Units that have not filled.
    pub units: i64,
    pub lot_size: i64,
    /// Of an option that is bought, the day in India on which the entry was given.
    /// See `MissedCover`.
    #[serde(default)]
    pub cover_day: Option<NaiveDate>,
}

/// An exit that is not finished yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exiting {
    pub copy_id: String,
    pub account: AccountId,
    pub key: PositionKey,
    /// Sell when it closes a long position, buy for a short one.
    pub side: Side,
    /// True when it exits everything.
    pub is_flat: bool,
    /// What it takes from the shares when it is worked out. None after that.
    #[serde(default)]
    pub to_take: Option<Share>,
    /// Units that have not filled. 0 until it is worked out.
    #[serde(default)]
    pub units: i64,
    /// Those of `units` that are of `Held::lot_due`.
    #[serde(default)]
    pub lot: i64,
    /// True when the user asked for it. It is for units of `Book::by_hand` only.
    #[serde(default)]
    pub is_by_hand: bool,
}

/// The saved state of one setup. Lists, not maps, so any database can store it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Book {
    pub setup_id: String,
    /// Owned by the database layer. The rules never change it.
    pub version: u64,
    pub lead_net: Vec<(PositionKey, i64)>,
    /// Which lead orders opened `lead_net`, oldest first. The units of a key
    /// always add up to its net without the sign.
    pub lead_layers: Vec<Layer>,
    pub lead_orders: Vec<(String, LeadProgress)>,
    pub held: Vec<Held>,
    /// Copied units that no rule exits, because the lead lost its own without an
    /// order: they go only when the user says so. They are not in `held` and
    /// have no shares.
    #[serde(default)]
    pub by_hand: Vec<Held>,
    pub planned: Vec<Planned>,
    pub waiting: Vec<Waiting>,
    pub exiting: Vec<Exiting>,
    /// Of exits that have ended without a known result.
    #[serde(default)]
    pub in_doubt: Vec<InDoubt>,
    /// The entries of which the lead still holds something.
    #[serde(default)]
    pub still_held: Vec<StillHeld>,
    /// The last days of contracts, as far as they are known.
    #[serde(default)]
    pub expiries: Vec<Expiry>,
    /// The previous closes that were seen last, of contracts that are held.
    #[serde(default)]
    pub closes: Vec<SeenClose>,
    /// The last day on which the lead is known to have traded a contract, or on which
    /// the user has said that it holds it. Nobody trades one after its last day, so
    /// this tells whether the number belongs to a new contract by now.
    #[serde(default)]
    pub traded: Vec<(InstrumentId, NaiveDate)>,
    #[serde(default)]
    pub missed_cover: Vec<MissedCover>,
}

/// The previous close of a contract.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenClose {
    pub instrument: InstrumentId,
    /// Of the first price that it came with.
    pub day: NaiveDate,
    pub close: Decimal,
    /// The last one of the days before.
    pub before: Option<Decimal>,
}

impl Book {
    /// The book at the moment copying starts. Nothing in it is copied.
    pub fn begin(setup_id: &str, orders: &[LeadOrder], positions: &[(PositionKey, i64)]) -> Book {
        let lead_net = summed(positions).into_iter();
        let lead_net = lead_net.map(|(key, net)| {
            let net = at_least_none(&key, net);
            (key, net)
        });
        let lead_net: Vec<_> = lead_net.collect();
        let empty = Book {
            setup_id: setup_id.to_string(),
            version: 0,
            lead_layers: at_start(&lead_net),
            lead_net,
            lead_orders: Vec::new(),
            held: Vec::new(),
            by_hand: Vec::new(),
            planned: Vec::new(),
            waiting: Vec::new(),
            exiting: Vec::new(),
            in_doubt: Vec::new(),
            still_held: Vec::new(),
            expiries: Vec::new(),
            closes: Vec::new(),
            traded: Vec::new(),
            missed_cover: Vec::new(),
        };
        // An order without an ID cannot be saved. If it was already filled and
        // gets an ID later, it will look like a new fill.
        empty.with_seen(orders)
    }

    /// The units of these orders are in the lead's position already, and nobody
    /// copies them. What they fill from now on is new.
    pub(crate) fn with_seen<'a>(&self, orders: impl IntoIterator<Item = &'a LeadOrder>) -> Book {
        let orders = orders.into_iter();
        orders.fold(self.clone(), |book, order| match &order.order_id {
            Some(id) => {
                let row = LeadProgress::before_start(order, book.net(&order.key));
                let progress = match book.progress(id) {
                    Some(saved) => saved.merged(row),
                    None => row,
                };
                let book = book.with_order(id, progress).with_whole_seen(order);
                match order.filled_units > 0 {
                    true => book.with_trade(&order.key.instrument, id),
                    false => book,
                }
            }
            None => book,
        })
    }

    /// The order has filled. Not every ID says its day.
    pub(crate) fn with_trade(&self, instrument: &InstrumentId, order_id: &str) -> Book {
        match day_of(order_id) {
            Some(day) => self.with_day_traded(instrument, day),
            None => self.clone(),
        }
    }

    pub(crate) fn with_day_traded(&self, instrument: &InstrumentId, day: NaiveDate) -> Book {
        if self.traded_on(instrument) >= Some(day) {
            return self.clone();
        }
        let others = self.traded.iter().filter(|(id, _)| id != instrument);
        Book {
            traded: others.cloned().chain([(instrument.clone(), day)]).collect(),
            ..self.clone()
        }
    }

    pub(crate) fn traded_on(&self, instrument: &InstrumentId) -> Option<NaiveDate> {
        let mut traded = self.traded.iter();
        let found = traded.find(|(id, _)| id == instrument);
        found.map(|(_, day)| *day)
    }

    pub(crate) fn net(&self, key: &PositionKey) -> i64 {
        let found = self.lead_net.iter().find(|(saved, _)| saved == key);
        found.map_or(0, |(_, net)| at_least_none(key, *net))
    }

    pub(crate) fn progress(&self, order_id: &str) -> Option<&LeadProgress> {
        let found = self.lead_orders.iter().find(|(id, _)| id == order_id);
        found.map(|(_, progress)| progress)
    }

    pub(crate) fn with_net(&self, key: &PositionKey, net: i64) -> Book {
        Book {
            lead_net: with_entry(&self.lead_net, key.clone(), net),
            ..self.clone()
        }
    }

    pub(crate) fn with_order(&self, order_id: &str, progress: LeadProgress) -> Book {
        Book {
            lead_orders: with_entry(&self.lead_orders, order_id.to_string(), progress),
            ..self.clone()
        }
    }

    pub fn held_by(&self, account: &AccountId, key: &PositionKey) -> Option<&Held> {
        self.held
            .iter()
            .find(|row| row.account == *account && row.key == *key)
    }

    pub(crate) fn with_held(&self, row: Held) -> Book {
        Book {
            held: replaced(&self.held, row, |a, b| {
                a.account == b.account && a.key == b.key
            }),
            ..self.clone()
        }
    }

    /// The saved plan, or an empty one.
    pub(crate) fn planned_for(&self, account: &AccountId, order_id: &str) -> Planned {
        let found = self
            .planned
            .iter()
            .find(|row| row.account == *account && row.order_id == order_id);
        found.cloned().unwrap_or_else(|| Planned {
            account: account.clone(),
            order_id: order_id.to_string(),
            entry_lots: 0,
            exit_units: 0,
            has_closed: false,
        })
    }

    pub(crate) fn with_planned(&self, row: Planned) -> Book {
        Book {
            planned: replaced(&self.planned, row, |a, b| {
                a.account == b.account && a.order_id == b.order_id
            }),
            ..self.clone()
        }
    }
}

/// One net per key. Rows with the same key are added up.
/// Nobody is short in shares: a position below 0 says that others were sold.
fn at_least_none(key: &PositionKey, net: i64) -> i64 {
    match key.product.is_owned() {
        true => net.max(0),
        false => net,
    }
}

pub(crate) fn summed(positions: &[(PositionKey, i64)]) -> Vec<(PositionKey, i64)> {
    positions.iter().fold(Vec::new(), |nets, (key, units)| {
        let found = nets.iter().find(|(saved, _)| saved == key);
        let net = found.map_or(0, |(_, net)| *net) + units;
        with_entry(&nets, key.clone(), net)
    })
}

/// A copy of the list with `key` set to `value`, in place or at the end.
pub(crate) fn with_entry<K: Clone + PartialEq, V: Clone>(
    list: &[(K, V)],
    key: K,
    value: V,
) -> Vec<(K, V)> {
    replaced(list, (key, value), |a, b| a.0 == b.0)
}

/// A copy of the list with `item` in place of the same one, or at the end.
fn replaced<T: Clone>(list: &[T], item: T, is_same: fn(&T, &T) -> bool) -> Vec<T> {
    let mut items = list.to_vec();
    match items.iter_mut().find(|saved| is_same(saved, &item)) {
        Some(saved) => *saved = item,
        None => items.push(item),
    }
    items
}
