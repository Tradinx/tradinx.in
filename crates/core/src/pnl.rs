//! Profit and loss of what followers hold.

use std::collections::{BTreeMap, BTreeSet};

use chrono::NaiveDate;
use rust_decimal::prelude::Signed;
use rust_decimal::Decimal;

use crate::book::{Book, Carried, Held};
use crate::setup::Setup;
use crate::types::{AccountId, InstrumentId};

/// The book as it stands at the start of `today`. A row from an earlier day
/// has booked nothing yet and counts from the previous close. While that is not
/// known it counts from the last price that was, so that an old loss does not
/// count again. A price of 0 is not known. With neither it keeps its old base
/// price, and counts for nothing until one of them comes. Call it again then.
///
/// A row that holds nothing stays on its day, so that it is seen when that is
/// over. Its next fill starts its new day.
pub fn start_day(
    book: &Book,
    previous_closes: &BTreeMap<InstrumentId, Decimal>,
    last_prices: &BTreeMap<InstrumentId, Decimal>,
    today: NaiveDate,
) -> Book {
    book.with_rows(|row| {
        let (close, last_price) = (known(previous_closes, row), known(last_prices, row));
        let row = match row.units {
            0 => row.clone(),
            _ => row.started(today, close, last_price),
        };
        let unknown = row.carried.as_ref().filter(|_| !row.has_known_base());
        match (unknown, close.or(last_price)) {
            (Some(carried), Some(base)) if row.day == today => {
                row.with_base(carried, base, close.is_some())
            }
            _ => row,
        }
    })
}

/// The book of today once the broker gives a previous close. It counts when none
/// was known so far, or as long as the market of the contract is not in `opened`,
/// those that have opened today. After that a broker may list the close of today
/// instead.
///
/// Only units that were held before today count from it, also those that were
/// closed since.
pub fn with_closes(
    book: &Book,
    previous_closes: &BTreeMap<InstrumentId, Decimal>,
    opened: &BTreeSet<InstrumentId>,
) -> Book {
    book.with_rows(|row| {
        let is_final = |carried: &Carried| carried.is_close && opened.contains(&row.key.instrument);
        let carried = row.carried.as_ref().filter(|carried| !is_final(carried));
        match (carried, known(previous_closes, row)) {
            (Some(carried), Some(close)) => row.with_base(carried, close, true),
            _ => row.clone(),
        }
    })
}

fn known(prices: &BTreeMap<InstrumentId, Decimal>, row: &Held) -> Option<Decimal> {
    let price = prices.get(&row.key.instrument).copied();
    price.filter(|price| *price > Decimal::ZERO)
}

impl Book {
    /// Every row changed in the same way, also of units that go only by hand.
    pub(crate) fn with_rows(&self, change: impl Fn(&Held) -> Held) -> Book {
        Book {
            held: self.held.iter().map(&change).collect(),
            by_hand: self.by_hand.iter().map(&change).collect(),
            ..self.clone()
        }
    }
}

impl Held {
    /// The row on its new day, when it is of an earlier one.
    pub(crate) fn started(
        &self,
        today: NaiveDate,
        close: Option<Decimal>,
        last_price: Option<Decimal>,
    ) -> Held {
        if self.day >= today {
            return self.clone();
        }
        let base = close.or(last_price).unwrap_or(self.day_base_price);
        Held {
            day: today,
            realised_today: Decimal::ZERO,
            day_base_price: base,
            carried: (self.units != 0).then(|| Carried {
                units: Decimal::from(self.units),
                left: Decimal::from(self.units.abs()),
                base,
                is_close: close.is_some(),
                is_unknown: close.or(last_price).is_none(),
            }),
            ..self.clone()
        }
    }

    /// False while nobody knows from which price its loss of this day counts.
    pub fn has_known_base(&self) -> bool {
        !self.carried.as_ref().is_some_and(|row| row.is_unknown)
    }

    fn with_base(&self, carried: &Carried, base: Decimal, is_close: bool) -> Held {
        let change = base - carried.base;
        let open = Decimal::from(self.units.abs());
        // The base price is an average over the open units.
        let moved = (change * carried.left).checked_div(open);
        let sold = carried.units - carried.units.signum() * carried.left;
        Held {
            day_base_price: self.day_base_price + moved.unwrap_or_default(),
            realised_today: self.realised_today - change * sold * self.multiplier,
            carried: Some(Carried {
                base,
                is_close,
                is_unknown: false,
                ..carried.clone()
            }),
            ..self.clone()
        }
    }

    /// What is carried when `left` of the open units are left, without a sign.
    /// An average price does not know which units were closed, so each part of
    /// them loses as much.
    pub(crate) fn carried_after(&self, left: i64) -> Option<Carried> {
        let carried = self.carried.clone()?;
        let part = carried.left * Decimal::from(left);
        let part = part.checked_div(Decimal::from(self.units.abs()));
        Some(Carried {
            left: part.unwrap_or_default(),
            ..carried
        })
    }

    /// The same when nobody knows at what price the others went.
    pub(crate) fn carried_without(&self, left: i64) -> Option<Carried> {
        let (before, after) = (self.carried.as_ref()?, self.carried_after(left)?);
        let gone = before.left - after.left;
        Some(Carried {
            units: before.units - before.units.signum() * gone,
            ..after
        })
    }
}

/// `day_pnl` of every follower of the setup, for `Conditions` and
/// `stop_for_loss`. `kept` is what `kept_today` gave when earlier books of today
/// ended, also those of other setups.
pub fn day_pnls(
    book: &Book,
    setup: &Setup,
    kept: &BTreeMap<AccountId, Decimal>,
    prices: &BTreeMap<InstrumentId, Decimal>,
    today: NaiveDate,
) -> BTreeMap<AccountId, Decimal> {
    let accounts = setup.followers.iter().map(|follower| &follower.account);
    let rows = accounts.map(|account| {
        let earlier = kept.get(account).copied().unwrap_or_default();
        let now = day_pnl(book, account, prices, today);
        (account.clone(), earlier + now)
    });
    rows.collect()
}

/// What stays of today's results of each account when a book ends: what was
/// booked, and what open units have lost at the last known prices. What a
/// position is up does not count, not even against the loss of another one. It
/// is added to what earlier books of today have left in `kept`.
///
/// `book` is the one after `start_day`.
pub fn kept_today(
    kept: &BTreeMap<AccountId, Decimal>,
    book: &Book,
    prices: &BTreeMap<InstrumentId, Decimal>,
    today: NaiveDate,
) -> BTreeMap<AccountId, Decimal> {
    let rows = book.held.iter().chain(&book.by_hand);
    let positions = rows.fold(BTreeMap::new(), |positions, row| {
        let place = (&row.account, &row.key);
        let (money, up) = positions.get(&place).copied().unwrap_or_default();
        let result: (Decimal, Decimal) = (money + booked(row, today), up + open(row, prices));
        with_key(positions, place, result)
    });
    let positions = positions.into_iter();
    positions.fold(kept.clone(), |kept, ((account, _), (money, up))| {
        let earlier = kept.get(account).copied().unwrap_or_default();
        let result = earlier + money + up.min(Decimal::ZERO);
        with_key(kept, account.clone(), result)
    })
}

fn with_key<K: Ord, V>(map: BTreeMap<K, V>, key: K, value: V) -> BTreeMap<K, V> {
    map.into_iter().chain([(key, value)]).collect()
}

/// One account's profit or loss today: what was booked today plus what the open
/// units are up or down since their base price. `prices` holds last prices. A
/// row without a price adds only what is booked, and one whose base is not known
/// nothing.
pub fn day_pnl(
    book: &Book,
    account: &AccountId,
    prices: &BTreeMap<InstrumentId, Decimal>,
    today: NaiveDate,
) -> Decimal {
    let rows = book.held.iter().chain(&book.by_hand);
    let own = rows.filter(|row| row.account == *account);
    own.map(|row| booked(row, today) + open(row, prices)).sum()
}

fn booked(row: &Held, today: NaiveDate) -> Decimal {
    if row.day < today || !row.has_known_base() {
        Decimal::ZERO
    } else {
        row.realised_today
    }
}

fn open(row: &Held, prices: &BTreeMap<InstrumentId, Decimal>) -> Decimal {
    match prices.get(&row.key.instrument) {
        Some(last) if row.has_known_base() => {
            Decimal::from(row.units) * (*last - row.day_base_price) * row.multiplier
        }
        _ => Decimal::ZERO,
    }
}
