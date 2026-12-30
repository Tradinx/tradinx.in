//! The alerts about copied units that the lead does not hold any more.
//!
//! They are worked out from the book, the copy and the alerts that are open, in
//! every save that changes a book or an exit, and are saved with it. So nobody
//! has to remember to raise or to close one. Each such unit is in an exit on
//! its way, may be sold already and has an alert that says so, or is named by
//! an alert as one that nothing closes.
//!
//! An alert about 0 units ends what was told about them.

mod behind;
mod cause;
mod cover;
mod late;
mod stop;
#[cfg(test)]
pub(crate) mod tests;
#[cfg(test)]
mod text_tests;
mod texts;
mod total;
mod words;

use tradinx_core::{
    open_by_hand, open_units, units_by_hand, AccountId, Book, Copy, CopyKind, FollowerState,
    PositionKey, Setup, Side,
};

pub use behind::{
    closed_after_stop, closed_late, due_behind, of_an_earlier_exit, of_named_units,
    of_the_book_before, of_units_beyond,
};
use cause::cause_and_units;
pub use cause::Cause;
pub use cover::cover_missing;
pub use late::{is_explained_now, late, own_units, units_left, Late};
pub use stop::{of_a_start, of_a_stop, started};
pub use texts::{gone_unseen, too_much, units_at, Sale, TooMany};
use texts::{Left, Place};
pub use total::{bare, in_all};
pub use words::{off_first, SOLD, UNSEEN};

use crate::alerts::{About, Alert, AlertKind};

/// Alerts of the first two kinds are about all units that nothing closes: only
/// one of them is open for a position in a setup.
pub const KINDS: [AlertKind; 5] = [
    AlertKind::ExitNeeded,
    AlertKind::LateFillNotExited,
    AlertKind::UnknownResult,
    AlertKind::LeftBehind,
    AlertKind::LeftBehindClosed,
];

/// The copy that a save is for, and why units of it are open.
#[derive(Clone, Copy)]
pub struct News<'a> {
    pub copy: &'a Copy,
    pub cause: &'a Cause,
}

/// Also an entry that may still fill, and units of which nobody knows whether
/// they are sold.
pub fn holds_copied(book: &Book) -> bool {
    let mut rows = book.held.iter().chain(&book.by_hand);
    rows.any(|row| row.units != 0) || !book.waiting.is_empty() || !book.in_doubt.is_empty()
}

/// All copied units of a position with their sign, also those that go only when
/// the user asks for it. The account has one position for both.
pub fn copied_units(book: &Book, account: &AccountId, key: &PositionKey) -> i64 {
    let held = book.held_by(account, key).map_or(0, |row| row.units);
    held + units_by_hand(book, account, key)
}

/// Those that an order of `side` would close, without a sign.
pub fn copied_against(book: &Book, account: &AccountId, key: &PositionKey, side: Side) -> i64 {
    (-copied_units(book, account, key) * side.sign()).max(0)
}

/// What changes in the alerts once this book is saved. `setup` is None when it
/// was deleted, and `open` are all open alerts of the setup that were worked out
/// here.
pub fn of_the_book(
    book: &Book,
    setup: Option<&Setup>,
    open: &[Alert],
    news: Option<News<'_>>,
) -> Vec<Alert> {
    let places = places(book, open);
    let alerts = places.iter().flat_map(|place| {
        let is_own =
            |news: &News<'_>| news.copy.follower == *place.account && news.copy.key == *place.key;
        of_place(place, book, setup, open, news.filter(is_own))
    });
    alerts.filter(|alert| is_change(alert, open)).collect()
}

/// True for what no save of the book of now ends: it is about units from before.
fn is_from_before(alert: &Alert) -> bool {
    matches!(
        alert.kind,
        AlertKind::LeftBehind | AlertKind::LeftBehindClosed
    )
}

/// Every position that the book or an alert knows.
fn places<'a>(book: &'a Book, open: &'a [Alert]) -> Vec<Place<'a>> {
    let held = book.held.iter().chain(&book.by_hand);
    let held = held.map(|row| (&row.account, &row.key));
    let told = open
        .iter()
        .filter(|alert| !is_from_before(alert))
        .filter_map(|alert| alert.account.as_ref().zip(alert.key.as_ref()));
    let mut places: Vec<Place<'a>> = Vec::new();
    for (account, key) in held.chain(told) {
        let is_same = |place: &Place<'_>| place.account == account && place.key == key;
        if !places.iter().any(is_same) {
            let is_sold = copied_units(book, account, key) < 0;
            places.push(place(&book.setup_id, account, key, is_sold));
        }
    }
    places
}

fn place<'a>(
    setup_id: &'a str,
    account: &'a AccountId,
    key: &'a PositionKey,
    is_sold: bool,
) -> Place<'a> {
    Place {
        setup_id,
        account,
        key,
        is_sold,
        is_copying: false,
        is_leaving: false,
    }
}

fn is_leaving(setup: &Setup, account: &AccountId) -> bool {
    let mut followers = setup.followers.iter();
    let follower = followers.find(|row| row.account == *account);
    follower.is_some_and(|row| matches!(row.state, FollowerState::Leaving { .. }))
}

fn of_place(
    place: &Place<'_>,
    book: &Book,
    setup: Option<&Setup>,
    open: &[Alert],
    news: Option<News<'_>>,
) -> Vec<Alert> {
    let units = open_units(book, setup, place.account, place.key);
    let told: Vec<&Alert> = open.iter().filter(|alert| place.is_of(alert)).collect();
    let named = told.iter().copied().find(|alert| alert.cause.is_some());

    let doubted: i64 = units.in_doubt.iter().map(|(_, units)| *units).sum();
    let copied = copied_units(book, place.account, place.key).abs();
    let most = copied - doubted - units.exiting;
    // All that was named goes with the exit that the user has just asked for.
    let is_asked = news.is_some_and(|news| *news.cause == Cause::Asked);
    let causes = (
        news.map(|news| news.cause),
        named
            .filter(|_| !is_asked)
            .and_then(|named| named.cause.as_ref().zip(named.units)),
    );
    let is_copying = setup.is_some_and(|setup| setup.is_copying(place.account));
    let is_leaving = setup.is_some_and(|setup| is_leaving(setup, place.account));
    let place = Place {
        is_copying,
        is_leaving,
        ..*place
    };
    let (cause, number) = cause_and_units(is_copying, causes, (units.left, most));
    let copy_id = news.map(|news| news.copy.id.clone());
    let copy_id = copy_id.or_else(|| named.and_then(|named| named.copy_id.clone()));

    let doubts = units.in_doubt.iter();
    let doubts = doubts.map(|(copy_id, units)| place.in_doubt(copy_id, *units));
    let left = Left {
        units: number,
        by_hand: open_by_hand(book, place.account, place.key).left,
    };
    let now: Vec<Alert> = [place.left(cause, left, copy_id)]
        .into_iter()
        .chain(doubts)
        .collect();
    let is_over = |alert: &&&Alert| !now.iter().any(|new| is_about_the_same(new, alert));
    let over = told.iter().filter(is_over).map(|alert| alert.ended());
    over.chain(now.iter().cloned()).collect()
}

/// False when the user knows it already.
fn is_change(alert: &Alert, open: &[Alert]) -> bool {
    match open.iter().find(|other| is_about_the_same(alert, other)) {
        Some(told) => told.text != alert.text || told.cause != alert.cause,
        None => !alert.is_over(),
    }
}

/// True when one takes the place of the other. One book after the other can leave
/// units behind, some of them bought and some sold. Those never add up.
pub(crate) fn is_about_the_same(one: &Alert, other: &Alert) -> bool {
    let is_same = match one.kind.about() {
        _ if one.kind == AlertKind::LeftBehind && one.is_sold != other.is_sold => false,
        // Units that no book has may be told beside those that one has.
        _ if one.is_worked_out() != other.is_worked_out() => false,
        About::Copy => one.copy_id == other.copy_id && one.setup_id == other.setup_id,
        About::Setup => one.setup_id == other.setup_id,
        About::Account => true,
    };
    is_same && one.kind == other.kind && one.account == other.account && one.key == other.key
}

/// True when a save that leaves the book as it is can change what is open.
pub fn is_about_units(before: &Copy, after: &Copy) -> bool {
    let is_exit = matches!(after.kind, CopyKind::Exit { .. });
    let units = |copy: &Copy| (copy.filled_units, copy.closed_late);
    is_exit && (before.state != after.state || units(before) != units(after))
}
