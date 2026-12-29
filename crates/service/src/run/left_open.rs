//! What a setup has copied and not exited, for a user who may exit it by hand.
//!
//! An exit that has left is told apart, also one that ended without a known result:
//! it may have closed its units already, and whoever exits them once more trades units of their own.

use serde::{Deserialize, Serialize};
use tradinx_core::{AccountId, Book, Copy, ExitTry, Exiting, Held, InDoubt, PositionKey, Side};

use super::exits::is_part_unknown;
use super::user::{held_places, lot_size, waiting_places, Place};
use crate::store::{Store, StoreError};

/// An exit can end between the two reads. After so many of them its units are named
/// as those of one that has left.
const MOST_READS: usize = 3;

const WAIT: &str =
    " Do not exit them by hand before an alert says what became of the exit or this \
                    line is gone from `tradinx setups`.";
const CANCELLED: &str = " That order is being cancelled. Look at `tradinx setups` again in a few \
                         seconds, and exit none of them by hand before.";
const LOOK_AGAIN: &str =
    " Look at `tradinx setups` again before you exit any by hand. If it still \
                          cannot be read, first cancel every open order for copied units in your \
                          broker's app, and then look at the positions there.";
const OFF_FIRST: &str =
    "Do not exit copied units by hand while the setup is on: TradinX may still \
                         exit them itself, and it tries again after an exit was refused. Turn the \
                         setup off first, and then do what that answer says.";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOpen {
    /// A text for each position with units that no exit is on its way for.
    pub open: Vec<String>,
    /// The same for units whose exit has left. They are not in `open`.
    pub leaving: Vec<String>,
    /// The same for units that an open order of an entry may still add. Nothing is
    /// there to exit yet, and once the setup is off that order is cancelled.
    pub waiting: Vec<String>,
    /// True when it could not be read, so there may be others.
    pub is_unknown: bool,
}

/// The same as data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LeftPlaces {
    pub open: Vec<Place>,
    pub leaving: Vec<Place>,
    pub waiting: Vec<Place>,
    pub is_unknown: bool,
}

impl LeftPlaces {
    pub fn unknown() -> LeftPlaces {
        LeftPlaces {
            is_unknown: true,
            ..LeftPlaces::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == LeftPlaces::default()
    }
}

impl From<LeftPlaces> for LeftOpen {
    fn from(places: LeftPlaces) -> LeftOpen {
        let texts = |places: &[Place]| places.iter().map(Place::text).collect();
        LeftOpen {
            open: texts(&places.open),
            leaving: texts(&places.leaving),
            waiting: texts(&places.waiting),
            is_unknown: places.is_unknown,
        }
    }
}

impl LeftOpen {
    pub fn unknown() -> LeftOpen {
        LeftOpen {
            is_unknown: true,
            ..LeftOpen::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == LeftOpen::default()
    }

    /// What there is to say besides `open`, a sentence or more for each.
    ///
    /// A look at the position is not enough for units whose exit has left: it can
    /// still close them after that. Once the setup is off, no other one leaves, so
    /// the user can wait for its end. It makes an alert, but not when it has ended at
    /// the same moment. As long as the setup is on, a new try can leave at any time,
    /// so waiting is not enough.
    pub fn notes(&self, is_on: bool) -> Vec<String> {
        let once_off = |text: &'static str| if is_on { "" } else { text };
        let leaving = (!self.leaving.is_empty()).then(|| {
            format!(
                "An exit for these units has left. It may have closed them already, or may still \
                 do so: {}.{}",
                self.leaving.join(", "),
                once_off(WAIT)
            )
        });
        let waiting = (!self.waiting.is_empty()).then(|| {
            format!(
                "An open order of an entry may still add these units: {}.{}",
                self.waiting.join(", "),
                once_off(CANCELLED)
            )
        });
        let unknown = self.is_unknown.then(|| {
            format!(
                "Which copied units are open is not known, because it cannot be read now. An \
                 exit that has left may still close some.{}",
                once_off(LOOK_AGAIN)
            )
        });
        let off_first = (is_on && !self.is_empty()).then(|| OFF_FIRST.to_string());
        let texts = leaving.into_iter().chain(waiting).chain(unknown);
        texts.chain(off_first).collect()
    }
}

/// An error only when the database does not answer.
pub async fn left_open(store: &Store, user: &str, setup_id: &str) -> Result<LeftOpen, StoreError> {
    Ok(left_places(store, user, setup_id).await?.into())
}

/// The same as data.
pub(crate) async fn left_places(
    store: &Store,
    user: &str,
    setup_id: &str,
) -> Result<LeftPlaces, StoreError> {
    match read(store, user, setup_id).await {
        Err(error @ (StoreError::Unavailable | StoreError::LeaseLost)) => Err(error),
        Err(error) => {
            tracing::error!(setup_id, %error, "nobody can say what is open");
            Ok(LeftPlaces::unknown())
        }
        found => found,
    }
}

async fn read(store: &Store, user: &str, setup_id: &str) -> Result<LeftPlaces, StoreError> {
    let mut reads = 0;
    loop {
        reads += 1;
        // In this order: an exit that waits in the second read had not left by the
        // first one.
        let Some(book) = store.book(user, setup_id).await? else {
            return Ok(LeftPlaces::default());
        };
        let copies = match book.exiting.is_empty() {
            true => Vec::new(),
            false => store.open_copies(user).await?,
        };
        let is_over = |exit: &Exiting| !copies.iter().any(|copy| copy.id == exit.copy_id);
        if reads == MOST_READS || !book.exiting.iter().any(is_over) {
            return Ok(of(&book, &copies));
        }
    }
}

/// Units that an order may have closed already.
struct MayBeGone<'a> {
    account: &'a AccountId,
    key: &'a PositionKey,
    side: Side,
    is_by_hand: bool,
    /// None for an exit that was not worked out: it may take all of its kind.
    units: Option<i64>,
}

/// `copies` were read after the book.
fn of(book: &Book, copies: &[Copy]) -> LeftPlaces {
    let place = |account: &AccountId, key: &PositionKey, units| Place {
        account: account.clone(),
        key: key.clone(),
        units,
        lot_size: lot_size(book, account, key),
    };
    let only_waits = |exit: &&Exiting| {
        let copy = copies.iter().find(|copy| copy.id == exit.copy_id);
        copy.is_some_and(|copy| !has_left(copy))
    };
    let left = book.exiting.iter().filter(|exit| !only_waits(exit));
    let left = left.map(|exit| MayBeGone {
        account: &exit.account,
        key: &exit.key,
        side: exit.side,
        is_by_hand: exit.is_by_hand,
        // One that has filled completely has none left, and takes no others.
        units: exit.to_take.is_none().then_some(exit.units),
    });
    let doubts = book.in_doubt.iter();
    let doubted = doubts
        .clone()
        .map(|row| place(&row.account, &row.key, -row.units * row.side.sign()));
    let known = Book {
        in_doubt: Vec::new(),
        ..book.clone()
    };
    let start = (
        doubts.fold(known, without_doubt),
        doubted.collect::<Vec<_>>(),
    );
    let (rest, leaving) = left.fold(start, |(rest, named), gone| {
        let (rest, units) = without(&rest, &gone);
        let left = (units != 0).then(|| place(gone.account, gone.key, units));
        (rest, named.into_iter().chain(left).collect())
    });
    LeftPlaces {
        open: held_places(&rest),
        leaving,
        waiting: waiting_places(book),
        is_unknown: false,
    }
}

/// Each try is saved before it leaves. One that was refused has closed nothing.
fn has_left(exit: &Copy) -> bool {
    let may_have_an_order =
        |one: &ExitTry| !one.is_answered || one.placed_units > 0 || is_part_unknown(one);
    let mut tries = exit.tries.iter();
    tries.any(|one| one.units > 0 && may_have_an_order(one))
}

/// The rest of an exit of the rules can have closed units that go only by hand, when
/// it is for more than the others.
fn without_doubt(book: Book, doubt: &InDoubt) -> Book {
    let own = MayBeGone {
        account: &doubt.account,
        key: &doubt.key,
        side: doubt.side,
        is_by_hand: doubt.is_by_hand,
        units: Some(doubt.units),
    };
    let (book, closed) = without(&book, &own);
    let beyond = doubt.units - closed.abs();
    if beyond <= 0 {
        return book;
    }
    let others = MayBeGone {
        is_by_hand: !own.is_by_hand,
        units: Some(beyond),
        ..own
    };
    without(&book, &others).0
}

/// The book without these units, and how many it had of them, with their sign.
fn without(book: &Book, gone: &MayBeGone<'_>) -> (Book, i64) {
    let is_of = |row: &Held| {
        row.account == *gone.account && row.key == *gone.key && row.units * gone.side.sign() < 0
    };
    let rows = match gone.is_by_hand {
        true => &book.by_hand,
        false => &book.held,
    };
    let held = rows.iter().find(|row| is_of(row));
    let held = held.map_or(0, |row| row.units.abs());
    let units = gone.units.map_or(held, |units| units.min(held));
    let closed = -units * gone.side.sign();
    let rest = rows.iter().map(|row| match is_of(row) {
        true => Held {
            units: row.units - closed,
            ..row.clone()
        },
        false => row.clone(),
    });
    let rest = rest.collect();
    let book = match gone.is_by_hand {
        true => Book {
            by_hand: rest,
            ..book.clone()
        },
        false => Book {
            held: rest,
            ..book.clone()
        },
    };
    (book, closed)
}

#[cfg(test)]
#[path = "left_open_tests.rs"]
mod tests;
