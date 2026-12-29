//! What becomes known of a contract while followers hold it.

use chrono::NaiveDate;
use rust_decimal::Decimal;

use crate::book::{Book, Expiry, Held, LeadOrder};
use crate::gone::on_units_gone;
use crate::prune::day_of;
use crate::types::{AccountId, InstrumentId};

/// The contract is over: nobody holds it any more, neither the lead nor a
/// follower. At what price it was settled is not known, so no profit or loss is
/// booked.
///
/// A copy of it that is not finished stays in the book until it ends. It finds
/// nothing to send.
pub fn on_expired(book: &Book, instrument: &InstrumentId) -> Book {
    let is_other = |of: &InstrumentId| of != instrument;
    let nets = book.lead_net.iter();
    let layers = book.lead_layers.iter();
    let still_held = book.still_held.iter();
    let start = Book {
        lead_net: nets
            .filter(|(key, _)| is_other(&key.instrument))
            .cloned()
            .collect(),
        lead_layers: layers
            .filter(|layer| is_other(&layer.key.instrument))
            .cloned()
            .collect(),
        still_held: still_held
            .filter(|row| is_other(&row.key.instrument))
            .cloned()
            .collect(),
        ..book.clone()
    };
    let over = book.held.iter();
    let over = over.filter(|row| !is_other(&row.key.instrument));
    let after = over.fold(start, |book, row| {
        let empty = Held {
            shares: Vec::new(),
            missed: Vec::new(),
            ..row.clone()
        };
        on_units_gone(&book.with_held(empty), &row.account, &row.key, 0)
    });
    let by_hand = book.by_hand.iter();
    let by_hand = by_hand.filter(|row| !is_other(&row.key.instrument));
    by_hand.fold(after, |book, row| {
        on_units_gone(&book, &row.account, &row.key, 0)
    })
}

/// The price-unit factor that the broker of this account gives for a contract.
pub fn with_multiplier(
    book: &Book,
    account: &AccountId,
    instrument: &InstrumentId,
    multiplier: Decimal,
) -> Book {
    book.with_rows(|row| {
        let is_meant = row.account == *account && row.key.instrument == *instrument;
        match is_meant {
            true => row.with_factor(multiplier),
            false => row.clone(),
        }
    })
}

impl Held {
    /// One factor counts for all of the row, so what was booked today is booked
    /// again with the new one.
    pub(crate) fn with_factor(&self, multiplier: Decimal) -> Held {
        if multiplier <= Decimal::ZERO || multiplier == self.multiplier {
            return self.clone();
        }
        let booked = (self.realised_today * multiplier).checked_div(self.multiplier);
        Held {
            multiplier,
            // Nothing was booked with a factor of 0.
            realised_today: booked.unwrap_or(self.realised_today),
            ..self.clone()
        }
    }

    /// The same for the factor that came with a fill. 1 can also mean that it is
    /// not known, so it changes nothing.
    pub(crate) fn with_factor_of_fill(&self, multiplier: Decimal) -> Held {
        match multiplier == Decimal::ONE {
            true => self.clone(),
            false => self.with_factor(multiplier),
        }
    }
}

/// Remembers the last day of a contract. One that is before the day that is
/// known already is of an older contract with the same number. So is one that was
/// over before the lead traded the contract last, or of which nobody knows that.
/// That one takes nothing out: units of the old contract can be among those of the
/// new one, and only the user can say which are left.
pub fn with_expiry(
    book: &Book,
    instrument: &InstrumentId,
    last_day: NaiveDate,
    today: NaiveDate,
) -> Book {
    let is_it = |row: &&Expiry| row.instrument == *instrument;
    let mut known = book.expiries.iter().filter(is_it);
    let is_known = known.any(|row| row.last_day >= last_day);
    let traded = book.traded_on(instrument);
    let is_its_own = last_day >= today || traded.is_some_and(|day| day <= last_day);
    if is_known || !is_its_own {
        return book.clone();
    }
    let new = Expiry {
        instrument: instrument.clone(),
        last_day,
        is_over: false,
    };
    let others = book.expiries.iter().filter(|row| !is_it(row));
    Book {
        expiries: others.cloned().chain([new]).collect(),
        ..book.clone()
    }
}

/// The book without the contracts whose last day is over, see `on_expired`.
/// Count what has filled first.
pub fn with_expired(book: &Book, today: NaiveDate) -> Book {
    let is_due = |row: &&Expiry| !row.is_over && row.last_day < today;
    let due = book.expiries.iter().filter(is_due);
    due.fold(book.clone(), |book, row| {
        let after = on_expired(&book, &row.instrument);
        let expiries = after.expiries.iter().map(|other| Expiry {
            is_over: other.is_over || other.instrument == row.instrument,
            ..other.clone()
        });
        Book {
            expiries: expiries.collect(),
            ..after.clone()
        }
    })
}

/// The book for a lead order of an earlier day. What that day has left is counted on
/// that day, so only contracts that were over before it are taken out. None for an
/// order of today, and for one whose ID does not say its day.
pub fn before_late(book: &Book, order: &LeadOrder, today: NaiveDate) -> Option<Book> {
    let day = order.order_id.as_deref().and_then(day_of);
    let day = day.filter(|day| *day < today)?;
    Some(with_expired(book, day))
}

/// True for a contract that `with_expired` has taken out. A broker can go on
/// listing it for some days.
///
/// It can give the number to a new contract too. So this is false for good as soon
/// as the lead has traded after the last day, also while nobody knows the last day
/// of the new one, and when nothing of it is held any more.
pub fn is_over(book: &Book, instrument: &InstrumentId) -> bool {
    let mut known = book.expiries.iter();
    let known = known.find(|row| row.is_over && row.instrument == *instrument);
    known.is_some_and(|row| book.traded_on(instrument) <= Some(row.last_day))
}
