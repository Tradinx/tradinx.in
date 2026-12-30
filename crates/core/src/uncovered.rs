//! Sold options that a follower has without the cover that the lead has. An entry of a
//! bought option can end without its units when the sold ones are there already. Nothing
//! is exited then, but the user must know of it.

use std::collections::BTreeMap;

use chrono::NaiveDate;

use crate::book::Book;
use crate::cover::{is_covering, is_same_series, missed_by, units_that_stay};
use crate::cover::{Contracts, OptionContract};
use crate::setup::Size;
use crate::types::{AccountId, InstrumentId, PositionKey, Side};

/// Units of a position with their sign, when it is certain what the account holds of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InAccount {
    pub net: i64,
    /// What all books count of it.
    pub copied: i64,
}

impl InAccount {
    /// Units that the user has bought.
    fn own_bought(self) -> i64 {
        (self.net.max(0) - self.copied.max(0)).max(0)
    }

    fn own_sold(self) -> i64 {
        ((-self.net).max(0) - (-self.copied).max(0)).max(0)
    }
}

/// What a follower has sold of one series and product without cover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uncovered {
    /// The contracts and their units, without a sign. Never empty.
    pub sold: Vec<(PositionKey, i64)>,
    /// True while it lacks an option of the series that the lead has bought. A lead that
    /// sells without cover is copied as it trades.
    pub is_missed: bool,
}

/// One for each series that is known. `size` is None when the account follows no more.
///
/// Entries on their way count as sold. What the user has bought counts as cover, and what
/// the user has bought back is not sold any more.
pub fn uncovered(
    book: &Book,
    (account, size): (&AccountId, Option<&Size>),
    contracts: &Contracts,
    held: &BTreeMap<PositionKey, InAccount>,
    today: NaiveDate,
) -> Vec<Uncovered> {
    let sold = sold_by(book, account, held);
    let look = Look {
        book,
        account,
        contracts,
        held,
    };
    let mut all: Vec<Uncovered> = Vec::new();
    for (key, _) in &sold {
        let Some(contract) = look.option(&key.instrument) else {
            continue;
        };
        let is_first = |found: &Uncovered| !look.is_together(&found.sold[0].0, key);
        if !all.iter().all(is_first) {
            continue;
        }
        let own = sold
            .iter()
            .filter(|(other, _)| look.is_together(other, key));
        let own: Vec<_> = own.cloned().collect();
        let sold: Vec<_> = [true, false]
            .into_iter()
            .flat_map(|is_call| look.without_cover(&own, contract, is_call, key))
            .collect();
        if sold.is_empty() {
            continue;
        }
        let missed = size.map(|size| {
            let lot_size = lot_size(book, account, key);
            missed_by(book, (account, size), lot_size, today)
        });
        let mut missed = missed.into_iter().flatten();
        let is_missed = missed.any(|id| {
            let bought = look.option(id);
            bought.is_some_and(|bought| is_same_series(bought, contract))
        });
        all.push(Uncovered { sold, is_missed });
    }
    all
}

/// The contracts that must be known for `uncovered`. None when nothing is sold.
pub fn contracts_of_sold(book: &Book, account: &AccountId) -> Vec<InstrumentId> {
    if sold_by(book, account, &BTreeMap::new()).is_empty() {
        return Vec::new();
    }
    let held = book.held.iter().chain(&book.by_hand);
    let held = held.filter(|row| row.account == *account && row.units != 0);
    let waiting = book.waiting.iter().filter(|row| row.account == *account);
    let bought = book.lead_net.iter().filter(|(_, net)| *net > 0);
    let keys = held.map(|row| &row.key);
    let keys = keys.chain(waiting.map(|row| &row.key));
    let keys = keys.chain(bought.map(|(key, _)| key));
    let missed = book.missed_cover.iter();
    let missed = missed.filter(|row| row.account == *account);
    let all = keys.map(|key| &key.instrument);
    all.chain(missed.map(|row| &row.instrument))
        .cloned()
        .collect()
}

/// By contract, without a sign.
fn sold_by(
    book: &Book,
    account: &AccountId,
    held: &BTreeMap<PositionKey, InAccount>,
) -> Vec<(PositionKey, i64)> {
    let rows = book.held.iter().chain(&book.by_hand);
    let rows = rows.filter(|row| row.account == *account && row.units < 0);
    let mut sold: BTreeMap<&PositionKey, i64> = BTreeMap::new();
    for row in rows {
        *sold.entry(&row.key).or_default() -= row.units;
    }
    for (key, units) in &mut sold {
        if let Some(position) = held.get(key) {
            *units = (*units).min((-position.net).max(0));
        }
    }
    let waiting = book.waiting.iter();
    let waiting = waiting.filter(|row| row.account == *account && row.side == Side::Sell);
    for row in waiting {
        *sold.entry(&row.key).or_default() += row.units;
    }
    let sold = sold.into_iter().filter(|(_, units)| *units > 0);
    sold.map(|(key, units)| (key.clone(), units)).collect()
}

fn lot_size(book: &Book, account: &AccountId, key: &PositionKey) -> i64 {
    let held = book.held.iter().chain(&book.by_hand);
    let mut held = held.filter(|row| row.account == *account && row.key == *key);
    let mut waiting = book.waiting.iter();
    let row = held.next().map(|row| row.lot_size);
    let row = row.or_else(|| {
        let own = waiting.find(|row| row.account == *account && row.key == *key);
        own.map(|row| row.lot_size)
    });
    row.unwrap_or(1)
}

struct Look<'a> {
    book: &'a Book,
    account: &'a AccountId,
    contracts: &'a Contracts,
    held: &'a BTreeMap<PositionKey, InAccount>,
}

impl Look<'_> {
    /// None for what is no option, or not known.
    fn option(&self, instrument: &InstrumentId) -> Option<&OptionContract> {
        self.contracts.get(instrument)?.as_ref()
    }

    /// Whether both are of one series and product.
    fn is_together(&self, one: &PositionKey, other: &PositionKey) -> bool {
        let options = self
            .option(&one.instrument)
            .zip(self.option(&other.instrument));
        one.product == other.product
            && options.is_some_and(|(one, other)| is_same_series(one, other))
    }

    /// The calls or the puts of `sold` that nothing covers. The cover is for the first ones.
    fn without_cover(
        &self,
        sold: &[(PositionKey, i64)],
        series: &OptionContract,
        is_call: bool,
        key: &PositionKey,
    ) -> Vec<(PositionKey, i64)> {
        let kind = OptionContract {
            is_call,
            ..series.clone()
        };
        let is_like = |instrument: &InstrumentId| {
            let found = self.option(instrument);
            found.is_some_and(|other| is_covering(other, &kind))
        };
        let rows = self.book.held.iter().filter(|row| {
            row.account == *self.account
                && row.key.product == key.product
                && is_like(&row.key.instrument)
        });
        let copied: i64 = rows.map(|row| units_that_stay(self.book, row)).sum();
        let own = self.held.iter().filter(|(key, _)| is_like(&key.instrument));
        let own = own.map(|(_, held)| held.own_bought() - held.own_sold());
        let mut cover = copied + own.sum::<i64>().max(0);
        let sold = sold.iter().filter(|(key, _)| is_like(&key.instrument));
        let left = sold.map(|(key, units)| {
            let covered = cover.min(*units);
            cover -= covered;
            (key.clone(), units - covered)
        });
        left.filter(|(_, units)| *units > 0).collect()
    }
}
