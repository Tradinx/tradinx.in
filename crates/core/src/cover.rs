//! Sold options without the bought ones that belong to them. The loss of a sold
//! option has no limit, and the lead has limited it with options that it bought.
//! When a follower did not get those, it does not get the sold ones either. A
//! trade that is skipped costs nothing that the follower holds.
//!
//! While a bought one is on its way nobody knows whether the follower gets it, so the
//! sold one waits for it.
//!
//! A lead that sells without cover is copied as it trades: no bought option was
//! missed then.
//!
//! What was missed today is remembered. Everything else that the lead holds is compared
//! with what the follower has: it may have bought it before the setup was turned on, or
//! before this follower came.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::book::{Book, Held, Waiting};
use crate::copy::Copy;
use crate::entry::entry_lots;
use crate::layers::Layer;
use crate::setup::Size;
use crate::types::{AccountId, InstrumentId, PositionKey, Side};

/// What an option is on, and until when.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionContract {
    pub underlying: String,
    pub expiry: NaiveDate,
    pub is_call: bool,
}

impl OptionContract {
    /// The call or the put of the same series.
    pub(crate) fn of_kind(&self, is_call: bool) -> OptionContract {
        OptionContract {
            is_call,
            ..self.clone()
        }
    }
}

/// The contracts that are known. None for one that is no option.
pub type Contracts = BTreeMap<InstrumentId, Option<OptionContract>>;

/// An option that the lead bought and that a follower did not get, or not all of
/// it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissedCover {
    pub account: AccountId,
    pub instrument: InstrumentId,
    /// The day in India on which the lead bought it. It counts on that day only.
    pub day: NaiveDate,
}

/// Whether a follower may get an option that the lead has sold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cover {
    /// Nothing was missed that belongs to it, or enough is held.
    Enough,
    Missing,
    /// It is missing if the contracts belong together, and nobody knows that yet.
    Unknown,
    /// A bought option that belongs to it, or may do so, is still on its way. Look
    /// again when that has ended.
    OnItsWay,
}

/// Whether this entry may be sent. Call it just before that, like
/// `is_within_maximum`: a bought option can have been refused since it was given.
/// Sold ones that were given later do not count. `size` is that of the follower.
pub fn cover_of(
    book: &Book,
    entry: &Copy,
    size: &Size,
    contracts: &Contracts,
    today: NaiveDate,
) -> Cover {
    let missed = missed_by(book, (&entry.follower, size), entry.lot_size, today);
    let mut coming = coming_to(book, &entry.follower, today).peekable();
    let is_none_coming = coming.peek().is_none();
    if entry.side == Side::Buy || missed.is_empty() && is_none_coming {
        return Cover::Enough;
    }
    let sold = match contracts.get(&entry.key.instrument) {
        None if is_none_coming => return Cover::Unknown,
        None => return Cover::OnItsWay,
        Some(None) => return Cover::Enough,
        Some(Some(sold)) => sold,
    };
    let without = |instrument: &InstrumentId| match contracts.get(instrument) {
        Some(Some(bought)) if is_same_series(bought, sold) => Cover::Missing,
        Some(_) => Cover::Enough,
        None => Cover::Unknown,
    };
    let is_coming = coming.any(|row| without(&row.key.instrument) != Cover::Enough);
    let belongs: Vec<Cover> = missed.into_iter().map(without).collect();
    let is_none_missed = belongs.iter().all(|one| *one == Cover::Enough);
    if is_none_missed && !is_coming || is_covered(book, entry, contracts, sold) {
        return Cover::Enough;
    }
    if is_coming {
        return Cover::OnItsWay;
    }
    match belongs.contains(&Cover::Missing) {
        true => Cover::Missing,
        false => Cover::Unknown,
    }
}

/// The contracts that must be known for `cover_of`. None at all as long as the
/// follower lacks nothing that the lead has bought and nothing is on its way.
pub fn contracts_to_cover(
    book: &Book,
    entry: &Copy,
    size: &Size,
    today: NaiveDate,
) -> Vec<InstrumentId> {
    let account = &entry.follower;
    let missed = missed_by(book, (account, size), entry.lot_size, today);
    if missed.is_empty() && coming_to(book, account, today).next().is_none() {
        return Vec::new();
    }
    let held = book.held.iter().chain(&book.by_hand);
    let held = held.filter(|row| row.account == *account && row.units != 0);
    let waiting = book.waiting.iter().filter(|row| row.account == *account);
    let keys = held.map(|row| &row.key).chain(waiting.map(|row| &row.key));
    let all = missed.into_iter().chain(keys.map(|key| &key.instrument));
    all.cloned().collect()
}

/// Everything that the lead has bought and that this follower did not get, or not all of
/// it. Nobody knows here which of it are options.
pub(crate) fn missed_by<'a>(
    book: &'a Book,
    (account, size): (&AccountId, &Size),
    lot_size: i64,
    today: NaiveDate,
) -> BTreeSet<&'a InstrumentId> {
    let missed = book.missed_cover.iter();
    let missed = missed.filter(|row| row.account == *account && row.day == today);
    let bought = book.lead_net.iter().filter(|(_, net)| *net > 0);
    let lacking = bought.filter(|(key, _)| {
        units_got(book, account, key) < part_of(book, key, size, lot_size.max(1))
    });
    let lacking = lacking.map(|(key, _)| &key.instrument);
    missed.map(|row| &row.instrument).chain(lacking).collect()
}

/// Bought units that the follower holds, or that are on their way to it. An exit on its
/// way takes nothing here: the lead has closed its own by then too.
fn units_got(book: &Book, account: &AccountId, key: &PositionKey) -> i64 {
    let held = book.held_by(account, key).map_or(0, |row| row.units.max(0));
    let waiting = book.waiting.iter();
    let coming =
        waiting.filter(|row| row.account == *account && row.key == *key && row.side == Side::Buy);
    held + coming.map(|row| row.units).sum::<i64>()
}

/// Units that a follower of this size has of a position of the lead when it got all that
/// it was to get. Each order of the lead is rounded on its own, as its entries are.
fn part_of(book: &Book, key: &PositionKey, size: &Size, lot_size: i64) -> i64 {
    let layers = book.lead_layers.iter().filter(|layer| layer.key == *key);
    let lots = layers.map(|layer| lots_for(book, layer, size, lot_size));
    lots.sum::<i64>().saturating_mul(lot_size)
}

fn lots_for(book: &Book, layer: &Layer, size: &Size, lot_size: i64) -> i64 {
    let progress = book.progress(&layer.order_id);
    let opened = progress.map_or(0, |order| order.opened_units);
    let opened = opened.max(layer.units).max(1);
    let lots = entry_lots(size, Decimal::from(opened / lot_size), 0);
    // The lead may have closed some of it since, and the follower its part of that.
    i64::from(lots).saturating_mul(layer.units) / opened
}

/// The entries of options that the lead has bought and that have not filled yet.
fn coming_to<'a>(
    book: &'a Book,
    account: &'a AccountId,
    today: NaiveDate,
) -> impl Iterator<Item = &'a Waiting> {
    let waiting = book.waiting.iter().filter(|row| row.units > 0);
    waiting.filter(move |row| row.account == *account && row.cover_day == Some(today))
}

/// A call covers calls, and a put covers puts. Each unit covers one, and one that
/// is on its way out covers none.
fn is_covered(book: &Book, entry: &Copy, contracts: &Contracts, sold: &OptionContract) -> bool {
    let is_mine = |account: &AccountId, key: &PositionKey| {
        *account == entry.follower && key.product == entry.key.product
    };
    // None while the contract is not known.
    let is_like = |key: &PositionKey| {
        let found = contracts.get(&key.instrument)?.as_ref();
        Some(found.is_some_and(|other| is_covering(other, sold)))
    };
    let rows = book.held.iter();
    let rows = rows.filter(|row| is_mine(&row.account, &row.key));
    let bought = rows.filter(|row| is_like(&row.key) == Some(true));
    let bought: i64 = bought.map(|row| units_that_stay(book, row)).sum();
    // What may need the same cover counts as if it did.
    let needs_it = |account: &AccountId, key: &PositionKey| {
        is_mine(account, key) && is_like(key) != Some(false)
    };
    let held = book.held.iter().chain(&book.by_hand);
    let short = held.filter(|row| row.units < 0 && needs_it(&row.account, &row.key));
    let short: i64 = short.map(|row| -row.units).sum();
    let earlier = book
        .waiting
        .iter()
        .take_while(|row| row.copy_id != entry.id);
    let waiting = earlier.filter(|row| row.side == Side::Sell);
    let waiting = waiting.filter(|row| needs_it(&row.account, &row.key));
    let waiting: i64 = waiting.map(|row| row.units).sum();
    bought - short - waiting >= entry.units
}

/// Whether both end on the same day and are on the same underlying.
pub fn is_same_series(one: &OptionContract, other: &OptionContract) -> bool {
    one.underlying == other.underlying && one.expiry == other.expiry
}

/// Whether one that is bought limits the loss of the other.
pub(crate) fn is_covering(bought: &OptionContract, sold: &OptionContract) -> bool {
    is_same_series(bought, sold) && bought.is_call == sold.is_call
}

/// Bought units of a row that no exit is about to sell, as far as is known.
pub(crate) fn units_that_stay(book: &Book, row: &Held) -> i64 {
    let doubted = book.in_doubt.iter();
    let mut doubted = doubted.filter(|exit| exit.account == row.account && exit.key == row.key);
    if doubted.next().is_some() {
        return 0;
    }
    let leaving = units_leaving(book, &row.account, &row.key);
    (row.units - leaving.min(row.units.max(0))).max(0)
}

/// Units of a position that exits on their way close.
pub(crate) fn units_leaving(book: &Book, account: &AccountId, key: &PositionKey) -> i64 {
    let exits = book.exiting.iter();
    let exits = exits.filter(|exit| exit.account == *account && exit.key == *key);
    let leaving = exits.map(|exit| match exit.to_take {
        // Nobody has worked out yet how many it closes.
        Some(_) => i64::MAX,
        None => exit.units,
    });
    leaving.fold(0, i64::saturating_add)
}

impl Book {
    /// `account` did not get all of an option that the lead has bought.
    pub(crate) fn with_missed_cover(
        &self,
        account: &AccountId,
        instrument: &InstrumentId,
        day: NaiveDate,
    ) -> Book {
        let new = MissedCover {
            account: account.clone(),
            instrument: instrument.clone(),
            day,
        };
        if self.missed_cover.contains(&new) {
            return self.clone();
        }
        let rows = self.missed_cover.iter().cloned();
        Book {
            missed_cover: rows.chain([new]).collect(),
            ..self.clone()
        }
    }

    /// The new book of a setup, with what its followers had missed in `old`. Units
    /// that were still on their way then are in no book any more.
    pub fn after(&self, old: &Book) -> Book {
        let waiting = old.waiting.iter().filter(|row| row.units > 0);
        let coming = waiting.filter_map(|row| Some((row, row.cover_day?)));
        let missed = old.missed_cover.iter().cloned();
        let all = missed.chain(coming.map(|(row, day)| MissedCover {
            account: row.account.clone(),
            instrument: row.key.instrument.clone(),
            day,
        }));
        all.fold(self.clone(), |book, row| {
            book.with_missed_cover(&row.account, &row.instrument, row.day)
        })
    }

    /// The same when this entry ends with units that have not filled.
    pub(crate) fn with_cover_ended(&self, copy_id: &str) -> Book {
        let mut waiting = self.waiting.iter();
        let entry = waiting.find(|row| row.copy_id == copy_id && row.units > 0);
        match entry.and_then(|row| Some((row, row.cover_day?))) {
            Some((row, day)) => self.with_missed_cover(&row.account, &row.key.instrument, day),
            None => self.clone(),
        }
    }
}
