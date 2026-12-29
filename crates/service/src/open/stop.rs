//! What the alerts say as soon as a follower gets no exits any more, or gets them
//! again. The next save of the book can be days away, and until then nobody may be
//! told to wait for an exit, or to do what an exit does too.

use tradinx_core::{AccountId, Book, Setup};

use super::texts::Left;
use super::{is_from_before, names_sold, of_the_book, place, Cause, Place};
use crate::alerts::{Alert, AlertKind};

/// `setup` as it is from now on, and `open` all its open alerts that were worked
/// out here. Units and copies stay what they are.
pub fn of_a_stop(setup: &Setup, open: &[Alert]) -> Vec<Alert> {
    let worked_out = open.iter().filter(|alert| !is_from_before(alert));
    let stopped = worked_out.filter_map(|alert| {
        let new = after_a_stop(setup, alert)?;
        (new.text != alert.text).then_some(new)
    });
    stopped.collect()
}

/// Those that get exits again with this save of the setup.
pub fn started(before: &Setup, after: &Setup) -> Vec<AccountId> {
    let accounts = after.followers.iter().map(|row| &row.account);
    let started = accounts.filter(|name| after.is_copying(name) && !before.is_copying(name));
    started.cloned().collect()
}

/// The same for them. `book` is the saved one of the setup.
pub fn of_a_start(book: &Book, setup: &Setup, started: &[AccountId], open: &[Alert]) -> Vec<Alert> {
    let of_them = |alert: &Alert| {
        let account = alert.account.as_ref();
        account.is_some_and(|name| started.contains(name))
    };
    let changed = of_the_book(book, Some(setup), open, None).into_iter();
    changed.filter(of_them).collect()
}

fn after_a_stop(setup: &Setup, alert: &Alert) -> Option<Alert> {
    let (account, key) = (alert.account.as_ref()?, alert.key.as_ref()?);
    if setup.is_copying(account) {
        return None;
    }
    let place: Place<'_> = place(&setup.id, account, key, names_sold(alert));
    match alert.kind {
        AlertKind::ExitNeeded => {
            // The text is the same for units that go only by hand.
            let left = Left {
                units: alert.units?,
                by_hand: 0,
            };
            Some(place.left(Cause::Stopped, left, alert.copy_id.clone()))
        }
        AlertKind::UnknownResult => Some(place.in_doubt(alert.copy_id.as_deref()?, alert.units?)),
        _ => None,
    }
}
